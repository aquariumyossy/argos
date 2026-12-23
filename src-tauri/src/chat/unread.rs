//! In-memory unread chat threads and the nav / taskbar badge count.

use std::collections::HashSet;
use std::sync::Arc;

use parking_lot::RwLock;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::routines::badge;
use crate::state::AppState;

#[derive(Debug, Clone, Default)]
pub struct ChatViewport {
    pub focused: bool,
    pub thread_id: Option<String>,
}

#[derive(Default)]
struct ChatUnreadInner {
    threads: HashSet<String>,
    viewport: ChatViewport,
}

#[derive(Default)]
pub struct ChatUnread {
    inner: RwLock<ChatUnreadInner>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatUnreadPayload {
    pub count: u32,
    pub thread_ids: Vec<String>,
}

impl ChatUnread {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn count(&self) -> u32 {
        self.inner.read().threads.len() as u32
    }

    pub fn thread_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.inner.read().threads.iter().cloned().collect();
        ids.sort();
        ids
    }

    pub fn payload(&self) -> ChatUnreadPayload {
        ChatUnreadPayload {
            count: self.count(),
            thread_ids: self.thread_ids(),
        }
    }

    /// Updates viewport. When focused on a thread, clears that thread's unread atomically.
    /// Returns `true` when the unread set changed.
    pub fn set_viewport(&self, focused: bool, thread_id: Option<String>) -> bool {
        let mut inner = self.inner.write();
        inner.viewport.focused = focused;
        inner.viewport.thread_id = thread_id.filter(|id| !id.trim().is_empty());
        if !focused {
            return false;
        }
        let Some(id) = inner.viewport.thread_id.clone() else {
            return false;
        };
        inner.threads.remove(&id)
    }

    pub fn clear_thread(&self, thread_id: &str) -> bool {
        if thread_id.trim().is_empty() {
            return false;
        }
        self.inner.write().threads.remove(thread_id)
    }

    pub fn remove_thread(&self, thread_id: &str) -> bool {
        self.clear_thread(thread_id)
    }

    /// Mark unread after a finished assistant reply unless the user is actively viewing that thread.
    pub fn maybe_mark_after_assistant_reply(&self, thread_id: &str) -> bool {
        if thread_id.trim().is_empty() {
            return false;
        }
        let mut inner = self.inner.write();
        let view = &inner.viewport;
        if view.focused && view.thread_id.as_deref() == Some(thread_id) {
            return false;
        }
        inner.threads.insert(thread_id.to_string())
    }
}

pub fn taskbar_badge_total(state: &AppState) -> u32 {
    let routine = state.db.pending_routine_count().unwrap_or(0);
    routine.saturating_add(state.chat_unread.count())
}

pub fn emit_chat_unread_changed<R: tauri::Runtime>(app: &AppHandle<R>, state: &AppState) {
    let payload = state.chat_unread.payload();
    let _ = app.emit("chat-unread-changed", payload);
    badge::sync_taskbar_from_state(app, state);
}

pub fn mark_assistant_reply_finished<R: tauri::Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    thread_id: &str,
) {
    if state.chat_unread.maybe_mark_after_assistant_reply(thread_id) {
        emit_chat_unread_changed(app, state);
    }
}

pub fn clear_thread_and_sync<R: tauri::Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    thread_id: &str,
) {
    if state.chat_unread.clear_thread(thread_id) {
        emit_chat_unread_changed(app, state);
    }
}

