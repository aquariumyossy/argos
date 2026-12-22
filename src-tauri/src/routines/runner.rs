//! Background LLM run for one 行動予定. Read / search / notes only.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::json;

use super::manage::schedule_from_row;
use super::pending::{display_result, should_mark_pending, QUIET_SENTINEL};
use super::safety::{routine_allows_tool, routine_blocked_tool_message};
use super::schedule::next_after_run;
use crate::db::{RoutineRow, RoutineRunRow, Settings};
use crate::llm::context::{
    context_budget, fit_followup_request, reply_headroom_tokens, tool_schema_tokens, turn_tokens,
    ChatTurn,
};
use crate::llm::tools::{self, NoteReadGrant};
use crate::state::AppState;

pub const LLM_BUSY_ERROR: &str = "生成中です。";
pub const ROUTINE_CANCELLED: &str = "cancelled";

const ROUTINE_SYSTEM: &str = "\
あなたは Argos の行動予定を実行しています。利用者の指示に従い、索引・メール・ノートを調べて日本語で短くまとめてください。\
使える道具は検索、閲覧、法令、予定表、ノートの読み書きだけです。ファイルの削除、外部への送信、原本や出力ファイルの編集はしません。\
変化や該当が無いときは、最後の行に 【該当なし】 とだけ書いてください。該当があるときはその印を付けないでください。";

pub async fn run_routine<R: tauri::Runtime>(
    app: Option<&tauri::AppHandle<R>>,
    state: Arc<AppState>,
    routine_id: &str,
    trigger: &str,
) -> Result<RoutineRunRow, String> {
    let routine = state
        .db
        .get_routine(routine_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "行動予定が見つかりません。".to_string())?;

    let request_id = uuid::Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    if !state.start_llm(
        request_id.clone(),
        routine.id.clone(),
        "routine",
        cancel.clone(),
    ) {
        return Err(LLM_BUSY_ERROR.into());
    }
    let _guard = BusyGuard {
        state: state.clone(),
        request_id: request_id.clone(),
    };

    let run_id = uuid::Uuid::new_v4().to_string();
    let started = chrono::Utc::now().timestamp();
    let run = RoutineRunRow {
        id: run_id.clone(),
        routine_id: routine.id.clone(),
        started_at: started,
        finished_at: 0,
        status: "running".into(),
        result: String::new(),
        error: String::new(),
        pending: false,
        read_at: 0,
        trigger: trigger.to_string(),
    };
    state
        .db
        .insert_routine_run(&run)
        .map_err(|e| e.to_string())?;

    let outcome = execute_prompt(app, state.clone(), &routine, cancel.clone(), &request_id).await;
    let cancelled = cancel.load(Ordering::SeqCst)
        || outcome
            .as_ref()
            .err()
            .is_some_and(|err| routine_run_was_cancelled(err));
    let (status, result, error, failed) = match outcome {
        Ok(text) => ("ok".to_string(), text, String::new(), false),
        Err(err) => ("error".to_string(), String::new(), err, true),
    };
    let pending = should_mark_pending(&routine.pending_mode, &result, failed);
    let stored_result = if failed {
        error.clone()
    } else {
        display_result(&result)
    };
    state
        .db
        .finish_routine_run(&run_id, &status, &stored_result, &error, pending)
        .map_err(|e| e.to_string())?;

    finish_routine_schedule_if_completed(&state.db, routine_id, cancelled)
        .map_err(|e| e.to_string())?;

    if cancelled {
        return Err(ROUTINE_CANCELLED.into());
    }

    state
        .db
        .get_routine_run(&run_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "実行結果を保存できませんでした。".to_string())
}

pub fn routine_run_was_cancelled(err: &str) -> bool {
    crate::llm::is_cancelled_error(err) || err.contains("中断")
}

