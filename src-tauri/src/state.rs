use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::db::{Db, Settings};
use crate::indexer::Indexer;
use crate::chatwork::ChatworkHandle;
use crate::mail::MailStaHandle;
use crate::remote_server::RemoteServerHandle;
use crate::search::tantivy_backend::TantivyBackend;
use crate::search::UserDictMatcher;
use crate::statute::StatuteService;
use crate::watcher::WatcherHandle;

/// One instruction typed while a send is running. `created_at` is the submit time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedSteer {
    pub text: String,
    pub created_at: i64,
}

pub struct LlmJob {
    pub request_id: String,
    pub thread_id: String,
    pub kind: String,
    pub cancel: Arc<AtomicBool>,
    /// Instructions typed while this send is running. Drained at the next step boundary.
    pub steers: Arc<parking_lot::Mutex<Vec<QueuedSteer>>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewTarget {
    pub origin: String,
    pub path: String,
    #[serde(default)]
    pub paragraph_id: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub highlight_terms: Option<Vec<String>>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub fallback_body: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub source_id: Option<String>,
}

pub struct AppState {
    pub db: Arc<Db>,
    pub settings: Arc<RwLock<Settings>>,
    pub data_dir: PathBuf,
    pub backend: Arc<TantivyBackend>,
    /// Dedicated Outlook mail index (`index-mail/`). Independent of file reindex.
    pub mail_backend: Arc<TantivyBackend>,
    pub indexer: Arc<Indexer>,
    pub remote_server: RemoteServerHandle,
    /// Set during app setup after the FS watcher thread starts.
    pub watcher: RwLock<Option<WatcherHandle>>,
    /// Client-side user dictionary for query phrase forcing.
    pub user_dict: Arc<RwLock<UserDictMatcher>>,
    /// Outlook Classic COM worker (STA). Always present; errors if Outlook missing.
    pub mail: MailStaHandle,
    /// Chatwork HTTP sync (read-only API).
    pub chatwork: ChatworkHandle,
    /// Built-in statute database and its search index. Not a user folder.
    pub statute: Arc<StatuteService>,
    /// Serializes Outlook + iCal calendar sync (manual waits, periodic skips).
    pub calendar_sync: parking_lot::Mutex<()>,
    pub llm_job: RwLock<Option<LlmJob>>,
    pub preview_target: RwLock<Option<PreviewTarget>>,
    /// Sequential 行動予定 queue. Shared by the scheduler and 今すぐ実行.
    pub routines: crate::routines::Runtime,
    /// Unread assistant replies, synced across windows (not persisted).
    pub chat_unread: crate::chat::ChatUnread,
}

impl AppState {
    /// Returns `(state, needs_full_reindex)` when the on-disk *file* index schema was wiped.
    pub fn open() -> Result<(Self, bool), String> {
        let data_dir = dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Argos");
        std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
        let db_path = data_dir.join("argos.db");
        let db = Arc::new(Db::open(&db_path).map_err(|e| e.to_string())?);
        let mut settings = db.load_settings();
        crate::search::ensure_server_token_for_db(&db, &mut settings);
        let _ = db.save_settings(&settings);

        let index_dir = data_dir.join("index");
        let opened = TantivyBackend::open(&index_dir)?;
        let backend = Arc::new(opened.backend);

        let mail_index_dir = data_dir.join("index-mail");
        let mail_opened = TantivyBackend::open_mail(&mail_index_dir)?;
        let mail_backend = Arc::new(mail_opened.backend);
        // Schema wipe, or migration to a fresh empty index-mail while SQLite still
        // thinks messages are indexed (would cause sync to skip everything).
        let mail_db_indexed = db.count_indexed_emails().unwrap_or(0);
        let mail_needs_resync =
            mail_opened.needs_full_reindex || (mail_db_indexed > 0 && mail_backend.num_docs() == 0);
        if mail_needs_resync {
            eprintln!(
                "argos: mail index needs rebuild (schema_wipe={}, sqlite_indexed={}, tantivy_docs={}); clearing mail sqlite",
                mail_opened.needs_full_reindex,
                mail_db_indexed,
                mail_backend.num_docs()
            );
            let _ = db.clear_all_email_messages();
        }

        let indexer = Arc::new(Indexer::new(db.clone(), backend.clone()));
        let remote_server = RemoteServerHandle::new();
        let user_dict = Self::build_user_dict(&db);
        let mail = MailStaHandle::start(db.clone(), mail_backend.clone())?;
        let chatwork = ChatworkHandle::new(db.clone(), mail_backend.clone(), &data_dir);
        let statute = Arc::new(StatuteService::open(&data_dir));

        Ok((
            Self {
                db,
                settings: Arc::new(RwLock::new(settings)),
                data_dir,
                backend,
                mail_backend,
                indexer,
                remote_server,
                watcher: RwLock::new(None),
                user_dict: Arc::new(RwLock::new(user_dict)),
                mail,
                chatwork,
                statute,
                calendar_sync: parking_lot::Mutex::new(()),
                llm_job: RwLock::new(None),
                preview_target: RwLock::new(None),
                routines: crate::routines::Runtime::new(),
                chat_unread: crate::chat::ChatUnread::new(),
            },
            opened.needs_full_reindex,
        ))
    }

