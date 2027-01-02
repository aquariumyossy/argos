//! Background LLM run for one 行動予定. Read / search / notes only.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::json;

use super::deliver::{deliver_routine_result_to_chat, should_post_routine_result};
use super::manage::schedule_from_row;
use super::pending::{display_result, should_mark_pending, QUIET_SENTINEL};
use super::safety::{routine_allows_tool, routine_blocked_tool_message};
use super::schedule::next_after_run;
use crate::db::{RoutineRow, RoutineRunRow, Settings};
use crate::llm::calibration::Calibration;
use crate::llm::commands::{stamps_granted_for_write, ThisSendRead};
use crate::llm::context::{
    cap_chars, fit_followup_request, followup_ceiling, tool_schema_tokens, turn_tokens, ChatTurn,
    REASONING_CARRY_CAP, STOP_TOOLS_HINT,
};
use crate::llm::harness_metrics::{self, TurnMetrics};
use crate::llm::tools;
use crate::state::AppState;

pub const LLM_BUSY_ERROR: &str = "生成中です。";
pub const ROUTINE_CANCELLED: &str = "cancelled";
pub const ROUTINE_USER_STOPPED: &str = "stopped";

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

    report_progress(app, &state, routine_id, "準備しています");
    let metrics = TurnMetrics::new(harness_metrics::SOURCE_ROUTINE);
    let outcome = metrics
        .scope(async {
            harness_metrics::turn_started();
            execute_prompt(app, state.clone(), &routine, cancel.clone(), &request_id).await
        })
        .await;
    state.routines.clear_progress();
    let user_stopped = state.routines.take_user_stopped(&request_id);
    let cancelled = !user_stopped
        && (cancel.load(Ordering::SeqCst)
            || outcome
                .as_ref()
                .err()
                .is_some_and(|err| routine_run_was_cancelled(err)));
    let metrics_outcome = if user_stopped || cancelled {
        harness_metrics::Outcome::Stopped
    } else if outcome.is_err() {
        harness_metrics::Outcome::Error
    } else {
        harness_metrics::Outcome::Ok
    };
    metrics.write(&state.data_dir, metrics_outcome);
    let (status, result, error, failed) = if user_stopped {
        (
            "error".to_string(),
            String::new(),
            "停止しました。".to_string(),
            true,
        )
    } else {
        match outcome {
            Ok(text) => ("ok".to_string(), text, String::new(), false),
            Err(err) => ("error".to_string(), String::new(), err, true),
        }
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

    if user_stopped {
        return Err(ROUTINE_USER_STOPPED.into());
    }
    if cancelled {
        return Err(ROUTINE_CANCELLED.into());
    }

    if should_post_routine_result(&routine.pending_mode, &result, failed) {
        if let Ok(Some(latest)) = state.db.get_routine(routine_id) {
            match deliver_routine_result_to_chat(&state.db, &latest, &stored_result) {
                Ok(thread_id) => {
                    if let Some(app) = app {
                        let _ = tauri::Emitter::emit(
                            app,
                            "llm-chat-thread-updated",
                            json!({ "threadId": thread_id }),
                        );
                    }
                }
                Err(err) => eprintln!("argos: routine chat delivery failed: {err}"),
            }
        }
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

/// An unexpected cancel leaves `next_run_at` and `enabled` as they were.
/// A user stop advances the schedule the same way a finished run does.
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

pub fn should_requeue_routine(err: &str) -> bool {
    err == LLM_BUSY_ERROR || err == ROUTINE_CANCELLED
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
    calibration: Calibration,
) -> usize {
    let limit = crate::db::effective_context_tokens(settings) as usize;
    followup_ceiling(
        calibration.window(limit),
        tool_schema_tokens(schema),
        turns.iter().map(turn_tokens).sum(),
    )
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

fn report_progress<R: tauri::Runtime>(
    app: Option<&tauri::AppHandle<R>>,
    state: &AppState,
    routine_id: &str,
    step: &str,
) {
    state.routines.set_progress(routine_id, step);
    if let Some(app) = app {
        let _ = tauri::Emitter::emit(
            app,
            "routine-progress",
            serde_json::json!({ "routineId": routine_id, "step": step }),
        );
    }
}

/// The time window of this run, so the model does not have to search for it.
fn routine_time_context(today: &str, last_run_at: Option<i64>) -> String {
    let previous = match last_run_at.and_then(tools::local_send_stamp) {
        Some(stamp) => format!("{stamp}（ローカル時刻）"),
        None => "なし（今回が初回）".to_string(),
    };
    format!("\n本日は {today}（ローカル日付）です。この行動予定の前回の実行: {previous}。")
}

pub fn routine_tool_step(name: &str) -> &'static str {
    match name {
        tools::TOOL_SEARCH => "索引を検索しています",
        crate::llm::folder_list::TOOL_LIST_FOLDERS => "フォルダ一覧を確認しています",
        tools::TOOL_LAW => "法令を確認しています",
        tools::TOOL_LIST_CALENDAR => "予定を確認しています",
        tools::TOOL_READ => "ファイルを読んでいます",
        tools::TOOL_LIST_NOTES | tools::TOOL_READ_NOTE => "ノートを読んでいます",
        tools::TOOL_CREATE_NOTE | tools::TOOL_WRITE_NOTE => "ノートに書いています",
        tools::TOOL_READ_USAGE => "使い方を確認しています",
        _ => "処理しています",
    }
}

async fn execute_prompt<R: tauri::Runtime>(
    app: Option<&tauri::AppHandle<R>>,
    state: Arc<AppState>,
    routine: &RoutineRow,
    cancel: Arc<AtomicBool>,
    request_id: &str,
) -> Result<String, String> {
    let mut settings = state.settings.read().clone();
    harness_metrics::set_model(&settings.llm_model);
    report_progress(app, &state, &routine.id, "接続先を確認しています");
    crate::llm::endpoints::pin_settings_stopping(&mut settings, Some(cancel.as_ref())).await?;
    harness_metrics::set_model(&settings.llm_model);

    let thread = state
        .db
        .create_routine_thread(&format!("行動予定: {}", routine.name), &routine.path_prefix)
        .map_err(|e| e.to_string())?;

    let calendar =
        tools::calendar_data_ready(settings.calendar_enabled, &settings.calendar_last_sync_at);
    let mut schema = tools::routine_tools_schema(calendar);
    tools::apply_list_notes_availability(&mut schema, tools::library_has_notes(&state));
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
    system.push_str(&routine_time_context(
        &crate::search::today_ymd(),
        (routine.last_run_at > 0).then_some(routine.last_run_at),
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
    let mut use_tools = true;
    let mut stop_hint_sent = false;
    let mut unclosed_call_retried = false;
    let mut this_send_reads: Vec<ThisSendRead> = Vec::new();
    let hit_memory = Arc::new(parking_lot::Mutex::new(tools::SendHitMemory::default()));
    let runaway = crate::llm::runaway_chars_for(&settings.llm_base_url);
    let mut calibration = Calibration::default();
    let mut tool_used = 0usize;
    let mut stop_reason = "normal";

    loop {
        if cancel.load(Ordering::SeqCst) {
            harness_metrics::set_tool_used(tool_used);
            harness_metrics::set_post_budget_rounds(0);
            harness_metrics::set_stop_reason("cancelled");
            return Err("中断しました。".into());
        }
        if use_tools && rounds >= max_rounds {
            use_tools = false;
            stop_reason = "round_limit";
            if !stop_hint_sent {
                turns.push(ChatTurn::text("user", STOP_TOOLS_HINT));
                stop_hint_sent = true;
            }
        }
        if rounds > 0 {
            let inject_budget =
                routine_inject_budget(&settings, &schema, &turns[..2], calibration);
            fit_followup_request(&mut turns, inject_budget);
            tools::sync_hit_memory_with_turns(&hit_memory, &turns);
        }
        report_progress(
            app,
            &state,
            &routine.id,
            if rounds == 0 {
                "回答を作成しています"
            } else {
                "結果をまとめています"
            },
        );
        let turns_sent = turns.clone();
        let out = match crate::llm::stream_chat(
            &settings,
            &turns_sent,
            cancel.clone(),
            if use_tools { Some(&schema) } else { None },
            runaway,
            None,
            None,
            |_kind, _delta| {},
        )
        .await
        {
            Ok(out) => out,
            Err(err) => {
                harness_metrics::set_tool_used(tool_used);
                harness_metrics::set_post_budget_rounds(0);
                harness_metrics::set_stop_reason(if crate::llm::is_cancelled_error(&err) {
                    "cancelled"
                } else {
                    "error"
                });
                return Err(err);
            }
        };

        calibration.observe(
            out.prompt_tokens,
            &turns_sent,
            if use_tools {
                tool_schema_tokens(&schema)
            } else {
                0
            },
        );

        if out.unclosed_tool_call
            && use_tools
            && out.tool_calls.is_empty()
            && !unclosed_call_retried
        {
            unclosed_call_retried = true;
            turns.extend(crate::llm::unclosed_tool_call_retry_turns(&out.content));
            continue;
        }

        if out.tool_calls.is_empty() || !use_tools {
            let mut text = out.content.trim().to_string();
            if out.unclosed_tool_call && use_tools {
                if text.is_empty() {
                    harness_metrics::set_tool_used(tool_used);
                    harness_metrics::set_post_budget_rounds(0);
                    harness_metrics::set_stop_reason("error");
                    return Err(crate::llm::UNCLOSED_TOOL_CALL_NOTICE.into());
                }
                text = format!("{text}\n\n{}", crate::llm::UNCLOSED_TOOL_CALL_NOTICE);
            }
            if text.is_empty() {
                harness_metrics::set_tool_used(tool_used);
                harness_metrics::set_post_budget_rounds(0);
                harness_metrics::set_stop_reason("error");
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
            harness_metrics::set_tool_used(tool_used);
            harness_metrics::set_post_budget_rounds(0);
            harness_metrics::set_stop_reason(stop_reason);
            return Ok(text);
        }
        rounds += 1;
        harness_metrics::tool_round();

        let tool_calls_json = json!(out
            .tool_calls
            .iter()
            .enumerate()
            .map(|(i, c)| json!({
                "id": c.id,
                "type": "function",
                "index": i,
                "function": {
                    "name": c.name,
                    "arguments": crate::llm::tool_args::history_arguments(&c.arguments)
                }
            }))
            .collect::<Vec<_>>());
        turns.push(ChatTurn {
            role: "assistant".into(),
            content: out.content.clone(),
            name: None,
            tool_call_id: None,
            tool_calls: Some(tool_calls_json.clone()),
            reasoning: Some(cap_chars(out.reasoning.trim(), REASONING_CARRY_CAP))
                .filter(|text| !text.is_empty()),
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

        let tool_timer = harness_metrics::ToolTimer::start();
        let tool_started = std::time::Instant::now();
        let mut round_tools = Vec::new();
        let mut round_query_counts = Vec::new();
        let mut round_result_codes = Vec::new();
        let mut round_hits_new = 0u32;
        let mut round_hits_seen = 0u32;
        let mut round_tokens = 0u64;
        for call in out.tool_calls {
            report_progress(app, &state, &routine.id, routine_tool_step(&call.name));
            let (content, result_code, hits_new, hits_seen) = if !routine_allows_tool(&call.name) {
                (
                    routine_blocked_tool_message(&call.name),
                    "err_runtime",
                    0,
                    0,
                )
            } else {
                let state_for_tool = state.clone();
                let thread_id = thread.id.clone();
                let name = call.name.clone();
                let arguments = call.arguments.clone();
                let scope = routine.path_prefix.clone();
                let request_id = request_id.to_string();
                let stamps = stamps_granted_for_write(&turns_sent, &this_send_reads);
                let hits = Arc::clone(&hit_memory);
                let exec = tauri::async_runtime::spawn_blocking(move || {
                    tools::execute_tool_in_send(
                        &state_for_tool,
                        &thread_id,
                        &name,
                        &arguments,
                        Some(scope.as_str()).filter(|s| !s.is_empty()),
                        false,
                        &request_id,
                        &stamps,
                        Some(hits),
                        None,
                    )
                })
                .await
                .map_err(|e| {
                    harness_metrics::set_tool_used(tool_used);
                    harness_metrics::set_post_budget_rounds(0);
                    harness_metrics::set_stop_reason("error");
                    e.to_string()
                })?;
                tools::record_tool_search_totals(&exec);
                if call.name == tools::TOOL_READ_NOTE {
                    if let Some(note_id) = tools::note_id_in_read_result(&exec.content) {
                        if let Ok(Some(note)) = state.db.get_note(&note_id) {
                            let badges = tools::ordered_note_badge_ids(&state, &note_id);
                            this_send_reads.push(ThisSendRead {
                                tool_call_id: call.id.clone(),
                                note_id,
                                stamp: tools::note_content_stamp(&note.memo, &note.title),
                                badge_ids: badges.clone(),
                                badge_now: badges,
                                content_chars: exec.content.chars().count(),
                            });
                        }
                    }
                }
                if let Some(nid) = exec.wrote_note_id.clone() {
                    if let Ok(Some(note)) = state.db.get_note(&nid) {
                        let stamp = tools::note_content_stamp(&note.memo, &note.title);
                        let badges = tools::ordered_note_badge_ids(&state, &nid);
                        for read in &mut this_send_reads {
                            if read.note_id == nid {
                                read.stamp = stamp;
                                read.badge_now = badges.clone();
                            }
                        }
                    }
                }
                notify_routine_note_write(app, &state, &thread.id, exec.wrote_note_id.as_deref());
                tools::remember_delivered_hits(
                    &state,
                    &thread.id,
                    &exec.consumed,
                    &exec.content,
                    &hit_memory,
                );
                (
                    exec.content,
                    exec.result_code,
                    exec.hits_new,
                    exec.hits_seen,
                )
            };
            let added = crate::llm::context::estimate_tokens(&content) as u64;
            tool_used = tool_used.saturating_add(added as usize);
            round_tokens = round_tokens.saturating_add(added);
            tools::note_round_call(
                &mut round_tools,
                &mut round_query_counts,
                &mut round_result_codes,
                &mut round_hits_new,
                &mut round_hits_seen,
                &call.name,
                &call.arguments,
                result_code,
                hits_new,
                hits_seen,
            );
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
        let _ = &tool_timer;
        harness_metrics::note_round(harness_metrics::RoundRecord {
            tools: round_tools,
            query_counts: round_query_counts,
            result_codes: round_result_codes,
            hits_new: round_hits_new,
            hits_seen: round_hits_seen,
            result_tokens: round_tokens,
            tool_ms: u64::try_from(tool_started.elapsed().as_millis()).unwrap_or(u64::MAX),
        });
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
        let chatwork = crate::chatwork::ChatworkHandle::new(db.clone(), mail_backend.clone(), &dir);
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
            chatwork,
            statute,
            calendar_sync: parking_lot::Mutex::new(()),
            llm_job: parking_lot::RwLock::new(None),
            preview_target: parking_lot::RwLock::new(None),
            routines: crate::routines::Runtime::new(),
            chat_unread: crate::chat::ChatUnread::new(),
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
            "",
        )
        .unwrap()
    }

    #[test]
    fn time_context_says_today_and_that_there_is_no_previous_run() {
        let text = routine_time_context("2026-03-06", None);
        assert!(text.contains("本日は 2026-03-06（ローカル日付）"), "{text}");
        assert!(text.contains("前回の実行: なし（今回が初回）"), "{text}");
    }

    #[test]
    fn time_context_says_the_previous_run_in_local_time() {
        use chrono::TimeZone;
        let last = chrono::Local
            .with_ymd_and_hms(2026, 3, 5, 9, 7, 0)
            .single()
            .unwrap()
            .timestamp();
        let text = routine_time_context("2026-03-06", Some(last));
        assert!(text.contains("本日は 2026-03-06（ローカル日付）"), "{text}");
        assert!(
            text.contains("前回の実行: 2026-03-05 09:07（ローカル時刻）"),
            "{text}"
        );
        assert!(!text.contains("今回が初回"), "{text}");
    }

    #[tokio::test]
    async fn each_run_sends_today_and_the_previous_run_to_the_model() {
        let (dir, state) = test_state();
        let row = sample_routine(&state);
        let (port, seen) = serve_script(vec![
            content_stop("該当はありません。"),
            content_stop("該当はありません。"),
        ]);
        point_at(&state, port);
        let today = crate::search::today_ymd();

        run_routine::<tauri::Wry>(None, state.clone(), &row.id, "manual")
            .await
            .expect("first run");
        let first_finished = state.db.get_routine(&row.id).unwrap().unwrap().last_run_at;
        assert!(first_finished > 0);
        run_routine::<tauri::Wry>(None, state.clone(), &row.id, "manual")
            .await
            .expect("second run");

        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(requests[0].contains(&today), "{}", requests[0]);
        assert!(
            requests[0].contains("前回の実行: なし（今回が初回）"),
            "{}",
            requests[0]
        );
        let stamp = tools::local_send_stamp(first_finished).unwrap();
        assert!(
            requests[1].contains(&format!("前回の実行: {stamp}（ローカル時刻）")),
            "{}",
            requests[1]
        );
        let lines = crate::llm::harness_metrics::read_log(&dir);
        assert_eq!(lines.len(), 2, "{lines:?}");
        for line in &lines {
            assert_eq!(line["source"], "routine", "{line}");
            assert_eq!(line["outcome"], "ok", "{line}");
            assert_eq!(line["llm_calls"], 1, "{line}");
            assert_eq!(line["zero_tool_turn"], true, "{line}");
            assert_eq!(line["tool_call_counts"], serde_json::json!({}), "{line}");
            assert_eq!(
                line["search_index_query_counts"],
                serde_json::json!([]),
                "{line}"
            );
            assert_eq!(
                line["read_unit_unit_counts"],
                serde_json::json!([]),
                "{line}"
            );
            assert_eq!(line["stop_reason"], "normal", "{line}");
            assert!(line.get("tool_budget_tokens").is_none(), "{line}");
            assert_eq!(line["tool_used_tokens"], 0, "{line}");
            assert_eq!(line["post_budget_rounds"], 0, "{line}");
        }
        let _ = std::fs::remove_dir_all(&dir);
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
            "",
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
        let ceiling =
            routine_inject_budget(&settings, &schema, &turns[..2], Calibration::default());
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

    #[test]
    fn omitted_read_note_body_denies_a_later_write() {
        let (dir, state) = test_state();
        let thread = state
            .db
            .create_routine_thread("行動予定: ノート", "")
            .unwrap();
        let original = "あ".repeat(2_000);
        let note = state.db.create_note("長いメモ").unwrap();
        state.db.update_note_memo(&note.id, &original).unwrap();
        let read = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_READ_NOTE,
            &format!(r#"{{"note_id":"{}"}}"#, note.id),
            None,
            false,
            "req-read",
            &HashMap::new(),
        );
        assert!(read.content.contains(&note.id), "{}", read.content);
        let recorded = ThisSendRead {
            tool_call_id: "call-read".into(),
            note_id: note.id.clone(),
            stamp: tools::note_content_stamp(&original, &note.title),
            badge_ids: Vec::new(),
            badge_now: Vec::new(),
            content_chars: read.content.chars().count(),
        };
        let mut turns = vec![
            ChatTurn::text("system", "行動予定"),
            ChatTurn::text("user", "ノートを直して"),
            ChatTurn {
                role: "tool".into(),
                content: read.content.clone(),
                name: Some(tools::TOOL_READ_NOTE.into()),
                tool_call_id: Some("call-read".into()),
                tool_calls: None,
                reasoning: None,
                images: Vec::new(),
            },
        ];
        let before = stamps_granted_for_write(&turns, std::slice::from_ref(&recorded));
        assert!(before.contains_key(&note.id));

        fit_followup_request(&mut turns, 80);
        assert_ne!(
            turns[2].content, read.content,
            "fit must omit the note body"
        );
        let stamps = stamps_granted_for_write(&turns, std::slice::from_ref(&recorded));
        assert!(stamps.is_empty(), "omitted body must not grant a write");

        let write = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &format!(
                r#"{{"note_id":"{}","memo":"上書きしてはいけない"}}"#,
                note.id
            ),
            None,
            false,
            "req-write",
            &stamps,
        );
        assert!(write.wrote_note_id.is_none(), "{}", write.content);
        assert!(
            write.content.contains("省略された本文では書けません"),
            "{}",
            write.content
        );
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sse_message(payload: serde_json::Value) -> Vec<u8> {
        let data = format!("data: {payload}\n\ndata: [DONE]\n\n");
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{data}"
        )
        .into_bytes()
    }

    fn tool_list_notes_call() -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{
                "delta": {
                    "content": "",
                    "tool_calls": [{
                        "index": 0,
                        "id": "c1",
                        "function": { "name": "list_notes", "arguments": "{}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }))
    }

    fn content_stop(text: &str) -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }]
        }))
    }

    fn read_http_request(sock: &mut std::net::TcpStream) -> Vec<u8> {
        let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            match std::io::Read::read(sock, &mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(header_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&buf[..header_end]);
                        let len = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                if name.eq_ignore_ascii_case("content-length") {
                                    value.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        if buf.len() >= header_end + 4 + len {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        buf
    }

    fn serve_script(script: Vec<Vec<u8>>) -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        std::thread::spawn(move || {
            for response in script {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                let buf = read_http_request(&mut sock);
                let body = String::from_utf8_lossy(&buf);
                let body = body.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                record.lock().unwrap().push(body);
                let _ = std::io::Write::write_all(&mut sock, &response);
                let _ = std::io::Write::flush(&mut sock);
            }
        });
        (port, seen)
    }

    fn point_at(state: &AppState, port: u16) {
        let mut settings = state.settings.write();
        settings.llm_base_url = format!("http://127.0.0.1:{port}/v1");
        settings.llm_model = "test-model".into();
        settings.llm_thinking = "off".into();
        settings.llm_timeout_ms = 20_000;
        settings.llm_max_tool_rounds = 8;
        settings.llm_auto_switch = false;
    }

    #[tokio::test]
    async fn max_tool_rounds_ends_with_a_no_tools_summary() {
        let (dir, state) = test_state();
        let mut script = vec![tool_list_notes_call(); 8];
        script.push(content_stop("確認した結果です。"));
        let (port, seen) = serve_script(script);
        point_at(&state, port);
        let row = sample_routine(&state);
        let run = run_routine::<tauri::Wry>(None, state.clone(), &row.id, "schedule")
            .await
            .expect("final summary");
        assert_eq!(run.status, "ok");
        assert!(run.result.contains("確認した結果です。"), "{}", run.result);
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 9, "{requests:?}");
        let last = requests.last().unwrap();
        assert!(last.contains(STOP_TOOLS_HINT), "{last}");
        assert!(
            !last.contains("\"tools\""),
            "final synthesis must not offer tools: {last}"
        );
        let after = state.db.get_routine(&row.id).unwrap().unwrap();
        assert!(after.enabled);
        assert!(after.next_run_at > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_stop_is_not_requeued_and_advances_the_schedule() {
        assert!(!should_requeue_routine(ROUTINE_USER_STOPPED));
        assert!(should_requeue_routine(ROUTINE_CANCELLED));
        let (dir, state) = test_state();
        let row = sample_routine(&state);
        let mut due = state.db.get_routine(&row.id).unwrap().unwrap();
        due.next_run_at = chrono::Utc::now().timestamp() - 60;
        state.db.update_routine(&due).unwrap();
        finish_routine_schedule_if_completed(&state.db, &row.id, false).unwrap();
        let after = state.db.get_routine(&row.id).unwrap().unwrap();
        assert!(after.enabled);
        assert!(after.next_run_at > chrono::Utc::now().timestamp());
        assert!(after.last_run_at > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn user_stop_aborts_a_hung_routine_and_unblocks_chat() {
        let (dir, state) = test_state();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = Arc::new(AtomicBool::new(false));
        let held_flag = held.clone();
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let _ = read_http_request(&mut sock);
            held_flag.store(true, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_secs(8));
        });
        point_at(&state, port);
        let row = sample_routine(&state);
        let mut due = state.db.get_routine(&row.id).unwrap().unwrap();
        due.next_run_at = chrono::Utc::now().timestamp() - 60;
        state.db.update_routine(&due).unwrap();
        let state_run = state.clone();
        let id = row.id.clone();
        let task =
            tokio::spawn(
                async move { run_routine::<tauri::Wry>(None, state_run, &id, "manual").await },
            );
        let started = std::time::Instant::now();
        while !held.load(Ordering::SeqCst) {
            if started.elapsed() > std::time::Duration::from_secs(5) {
                panic!("routine did not reach the hung model");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(state.is_llm_busy());
        assert!(state.cancel_routine_llm().is_some());
        assert!(!state.is_llm_busy());
        let err = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("stop returns")
            .unwrap()
            .expect_err("stopped");
        assert_eq!(err, ROUTINE_USER_STOPPED);
        assert!(!should_requeue_routine(&err));
        let runs = state.db.list_routine_runs(&row.id).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "error");
        assert_eq!(runs[0].error, "停止しました。");
        let after = state.db.get_routine(&row.id).unwrap().unwrap();
        assert!(after.enabled);
        assert!(after.next_run_at > chrono::Utc::now().timestamp());
        assert!(after.last_run_at > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stale_stop_of_routine_a_does_not_discard_routine_b() {
        let (dir, state) = test_state();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = Arc::new(AtomicBool::new(false));
        let held_flag = held.clone();
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let _ = read_http_request(&mut sock);
            held_flag.store(true, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_secs(8));
        });
        point_at(&state, port);
        let routine_a = sample_routine(&state);
        let state_run = state.clone();
        let id_a = routine_a.id.clone();
        let task = tokio::spawn(async move {
            run_routine::<tauri::Wry>(None, state_run, &id_a, "manual").await
        });
        let started = std::time::Instant::now();
        while !held.load(Ordering::SeqCst) {
            if started.elapsed() > std::time::Duration::from_secs(5) {
                panic!("routine A did not reach the hung model");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let request_a = state.cancel_routine_llm().expect("A is running");
        let err = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("A stops")
            .unwrap()
            .expect_err("stopped");
        assert_eq!(err, ROUTINE_USER_STOPPED);

        // A late stop after A finished must not mark a request for the next run.
        assert!(state.cancel_routine_llm().is_none());
        // Even a leftover mark for A's request cannot match B's request id.
        state.routines.mark_user_stopped(&request_a);

        let (port_b, _) = serve_script(vec![content_stop("Bの結果です。")]);
        point_at(&state, port_b);
        let routine_b = create_routine(
            &state.db,
            "次の確認",
            "結果を書いて",
            &Schedule::Daily { hour: 9, minute: 0 },
            "",
            "always",
            true,
            "",
        )
        .unwrap();
        let run_b = run_routine::<tauri::Wry>(None, state.clone(), &routine_b.id, "manual")
            .await
            .expect("B finishes");
        assert_eq!(run_b.status, "ok");
        assert!(run_b.result.contains("Bの結果です。"), "{}", run_b.result);
        assert_ne!(run_b.error, "停止しました。");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn finished_run_posts_to_the_originating_chat_thread() {
        let (dir, state) = test_state();
        let chat = state.db.create_llm_thread("相談", true).unwrap();
        state
            .db
            .insert_llm_message(&chat.id, "user", "あとで知らせて")
            .unwrap();
        state
            .db
            .insert_llm_message(&chat.id, "assistant", "予定を作りました。")
            .unwrap();
        let (port, _) = serve_script(vec![content_stop("新着が1件あります。")]);
        point_at(&state, port);
        let row = create_routine(
            &state.db,
            "メール確認",
            "新着をまとめて",
            &Schedule::Daily { hour: 8, minute: 0 },
            "",
            "always",
            true,
            &chat.id,
        )
        .unwrap();
        let run = run_routine::<tauri::Wry>(None, state.clone(), &row.id, "manual")
            .await
            .expect("run");
        assert_eq!(run.status, "ok");
        let messages = state.db.list_llm_messages(&chat.id).unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].content, "あとで知らせて");
        assert_eq!(messages[1].content, "予定を作りました。");
        assert_eq!(messages[2].role, "assistant");
        assert!(
            messages[2]
                .content
                .starts_with("【行動予定: メール確認】（"),
            "{}",
            messages[2].content
        );
        assert!(
            messages[2].content.contains("新着が1件あります。"),
            "{}",
            messages[2].content
        );
        assert_eq!(state.db.list_llm_threads().unwrap()[0].id, chat.id);
        assert_eq!(state.db.list_llm_threads().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn quiet_findings_run_does_not_post_to_chat() {
        let (dir, state) = test_state();
        let chat = state.db.create_llm_thread("相談", true).unwrap();
        state
            .db
            .insert_llm_message(&chat.id, "user", "変化だけ教えて")
            .unwrap();
        let (port, _) = serve_script(vec![content_stop("変化はありません。\n【該当なし】")]);
        point_at(&state, port);
        let row = create_routine(
            &state.db,
            "静かな確認",
            "変化を見て",
            &Schedule::Daily { hour: 8, minute: 0 },
            "",
            "on_findings",
            true,
            &chat.id,
        )
        .unwrap();
        let run = run_routine::<tauri::Wry>(None, state.clone(), &row.id, "schedule")
            .await
            .expect("quiet run");
        assert_eq!(run.status, "ok");
        assert!(!run.pending);
        let messages = state.db.list_llm_messages(&chat.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "変化だけ教えて");
        let runs = state.db.list_routine_runs(&row.id).unwrap();
        assert_eq!(runs.len(), 1);
        assert!(!runs[0].pending);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn window_created_routine_opens_a_visible_chat_thread() {
        let (dir, state) = test_state();
        let (port, _) = serve_script(vec![content_stop("確認しました。")]);
        point_at(&state, port);
        let row = sample_routine(&state);
        assert!(row.chat_thread_id.is_empty());
        run_routine::<tauri::Wry>(None, state.clone(), &row.id, "manual")
            .await
            .expect("run");
        let saved = state.db.get_routine(&row.id).unwrap().unwrap();
        assert!(!saved.chat_thread_id.is_empty());
        let listed = state.db.list_llm_threads().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, saved.chat_thread_id);
        assert_eq!(listed[0].title, "行動予定: 毎朝の確認");
        let messages = state.db.list_llm_messages(&saved.chat_thread_id).unwrap();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].content.contains("確認しました。"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn deleted_routine_does_not_post_or_create_a_chat_thread() {
        let (dir, state) = test_state();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let held_flag = held.clone();
        let release_flag = release.clone();
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let _ = read_http_request(&mut sock);
            held_flag.store(true, Ordering::SeqCst);
            let started = std::time::Instant::now();
            while !release_flag.load(Ordering::SeqCst) {
                if started.elapsed() > std::time::Duration::from_secs(8) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let _ = std::io::Write::write_all(&mut sock, &content_stop("消したあとの結果です。"));
            let _ = std::io::Write::flush(&mut sock);
        });
        point_at(&state, port);
        let row = sample_routine(&state);
        assert!(row.chat_thread_id.is_empty());
        let state_run = state.clone();
        let id = row.id.clone();
        let task =
            tokio::spawn(
                async move { run_routine::<tauri::Wry>(None, state_run, &id, "manual").await },
            );
        let started = std::time::Instant::now();
        while !held.load(Ordering::SeqCst) {
            if started.elapsed() > std::time::Duration::from_secs(5) {
                panic!("routine did not reach the model");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(state.db.delete_routine(&row.id).unwrap());
        release.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("run finishes after delete");
        assert!(state.db.get_routine(&row.id).unwrap().is_none());
        assert!(
            state.db.list_llm_threads().unwrap().is_empty(),
            "deleted routine must not create a visible chat thread"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn routine_tool_step_names_the_work_in_japanese() {
        assert_eq!(
            routine_tool_step(tools::TOOL_SEARCH),
            "索引を検索しています"
        );
        assert_eq!(
            routine_tool_step(tools::TOOL_READ),
            "ファイルを読んでいます"
        );
        assert_eq!(
            routine_tool_step(tools::TOOL_WRITE_NOTE),
            "ノートに書いています"
        );
        assert_eq!(routine_tool_step("unknown_tool"), "処理しています");
    }

    #[tokio::test]
    async fn routine_metrics_log_unclassified_for_other_tools() {
        let (dir, state) = test_state();
        let (port, _seen) = serve_script(vec![
            tool_list_notes_call(),
            content_stop("ノートを確認しました。"),
        ]);
        point_at(&state, port);
        let row = sample_routine(&state);
        run_routine::<tauri::Wry>(None, state.clone(), &row.id, "manual")
            .await
            .expect("routine");
        let lines = crate::llm::harness_metrics::read_log(&dir);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let codes = lines[0]["rounds"][0]["result_codes"].as_array().unwrap();
        assert_eq!(codes, &vec![serde_json::json!("unclassified")], "{lines:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
