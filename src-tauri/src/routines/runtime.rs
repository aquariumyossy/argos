//! In-process queue and worker. The scheduler ticks while Argos is tray-resident.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use tauri::{AppHandle, Emitter, Manager};

use super::badge::refresh_from_db;
use super::queue::RoutineQueue;
use super::runner::run_routine;
use super::schedule::missed_run_fires_once;
use crate::state::AppState;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineProgress {
    pub routine_id: String,
    pub step: String,
}

pub struct Runtime {
    pub queue: Mutex<RoutineQueue>,
    triggers: Mutex<HashMap<String, String>>,
    worker_started: AtomicBool,
    stopped_request: Mutex<Option<String>>,
    progress: Mutex<Option<RoutineProgress>>,
}

impl Runtime {
    pub fn new() -> Self {
        Self {
            queue: Mutex::new(RoutineQueue::default()),
            triggers: Mutex::new(HashMap::new()),
            worker_started: AtomicBool::new(false),
            stopped_request: Mutex::new(None),
            progress: Mutex::new(None),
        }
    }

    pub fn set_progress(&self, routine_id: &str, step: &str) {
        *self.progress.lock() = Some(RoutineProgress {
            routine_id: routine_id.to_string(),
            step: step.to_string(),
        });
    }

    pub fn clear_progress(&self) {
        *self.progress.lock() = None;
    }

    pub fn progress(&self) -> Option<RoutineProgress> {
        self.progress.lock().clone()
    }

    pub fn mark_user_stopped(&self, request_id: &str) {
        *self.stopped_request.lock() = Some(request_id.to_string());
    }

    /// True only when this run is the one the user stopped.
    pub fn take_user_stopped(&self, request_id: &str) -> bool {
        let mut slot = self.stopped_request.lock();
        if slot.as_deref() == Some(request_id) {
            *slot = None;
            true
        } else {
            false
        }
    }

    pub fn running_id(&self) -> Option<String> {
        self.queue.lock().running_id().map(str::to_string)
    }

    pub fn enqueue(&self, id: &str) -> bool {
        self.enqueue_with(id, "schedule")
    }

    pub fn enqueue_with(&self, id: &str, trigger: &str) -> bool {
        let added = self.queue.lock().enqueue(id);
        if added {
            self.triggers
                .lock()
                .insert(id.to_string(), trigger.to_string());
        }
        added
    }

    fn take_trigger(&self, id: &str) -> String {
        self.triggers
            .lock()
            .remove(id)
            .unwrap_or_else(|| "schedule".into())
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

pub fn spawn_scheduler(app: AppHandle) {
    let state = app.state::<Arc<AppState>>();
    if state.routines.worker_started.swap(true, Ordering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        loop {
            tick(&app).await;
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}

async fn tick(app: &AppHandle) {
    enqueue_due(app);
    drain_one(app).await;
}

fn enqueue_due(app: &AppHandle) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    let now = chrono::Utc::now().timestamp();
    let due = state.db.due_routines(now).unwrap_or_default();
    let mut queue = state.routines.queue.lock();
    for routine in due {
        if missed_run_fires_once(routine.enabled, routine.next_run_at, now) {
            queue.enqueue(&routine.id);
        }
    }
}

async fn drain_one(app: &AppHandle) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    if state.is_llm_busy() {
        return;
    }
    let next = {
        let mut queue = state.routines.queue.lock();
        queue.start_next()
    };
    let Some(mut id) = next else {
        return;
    };
    let _ = app.emit("routines-updated", ());
    loop {
        let trigger = state.routines.take_trigger(&id);
        let state_arc = (*state).clone();
        let result = run_routine(Some(app), state_arc, &id, &trigger).await;
        {
            let mut queue = state.routines.queue.lock();
            queue.finish(&id);
        }
        let retry = result.as_ref().err().map(String::as_str);
        if retry == Some(crate::routines::runner::LLM_BUSY_ERROR)
            || retry == Some(crate::routines::runner::ROUTINE_CANCELLED)
        {
            state.routines.enqueue_with(&id, &trigger);
            break;
        }
        if retry == Some(crate::routines::runner::ROUTINE_USER_STOPPED) {
            refresh_from_db(app);
            let _ = app.emit("routines-updated", ());
        } else if let Err(err) = result {
            eprintln!("argos: routine {id} failed: {err}");
        }
        refresh_from_db(app);
        let _ = app.emit("routines-updated", ());
        if state.is_llm_busy() {
            break;
        }
        let following = {
            let mut queue = state.routines.queue.lock();
            queue.start_next()
        };
        match following {
            Some(next_id) => {
                id = next_id;
                refresh_from_db(app);
                let _ = app.emit("routines-updated", ());
            }
            None => break,
        }
    }
}

pub fn enqueue_now(app: &AppHandle, routine_id: &str) -> Result<(), String> {
    let state = app
        .try_state::<Arc<AppState>>()
        .ok_or_else(|| "アプリの準備ができていません。".to_string())?;
    if state
        .db
        .get_routine(routine_id)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Err("行動予定が見つかりません。".into());
    }
    state.routines.enqueue_with(routine_id, "manual");
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        drain_one(&app).await;
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::queue::RoutineQueue;
    use super::super::schedule::missed_run_fires_once;

    #[test]
    fn due_ids_enter_the_queue_once_even_after_a_long_sleep() {
        let mut queue = RoutineQueue::default();
        let stored_next = 100;
        let now = 10_000;
        if missed_run_fires_once(true, stored_next, now) {
            queue.enqueue("daily");
            queue.enqueue("daily");
        }
        assert_eq!(queue.queued_len(), 1);
        assert_eq!(queue.start_next().as_deref(), Some("daily"));
        assert!(queue.start_next().is_none());
    }
}