    pub fn build_user_dict(db: &Db) -> UserDictMatcher {
        let words = db
            .list_search_words()
            .unwrap_or_default()
            .into_iter()
            .map(|w| w.word);
        UserDictMatcher::from_words(words)
    }

    pub fn refresh_user_dict(&self) {
        let matcher = Self::build_user_dict(&self.db);
        *self.user_dict.write() = matcher;
    }

    pub fn set_watcher(&self, handle: WatcherHandle) {
        *self.watcher.write() = Some(handle);
    }

    pub fn watch_folder(&self, path: &str) {
        if let Some(w) = self.watcher.read().as_ref() {
            w.watch_folder(path);
        }
    }

    pub fn unwatch_folder(&self, path: &str) {
        if let Some(w) = self.watcher.read().as_ref() {
            w.unwatch_folder(path);
        }
    }

    pub fn refresh_remote_share(&self) {
        let folders = self.db.list_folders().unwrap_or_default();
        self.remote_server
            .set_share(crate::search::RemoteShareSnapshot::from_folders(&folders));
    }

    pub fn sync_remote_server(&self) {
        self.refresh_remote_share();
        let (enabled, port, token) = {
            let s = self.settings.read();
            (
                s.remote_server_enabled,
                s.remote_server_port,
                s.remote_server_token.clone(),
            )
        };
        self.remote_server.sync(
            enabled,
            port,
            &token,
            self.backend.clone(),
            self.mail_backend.clone(),
            self.db.clone(),
            self.settings.clone(),
            self.user_dict.clone(),
        );
    }

    pub fn is_llm_busy(&self) -> bool {
        self.llm_job.read().is_some()
    }

    /// Chat send uses this so a running 行動予定 is not treated as a stale chat generation.
    pub fn llm_busy_send_error(&self) -> String {
        let routine = self
            .llm_job
            .read()
            .as_ref()
            .is_some_and(|job| job.kind == "routine");
        if routine {
            "行動予定を実行中です。完了してから送信してください。".into()
        } else {
            "生成中です。停止してから送信してください。".into()
        }
    }

    pub fn start_llm(
        &self,
        request_id: String,
        thread_id: String,
        kind: &str,
        cancel: Arc<AtomicBool>,
    ) -> bool {
        let mut job = self.llm_job.write();
        if job.is_some() {
            return false;
        }
        *job = Some(LlmJob {
            request_id,
            thread_id,
            kind: kind.to_string(),
            cancel,
            steers: Arc::new(parking_lot::Mutex::new(Vec::new())),
        });
        true
    }

    /// Queue an instruction for the send already running on `thread_id`.
    /// The running answer is not cancelled. The text is applied at the next step boundary.
    pub fn push_llm_steer(&self, thread_id: &str, content: &str) -> Result<(), String> {
        let content = content.trim();
        if content.is_empty() {
            return Err("メッセージが空です。".into());
        }
        let job = self.llm_job.read();
        let Some(job) = job.as_ref() else {
            return Err("生成中ではありません。".into());
        };
        if job.kind != "send" || job.thread_id != thread_id {
            return Err("この会話は生成中ではありません。".into());
        }
        job.steers.lock().push(QueuedSteer {
            text: content.to_string(),
            created_at: chrono::Utc::now().timestamp(),
        });
        Ok(())
    }