/// A cancelled run leaves `next_run_at` and `enabled` as they were.
pub fn finish_routine_schedule_if_completed(
    db: &crate::db::Db,
    routine_id: &str,
    cancelled: bool,
) -> Result<(), rusqlite::Error> {
    if cancelled {
        return Ok(());
    }
    apply_finished_run_schedule(db, routine_id)
}

/// Re-read the routine after the run so edits and disable are kept.
pub fn apply_finished_run_schedule(
    db: &crate::db::Db,
    routine_id: &str,
) -> Result<(), rusqlite::Error> {
    let Some(mut fresh) = db.get_routine(routine_id)? else {
        return Ok(());
    };
    let now_utc = chrono::Utc::now().timestamp();
    fresh.last_run_at = now_utc;
    fresh.updated_at = now_utc;
    if fresh.enabled {
        if let Ok(schedule) = schedule_from_row(&fresh) {
            match next_after_run(&schedule, chrono::Local::now()) {
                Some(next) => fresh.next_run_at = next.timestamp(),
                None => {
                    fresh.enabled = false;
                    fresh.next_run_at = 0;
                }
            }
        }
    }
    db.update_routine(&fresh)?;
    Ok(())
}

/// Chat's unlimited setting is 0. A routine still stops at the default cap.
pub fn routine_round_cap(rounds: u32) -> usize {
    let cap = tools::max_tool_rounds(rounds);
    if cap == 0 {
        crate::db::DEFAULT_LLM_MAX_TOOL_ROUNDS as usize
    } else {
        cap
    }
}

pub fn routine_inject_budget(
    settings: &Settings,
    schema: &serde_json::Value,
    turns: &[ChatTurn],
) -> usize {
    let limit = crate::db::effective_context_tokens(settings) as usize;
    let schema_tokens = tool_schema_tokens(schema);
    let required: usize = turns.iter().map(turn_tokens).sum();
    match context_budget(
        limit,
        schema_tokens,
        required.min(limit.saturating_sub(schema_tokens)),
    ) {
        Some(split) => split.messages.saturating_add(split.tool_allowance).max(1),
        None => limit
            .saturating_sub(schema_tokens)
            .saturating_sub(reply_headroom_tokens(limit))
            .max(1),
    }
}

pub fn notify_routine_note_write<R: tauri::Runtime>(
    app: Option<&tauri::AppHandle<R>>,
    state: &AppState,
    thread_id: &str,
    wrote_note_id: Option<&str>,
) {
    let (Some(app), Some(note_id)) = (app, wrote_note_id) else {
        return;
    };
    crate::llm::commands::after_llm_note_write(app, state, thread_id, note_id);
}

