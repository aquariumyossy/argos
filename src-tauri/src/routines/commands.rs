//! Tauri commands for the 行動予定 window.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, State};

use super::badge::refresh_from_db;
use super::manage::{apply_routine_update, create_routine, parse_schedule_value};
use super::runtime::enqueue_now;
use crate::db::{RoutineRow, RoutineRunRow};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineInput {
    pub name: String,
    pub prompt: String,
    pub schedule: serde_json::Value,
    #[serde(default)]
    pub path_prefix: String,
    #[serde(default)]
    pub pending_mode: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[tauri::command]
pub fn show_routines_window(app: AppHandle) {
    crate::show_routines(&app);
}

#[tauri::command]
pub fn routine_list(state: State<'_, Arc<AppState>>) -> Result<Vec<RoutineRow>, String> {
    state.db.list_routines().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn routine_pending_count(state: State<'_, Arc<AppState>>) -> Result<u32, String> {
    state.db.pending_routine_count().map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutinePendingRun {
    pub id: String,
    pub routine_id: String,
    pub routine_name: String,
    pub started_at: i64,
    pub pending: bool,
}

#[tauri::command]
pub fn routine_pending_runs(state: State<'_, Arc<AppState>>) -> Result<Vec<RoutinePendingRun>, String> {
    let rows = state
        .db
        .list_routine_runs_joined()
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter(|row| row.run.pending)
        .map(|row| RoutinePendingRun {
            id: row.run.id,
            routine_id: row.run.routine_id,
            routine_name: row.routine_name,
            started_at: row.run.started_at,
            pending: row.run.pending,
        })
        .collect())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineFocus {
    pub routine_id: String,
    pub run_id: String,
}

static ROUTINE_FOCUS: Mutex<Option<RoutineFocus>> = Mutex::new(None);

#[tauri::command]
pub fn routine_request_focus(
    app: AppHandle,
    routine_id: String,
    run_id: String,
) -> Result<(), String> {
    let focus = RoutineFocus {
        routine_id,
        run_id,
    };
    if let Ok(mut slot) = ROUTINE_FOCUS.lock() {
        *slot = Some(focus.clone());
    }
    let _ = app.emit("routines-focus", focus);
    Ok(())
}

#[tauri::command]
pub fn routine_take_focus() -> Option<RoutineFocus> {
    ROUTINE_FOCUS.lock().ok().and_then(|mut slot| slot.take())
}

#[tauri::command]
pub fn routine_create(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    input: RoutineInput,
) -> Result<RoutineRow, String> {
    let schedule = parse_schedule_value(&normalize_schedule(input.schedule))?;
    let row = create_routine(
        &state.db,
        &input.name,
        &input.prompt,
        &schedule,
        &input.path_prefix,
        &input.pending_mode,
        input.enabled,
        "",
    )?;
    refresh_from_db(&app);
    Ok(row)
}

#[tauri::command]
pub fn routine_update(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
    input: RoutineInput,
) -> Result<RoutineRow, String> {
    let schedule = parse_schedule_value(&normalize_schedule(input.schedule))?;
    let row = apply_routine_update(
        &state.db,
        &id,
        Some(&input.name),
        Some(&input.prompt),
        Some(&schedule),
        Some(&input.path_prefix),
        Some(&input.pending_mode),
        Some(input.enabled),
    )?;
    refresh_from_db(&app);
    Ok(row)
}

#[tauri::command]
pub fn routine_set_enabled(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
    enabled: bool,
) -> Result<RoutineRow, String> {
    let row = apply_routine_update(&state.db, &id, None, None, None, None, None, Some(enabled))?;
    refresh_from_db(&app);
    Ok(row)
}

#[tauri::command]
pub fn routine_delete(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<bool, String> {
    state.routines.queue.lock().remove(&id);
    let deleted = state.db.delete_routine(&id).map_err(|e| e.to_string())?;
    refresh_from_db(&app);
    Ok(deleted)
}

#[tauri::command]
pub fn routine_run_now(app: AppHandle, id: String) -> Result<(), String> {
    enqueue_now(&app, &id)
}

#[tauri::command]
pub fn routine_running_id(state: State<'_, Arc<AppState>>) -> Option<String> {
    state.routines.running_id().or_else(|| {
        state
            .llm_job
            .read()
            .as_ref()
            .filter(|job| job.kind == "routine")
            .map(|job| job.thread_id.clone())
    })
}

#[tauri::command]
pub fn routine_running_progress(
    state: State<'_, Arc<AppState>>,
) -> Option<crate::routines::runtime::RoutineProgress> {
    state.routines.progress()
}

#[tauri::command]
pub fn routine_cancel_running(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<bool, String> {
    if state.cancel_routine_llm().is_none() {
        return Ok(false);
    }
    refresh_from_db(&app);
    let _ = tauri::Emitter::emit(&app, "routines-updated", ());
    Ok(true)
}

#[tauri::command]
pub fn routine_list_runs(
    state: State<'_, Arc<AppState>>,
    routine_id: String,
) -> Result<Vec<RoutineRunRow>, String> {
    state
        .db
        .list_routine_runs(&routine_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn routine_open_run(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<RoutineRunRow, String> {
    let row = state
        .db
        .mark_routine_run_read(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "実行結果が見つかりません。".to_string())?;
    refresh_from_db(&app);
    Ok(row)
}

fn normalize_schedule(value: serde_json::Value) -> serde_json::Value {
    if value.get("kind").is_some() {
        return value;
    }
    json!({ "kind": "daily", "time": "08:00" })
}