    /// Queue a steer with a known submit time. Tests use this so the saved clock is exact.
    #[cfg(test)]
    pub fn push_llm_steer_at(
        &self,
        thread_id: &str,
        content: &str,
        created_at: i64,
    ) -> Result<(), String> {
        let content = content.trim();
        if content.is_empty() {
            return Err("メッセージが空です。".into());
        }
        let job = self.llm_job.read();
        let Some(job) = job.as_ref() else {
            return Err("生成中ではありません。".into());
        };
        if job.kind != "send" || job.thread_id != thread_id {
            return Err("この会話は生成中ではありません。".into());
        }
        job.steers.lock().push(QueuedSteer {
            text: content.to_string(),
            created_at,
        });
        Ok(())
    }

    /// Instructions queued on the running send, in arrival order. Empty when nothing is waiting.
    pub fn peek_llm_steers(&self) -> Vec<QueuedSteer> {
        let job = self.llm_job.read();
        let Some(job) = job.as_ref().filter(|job| job.kind == "send") else {
            return Vec::new();
        };
        let lines = job.steers.lock().clone();
        lines
    }

    /// Remove `expected` only when it is still the front of the queue.
    /// Lines that arrived later stay queued.
    pub fn take_matching_llm_steers(&self, expected: &[QueuedSteer]) -> bool {
        if expected.is_empty() {
            return false;
        }
        let job = self.llm_job.read();
        let Some(job) = job.as_ref().filter(|job| job.kind == "send") else {
            return false;
        };
        let mut queued = job.steers.lock();
        if queued.len() < expected.len() || queued[..expected.len()] != expected[..] {
            return false;
        }
        queued.drain(0..expected.len());
        true
    }

    pub fn finish_llm(&self, request_id: &str) {
        let job = {
            let mut slot = self.llm_job.write();
            if !slot
                .as_ref()
                .is_some_and(|job| job.request_id == request_id)
            {
                return;
            }
            slot.take()
        };
        if let Some(job) = job {
            keep_unapplied_send_steers(&self.db, &job);
        }
    }

    pub fn cancel_llm(&self) -> Option<LlmJob> {
        let job = self.llm_job.write().take()?;
        job.cancel.store(true, Ordering::SeqCst);
        keep_unapplied_send_steers(&self.db, &job);
        Some(job)
    }

    /// Stop a running 行動予定 and free the LLM lock so chat can send again.
    /// Returns the cancelled job's `request_id`, or `None` when no routine job is active.
    /// The stop mark is recorded before the cancel flag, so the worker cannot
    /// observe the cancel and miss the mark.
    pub fn cancel_routine_llm(&self) -> Option<String> {
        let job = {
            let mut slot = self.llm_job.write();
            let job = slot.as_ref()?;
            if job.kind != "routine" {
                return None;
            }
            slot.take()?
        };
        self.routines.mark_user_stopped(&job.request_id);
        job.cancel.store(true, Ordering::SeqCst);
        Some(job.request_id)
    }
}

/// An instruction accepted during this send must survive the job ending.
/// The row is the user's words, so a later resend still has them.
fn keep_unapplied_send_steers(db: &crate::db::Db, job: &LlmJob) {
    if job.kind != "send" {
        return;
    }
    let lines = {
        let mut queued = job.steers.lock();
        std::mem::take(&mut *queued)
    };
    if lines.is_empty() {
        return;
    }
    let text = lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let created_at = lines
        .last()
        .map(|line| line.created_at)
        .unwrap_or_else(|| chrono::Utc::now().timestamp());
    if let Ok(row) = db.insert_llm_message_full(
        &job.thread_id,
        "user",
        &text,
        "",
        "",
        "",
        "",
        crate::db::LLM_MESSAGE_UNAPPLIED,
    ) {
        let _ = db.set_llm_message_created_at(&row.id, created_at);
    }
}
