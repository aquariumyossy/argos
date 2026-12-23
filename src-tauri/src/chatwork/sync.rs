//! Chatwork sync + Tantivy indexing (uses mail index backend).

use serde::{Deserialize, Serialize};

use crate::extract_host::ExtractHost;
use crate::extractor::{segment_mail_body, SearchUnit};
use crate::mail::attach::{
    append_attachment_units, attachment_fingerprint_lines, MailAttachment, AttachmentFill,
    MAX_ATTACHMENT_BYTES,
};
use crate::search::tantivy_backend::{EmailDocMeta, TantivyBackend};

use super::api::{ChatworkApiFile, ChatworkApiMessage, ChatworkError};
use super::path::{make_chatwork_file_path, make_chatwork_message_path};

#[derive(Debug, Clone)]
pub struct SyncMessage {
    pub room_id: String,
    pub message_id: String,
    pub room_name: String,
    pub account_name: String,
    pub body: String,
    pub send_time: i64,
    pub update_time: i64,
    pub attachments: Vec<MailAttachment>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatworkSyncStats {
    pub indexed: u32,
    pub skipped: u32,
    pub errors: u32,
    pub rooms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatworkSyncProgress {
    pub phase: String,
    pub room_label: String,
    pub current: u32,
    pub total: u32,
    pub message: String,
    pub indexed_total: u32,
    pub room_indexed: u32,
}

#[derive(Debug, Clone)]
pub struct ExistingChatworkState {
    pub content_hash: String,
    pub status: String,
    pub update_time_unix: i64,
    pub indexed_in_search: bool,
}

pub fn message_fingerprint(msg: &SyncMessage, index_attachments: bool) -> String {
    use xxhash_rust::xxh64::xxh64;
    let mut payload = format!(
        "cw-v1\n{}\n{}\n{}\n{}\n{}\nattach:{}",
        msg.body,
        msg.account_name,
        msg.send_time,
        msg.update_time,
        msg.room_name,
        if index_attachments { "1" } else { "0" }
    );
    if index_attachments {
        payload.push_str(&attachment_fingerprint_lines(&msg.attachments));
    }
    format!("{:016x}", xxh64(payload.as_bytes(), 0))
}

pub fn file_fingerprint(room_id: &str, file: &ChatworkApiFile, text: &str) -> String {
    use xxhash_rust::xxh64::xxh64;
    let payload = format!(
        "cw-file-v1\n{room_id}\n{}\n{}\n{}\n{text}",
        file.file_id, file.filename, file.upload_time
    );
    format!("{:016x}", xxh64(payload.as_bytes(), 0))
}

pub fn needs_message_index(existing: Option<&ExistingChatworkState>, hash: &str) -> bool {
    match existing {
        None => true,
        Some(row) => {
            row.content_hash != hash
                || row.status != "indexed"
                || !row.indexed_in_search
        }
    }
}

pub fn api_message_to_sync(
    room_id: &str,
    room_name: &str,
    api: ChatworkApiMessage,
) -> SyncMessage {
    SyncMessage {
        room_id: room_id.to_string(),
        message_id: api.message_id,
        room_name: room_name.to_string(),
        account_name: api.account.name,
        body: api.body,
        send_time: api.send_time,
        update_time: api.update_time,
        attachments: Vec::new(),
    }
}

pub fn index_sync_message(
    backend: &TantivyBackend,
    msg: &SyncMessage,
    index_attachments: bool,
) -> Result<usize, String> {
    let path = make_chatwork_message_path(&msg.room_id, &msg.message_id);
    let title = message_title(msg);
    let body = if msg.body.trim().is_empty() {
        title.clone()
    } else {
        msg.body.clone()
    };
    let mut units: Vec<SearchUnit> = segment_mail_body(&body);
    if index_attachments {
        append_attachment_units(&mut units, &msg.attachments);
    }
    let mut size = body.as_bytes().len() as u64;
    for att in &msg.attachments {
        size = size.saturating_add(att.text.as_bytes().len() as u64);
        size = size.saturating_add(att.file_name.as_bytes().len() as u64);
    }
    let meta = EmailDocMeta {
        from: msg.account_name.clone(),
        date_unix: msg.send_time,
        conversation_id: msg.room_id.clone(),
        folder: msg.room_name.clone(),
    };
    backend.index_email(
        &path,
        &title,
        msg.send_time.max(0) as u64,
        size,
        &units,
        &meta,
    )
}

pub fn index_sync_file(
    backend: &TantivyBackend,
    room_id: &str,
    room_name: &str,
    file: &ChatworkApiFile,
    text: &str,
) -> Result<usize, String> {
    let path = make_chatwork_file_path(room_id, &file.file_id.to_string());
    let title = format!("添付: {}", file.filename);
    let body = if text.trim().is_empty() {
        file.filename.clone()
    } else {
        format!("{}\n\n{}", file.filename, text)
    };
    let units = segment_mail_body(&body);
    let meta = EmailDocMeta {
        from: file.account.name.clone(),
        date_unix: file.upload_time,
        conversation_id: room_id.to_string(),
        folder: room_name.to_string(),
    };
    backend.index_email(
        &path,
        &title,
        file.upload_time.max(0) as u64,
        body.as_bytes().len() as u64,
        &units,
        &meta,
    )
}

fn message_title(msg: &SyncMessage) -> String {
    let from = msg.account_name.trim();
    if from.is_empty() {
        format!("メッセージ {}", msg.message_id)
    } else {
        format!("{from}（{}）", msg.room_name)
    }
}

pub fn chatwork_file_supported(name: &str, size: u64) -> bool {
    if size > MAX_ATTACHMENT_BYTES {
        return false;
    }
    crate::extractor::is_supported(std::path::Path::new(name))
}

pub fn attachment_fill_ok(fill: AttachmentFill) -> bool {
    fill != AttachmentFill::Transient
}

pub(crate) fn attachment_fill_after_file_download_url(ok: bool) -> AttachmentFill {
    if ok {
        AttachmentFill::Complete
    } else {
        AttachmentFill::Transient
    }
}

pub(crate) fn mark_rate_limited(stats: &mut ChatworkSyncStats, rate_limited: &mut bool) {
    *rate_limited = true;
    stats.errors = stats.errors.saturating_add(1);
}

pub(crate) fn handle_room_files_result(
    result: Result<Vec<ChatworkApiFile>, ChatworkError>,
    stats: &mut ChatworkSyncStats,
    rate_limited: &mut bool,
) -> Option<Vec<ChatworkApiFile>> {
    match result {
        Ok(files) => Some(files),
        Err(ChatworkError::RateLimited { .. }) => {
            mark_rate_limited(stats, rate_limited);
            None
        }
        Err(e) => {
            eprintln!("argos: chatwork room_files error: {e}");
            stats.errors = stats.errors.saturating_add(1);
            None
        }
    }
}

/// `None` means HTTP 429 — caller must stop the attachment loop.
pub(crate) fn handle_file_download_url_err(
    err: ChatworkError,
    stats: &mut ChatworkSyncStats,
    rate_limited: &mut bool,
) -> Option<AttachmentFill> {
    match err {
        ChatworkError::RateLimited { .. } => {
            mark_rate_limited(stats, rate_limited);
            None
        }
        _ => Some(attachment_fill_after_file_download_url(false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::tantivy_backend::TantivyBackend;

    #[test]
    fn fingerprint_changes_on_edit() {
        let mut msg = SyncMessage {
            room_id: "1".into(),
            message_id: "2".into(),
            room_name: "R".into(),
            account_name: "A".into(),
            body: "hi".into(),
            send_time: 1,
            update_time: 1,
            attachments: vec![],
        };
        let h1 = message_fingerprint(&msg, false);
        msg.update_time = 2;
        let h2 = message_fingerprint(&msg, false);
        assert_ne!(h1, h2);
    }

    #[test]
    fn needs_index_respects_hash() {
        let ex = ExistingChatworkState {
            content_hash: "abc".into(),
            status: "indexed".into(),
            update_time_unix: 1,
            indexed_in_search: true,
        };
        assert!(!needs_message_index(Some(&ex), "abc"));
        assert!(needs_message_index(Some(&ex), "def"));
    }

    #[test]
    fn room_files_rate_limited_records_error_and_skips_last_sync_touch() {
        let mut stats = ChatworkSyncStats::default();
        let mut rate_limited = false;
        assert!(handle_room_files_result(
            Err(ChatworkError::RateLimited { reset_unix: None }),
            &mut stats,
            &mut rate_limited,
        )
        .is_none());
        assert!(rate_limited);
        assert_eq!(stats.errors, 1);
        assert!(!crate::chatwork::should_touch_chatwork_last_sync(rate_limited));
    }

    #[test]
    fn file_download_url_rate_limited_records_error_and_skips_last_sync_touch() {
        let mut stats = ChatworkSyncStats::default();
        let mut rate_limited = false;
        assert!(handle_file_download_url_err(
            ChatworkError::RateLimited { reset_unix: Some(1) },
            &mut stats,
            &mut rate_limited,
        )
        .is_none());
        assert!(rate_limited);
        assert_eq!(stats.errors, 1);
        assert!(!crate::chatwork::should_touch_chatwork_last_sync(rate_limited));
    }

    #[test]
    fn file_download_url_failure_is_transient() {
        assert_eq!(
            attachment_fill_after_file_download_url(false),
            AttachmentFill::Transient
        );
        assert_eq!(
            attachment_fill_after_file_download_url(true),
            AttachmentFill::Complete
        );
        let mut stats = ChatworkSyncStats::default();
        let mut rate_limited = false;
        assert_eq!(
            handle_file_download_url_err(
                ChatworkError::Http {
                    status: 500,
                    message: "err".into()
                },
                &mut stats,
                &mut rate_limited,
            ),
            Some(AttachmentFill::Transient)
        );
        assert!(!rate_limited);
        assert_eq!(stats.errors, 0);
    }

    #[test]
    fn index_message_roundtrip_tantivy() {
        let dir = std::env::temp_dir().join(format!("argos-cw-idx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let backend = TantivyBackend::open_mail(&dir).unwrap().backend;
        let msg = SyncMessage {
            room_id: "10".into(),
            message_id: "20".into(),
            room_name: "Room".into(),
            account_name: "U".into(),
            body: "本文テスト".into(),
            send_time: 100,
            update_time: 100,
            attachments: vec![],
        };
        index_sync_message(&backend, &msg, false).unwrap();
        assert!(backend.has_path(&super::make_chatwork_message_path("10", "20")).unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }
}