pub fn remove_thread_and_sync<R: tauri::Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    thread_id: &str,
) {
    if state.chat_unread.remove_thread(thread_id) {
        emit_chat_unread_changed(app, state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::routines::pending::badge_label;

    fn temp_state() -> (std::path::PathBuf, AppState) {
        let dir = std::env::temp_dir().join(format!("argos-chat-unread-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("argos.db")).unwrap());
        let backend = Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open(&dir.join("index"))
                .unwrap()
                .backend,
        );
        let mail_backend = Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open_mail(&dir.join("index-mail"))
                .unwrap()
                .backend,
        );
        let indexer = Arc::new(crate::indexer::Indexer::new(db.clone(), backend.clone()));
        let mail = crate::mail::MailStaHandle::start(db.clone(), mail_backend.clone()).unwrap();
        let statute =
            Arc::new(crate::statute::StatuteService::open_offline(&dir).expect("statute"));
        let chatwork = crate::chatwork::ChatworkHandle::new(db.clone(), mail_backend.clone(), &dir);
        let state = AppState {
            db,
            settings: Arc::new(parking_lot::RwLock::new(crate::db::Settings::default())),
            data_dir: dir.clone(),
            backend,
            mail_backend,
            indexer,
            remote_server: crate::remote_server::RemoteServerHandle::new(),
            watcher: parking_lot::RwLock::new(None),
            user_dict: Arc::new(parking_lot::RwLock::new(
                crate::search::UserDictMatcher::from_words(std::iter::empty::<String>()),
            )),
            mail,
            chatwork,
            statute,
            calendar_sync: parking_lot::Mutex::new(()),
            llm_job: parking_lot::RwLock::new(None),
            preview_target: parking_lot::RwLock::new(None),
            routines: crate::routines::Runtime::new(),
            chat_unread: ChatUnread::new(),
        };
        (dir, state)
    }

    #[test]
    fn unread_threads_dedupe_per_thread() {
        let (dir, state) = temp_state();
        assert!(state
            .chat_unread
            .maybe_mark_after_assistant_reply("thread-a"));
        assert!(state.chat_unread.count() == 1);
        assert!(!state
            .chat_unread
            .maybe_mark_after_assistant_reply("thread-a"));
        assert_eq!(state.chat_unread.count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn active_viewport_skips_unread_mark() {
        let (dir, state) = temp_state();
        state.chat_unread.set_viewport(true, Some("thread-a".into()));
        assert!(!state
            .chat_unread
            .maybe_mark_after_assistant_reply("thread-a"));
        assert_eq!(state.chat_unread.count(), 0);
        state.chat_unread.set_viewport(true, Some("thread-b".into()));
        assert!(state
            .chat_unread
            .maybe_mark_after_assistant_reply("thread-a"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn focused_viewport_clears_already_unread_thread() {
        let unread = ChatUnread::new();
        assert!(unread.maybe_mark_after_assistant_reply("thread-a"));
        assert_eq!(unread.count(), 1);
        assert!(unread.set_viewport(true, Some("thread-a".into())));
        assert_eq!(unread.count(), 0);
        assert!(!unread.set_viewport(true, Some("thread-a".into())));
    }

    #[test]
    fn clear_and_delete_remove_threads() {
        let (dir, state) = temp_state();
        assert!(state
            .chat_unread
            .maybe_mark_after_assistant_reply("thread-a"));
        assert!(state.chat_unread.clear_thread("thread-a"));
        assert_eq!(state.chat_unread.count(), 0);
        assert!(state
            .chat_unread
            .maybe_mark_after_assistant_reply("thread-b"));
        assert!(state.chat_unread.remove_thread("thread-b"));
        assert_eq!(state.chat_unread.count(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn combined_taskbar_label_includes_chat_unread() {
        let (dir, state) = temp_state();
        assert!(state
            .chat_unread
            .maybe_mark_after_assistant_reply("thread-a"));
        assert_eq!(taskbar_badge_total(&state), 1);
        assert_eq!(badge_label(taskbar_badge_total(&state)), "1");
        assert!(state
            .chat_unread
            .maybe_mark_after_assistant_reply("thread-b"));
        assert_eq!(taskbar_badge_total(&state), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nine_plus_formatting_for_combined_count() {
        assert_eq!(badge_label(10), "9+");
        let total = 9u32.saturating_add(1);
        assert_eq!(badge_label(total), "9+");
    }
}