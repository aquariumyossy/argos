//! Tauri commands for chat unread badges.

use std::sync::Arc;

use tauri::{AppHandle, State};

use super::unread::ChatUnreadPayload;
use crate::state::AppState;

#[tauri::command]
pub fn chat_unread_snapshot(state: State<'_, Arc<AppState>>) -> Result<ChatUnreadPayload, String> {
    Ok(state.chat_unread.payload())
}

#[tauri::command]
pub fn chat_report_viewport(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    focused: bool,
    thread_id: Option<String>,
) -> Result<(), String> {
    if state.chat_unread.set_viewport(focused, thread_id) {
        super::unread::emit_chat_unread_changed(&app, state.inner());
    }
    Ok(())
}

#[tauri::command]
pub fn chat_clear_unread_thread(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    thread_id: String,
) -> Result<(), String> {
    super::unread::clear_thread_and_sync(&app, state.inner(), &thread_id);
    Ok(())
}