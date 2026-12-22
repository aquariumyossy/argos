//! Background LLM run for one 行動予定. Read / search / notes only.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::json;

use super::manage::schedule_from_row;
use super::pending::{display_result, should_mark_pending, QUIET_SENTINEL};
use super::safety::{routine_allows_tool, routine_blocked_tool_message};
use super::schedule::next_after_run;
use crate::db::{RoutineRow, RoutineRunRow};
use crate::llm::context::ChatTurn;
use crate::llm::tools::{self, NoteReadGrant};
use crate::state::AppState;

const ROUTINE_SYSTEM: &str = "\
あなたは Argos の行動予定を実行しています。利用者の指示に従い、索引・メール・ノートを調べて日本語で短くまとめてください。\
使える道具は検索、閲覧、法令、予定表、ノートの読み書きだけです。ファイルの削除、外部への送信、原本や出力ファイルの編集はしません。\
変化や該当が無いときは、最後の行に 【該当なし】 とだけ書いてください。該当があるときはその印を付けないでください。";

pub async fn run_routine(
    state: Arc<AppState>,
    routine_id: &str,
    trigger: &str,
) -> Result<RoutineRunRow, String> {
    let mut routine = state
        .db
        .get_routine(routine_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "行動予定が見つかりません。".to_string())?;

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

    let outcome = execute_prompt(state.clone(), &routine).await;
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

    let now = chrono::Local::now();
    routine.last_run_at = chrono::Utc::now().timestamp();
    if let Ok(schedule) = schedule_from_row(&routine) {
        match next_after_run(&schedule, now) {
            Some(next) => routine.next_run_at = next.timestamp(),
            None => {
                routine.enabled = false;
                routine.next_run_at = 0;
            }
        }
    }
    routine.updated_at = chrono::Utc::now().timestamp();
    let _ = state.db.update_routine(&routine);

    state
        .db
        .get_routine_run(&run_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "実行結果を保存できませんでした。".to_string())
}

async fn execute_prompt(state: Arc<AppState>, routine: &RoutineRow) -> Result<String, String> {
    let mut settings = state.settings.read().clone();
    let cancel = Arc::new(AtomicBool::new(false));
    crate::llm::endpoints::pin_settings_stopping(&mut settings, Some(cancel.as_ref())).await?;

    let thread = state
        .db
        .create_routine_thread(&format!("行動予定: {}", routine.name), &routine.path_prefix)
        .map_err(|e| e.to_string())?;
    let request_id = uuid::Uuid::new_v4().to_string();
    if !state.start_llm(
        request_id.clone(),
        thread.id.clone(),
        "routine",
        cancel.clone(),
    ) {
        return Err("生成中です。".into());
    }
    let _guard = BusyGuard {
        state: state.clone(),
        request_id: request_id.clone(),
    };

    let calendar = tools::calendar_data_ready(
        settings.calendar_enabled,
        &settings.calendar_last_sync_at,
    );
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
    let max_rounds = tools::max_tool_rounds(settings.llm_max_tool_rounds);
    let unlimited = max_rounds == 0;
    let mut rounds = 0usize;
    let mut read_grants: HashMap<String, NoteReadGrant> = HashMap::new();
    let runaway = crate::llm::runaway_chars_for(&settings.llm_base_url);

    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("中断しました。".into());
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

        if !unlimited && rounds >= max_rounds {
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
                let request_id = request_id.clone();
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
                &thread.id,
                "tool",
                &content,
                "",
                "",
                &call.id,
                &call.name,
                "",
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
