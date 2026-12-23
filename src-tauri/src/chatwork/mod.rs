//! Chatwork read-only sync and search integration.

pub mod api;
pub mod attach;
pub mod path;
pub mod sync;
pub mod token;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde::Serialize;

use crate::db::Db;
use crate::extract_host::ExtractHost;
use crate::mail::attach::AttachmentFill;
use crate::search::tantivy_backend::TantivyBackend;

pub use path::{
    is_chatwork_file_path, is_chatwork_path, make_chatwork_file_path, make_chatwork_message_path,
    message_open_url, parse_chatwork_path, ChatworkPathKind, CHATWORK_SCHEME,
};

/// Outlook mail and Chatwork both live in the dedicated mail Tantivy index.
pub fn uses_mail_index(path: &str) -> bool {
    crate::mail::is_outlook_path(path) || is_chatwork_path(path)
}
pub use sync::{
    ChatworkSyncProgress, ChatworkSyncStats, SyncMessage,
};
pub use token::TokenStore;

use api::{ChatworkError, Client};
use sync::{
    api_message_to_sync, file_fingerprint, index_sync_file, index_sync_message, message_fingerprint,
    needs_message_index, ExistingChatworkState,
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatworkConnectionInfo {
    pub account_name: String,
    pub organization: String,
    pub status: String,
}

#[derive(Clone)]
pub struct ChatworkHandle {
    db: Arc<Db>,
    backend: Arc<TantivyBackend>,
    data_dir: PathBuf,
    syncing: Arc<AtomicBool>,
}

impl ChatworkHandle {
    pub fn new(db: Arc<Db>, backend: Arc<TantivyBackend>, data_dir: &Path) -> Self {
        Self {
            db,
            backend,
            data_dir: data_dir.to_path_buf(),
            syncing: Arc::new(AtomicBool::new(false)),
        }
    }

    fn token_store(&self) -> TokenStore {
        TokenStore::new(&self.data_dir)
    }

    pub fn has_token(&self) -> bool {
        self.token_store().has_token()
    }

    pub fn save_token(&self, token: &str) -> Result<(), String> {
        self.token_store().save_token(token)
    }

    pub fn clear_token(&self) -> Result<(), String> {
        self.token_store().clear_token()
    }

    pub fn is_syncing(&self) -> bool {
        self.syncing.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn set_syncing_for_test(&self, on: bool) {
        self.syncing.store(on, Ordering::SeqCst);
    }

    fn with_client<F, T>(&self, f: F) -> Result<T, String>
    where
        F: FnOnce(&mut Client) -> Result<T, ChatworkError>,
    {
        let token = self
            .token_store()
            .load_token()?
            .ok_or_else(|| "API トークンが未設定です".to_string())?;
        let mut client = Client::new(token)?;
        f(&mut client).map_err(|e| e.to_string())
    }

    pub fn test_connection(&self) -> Result<ChatworkConnectionInfo, String> {
        self.with_client(|client| {
            let me = client.get_me()?;
            Ok(ChatworkConnectionInfo {
                account_name: me.name,
                organization: me.organization_name.unwrap_or_default(),
                status: "接続できました".into(),
            })
        })
    }

    pub fn list_rooms_from_api(&self) -> Result<Vec<api::RoomSummary>, String> {
        self.with_client(|client| client.list_rooms())
    }

    pub fn sync_all<F>(&self, mut on_progress: F) -> Result<ChatworkSyncStats, String>
    where
        F: FnMut(ChatworkSyncProgress),
    {
        if self
            .syncing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("Chatwork の同期中です。終わってからもう一度お試しください。".into());
        }
        let result = run_sync_inner(&self.db, &self.backend, &self.data_dir, &mut on_progress);
        self.syncing.store(false, Ordering::SeqCst);
        result
    }

    fn purge_paths(&self, paths: &[String]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        self.backend.delete_paths(paths)?;
        self.db
            .delete_chatwork_messages_by_paths(paths)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn purge_all_indexed(&self) -> Result<(), String> {
        purge_all_chatwork_from_index(&self.db, &self.backend)
    }

    pub fn purge_index_except_rooms(&self, keep_room_ids: &[String]) -> Result<(), String> {
        let paths = self
            .db
            .list_indexed_chatwork_paths_for_rooms_except(keep_room_ids)
            .map_err(|e| e.to_string())?;
        self.purge_paths(&paths)
    }

    pub fn purge_attachment_index(&self) -> Result<(), String> {
        let paths = self
            .db
            .list_indexed_chatwork_attachment_paths()
            .map_err(|e| e.to_string())?;
        self.purge_paths(&paths)
    }
}

pub(crate) fn should_touch_chatwork_last_sync(rate_limited: bool) -> bool {
    !rate_limited
}

fn purge_all_chatwork_from_index(db: &Db, backend: &TantivyBackend) -> Result<(), String> {
    let paths = db
        .list_indexed_chatwork_paths()
        .map_err(|e| e.to_string())?;
    if paths.is_empty() {
        return Ok(());
    }
    backend.delete_paths(&paths)?;
    db.delete_chatwork_messages_by_paths(&paths)
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn chatwork_sync_still_enabled(db: &Db) -> bool {
    db.load_settings().chatwork_enabled
}

/// Purge a room that was unchecked mid-sync and skip further work on it.
fn ensure_chatwork_room_still_selected(
    db: &Db,
    backend: &TantivyBackend,
    room_id: &str,
) -> Result<bool, String> {
    if db
        .is_chatwork_room_selected(room_id)
        .map_err(|e| e.to_string())?
    {
        return Ok(true);
    }
    let paths = db
        .list_indexed_chatwork_paths_for_room(room_id)
        .map_err(|e| e.to_string())?;
    if !paths.is_empty() {
        backend.delete_paths(&paths)?;
        db.delete_chatwork_messages_by_paths(&paths)
            .map_err(|e| e.to_string())?;
    }
    Ok(false)
}

fn run_sync_inner<F>(
    db: &Db,
    backend: &TantivyBackend,
    data_dir: &Path,
    on_progress: &mut F,
) -> Result<ChatworkSyncStats, String>
where
    F: FnMut(ChatworkSyncProgress),
{
    let settings = db.load_settings();
    if !settings.chatwork_enabled {
        return Err("Chatwork 同期が無効です。設定で有効にしてください。".into());
    }
    let rooms = db
        .list_selected_chatwork_rooms()
        .map_err(|e| e.to_string())?;
    if rooms.is_empty() {
        return Err("同期する Chatwork ルームが選択されていません。".into());
    }

    let token_store = TokenStore::new(data_dir);
    let token = token_store
        .load_token()?
        .ok_or_else(|| "API トークンが未設定です".to_string())?;
    let mut client = Client::new(token)?;
    let index_attachments = settings.chatwork_index_attachments;

    if !index_attachments {
        let paths = db
            .list_indexed_chatwork_attachment_paths()
            .map_err(|e| e.to_string())?;
        if !paths.is_empty() {
            backend.delete_paths(&paths)?;
            db.delete_chatwork_messages_by_paths(&paths)
                .map_err(|e| e.to_string())?;
        }
    }

    let mut stats = ChatworkSyncStats::default();
    stats.rooms = rooms.len() as u32;

    if index_attachments {
        attach::cleanup_default_temp_dir();
    }
    let temp_dir = if index_attachments {
        match attach::prepare_temp_dir() {
            Ok(d) => Some(d),
            Err(e) => {
                eprintln!("argos: chatwork attachment temp dir: {e}");
                stats.errors += 1;
                None
            }
        }
    } else {
        attach::cleanup_default_temp_dir();
        None
    };
    let mut extract_host = ExtractHost::new();
    let total_rooms = rooms.len() as u32;
    let mut rate_limited = false;

    send_progress(
        on_progress,
        db,
        "starting",
        "",
        0,
        total_rooms,
        "Chatwork 同期を開始",
        0,
        0,
    );

    'rooms: for (ri, room) in rooms.iter().enumerate() {
        if !chatwork_sync_still_enabled(db) {
            let _ = purge_all_chatwork_from_index(db, backend);
            break 'rooms;
        }
        if client.rate.should_stop_for_rate_limit() {
            eprintln!("argos: chatwork sync stopped (rate limit)");
            rate_limited = true;
            stats.errors += 1;
            break;
        }
        send_progress(
            on_progress,
            db,
            "room",
            &room.name,
            ri as u32 + 1,
            total_rooms,
            format!("ルーム取得中: {}", room.name),
            stats.indexed,
            0,
        );
        pace_request(&client.rate);
        let room_id = room.room_id.clone();
        if !ensure_chatwork_room_still_selected(db, backend, &room_id)? {
            continue;
        }
        let messages = match client.room_messages(&room_id) {
            Ok(m) => m,
            Err(ChatworkError::RateLimited { .. }) => {
                rate_limited = true;
                stats.errors += 1;
                break;
            }
            Err(e) => {
                eprintln!("argos: chatwork messages error ({}): {e}", room.name);
                stats.errors += 1;
                continue;
            }
        };

        let mut room_indexed = 0u32;
        for api_msg in messages {
            let mut msg = api_message_to_sync(&room_id, &room.name, api_msg);
            let hash = message_fingerprint(&msg, index_attachments);
            let path = make_chatwork_message_path(&msg.room_id, &msg.message_id);
            let existing = db
                .get_chatwork_message_by_path(&path)
                .ok()
                .flatten();
            let existing_state = existing.as_ref().map(|row| ExistingChatworkState {
                content_hash: row.content_hash.clone(),
                status: row.status.clone(),
                update_time_unix: row.update_time_unix,
                indexed_in_search: backend.has_path(&path).unwrap_or(false),
            });
            if !needs_message_index(existing_state.as_ref(), &hash) {
                stats.skipped += 1;
                room_indexed += 1;
                continue;
            }
            if !chatwork_sync_still_enabled(db) {
                let _ = purge_all_chatwork_from_index(db, backend);
                break 'rooms;
            }
            if !ensure_chatwork_room_still_selected(db, backend, &room_id)? {
                break;
            }
            if let Err(err) = index_sync_message(backend, &msg, index_attachments) {
                eprintln!("argos: chatwork index failed ({path}): {err}");
                stats.errors += 1;
                continue;
            }
            if !ensure_chatwork_room_still_selected(db, backend, &room_id)? {
                let _ = backend.delete_paths(std::slice::from_ref(&path));
                break;
            }
            let _ = db.upsert_chatwork_message(
                &path,
                &msg.room_id,
                &msg.message_id,
                &msg.room_name,
                &msg.account_name,
                msg.send_time,
                msg.update_time,
                &hash,
                "indexed",
            );
            stats.indexed += 1;
            room_indexed += 1;
            send_progress(
                on_progress,
                db,
                "indexing",
                &room.name,
                ri as u32 + 1,
                total_rooms,
                format!("メッセージを索引: {}", msg.message_id),
                stats.indexed,
                room_indexed,
            );
        }

        if index_attachments {
            if !chatwork_sync_still_enabled(db) {
                let _ = purge_all_chatwork_from_index(db, backend);
                break 'rooms;
            }
            if !ensure_chatwork_room_still_selected(db, backend, &room_id)? {
                continue;
            }
            pace_request(&client.rate);
            if let Some(files) =
                sync::handle_room_files_result(client.room_files(&room_id), &mut stats, &mut rate_limited)
            {
                for file in files {
                    if !chatwork_sync_still_enabled(db) {
                        let _ = purge_all_chatwork_from_index(db, backend);
                        break 'rooms;
                    }
                    if !ensure_chatwork_room_still_selected(db, backend, &room_id)? {
                        break;
                    }
                    if client.rate.should_stop_for_rate_limit() {
                        sync::mark_rate_limited(&mut stats, &mut rate_limited);
                        break;
                    }
                    let file_path =
                        make_chatwork_file_path(&room_id, &file.file_id.to_string());
                    let mut text = String::new();
                    let mut fill = AttachmentFill::Complete;
                    if sync::chatwork_file_supported(&file.filename, file.filesize) {
                        if temp_dir.is_none() {
                            fill = AttachmentFill::Transient;
                            stats.errors += 1;
                            continue;
                        }
                        if let Some(dir) = temp_dir.as_ref() {
                            match client.file_download_url(&room_id, &file.file_id.to_string())
                            {
                                Ok(dl) => {
                                    let (extracted, f) = attach::extract_chatwork_file(
                                        &mut extract_host,
                                        dir,
                                        &dl.download_url,
                                        &file.filename,
                                    );
                                    text = extracted;
                                    fill = f;
                                }
                                Err(e) => {
                                    match sync::handle_file_download_url_err(
                                        e,
                                        &mut stats,
                                        &mut rate_limited,
                                    ) {
                                        Some(f) => fill = f,
                                        None => break,
                                    }
                                }
                            }
                        }
                    }
                    if rate_limited {
                        break;
                    }
                    if !sync::attachment_fill_ok(fill) {
                        stats.errors += 1;
                        continue;
                    }
                    let hash = file_fingerprint(&room_id, &file, &text);
                    let existing = db.get_chatwork_message_by_path(&file_path).ok().flatten();
                    let existing_state = existing.as_ref().map(|row| ExistingChatworkState {
                        content_hash: row.content_hash.clone(),
                        status: row.status.clone(),
                        update_time_unix: row.update_time_unix,
                        indexed_in_search: backend.has_path(&file_path).unwrap_or(false),
                    });
                    if !needs_message_index(existing_state.as_ref(), &hash) {
                        stats.skipped += 1;
                        continue;
                    }
                    if !ensure_chatwork_room_still_selected(db, backend, &room_id)? {
                        break;
                    }
                    if index_sync_file(backend, &room_id, &room.name, &file, &text).is_err() {
                        stats.errors += 1;
                        continue;
                    }
                    if !ensure_chatwork_room_still_selected(db, backend, &room_id)? {
                        let _ = backend.delete_paths(std::slice::from_ref(&file_path));
                        break;
                    }
                    let _ = db.upsert_chatwork_message(
                        &file_path,
                        &room_id,
                        &file.file_id.to_string(),
                        &room.name,
                        &file.account.name,
                        file.upload_time,
                        file.upload_time,
                        &hash,
                        "indexed",
                    );
                    stats.indexed += 1;
                }
            }
            if rate_limited {
                break 'rooms;
            }
        }
        thread::sleep(Duration::from_millis(400));
    }

    if !chatwork_sync_still_enabled(db) {
        let _ = purge_all_chatwork_from_index(db, backend);
    } else if should_touch_chatwork_last_sync(rate_limited) {
        let _ = db.touch_chatwork_last_sync();
    }
    send_progress(
        on_progress,
        db,
        "done",
        "",
        total_rooms,
        total_rooms,
        "Chatwork 同期完了",
        stats.indexed,
        0,
    );
    Ok(stats)
}

fn pace_request(rate: &api::RateLimitState) {
    if rate.remaining == Some(0) {
        if let Some(secs) = rate.seconds_until_reset() {
            thread::sleep(Duration::from_secs(secs.min(300)));
        }
    } else if rate.remaining.is_some_and(|n| n < 5) {
        thread::sleep(Duration::from_secs(2));
    }
}

fn send_progress<F>(
    on_progress: &mut F,
    db: &Db,
    phase: &str,
    room_label: &str,
    current: u32,
    total: u32,
    message: impl Into<String>,
    indexed_total: u32,
    room_indexed: u32,
) where
    F: FnMut(ChatworkSyncProgress),
{
    let indexed_total = indexed_total.max(db.count_indexed_chatwork_messages().unwrap_or(0));
    on_progress(ChatworkSyncProgress {
        phase: phase.into(),
        room_label: room_label.into(),
        current,
        total,
        message: message.into(),
        indexed_total,
        room_indexed,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_exported() {
        assert!(is_chatwork_path("chatwork:1/2"));
    }

    #[test]
    fn rate_limit_skips_last_sync_touch() {
        assert!(!should_touch_chatwork_last_sync(true));
        assert!(should_touch_chatwork_last_sync(false));
    }

    #[test]
    fn purge_index_except_rooms_empty_lists_all_paths_without_deadlock() {
        let dir = std::env::temp_dir().join(format!("argos-cw-purge-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("argos.db");
        let db = Arc::new(Db::open(&db_path).unwrap());
        let backend = Arc::new(
            TantivyBackend::open_mail(&dir.join("index-mail"))
                .unwrap()
                .backend,
        );
        db.upsert_chatwork_message(
            "chatwork:1/1",
            "1",
            "1",
            "R",
            "U",
            100,
            100,
            "h",
            "indexed",
        )
        .unwrap();
        let handle = ChatworkHandle::new(db.clone(), backend, &dir);
        assert!(db
            .list_indexed_chatwork_paths_for_rooms_except(&[])
            .unwrap()
            .contains(&"chatwork:1/1".to_string()));
        handle.purge_index_except_rooms(&[]).unwrap();
        assert_eq!(
            db.count_indexed_chatwork_messages().unwrap(),
            0
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}