async fn execute_prompt<R: tauri::Runtime>(
    app: Option<&tauri::AppHandle<R>>,
    state: Arc<AppState>,
    routine: &RoutineRow,
    cancel: Arc<AtomicBool>,
    request_id: &str,
) -> Result<String, String> {
    let mut settings = state.settings.read().clone();
    crate::llm::endpoints::pin_settings_stopping(&mut settings, Some(cancel.as_ref())).await?;

    let thread = state
        .db
        .create_routine_thread(&format!("行動予定: {}", routine.name), &routine.path_prefix)
        .map_err(|e| e.to_string())?;

    let calendar =
        tools::calendar_data_ready(settings.calendar_enabled, &settings.calendar_last_sync_at);
    let schema = tools::routine_tools_schema(calendar);
    let mut system = ROUTINE_SYSTEM.to_string();
    if let Some(line) = tools::format_thread_scope_system_line(&routine.path_prefix) {
        system.push_str(&line);
    }
    system.push_str(&format!(
        "\n確認待ちの扱い: {}。該当なしの印は {} です。",
        if routine.pending_mode == "on_findings" {
            "変化・該当があるときだけ確認待ち"
        } else {
            "毎回確認待ち"
        },
        QUIET_SENTINEL
    ));

    let user = format!(
        "行動予定『{}』を実行してください。\n\n{}",
        routine.name, routine.prompt
    );
    let _ = state
        .db
        .insert_llm_message(&thread.id, "user", &user)
        .map_err(|e| e.to_string())?;

    let mut turns = vec![
        ChatTurn::text("system", system),
        ChatTurn::text("user", user),
    ];
    let max_rounds = routine_round_cap(settings.llm_max_tool_rounds);
    let mut rounds = 0usize;
    let mut read_grants: HashMap<String, NoteReadGrant> = HashMap::new();
    let runaway = crate::llm::runaway_chars_for(&settings.llm_base_url);
    let inject_budget = routine_inject_budget(&settings, &schema, &turns);

    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("中断しました。".into());
        }
        if rounds > 0 {
            fit_followup_request(&mut turns, inject_budget);
        }
        let out = crate::llm::stream_chat(
            &settings,
            &turns,
            cancel.clone(),
            Some(&schema),
            runaway,
            None,
            None,
            |_kind, _delta| {},
        )
        .await?;

        if out.tool_calls.is_empty() {
            let text = out.content.trim().to_string();
            if text.is_empty() {
                return Err("回答が空でした。".into());
            }
            let _ = state.db.insert_llm_message_full(
                &thread.id,
                "assistant",
                &text,
                &out.reasoning,
                "",
                "",
                "",
                "",
            );
            return Ok(text);
        }

        if rounds >= max_rounds {
            let text = out.content.trim();
            if !text.is_empty() {
                return Ok(text.to_string());
            }
            return Err("ツール往復の上限に達しました。".into());
        }
        rounds += 1;

        let tool_calls_json = json!(out
            .tool_calls
            .iter()
            .enumerate()
            .map(|(i, c)| json!({
                "id": c.id,
                "type": "function",
                "index": i,
                "function": { "name": c.name, "arguments": c.arguments }
            }))
            .collect::<Vec<_>>());
        turns.push(ChatTurn {
            role: "assistant".into(),
            content: out.content.clone(),
            name: None,
            tool_call_id: None,
            tool_calls: Some(tool_calls_json.clone()),
            reasoning: if out.reasoning.trim().is_empty() {
                None
            } else {
                Some(out.reasoning.clone())
            },
            images: Vec::new(),
        });
        let _ = state.db.insert_llm_message_full(
            &thread.id,
            "assistant",
            &out.content,
            &out.reasoning,
            &tool_calls_json.to_string(),
            "",
            "",
            "",
        );

        for call in out.tool_calls {
            let content = if !routine_allows_tool(&call.name) {
                routine_blocked_tool_message(&call.name)
            } else {
                let state_for_tool = state.clone();
                let thread_id = thread.id.clone();
                let name = call.name.clone();
                let arguments = call.arguments.clone();
                let scope = routine.path_prefix.clone();
                let request_id = request_id.to_string();
                let stamps = read_grants.clone();
                let exec = tauri::async_runtime::spawn_blocking(move || {
                    tools::execute_tool(
                        &state_for_tool,
                        &thread_id,
                        &name,
                        &arguments,
                        Some(scope.as_str()).filter(|s| !s.is_empty()),
                        false,
                        &request_id,
                        &stamps,
                    )
                })
                .await
                .map_err(|e| e.to_string())?;
                if call.name == tools::TOOL_READ_NOTE {
                    if let Some(note_id) = tools::note_id_in_read_result(&exec.content) {
                        if let Ok(Some(note)) = state.db.get_note(&note_id) {
                            let badges = tools::ordered_note_badge_ids(&state, &note_id);
                            read_grants.insert(
                                note_id,
                                NoteReadGrant::from_note(&note.memo, &note.title, badges),
                            );
                        }
                    }
                }
                notify_routine_note_write(app, &state, &thread.id, exec.wrote_note_id.as_deref());
                exec.content
            };
            turns.push(ChatTurn {
                role: "tool".into(),
                content: content.clone(),
                name: Some(call.name.clone()),
                tool_call_id: Some(call.id.clone()),
                tool_calls: None,
                reasoning: None,
                images: Vec::new(),
            });
            let _ = state.db.insert_llm_message_full(
                &thread.id, "tool", &content, "", "", &call.id, &call.name, "",
            );
        }
    }
}

struct BusyGuard {
    state: Arc<AppState>,
    request_id: String,
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.state.finish_llm(&self.request_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routines::manage::create_routine;
    use crate::routines::schedule::Schedule;
    use chrono::Timelike;

    fn test_state() -> (std::path::PathBuf, Arc<AppState>) {
        let dir = std::env::temp_dir().join(format!("argos-routine-run-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(crate::db::Db::open(&dir.join("argos.db")).unwrap());
        let mut settings = crate::db::Settings::default();
        settings.search_mode = "local".into();
        settings.mail_enabled = false;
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
        let state = Arc::new(AppState {
            db,
            settings: Arc::new(parking_lot::RwLock::new(settings)),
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
            statute,
            calendar_sync: parking_lot::Mutex::new(()),
            llm_job: parking_lot::RwLock::new(None),
            preview_target: parking_lot::RwLock::new(None),
            routines: crate::routines::Runtime::new(),
        });
        (dir, state)
    }

    fn sample_routine(state: &AppState) -> crate::db::RoutineRow {
        create_routine(
            &state.db,
            "毎朝の確認",
            "新着をまとめて",
            &Schedule::Daily { hour: 8, minute: 0 },
            "",
            "always",
            true,
        )
        .unwrap()
    }

    #[test]
    fn finished_run_keeps_edits_and_does_not_reenable_a_disabled_routine() {
        let (dir, state) = test_state();
        let row = sample_routine(&state);
        let mut edited = state.db.get_routine(&row.id).unwrap().unwrap();
        edited.name = "昼の確認".into();
        edited.prompt = "予定を確認して".into();
        edited.enabled = false;
        edited.next_run_at = 0;
        state.db.update_routine(&edited).unwrap();

        apply_finished_run_schedule(&state.db, &row.id).unwrap();
        let fresh = state.db.get_routine(&row.id).unwrap().unwrap();
        assert_eq!(fresh.name, "昼の確認");
        assert_eq!(fresh.prompt, "予定を確認して");
        assert!(!fresh.enabled);
        assert_eq!(fresh.next_run_at, 0);
        assert!(fresh.last_run_at > 0);

        state.db.delete_routine(&row.id).unwrap();
        apply_finished_run_schedule(&state.db, &row.id).unwrap();
        assert!(state.db.get_routine(&row.id).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn busy_llm_does_not_insert_a_failed_run_or_advance_the_slot() {
        let (dir, state) = test_state();
        let row = sample_routine(&state);
        let before = state.db.get_routine(&row.id).unwrap().unwrap();
        assert!(state.start_llm(
            "chat-1".into(),
            "thread".into(),
            "send",
            Arc::new(AtomicBool::new(false)),
        ));
        let err = run_routine::<tauri::Wry>(None, state.clone(), &row.id, "schedule")
            .await
            .expect_err("busy");
        assert_eq!(err, LLM_BUSY_ERROR);
        assert!(state.db.list_routine_runs(&row.id).unwrap().is_empty());
        let after = state.db.get_routine(&row.id).unwrap().unwrap();
        assert_eq!(after.next_run_at, before.next_run_at);
        assert_eq!(after.last_run_at, before.last_run_at);
        assert!(after.enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_run_does_not_advance_or_disable_the_schedule() {
        let (dir, state) = test_state();
        let row = sample_routine(&state);
        let before = state.db.get_routine(&row.id).unwrap().unwrap();
        finish_routine_schedule_if_completed(&state.db, &row.id, true).unwrap();
        let after = state.db.get_routine(&row.id).unwrap().unwrap();
        assert_eq!(after.next_run_at, before.next_run_at);
        assert_eq!(after.last_run_at, before.last_run_at);
        assert!(after.enabled);
        assert!(routine_run_was_cancelled("cancelled"));
        assert!(routine_run_was_cancelled("中断しました。"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn early_run_keeps_a_future_once_routine_enabled() {
        let (dir, state) = test_state();
        let at = (chrono::Local::now() + chrono::Duration::days(2))
            .naive_local()
            .with_second(0)
            .and_then(|value| value.with_nanosecond(0))
            .expect("minute-aligned once time");
        let row = create_routine(
            &state.db,
            "来週の一度だけ",
            "予定を確認して",
            &Schedule::Once { at },
            "",
            "always",
            true,
        )
        .unwrap();
        let before = state.db.get_routine(&row.id).unwrap().unwrap();
        assert!(before.next_run_at > chrono::Utc::now().timestamp());

        apply_finished_run_schedule(&state.db, &row.id).unwrap();
        let after = state.db.get_routine(&row.id).unwrap().unwrap();
        assert!(after.enabled);
        assert_eq!(after.next_run_at, before.next_run_at);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn editing_a_running_routine_to_a_future_once_keeps_it_enabled() {
        let (dir, state) = test_state();
        let row = sample_routine(&state);
        let at = chrono::Local::now().naive_local() + chrono::Duration::days(3);
        crate::routines::manage::apply_routine_update(
            &state.db,
            &row.id,
            None,
            None,
            Some(&Schedule::Once { at }),
            None,
            None,
            None,
        )
        .unwrap();

        apply_finished_run_schedule(&state.db, &row.id).unwrap();
        let after = state.db.get_routine(&row.id).unwrap().unwrap();
        assert!(after.enabled);
        assert!(after.next_run_at > chrono::Utc::now().timestamp());
        assert_eq!(after.schedule_kind, "once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn routine_followup_stays_inside_the_context_budget_and_round_cap() {
        assert_eq!(routine_round_cap(0), 8);
        assert_eq!(routine_round_cap(16), 16);

        let mut settings = crate::db::Settings::default();
        settings.llm_max_context_tokens = 8_192;
        let schema = tools::routine_tools_schema(false);
        let mut turns = vec![
            ChatTurn::text("system", "行動予定"),
            ChatTurn::text("user", "調べて"),
            ChatTurn {
                role: "tool".into(),
                content: "あ".repeat(80_000),
                name: Some("search_index".into()),
                tool_call_id: Some("c1".into()),
                tool_calls: None,
                reasoning: None,
                images: Vec::new(),
            },
        ];
        let ceiling = routine_inject_budget(&settings, &schema, &turns[..2]);
        let before: usize = turns.iter().map(turn_tokens).sum();
        assert!(before > ceiling, "fixture must overflow the budget");
        fit_followup_request(&mut turns, ceiling);
        let after: usize = turns.iter().map(turn_tokens).sum();
        assert!(after <= ceiling, "after {after} ceiling {ceiling}");
    }

    #[test]
    fn routine_note_write_emits_note_updated() {
        let (dir, state) = test_state();
        let thread = state
            .db
            .create_routine_thread("行動予定: ノート", "")
            .unwrap();
        let exec = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_CREATE_NOTE,
            r#"{"title":"予定メモ","memo":"行動予定が書いた本文"}"#,
            None,
            false,
            "req-note",
            &HashMap::new(),
        );
        let note_id = exec
            .wrote_note_id
            .clone()
            .expect("create_note writes a note");

        let app = tauri::test::mock_app();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_for_listen = seen.clone();
        use tauri::Listener;
        let _id = app.listen("note-updated", move |event| {
            seen_for_listen
                .lock()
                .unwrap()
                .push(event.payload().to_string());
        });
        notify_routine_note_write(Some(app.handle()), &state, &thread.id, Some(&note_id));
        let payloads = seen.lock().unwrap().clone();
        assert!(
            payloads.iter().any(|payload| payload.contains(&note_id)),
            "{payloads:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
