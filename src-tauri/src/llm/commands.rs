use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime, State};
use tauri_plugin_opener::OpenerExt;

use crate::db::{LlmMessageRow, LlmSourceRow, LlmThreadRow, NoteReview};
use crate::llm::context::{
    answer_has_phantom_cites, assemble_turns, assemble_turns_with_suffix, cap_chars,
    consumed_cited_in_answer, context_budget, estimate_tokens, fit_injected_turn, fit_tool_text,
    followup_ceiling, request_ceiling,
    is_synthetic_user_turn, meter_question, meter_request_tokens, meter_usage_tokens_with_suffix,
    parse_cited_nos, sent_usage_tokens_with_suffix, silent_end_notice, sources_for_consumed,
    summary_trigger_reached, thread_sources_cited_in_answer, tool_room, tool_schema_tokens,
    with_turn_hints, ChatTurn, ContextBudget, PHANTOM_CITE_HINT, PHANTOM_CITE_HINT_NO_TOOLS,
    REASONING_CARRY_CAP, STOP_TOOLS_HINT,
};
use crate::llm::calibration;
use crate::llm::harness_metrics::{self, TurnMetrics};
use crate::llm::summary::{self, SummaryAttempt};
use crate::llm::tools::{self, ToolExec};
use crate::llm::{self, files, LlmModelInfo};
use crate::state::AppState;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmChatDelta {
    pub request_id: String,
    pub thread_id: String,
    pub text: String,
    pub kind: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmChatError {
    pub request_id: String,
    pub thread_id: String,
    pub message: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmOcrStatus {
    pub thread_id: String,
    pub active: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmSendResult {
    pub thread: LlmThreadRow,
    pub user_message: LlmMessageRow,
    pub assistant_message: Option<LlmMessageRow>,
    pub cancelled: bool,
    pub error: Option<String>,
    pub truncated: bool,
    pub context_tokens: usize,
    pub thinking_budget_state: String,
    pub thinking_budget_tokens: Option<u32>,
    pub warning: Option<String>,
    #[serde(default)]
    pub note_writes: Vec<NoteWriteNotice>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteWriteNotice {
    pub note_id: String,
    pub title: String,
    pub has_review: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmTestResult {
    pub message: String,
    pub loopback: bool,
    pub models: Vec<LlmModelInfo>,
}

fn title_from_content(content: &str) -> String {
    let line = content.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let t: String = line.chars().take(40).collect();
    let t = t.trim();
    if t.is_empty() {
        "新しい会話".into()
    } else {
        t.to_string()
    }
}

/// Clears the LLM busy flag even if `llm_send` panics (e.g. dropping a blocking HTTP client).
struct LlmBusyGuard {
    state: Arc<AppState>,
    request_id: String,
    done: bool,
}

impl LlmBusyGuard {
    fn new(state: Arc<AppState>, request_id: String) -> Self {
        Self {
            state,
            request_id,
            done: false,
        }
    }

    fn finish(&mut self) {
        if !self.done {
            self.state.finish_llm(&self.request_id);
            self.done = true;
        }
    }
}

impl Drop for LlmBusyGuard {
    fn drop(&mut self) {
        self.finish();
    }
}

enum ToolRun {
    Done(ToolExec),
    /// The model cannot read images. The text is the existing vision error, and
    /// later calls in this turn must not send the image again.
    VisionUnsupported(ToolExec),
    Cancelled,
}

fn with_ignored_note(run: ToolRun, note: Option<String>) -> ToolRun {
    let Some(note) = note else {
        return run;
    };
    match run {
        ToolRun::Done(mut exec) => {
            exec.content = format!("{}\n{note}", exec.content);
            ToolRun::Done(exec)
        }
        other => other,
    }
}

const VISION_HEARTBEAT_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

async fn heartbeat_while<F, T>(
    every: std::time::Duration,
    mut beat: impl FnMut(),
    fut: F,
) -> T
where
    F: std::future::Future<Output = T>,
{
    tokio::pin!(fut);
    beat();
    let mut next = tokio::time::Instant::now() + every;
    loop {
        tokio::select! {
            result = &mut fut => return result,
            _ = tokio::time::sleep_until(next) => {
                beat();
                next = tokio::time::Instant::now() + every;
            }
        }
    }
}

async fn with_vision_heartbeat<R, F, T>(
    app: Option<&AppHandle<R>>,
    request_id: &str,
    thread_id: &str,
    fut: F,
) -> T
where
    R: Runtime,
    F: std::future::Future<Output = T>,
{
    let Some(app) = app else {
        return fut.await;
    };
    heartbeat_while(
        VISION_HEARTBEAT_EVERY,
        || {
            let _ = app.emit(
                "llm-chat-delta",
                LlmChatDelta {
                    request_id: request_id.to_string(),
                    thread_id: thread_id.to_string(),
                    text: String::new(),
                    kind: "heartbeat".into(),
                },
            );
        },
        fut,
    )
    .await
}

async fn run_look_image<R: Runtime>(
    app: Option<&AppHandle<R>>,
    request_id: &str,
    state: Arc<AppState>,
    thread_id: String,
    arguments: String,
    cancel: Arc<AtomicBool>,
    settings: crate::db::Settings,
) -> ToolRun {
    let args = match llm::tool_args::parse_tool_arguments(tools::TOOL_LOOK_IMAGE, &arguments) {
        Ok(args) => args,
        Err(message) => return ToolRun::Done(ToolExec::text(message)),
    };
    let sources = state.db.list_llm_sources(&thread_id).unwrap_or_default();
    let target = match tools::resolve_look_image(&sources, &args) {
        Ok(target) => target,
        Err(message) => return ToolRun::Done(ToolExec::text(message)),
    };
    let Some(row) = sources.into_iter().find(|row| row.id == target.source_id) else {
        return ToolRun::Done(ToolExec::text("見返せる添付画像がありません。"));
    };
    let data_dir = state.data_dir.clone();
    let stored = row.stored_relpath.clone();
    let source_path = row.path.clone();
    let page = crate::llm::transcript::parse_pdf_page_no(&row.paragraph_id);
    let view = target.view;
    let prepared = tauri::async_runtime::spawn_blocking(move || {
        let path = files::resolve_stored(&data_dir, &stored)?;
        let bytes = std::fs::read(&path).map_err(|err| format!("画像を読めません（{err}）。"))?;
        let mime = files::mime_for_ext(&files::file_ext(&path)).to_string();
        prepare_look_bytes(&source_path, page, &bytes, &mime, &view)
    })
    .await;
    let (bytes, mime) = match prepared {
        Ok(Ok(pair)) => pair,
        Ok(Err(message)) => return ToolRun::Done(ToolExec::text(message)),
        Err(_) => {
            return ToolRun::Done(ToolExec::text("画像の準備が中断しました。".to_string()));
        }
    };
    let prompt = llm::look_image_prompt(&target.focus);
    match with_vision_heartbeat(
        app,
        request_id,
        &thread_id,
        llm::ask_vision(&settings, &mime, &bytes, &prompt, cancel),
    )
    .await
    {
        Ok(text) => ToolRun::Done(ToolExec::text(tools::format_look_image_answer(
            &target.label,
            &text,
        ))),
        Err(err) if llm::is_cancelled_error(&err) => ToolRun::Cancelled,
        Err(err) if err == crate::llm::http_error::VISION_UNSUPPORTED_ERROR => {
            ToolRun::VisionUnsupported(ToolExec::text(tools::look_image_failure(&err)))
        }
        Err(err) => ToolRun::Done(ToolExec::text(tools::look_image_failure(&err))),
    }
}

struct PreparedScan {
    store_path: String,
    fs_path: std::path::PathBuf,
    mime: String,
    bytes: Vec<u8>,
    page: u32,
    label: String,
    focus: String,
    view: crate::llm::page_view::LookView,
}

fn prepare_indexed_scan(
    state: &AppState,
    thread_id: &str,
    arguments: &str,
) -> Result<PreparedScan, String> {
    let args = llm::tool_args::parse_tool_arguments(tools::TOOL_LOOK_IMAGE, arguments)?;
    let sources = state
        .db
        .list_llm_sources(thread_id)
        .map_err(|err| err.to_string())?;
    let scan = tools::resolve_indexed_scan_look(&sources, &args)?
        .ok_or_else(|| "見返せるスキャン文書がありません。".to_string())?;
    let fs_path = crate::indexed_read::resolve_indexed_file(
        &state.db,
        &scan.path,
        &["pdf", "png", "jpg", "jpeg"],
    )?;
    let indexed = state
        .db
        .find_indexed_file(&scan.path)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "索引にそのファイルはありません。".to_string())?;
    let file_bytes =
        std::fs::read(&fs_path).map_err(|err| format!("元ファイルを読めません（{err}）。"))?;
    let ext = files::file_ext(&fs_path);
    let (bytes, mime) = if ext == "pdf" {
        let snapshot = std::env::temp_dir().join(format!(
            "argos-ocr-look-{}-{}.pdf",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&snapshot, &file_bytes)
            .map_err(|err| format!("作業用のコピーを作れません（{err}）。"))?;
        let image = render_pdf_look(&snapshot, scan.page.saturating_sub(1), &scan.view);
        let _ = std::fs::remove_file(&snapshot);
        (image?, "image/jpeg".to_string())
    } else if scan.view.is_plain() {
        (file_bytes, files::mime_for_ext(&ext).to_string())
    } else {
        (
            crate::llm::page_view::encode_look(&file_bytes, &scan.view)?,
            "image/jpeg".to_string(),
        )
    };
    Ok(PreparedScan {
        store_path: indexed.path,
        fs_path,
        mime,
        bytes,
        page: scan.page,
        label: scan.label,
        focus: scan.focus,
        view: scan.view,
    })
}

async fn run_indexed_scan_look<R: Runtime>(
    app: Option<&AppHandle<R>>,
    request_id: &str,
    state: Arc<AppState>,
    thread_id: String,
    arguments: String,
    cancel: Arc<AtomicBool>,
    settings: crate::db::Settings,
) -> ToolRun {
    let prepared = {
        let state = Arc::clone(&state);
        let thread_id = thread_id.clone();
        let arguments = arguments.clone();
        match tauri::async_runtime::spawn_blocking(move || {
            prepare_indexed_scan(&state, &thread_id, &arguments)
        })
        .await
        {
            Ok(Ok(prepared)) => prepared,
            Ok(Err(message)) => return ToolRun::Done(ToolExec::text(message)),
            Err(_) => {
                return ToolRun::Done(ToolExec::text(
                    "ページ画像の準備が中断しました。".to_string(),
                ))
            }
        }
    };
    let prompt = llm::look_image_prompt(&prepared.focus);
    let answer = match with_vision_heartbeat(
        app,
        request_id,
        &thread_id,
        llm::ask_vision(
            &settings,
            &prepared.mime,
            &prepared.bytes,
            &prompt,
            cancel.clone(),
        ),
    )
    .await
    {
        Ok(text) => text,
        Err(err) if llm::is_cancelled_error(&err) => return ToolRun::Cancelled,
        Err(err) if err == crate::llm::http_error::VISION_UNSUPPORTED_ERROR => {
            return ToolRun::VisionUnsupported(ToolExec::text(tools::look_image_failure(&err)));
        }
        Err(err) => return ToolRun::Done(ToolExec::text(tools::look_image_failure(&err))),
    };
    let body = tools::format_look_image_answer(&prepared.label, &answer);
    let region = prepared.view.region;
    let page = prepared.page;
    let store_path = prepared.store_path.clone();
    let fs_path = prepared.fs_path.clone();
    let body = match drive_indexed_correction(
        region,
        body,
        || async {
            match with_vision_heartbeat(
                app,
                request_id,
                &thread_id,
                llm::transcribe_page(&settings, &prepared.mime, &prepared.bytes, cancel),
            )
            .await
            {
                Ok(text) => Ok(text),
                Err(err) if llm::is_cancelled_error(&err) => Err(IndexedLookStop::Cancelled),
                Err(_) => Ok(String::new()),
            }
        },
        |transcript| async move {
            let state = Arc::clone(&state);
            let saved = tauri::async_runtime::spawn_blocking(move || {
                crate::ocr::save_page_correction(
                    &state.db,
                    &state.indexer,
                    &fs_path,
                    &store_path,
                    page,
                    &transcript,
                )
            })
            .await;
            match saved {
                Ok(result) => result,
                Err(_) => Err("全文の保存が中断しました。".into()),
            }
        },
    )
    .await
    {
        Ok(body) => body,
        Err(IndexedLookStop::Cancelled) => return ToolRun::Cancelled,
    };
    ToolRun::Done(ToolExec::text(body))
}

/// Same look path as the parent turn, for a subagent that uses its own endpoint.
pub(crate) async fn run_child_look_image<R: Runtime>(
    app: Option<&AppHandle<R>>,
    request_id: &str,
    state: Arc<AppState>,
    thread_id: String,
    arguments: String,
    cancel: Arc<AtomicBool>,
    settings: crate::db::Settings,
) -> Result<ToolExec, ()> {
    let parsed = llm::tool_args::parse_tool_arguments(tools::TOOL_LOOK_IMAGE, &arguments);
    match parsed {
        Err(message) => Ok(ToolExec::text(message)),
        Ok(mut args) => {
            let ignored = llm::tool_args::check_keys(tools::TOOL_LOOK_IMAGE, &mut args)
                .ok()
                .flatten();
            let sources = state.db.list_llm_sources(&thread_id).unwrap_or_default();
            let run = match tools::resolve_indexed_scan_look(&sources, &args) {
                Ok(None) => {
                    run_look_image(app, request_id, state, thread_id, arguments, cancel, settings)
                        .await
                }
                _ => {
                    run_indexed_scan_look(
                        app, request_id, state, thread_id, arguments, cancel, settings,
                    )
                    .await
                }
            };
            match with_ignored_note(run, ignored) {
                ToolRun::Cancelled => Err(()),
                ToolRun::VisionUnsupported(exec) | ToolRun::Done(exec) => Ok(exec),
            }
        }
    }
}

#[derive(Debug)]
enum IndexedLookStop {
    Cancelled,
}

/// A quadrant is only an answer about that region. Saving it would replace the
/// whole page's AI補正. A full page, including one that was rotated or deskewed,
/// still stores the transcription.
async fn drive_indexed_correction<T, TFut, S, SFut>(
    region: crate::llm::page_view::PageRegion,
    mut body: String,
    transcribe: T,
    save: S,
) -> Result<String, IndexedLookStop>
where
    T: FnOnce() -> TFut,
    TFut: std::future::Future<Output = Result<String, IndexedLookStop>>,
    S: FnOnce(String) -> SFut,
    SFut: std::future::Future<Output = Result<bool, String>>,
{
    if region != crate::llm::page_view::PageRegion::Page {
        return Ok(body);
    }
    let transcript = transcribe().await?;
    if !transcript.chars().any(|ch| !ch.is_whitespace()) {
        return Ok(body);
    }
    match save(transcript).await {
        Ok(true) => {
            body.push_str("\n\nこのページの全文を索引に保存しました（AI補正）。");
        }
        Ok(false) => {}
        Err(err) => {
            body.push_str("\n\n");
            body.push_str(&err);
        }
    }
    Ok(body)
}

#[cfg(test)]
mod indexed_correction_tests {
    use super::drive_indexed_correction;
    use crate::llm::page_view::{LookView, PageRegion};

    #[tokio::test]
    async fn a_quadrant_view_does_not_call_the_correction_save() {
        let body = drive_indexed_correction(
            PageRegion::TopLeft,
            "左上の残高".into(),
            || async { panic!("quadrant must not transcribe the page") },
            |_| async { panic!("quadrant must not save AI補正") },
        )
        .await
        .unwrap();
        assert_eq!(body, "左上の残高");
        assert!(!body.contains("AI補正"));

        let saved = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let slot = std::sync::Arc::clone(&saved);
        let body = drive_indexed_correction(
            PageRegion::Page,
            "全体".into(),
            || async { Ok("通帳の全文".into()) },
            |text| async move {
                *slot.lock().unwrap() = text;
                Ok(true)
            },
        )
        .await
        .unwrap();
        assert_eq!(saved.lock().unwrap().as_str(), "通帳の全文");
        assert!(
            body.contains("このページの全文を索引に保存しました（AI補正）。"),
            "{body}"
        );

        let rotated = LookView {
            region: PageRegion::Page,
            rotate: 90,
            deskew: true,
        };
        let saved_full_page = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&saved_full_page);
        let _ = drive_indexed_correction(
            rotated.region,
            "回転した全体".into(),
            || async { Ok("全文".into()) },
            |_| async move {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(true)
            },
        )
        .await
        .unwrap();
        assert!(saved_full_page.load(std::sync::atomic::Ordering::SeqCst));
    }
}

fn is_pdf_source(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

/// Whole page with no rotation stays on the existing preview. A quadrant is
/// rendered from the PDF at [`crate::llm::page_view::LOOK_SEND_MAX_EDGE`], not
/// cropped out of the downscaled preview and enlarged.
fn render_pdf_look(
    path: &std::path::Path,
    index: u32,
    view: &crate::llm::page_view::LookView,
) -> Result<Vec<u8>, String> {
    use crate::llm::page_view::{LookView, PageRegion};
    if view.region == PageRegion::Page && view.rotate == 0 && !view.deskew {
        return crate::llm::pdf_win::pdf_preview_page(path, index, 1400);
    }
    let jpeg = if view.region == PageRegion::Page {
        crate::llm::pdf_win::pdf_preview_page(path, index, 1400)?
    } else {
        crate::llm::pdf_win::pdf_raster_page(
            path,
            index,
            crate::llm::page_view::LOOK_SEND_MAX_EDGE,
            view.region,
        )?
    };
    if view.region != PageRegion::Page && view.rotate == 0 && !view.deskew {
        return Ok(jpeg);
    }
    crate::llm::page_view::encode_look(
        &jpeg,
        &LookView {
            region: PageRegion::Page,
            rotate: view.rotate,
            deskew: view.deskew,
        },
    )
}

fn prepare_look_bytes(
    source_path: &str,
    page_no: Option<u32>,
    stored: &[u8],
    stored_mime: &str,
    view: &crate::llm::page_view::LookView,
) -> Result<(Vec<u8>, String), String> {
    if view.is_plain() {
        return Ok((stored.to_vec(), stored_mime.to_string()));
    }
    if is_pdf_source(source_path) {
        let index = page_no.unwrap_or(1).saturating_sub(1);
        match render_pdf_look(std::path::Path::new(source_path), index, view) {
            Ok(jpeg) => return Ok((jpeg, "image/jpeg".into())),
            // The stored page is the earlier preview. Use it only when the PDF
            // itself cannot be opened; a render error should stay visible.
            Err(err) if err.contains("PDF を読めません") => {}
            Err(err) => return Err(err),
        }
    }
    let jpeg = crate::llm::page_view::encode_look(stored, view)?;
    Ok((jpeg, "image/jpeg".into()))
}

fn push_tool_turn(
    db: &crate::db::Db,
    thread_id: &str,
    turns: &mut Vec<ChatTurn>,
    name: &str,
    tool_call_id: &str,
    content: String,
) -> Result<(), String> {
    let tool_turn = ChatTurn {
        role: "tool".into(),
        content,
        name: Some(name.to_string()),
        tool_call_id: Some(tool_call_id.to_string()),
        tool_calls: None,
        reasoning: None,
        images: Vec::new(),
    };
    store_turn(db, thread_id, &tool_turn)?;
    turns.push(tool_turn);
    Ok(())
}

async fn execute_tool_off_runtime(
    state: Arc<AppState>,
    thread_id: String,
    name: String,
    arguments: String,
    thread_scope: Option<String>,
    web_search: bool,
    request_id: String,
    read_stamps: std::collections::HashMap<String, tools::NoteReadGrant>,
    hits: Option<Arc<parking_lot::Mutex<tools::SendHitMemory>>>,
    commit: Option<(Arc<tools::SourceCommitGate>, usize)>,
) -> ToolExec {
    match tokio::task::spawn_blocking(move || {
        tools::execute_tool_in_send(
            &state,
            &thread_id,
            &name,
            &arguments,
            thread_scope.as_deref(),
            web_search,
            &request_id,
            &read_stamps,
            hits,
            commit,
        )
    })
    .await
    {
        Ok(exec) => {
            tools::record_tool_search_totals(&exec);
            exec
        }
        Err(e) => ToolExec {
            content: format!("ツール実行に失敗しました: {e}"),
            consumed: Vec::new(),
            saved_file: None,
            wrote_note_id: None,
            removed_keep_keys: Vec::new(),
            result_code: "err_runtime",
            hits_new: 0,
            hits_seen: 0,
            search_totals: None,
        },
    }
}

/// A `read_note` this send actually executed. History replay is not recorded here.
#[derive(Clone)]
pub(crate) struct ThisSendRead {
    pub(crate) tool_call_id: String,
    pub(crate) note_id: String,
    /// Memo and title when the result was produced. Refreshed after this send's own write.
    pub(crate) stamp: u64,
    /// Keep ids in the order `read_note` showed. Numbers in remove_keeps use this list.
    pub(crate) badge_ids: Vec<String>,
    /// Keep ids last confirmed. Refreshed after this send's own write.
    pub(crate) badge_now: Vec<String>,
    /// Characters stored for the model. A shorter turn was truncated or omitted.
    pub(crate) content_chars: usize,
}

/// Stamps the model may write from. The read must already be in `turns` (an earlier
/// model call of this send) and still be the full result.
pub(crate) fn stamps_granted_for_write(
    turns: &[ChatTurn],
    reads: &[ThisSendRead],
) -> std::collections::HashMap<String, tools::NoteReadGrant> {
    let mut out = std::collections::HashMap::new();
    for turn in turns {
        if turn.name.as_deref() != Some(tools::TOOL_READ_NOTE) {
            continue;
        }
        let Some(call_id) = turn.tool_call_id.as_deref() else {
            continue;
        };
        let Some(read) = reads.iter().find(|read| read.tool_call_id == call_id) else {
            continue;
        };
        if turn.content.chars().count() != read.content_chars {
            continue;
        }
        if tools::note_id_in_read_result(&turn.content).as_deref() != Some(read.note_id.as_str()) {
            continue;
        }
        out.insert(
            read.note_id.clone(),
            tools::NoteReadGrant {
                content_stamp: read.stamp,
                badge_ids: read.badge_ids.clone(),
                badge_now: read.badge_now.clone(),
            },
        );
    }
    out
}

/// Keep child writes, notices, and created files even when the parent turn is stopping.
fn apply_delegate_outcome<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    thread_id: &str,
    consumed: &mut Vec<(String, i64)>,
    wrote_note_ids: &mut Vec<String>,
    created_this_send: &mut Vec<String>,
    deleted_now: &mut Vec<String>,
    verified_cites: &mut Vec<crate::statute::VerifiedCite>,
    outcome: &crate::llm::subagent::DelegateOutcome,
) {
    crate::llm::subagent::merge_consumed(consumed, &outcome.exec.consumed);
    verified_cites.extend(outcome.verified_cites.iter().cloned());
    for nid in &outcome.wrote_note_ids {
        after_llm_note_write(app, state, thread_id, nid);
        if !wrote_note_ids.iter().any(|id| id == nid) {
            wrote_note_ids.push(nid.clone());
        }
    }
    for notice in &outcome.notices {
        let _ = state.db.insert_llm_notice(thread_id, notice);
    }
    for name in &outcome.created_files {
        if let Some(stamp) = crate::llm::created_files::stamp_of_output(&state.data_dir, name) {
            if state
                .db
                .track_created_file(thread_id, name, stamp.size, stamp.mtime_secs)
                .is_ok()
            {
                deleted_now.retain(|have| !have.eq_ignore_ascii_case(name));
                if !created_this_send
                    .iter()
                    .any(|have| have.eq_ignore_ascii_case(name))
                {
                    created_this_send.push(name.clone());
                }
            }
        }
    }
}

fn emit_chat_reset<R: Runtime>(app: &AppHandle<R>, request_id: &str, thread_id: &str) {
    let _ = app.emit(
        "llm-chat-delta",
        LlmChatDelta {
            request_id: request_id.to_string(),
            thread_id: thread_id.to_string(),
            text: String::new(),
            kind: "reset".into(),
        },
    );
}

fn store_turn(db: &crate::db::Db, thread_id: &str, turn: &ChatTurn) -> Result<String, String> {
    let calls = turn
        .tool_calls
        .as_ref()
        .map(|value| value.to_string())
        .unwrap_or_default();
    db.insert_llm_message_full(
        thread_id,
        &turn.role,
        &turn.content,
        turn.reasoning.as_deref().unwrap_or(""),
        &calls,
        turn.tool_call_id.as_deref().unwrap_or(""),
        turn.name.as_deref().unwrap_or(""),
        "",
    )
    .map(|row| row.id)
    .map_err(|e| e.to_string())
}

/// A page-image check whose success line is not stored until the model call
/// that received the images succeeds. `content` is the tool text without that line.
struct PendingPageCheck {
    message_id: String,
    pages: u32,
    send_index: u32,
    unchecked: String,
    total_pages: u32,
    content: String,
}

struct ShowPick {
    message_id: String,
    /// Tool text currently stored, so a later rewrite matches only this send.
    previous_content: String,
    names: Vec<String>,
}

fn write_page_line(
    db: &crate::db::Db,
    turns: &mut [ChatTurn],
    send_start: usize,
    pending: &PendingPageCheck,
    line: &str,
) -> Result<(), String> {
    let next = crate::llm::office_check::with_page_note(&pending.content, Some(line));
    db.set_llm_message_content(&pending.message_id, &next)
        .map_err(|err| err.to_string())?;
    // Image turns are removed later in the same send, so a stored index would
    // point at the wrong row. Match the text saved for this row instead.
    crate::llm::office_check::rewrite_send_tool(turns, send_start, &pending.content, &next);
    Ok(())
}

fn confirm_page_checks(
    db: &crate::db::Db,
    turns: &mut [ChatTurn],
    send_start: usize,
    pending: &mut Vec<PendingPageCheck>,
) -> Result<(), String> {
    for item in pending.drain(..) {
        let line = if item.pages == 0 {
            if item.unchecked.is_empty() {
                crate::llm::office_check::not_checked_line(
                    "会話が長く、画像を付けて送れませんでした",
                )
            } else {
                format!("ページ画像は確認していません。{}", item.unchecked)
            }
        } else {
            crate::llm::office_check::checked_line_for(item.pages, item.send_index, &item.unchecked)
        };
        write_page_line(db, turns, send_start, &item, &line)?;
    }
    Ok(())
}

fn refresh_shown_files(
    db: &crate::db::Db,
    turns: &mut [ChatTurn],
    send_start: usize,
    pick: &mut ShowPick,
    created: &[String],
    deleted: &[String],
) {
    let content = crate::llm::created_files::show_outcome(&pick.names, created, deleted);
    if content == pick.previous_content {
        return;
    }
    let _ = db.set_llm_message_content(&pick.message_id, &content);
    let _ = crate::llm::office_check::rewrite_send_tool(
        turns,
        send_start,
        &pick.previous_content,
        &content,
    );
    pick.previous_content = content;
}

fn abandon_page_checks(
    db: &crate::db::Db,
    turns: &mut [ChatTurn],
    send_start: usize,
    pending: &mut Vec<PendingPageCheck>,
    line: &str,
) -> Result<(), String> {
    for item in pending.drain(..) {
        write_page_line(db, turns, send_start, &item, line)?;
    }
    Ok(())
}

fn budget_fields(base: &str) -> (String, Option<u32>) {
    match llm::thinking::known_budget_for(&llm::normalize_base_url(base)) {
        llm::thinking::KnownBudget::Tokens(n) => ("set".into(), Some(n)),
        llm::thinking::KnownBudget::Unset => ("unset".into(), None),
        llm::thinking::KnownBudget::Unknown => ("unknown".into(), None),
    }
}

/// Put this-turn hits on a user turn so the model sees a real 出典 block (not only `role: tool`).
fn inject_final_source_turn(
    turns: &mut Vec<ChatTurn>,
    sources: &[LlmSourceRow],
    consumed: &[(String, i64)],
    stop_tools: bool,
    message_budget: usize,
) -> bool {
    let rows = sources_for_consumed(sources, consumed);
    // Tool hits stay where the tool result put them, including ones fit_tool_text
    // cut out entirely. Only a non-tool source that is not already present is added.
    let cite_hint = rows
        .iter()
        .any(|row| row.cite_no > 0 || row.is_injectable());
    let fresh: Vec<LlmSourceRow> = rows
        .into_iter()
        .filter(|row| !row.is_tool_origin() && !source_already_in_request(turns, row))
        .collect();
    if fresh.is_empty() && !cite_hint && !stop_tools {
        return false;
    }
    if let Some(turn) = crate::llm::context::compose_final_turn(&fresh, stop_tools, cite_hint) {
        crate::llm::context::omit_source_bodies_from_tool_turns(turns, &fresh);
        turns.push(turn);
        fit_injected_turn(turns, message_budget);
        return true;
    }
    false
}

fn required_prompt_tokens(
    system: &str,
    question: &str,
    sources: &[LlmSourceRow],
    user_suffix: &str,
) -> usize {
    let has_sources = sources.iter().any(|source| source.is_injectable());
    let mut sys = system.trim().to_string();
    if has_sources && !sys.contains("[n]") {
        sys.push_str(crate::llm::context::CITATION_GUIDE);
    }
    let sys_tokens = if sys.is_empty() {
        0
    } else {
        estimate_tokens(&sys) + 4
    };
    let question = with_turn_hints(
        &crate::llm::tools::with_user_send_stamp(question, chrono::Utc::now().timestamp()),
        user_suffix,
    );
    let question_text = if has_sources {
        format!("【質問】\n{question}")
    } else {
        question
    };
    sys_tokens + estimate_tokens(&question_text) + 4
}

fn send_error(
    thread: LlmThreadRow,
    user_message: LlmMessageRow,
    base: &str,
    message: &str,
) -> LlmSendResult {
    send_error_kept(thread, user_message, base, message, None)
}

fn send_error_kept(
    thread: LlmThreadRow,
    user_message: LlmMessageRow,
    base: &str,
    message: &str,
    assistant_message: Option<LlmMessageRow>,
) -> LlmSendResult {
    let (state, tokens) = budget_fields(base);
    LlmSendResult {
        thread,
        user_message,
        assistant_message,
        cancelled: false,
        error: Some(message.to_string()),
        truncated: false,
        context_tokens: 0,
        thinking_budget_state: state,
        thinking_budget_tokens: tokens,
        warning: None,
        note_writes: Vec::new(),
    }
}

fn send_cancelled_kept(
    thread: LlmThreadRow,
    user_message: LlmMessageRow,
    base: &str,
    warning: Option<String>,
    assistant_message: Option<LlmMessageRow>,
) -> LlmSendResult {
    let (state, tokens) = budget_fields(base);
    LlmSendResult {
        thread,
        user_message,
        assistant_message,
        cancelled: true,
        error: None,
        truncated: false,
        context_tokens: 0,
        thinking_budget_state: state,
        thinking_budget_tokens: tokens,
        warning,
        note_writes: Vec::new(),
    }
}

/// Visible answer text streamed so far. Reset clears it. A tool round moves
/// the current answer aside so a later cancel still keeps what was on screen.
#[derive(Default)]
struct PartialBuf {
    content: String,
    reasoning: String,
    aside: String,
}

impl PartialBuf {
    fn note(&mut self, kind: &str, text: &str) {
        match kind {
            "reset" => {
                self.content.clear();
                self.reasoning.clear();
                self.aside.clear();
            }
            "reasoning" => self.reasoning.push_str(text),
            "tool" => {
                if !self.content.trim().is_empty() {
                    self.aside = std::mem::take(&mut self.content);
                } else {
                    self.content.clear();
                }
                self.reasoning.clear();
            }
            "content" | "" => self.content.push_str(text),
            _ => {}
        }
    }

    fn visible_text(&self) -> &str {
        if !self.content.trim().is_empty() {
            self.content.as_str()
        } else {
            self.aside.as_str()
        }
    }
}

fn note_partial(partial: &Mutex<PartialBuf>, kind: &str, text: &str) {
    if let Ok(mut buf) = partial.lock() {
        buf.note(kind, text);
    }
}

fn clear_partial(partial: &Mutex<PartialBuf>) {
    if let Ok(mut buf) = partial.lock() {
        *buf = PartialBuf::default();
    }
}

fn persist_partial_answer(
    db: &crate::db::Db,
    thread_id: &str,
    partial: &Mutex<PartialBuf>,
    kind: &str,
) -> Option<LlmMessageRow> {
    let (text, reasoning) = {
        let buf = partial.lock().ok()?;
        let text = buf.visible_text().trim().to_string();
        if text.is_empty() {
            return None;
        }
        (text, buf.reasoning.clone())
    };
    save_assistant_answer(db, thread_id, &text, &reasoning, kind, "", "").ok()
}

fn turn_has_completed_answer(messages: &[crate::db::LlmMessageRow]) -> bool {
    messages.iter().any(|message| {
        message.role == "assistant"
            && message.tool_calls.trim().is_empty()
            && !crate::db::is_partial_assistant_kind(&message.kind)
            && message.kind != crate::db::LLM_MESSAGE_QUICK
            && !message.content.trim().is_empty()
    })
}

fn drop_partial_answers_after(db: &crate::db::Db, thread_id: &str, user_id: &str) {
    let Ok(messages) = db.list_llm_messages(thread_id) else {
        return;
    };
    let Some(pos) = messages.iter().position(|message| message.id == user_id) else {
        return;
    };
    let after: Vec<_> = messages
        .iter()
        .skip(pos + 1)
        .take_while(|message| message.role != "user")
        .cloned()
        .collect();
    let turn_completed = turn_has_completed_answer(&after);
    for message in after {
        let partial =
            message.role == "assistant" && crate::db::is_partial_assistant_kind(&message.kind);
        let failed_tool_log = !turn_completed
            && (message.role == "tool"
                || (message.role == "assistant" && !message.tool_calls.trim().is_empty()));
        if partial || failed_tool_log {
            let _ = db.delete_llm_message(&message.id);
        }
    }
}

fn emit_send_delta<R: Runtime>(
    app: &AppHandle<R>,
    request_id: &str,
    thread_id: &str,
    partial: &Mutex<PartialBuf>,
    kind: &str,
    text: &str,
) {
    note_partial(partial, kind, text);
    let _ = app.emit(
        "llm-chat-delta",
        LlmChatDelta {
            request_id: request_id.to_string(),
            thread_id: thread_id.to_string(),
            text: text.to_string(),
            kind: kind.to_string(),
        },
    );
}

#[cfg(test)]
mod partial_buf_tests {
    use super::{heartbeat_while, PartialBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn keeps_answer_text_and_resets_on_retry() {
        let mut buf = PartialBuf::default();
        buf.note("content", "途中まで");
        assert_eq!(buf.visible_text(), "途中まで");
        buf.note("reset", "");
        assert_eq!(buf.visible_text(), "");
    }

    #[test]
    fn keeps_aside_text_after_a_tool_round() {
        let mut buf = PartialBuf::default();
        buf.note("content", "先に書いた文");
        buf.note("tool", "検索");
        assert_eq!(buf.visible_text(), "先に書いた文");
        buf.note("content", "続き");
        assert_eq!(buf.visible_text(), "続き");
    }

    #[test]
    fn tool_delta_does_not_concatenate_preamble_and_later_body() {
        let mut buf = PartialBuf::default();
        buf.note("content", "調べます。");
        buf.note("tool", "search_index…");
        buf.note("content", "結論です。");
        assert_eq!(buf.visible_text(), "結論です。");
        assert!(!buf.visible_text().contains("調べます。"));
    }

    #[tokio::test]
    async fn vision_heartbeat_repeats_while_the_call_is_in_flight_and_stops_after() {
        let beats = Arc::new(AtomicUsize::new(0));
        let counted = beats.clone();
        let result = heartbeat_while(
            Duration::from_millis(20),
            || {
                counted.fetch_add(1, Ordering::SeqCst);
            },
            async {
                tokio::time::sleep(Duration::from_millis(70)).await;
                "done"
            },
        )
        .await;
        assert_eq!(result, "done");
        let during = beats.load(Ordering::SeqCst);
        assert!(during >= 2, "expected heartbeats while the call was in flight, got {during}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(beats.load(Ordering::SeqCst), during);
    }
}

#[cfg(test)]
mod resend_cleanup_tests {
    use super::drop_partial_answers_after;

    #[test]
    fn resend_drops_failed_tool_logs_after_the_reused_user() {
        let dir = std::env::temp_dir().join(format!("argos-resend-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
        let thread = db.create_llm_thread("再送", true).unwrap();
        let user = db
            .insert_llm_message(&thread.id, "user", "資料を調べて")
            .unwrap();
        db.insert_llm_message_full(
            &thread.id,
            "assistant",
            "",
            "",
            r#"[{"id":"c1","type":"function","function":{"name":"search_index","arguments":"{}"}}]"#,
            "",
            "",
            "",
        )
        .unwrap();
        db.insert_llm_message_full(
            &thread.id,
            "tool",
            "検索結果",
            "",
            "",
            "c1",
            "search_index",
            "",
        )
        .unwrap();
        db.insert_llm_message_full(
            &thread.id,
            "assistant",
            "途中までの回答",
            "",
            "",
            "",
            "",
            crate::db::LLM_MESSAGE_INTERRUPTED,
        )
        .unwrap();

        drop_partial_answers_after(&db, &thread.id, &user.id);

        let left = db.list_llm_messages(&thread.id).unwrap();
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(left[0].id, user.id);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resend_keeps_tool_logs_when_the_turn_already_has_a_finished_answer() {
        let dir = std::env::temp_dir().join(format!("argos-resend-keep-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
        let thread = db.create_llm_thread("再送", true).unwrap();
        let user = db
            .insert_llm_message(&thread.id, "user", "資料を調べて")
            .unwrap();
        db.insert_llm_message_full(
            &thread.id,
            "assistant",
            "",
            "",
            r#"[{"id":"c1","type":"function","function":{"name":"search_index","arguments":"{}"}}]"#,
            "",
            "",
            "",
        )
        .unwrap();
        db.insert_llm_message_full(
            &thread.id,
            "tool",
            "検索結果",
            "",
            "",
            "c1",
            "search_index",
            "",
        )
        .unwrap();
        db.insert_llm_message(&thread.id, "assistant", "調べた結果です。")
            .unwrap();

        drop_partial_answers_after(&db, &thread.id, &user.id);

        let left = db.list_llm_messages(&thread.id).unwrap();
        assert_eq!(left.len(), 4, "{left:?}");
        assert_eq!(left[1].role, "assistant");
        assert!(!left[1].tool_calls.is_empty());
        assert_eq!(left[2].role, "tool");
        assert_eq!(left[3].content, "調べた結果です。");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A non-tool source already rendered in this request is not sent again.
fn source_already_in_request(turns: &[ChatTurn], source: &LlmSourceRow) -> bool {
    if source.cite_no > 0 {
        let headers = crate::llm::context::source_header_lines(source);
        if turns.iter().any(|turn| {
            turn.content.lines().any(|line| {
                let line = line.trim_end_matches('\r');
                headers.iter().any(|header| line == header)
            })
        }) {
            return true;
        }
    }
    let id = source.id.trim();
    if id.is_empty() {
        return false;
    }
    turns.iter().any(|turn| {
        turn.role == "user" && !is_synthetic_user_turn(&turn.content) && turn.content.contains(id)
    })
}

fn discard_refused_user_message(db: &crate::db::Db, message_id: &str) {
    let _ = db.delete_llm_message(message_id);
}

/// A question that does not fit is removed only when this send just inserted it.
/// Resend reuses the row already on screen, and that row must stay.
fn discard_unfitted_question(db: &crate::db::Db, message_id: &str, reused: bool) {
    if reused {
        return;
    }
    discard_refused_user_message(db, message_id);
}

#[tauri::command]
pub async fn show_chat_window(app: AppHandle) {
    // Off the WebView2 IPC callback. Recreating the chat window on that
    // thread deadlocks the UI the same way as the HTML preview.
    let _ = tauri::async_runtime::spawn_blocking(move || {
        crate::show_chat(&app);
    })
    .await;
}

#[tauri::command]
pub fn llm_list_threads(state: State<'_, Arc<AppState>>) -> Result<Vec<LlmThreadRow>, String> {
    state.db.list_llm_threads().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn llm_search_threads(
    state: State<'_, Arc<AppState>>,
    query: String,
) -> Result<Vec<String>, String> {
    state
        .db
        .search_llm_thread_ids(&query)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn llm_create_thread(
    state: State<'_, Arc<AppState>>,
    title: Option<String>,
) -> Result<LlmThreadRow, String> {
    let title = title.unwrap_or_default();
    let thread = state
        .db
        .create_llm_thread(title.trim(), true)
        .map_err(|e| e.to_string())?;
    state
        .db
        .set_active_llm_thread_id(Some(&thread.id))
        .map_err(|e| e.to_string())?;
    Ok(thread)
}

#[tauri::command]
pub fn llm_rename_thread(
    state: State<'_, Arc<AppState>>,
    id: String,
    title: String,
) -> Result<LlmThreadRow, String> {
    state
        .db
        .rename_llm_thread(&id, title.trim())
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "会話が見つかりません".into())
}

/// Restrict this thread's index searches to the given folders (or `mailfolder:<name>`).
/// An empty list clears the scope. Multiple paths are stored newline-separated.
#[tauri::command]
pub fn llm_set_thread_scope(
    state: State<'_, Arc<AppState>>,
    id: String,
    path_prefixes: Vec<String>,
) -> Result<LlmThreadRow, String> {
    let joined = tools::join_thread_scopes(&path_prefixes);
    state
        .db
        .set_llm_thread_scope(&id, &joined)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "会話が見つかりません".into())
}

/// Turn this conversation's index search on or off. New threads start on.
#[tauri::command]
pub fn llm_set_thread_search(
    state: State<'_, Arc<AppState>>,
    id: String,
    search_enabled: bool,
) -> Result<LlmThreadRow, String> {
    state
        .db
        .set_llm_thread_search(&id, search_enabled)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "会話が見つかりません".into())
}

/// Bind this conversation to a note. Empty `note_id` clears the binding.
#[tauri::command]
pub fn llm_set_thread_note(
    state: State<'_, Arc<AppState>>,
    id: String,
    note_id: String,
) -> Result<LlmThreadRow, String> {
    let note_id = note_id.trim();
    if !note_id.is_empty()
        && state
            .db
            .get_note(note_id)
            .map_err(|e| e.to_string())?
            .is_none()
    {
        return Err("ノートが見つかりません".into());
    }
    state
        .db
        .set_llm_thread_note(&id, note_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "会話が見つかりません".into())
}

#[tauri::command]
pub fn get_note_review(
    state: State<'_, Arc<AppState>>,
    note_id: String,
) -> Result<Option<NoteReview>, String> {
    state
        .db
        .get_note_review(&note_id)
        .map_err(|e| e.to_string())
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteReviewEvent {
    pub thread_id: String,
    pub note_id: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SummarizeNoteResult {
    pub note: crate::db::NoteRow,
}

#[tauri::command]
pub async fn summarize_chat_to_note(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    thread_id: String,
    note_id: String,
    through_message_id: Option<String>,
) -> Result<SummarizeNoteResult, String> {
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let request_id = uuid::Uuid::new_v4().to_string();
    if !state.start_llm(
        request_id.clone(),
        thread_id.clone(),
        "summary",
        Arc::clone(&cancel),
    ) {
        let ocr_busy = state
            .llm_job
            .read()
            .as_ref()
            .is_some_and(|job| job.kind == "ocr");
        if ocr_busy {
            return Err("文字認識の処理中です。終わるまで待ってください。".into());
        }
        return Err("生成中です。停止してから送信してください。".into());
    }
    let note = {
        let _busy = LlmBusyGuard::new(Arc::clone(state.inner()), request_id);
        crate::llm::note_summary::summarize_into_note(
            state.inner(),
            &thread_id,
            &note_id,
            through_message_id.as_deref(),
            cancel,
        )
        .await
    };
    kick_pending_ocr(&app, Arc::clone(state.inner()));
    let note = match note {
        Ok(note) => note,
        Err(err) if llm::is_cancelled_error(&err) => return Err("要約を中断しました。".into()),
        Err(err) => return Err(err),
    };
    after_llm_note_write(&app, state.inner(), &thread_id, &note.id);
    Ok(SummarizeNoteResult { note })
}

fn emit_note_review<R: Runtime>(app: &AppHandle<R>, thread_id: &str, note_id: &str) {
    let _ = app.emit(
        "llm-note-review",
        NoteReviewEvent {
            thread_id: thread_id.to_string(),
            note_id: note_id.to_string(),
        },
    );
}

pub(crate) fn after_llm_note_write<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    thread_id: &str,
    note_id: &str,
) {
    crate::commands::emit_note_updated_from(app, note_id, "memo", "llm");
    emit_note_review(app, thread_id, note_id);
    if !crate::notes_window_visible(app) {
        let _ = state.db.set_active_note_id(Some(note_id));
    }
}

fn note_write_notices(state: &AppState, ids: &[String]) -> Vec<NoteWriteNotice> {
    let mut out = Vec::new();
    for id in ids {
        let review = state.db.get_note_review(id).ok().flatten();
        let (title, has_review) = match &review {
            Some(r) => (r.note_title.clone(), r.has_review),
            None => (String::new(), false),
        };
        out.push(NoteWriteNotice {
            note_id: id.clone(),
            title,
            has_review,
        });
    }
    out
}

fn review_event_after(app: &AppHandle, review: NoteReview, memo_changed: bool) -> NoteReview {
    if memo_changed {
        crate::commands::emit_note_updated_from(app, &review.note_id, "memo", "");
    }
    emit_note_review(app, "", &review.note_id);
    review
}

#[tauri::command]
pub fn ack_note_review(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    note_id: String,
    memo_len: u32,
) -> Result<NoteReview, String> {
    let review = state.db.ack_note_review(&note_id, memo_len)?;
    Ok(review_event_after(&app, review, false))
}

#[tauri::command]
pub fn revert_note_review(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    note_id: String,
    memo_len: u32,
) -> Result<NoteReview, String> {
    let review = state.db.revert_note_review(&note_id, memo_len)?;
    Ok(review_event_after(&app, review, true))
}

#[tauri::command]
pub fn keep_note_hunk(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    note_id: String,
    hunk_index: u32,
    base_len: u32,
    memo_len: u32,
) -> Result<NoteReview, String> {
    let review = state
        .db
        .keep_note_hunk(&note_id, hunk_index, base_len, memo_len)?;
    Ok(review_event_after(&app, review, false))
}

#[tauri::command]
pub fn revert_note_hunk(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    note_id: String,
    hunk_index: u32,
    base_len: u32,
    memo_len: u32,
) -> Result<NoteReview, String> {
    let review = state
        .db
        .revert_note_hunk(&note_id, hunk_index, base_len, memo_len)?;
    Ok(review_event_after(&app, review, true))
}

#[tauri::command]
pub fn llm_reorder_threads(
    state: State<'_, Arc<AppState>>,
    ordered_ids: Vec<String>,
) -> Result<(), String> {
    state
        .db
        .reorder_llm_threads(&ordered_ids)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn llm_delete_thread(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    if !state.db.delete_llm_thread(&id).map_err(|e| e.to_string())? {
        return Err("会話が見つかりません".into());
    }
    files::remove_thread_store(&state.data_dir, &id);
    crate::chat::unread::remove_thread_and_sync(&app, state.inner(), &id);
    if state.db.get_active_llm_thread_id().as_deref() == Some(id.as_str()) {
        let next = state
            .db
            .list_llm_threads()
            .map_err(|e| e.to_string())?
            .into_iter()
            .next();
        state
            .db
            .set_active_llm_thread_id(next.as_ref().map(|t| t.id.as_str()))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn llm_get_active_thread(
    state: State<'_, Arc<AppState>>,
) -> Result<Option<LlmThreadRow>, String> {
    let Some(id) = state.db.get_active_llm_thread_id() else {
        return Ok(None);
    };
    state.db.get_llm_thread(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn llm_set_active_thread(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<LlmThreadRow, String> {
    let thread = state
        .db
        .get_llm_thread(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "会話が見つかりません".to_string())?;
    state
        .db
        .set_active_llm_thread_id(Some(&thread.id))
        .map_err(|e| e.to_string())?;
    Ok(thread)
}

#[tauri::command]
pub fn llm_list_messages(
    state: State<'_, Arc<AppState>>,
    thread_id: String,
) -> Result<Vec<LlmMessageRow>, String> {
    state
        .db
        .list_llm_messages(&thread_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn llm_test_connection(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    endpoint: Option<crate::db::LlmEndpoint>,
) -> Result<LlmTestResult, String> {
    let mut settings = state.settings.read().clone();
    if let Some(endpoint) = endpoint {
        llm::endpoints::apply_endpoint(&mut settings, &endpoint);
    }
    settings.llm_timeout_ms = settings.llm_timeout_ms.clamp(5_000, 20_000);
    let loopback = llm::is_loopback_url(&settings.llm_base_url);
    let (message, models) = llm::test_connection(&settings).await?;
    let _ = remember_model_context(&app, state.inner(), &settings, &models).await;
    Ok(LlmTestResult {
        message,
        loopback,
        models,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingBudgetStatus {
    /// "set" | "unset" | "unknown"
    pub state: String,
    pub tokens: Option<u32>,
}

/// Read MTPLX `GET /metrics` and return the remembered thinking budget.
/// Does not count or cut the budget; that stays on the server.
#[tauri::command]
pub async fn llm_thinking_budget(
    state: State<'_, Arc<AppState>>,
    thread_id: Option<String>,
) -> Result<ThinkingBudgetStatus, String> {
    let mut settings = state.settings.read().clone();
    llm::endpoints::apply_budget_target(&mut settings, thread_id.as_deref());
    let _ = llm::refresh_thinking_budget(&settings, None).await;
    let (state_name, tokens) = budget_fields(&settings.llm_base_url);
    Ok(ThinkingBudgetStatus {
        state: state_name,
        tokens,
    })
}

#[tauri::command]
pub fn llm_active_model(state: State<'_, Arc<AppState>>, thread_id: Option<String>) -> String {
    llm::endpoints::displayed_model(&state.settings.read(), thread_id.as_deref().unwrap_or(""))
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChoiceGroup {
    /// Row in the saved endpoint list.
    endpoint: usize,
    url: String,
    models: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChoices {
    active_endpoint: Option<usize>,
    active_model: String,
    subagent_endpoint: Option<usize>,
    subagent_model: String,
    groups: Vec<ModelChoiceGroup>,
}

const MODEL_LIST_TIMEOUT_MS: u32 = 4_000;

/// Each registered server's saved model, plus what the server lists when `fetch`.
async fn model_choices(
    mut settings: crate::db::Settings,
    thread_id: &str,
    fetch: bool,
) -> ModelChoices {
    llm::endpoints::sync_settings_endpoints(&mut settings);
    let rows: Vec<(usize, crate::db::LlmEndpoint)> = settings
        .llm_endpoints
        .iter()
        .enumerate()
        .filter(|(_, row)| !row.url.trim().is_empty())
        .map(|(index, row)| (index, row.clone()))
        .collect();
    let lists = futures_util::future::join_all(rows.iter().map(|(_, row)| {
        let mut probe = settings.clone();
        llm::endpoints::apply_endpoint(&mut probe, row);
        probe.llm_timeout_ms = MODEL_LIST_TIMEOUT_MS;
        async move {
            if !fetch {
                return Vec::new();
            }
            let limit = std::time::Duration::from_millis(u64::from(MODEL_LIST_TIMEOUT_MS));
            match tokio::time::timeout(limit, llm::list_models(&probe)).await {
                Ok(Ok(models)) => models.into_iter().map(|model| model.id).collect(),
                _ => Vec::new(),
            }
        }
    }))
    .await;
    let (active_url, active_model) = llm::endpoints::displayed_target(&settings, thread_id);
    let same_url = |row: &crate::db::LlmEndpoint| llm::normalize_base_url(&row.url) == active_url;
    let active_endpoint = rows
        .iter()
        .find(|(_, row)| same_url(row) && row.model.trim() == active_model)
        .or_else(|| rows.iter().find(|(_, row)| same_url(row)))
        .map(|(index, _)| *index);
    let subagent_index = crate::llm::subagent::normalize_endpoint_index(
        settings.llm_subagent_endpoint,
        &settings.llm_endpoints,
    );
    let subagent_endpoint = if subagent_index < 0 {
        None
    } else {
        Some(subagent_index as usize)
    };
    let subagent_model = crate::llm::subagent::resolve_endpoint(&settings)
        .map(|endpoint| endpoint.model)
        .unwrap_or_default();
    let groups = rows
        .iter()
        .zip(lists)
        .map(|((index, row), listed)| {
            let mut models: Vec<String> = Vec::new();
            for model in std::iter::once(row.model.trim().to_string()).chain(listed) {
                if !model.is_empty() && !models.contains(&model) {
                    models.push(model);
                }
            }
            if subagent_endpoint == Some(*index)
                && !subagent_model.is_empty()
                && !models.contains(&subagent_model)
            {
                models.push(subagent_model.clone());
            }
            ModelChoiceGroup {
                endpoint: *index,
                url: row.url.clone(),
                models,
            }
        })
        .collect();
    ModelChoices {
        active_endpoint,
        active_model,
        subagent_endpoint,
        subagent_model,
        groups,
    }
}

/// Save the chosen model the same way the settings screen would.
fn store_model_choice(
    state: &AppState,
    endpoint: usize,
    url: &str,
    model: &str,
) -> Result<crate::db::Settings, String> {
    let mut live = state.settings.write();
    let mut next = live.clone();
    llm::endpoints::select_model(&mut next, endpoint, url, model)?;
    crate::db::retain_endpoint_contexts(&mut next);
    let (context_url, context_model) = llm::endpoints::saved_job_target(&next);
    next.llm_context_from_server =
        crate::db::reported_context(&next, &context_url, &context_model).is_some();
    crate::db::apply_runtime_llm_limits(&mut next);
    crate::commands::commit_settings(state, &next)?;
    *live = next.clone();
    llm::endpoints::forget_thread_endpoints(&next);
    Ok(next)
}

/// Pin the subagent to one connection and an explicit model. The connection's
/// saved main model and priority flag stay as they are.
fn store_subagent_choice(
    state: &AppState,
    endpoint: usize,
    url: &str,
    model: &str,
) -> Result<crate::db::Settings, String> {
    let mut live = state.settings.write();
    let mut next = live.clone();
    llm::endpoints::sync_settings_endpoints(&mut next);
    let url = llm::normalize_base_url(url);
    let model = model.trim();
    let same_row = !url.is_empty()
        && next
            .llm_endpoints
            .get(endpoint)
            .is_some_and(|row| llm::normalize_base_url(&row.url) == url);
    if !same_row || model.is_empty() {
        return Err("接続先の設定が変わりました。一覧を開き直して選んでください。".into());
    }
    next.llm_subagent_endpoint = endpoint as i32;
    next.llm_subagent_model = model.to_string();
    crate::llm::subagent::normalize_subagent_settings(&mut next);
    crate::db::retain_endpoint_contexts(&mut next);
    crate::commands::commit_settings(state, &next)?;
    *live = next.clone();
    Ok(next)
}

fn store_cleared_subagent(state: &AppState) -> Result<crate::db::Settings, String> {
    let mut live = state.settings.write();
    let mut next = live.clone();
    next.llm_subagent_endpoint = -1;
    next.llm_subagent_model.clear();
    crate::llm::subagent::normalize_subagent_settings(&mut next);
    crate::db::retain_endpoint_contexts(&mut next);
    crate::commands::commit_settings(state, &next)?;
    *live = next.clone();
    Ok(next)
}

fn probe_subagent_context<R: Runtime + 'static>(
    app: &AppHandle<R>,
    state: &Arc<AppState>,
    settings: &crate::db::Settings,
) {
    if let Some((url, api_key, model)) = crate::llm::subagent::resolved_subagent_target(settings) {
        start_context_probe(app, state, url, api_key, model);
    }
}

#[tauri::command]
pub async fn llm_model_choices(
    state: State<'_, Arc<AppState>>,
    thread_id: Option<String>,
    fetch: bool,
) -> Result<ModelChoices, String> {
    let settings = state.settings.read().clone();
    Ok(model_choices(settings, thread_id.as_deref().unwrap_or(""), fetch).await)
}

#[tauri::command]
pub async fn llm_select_model(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    endpoint: usize,
    url: String,
    model: String,
) -> Result<(), String> {
    let saved = store_model_choice(state.inner(), endpoint, &url, &model)?;
    if let Some(row) = saved.llm_endpoints.get(endpoint) {
        start_context_probe(
            &app,
            state.inner(),
            row.url.clone(),
            row.api_key.clone(),
            row.model.clone(),
        );
    }
    let _ = app.emit("settings-updated", ());
    Ok(())
}

#[tauri::command]
pub async fn llm_select_subagent_model(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    endpoint: usize,
    url: String,
    model: String,
) -> Result<(), String> {
    let saved = store_subagent_choice(state.inner(), endpoint, &url, &model)?;
    probe_subagent_context(&app, state.inner(), &saved);
    let _ = app.emit("settings-updated", ());
    Ok(())
}

#[tauri::command]
pub async fn llm_clear_subagent(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    store_cleared_subagent(state.inner())?;
    let _ = app.emit("settings-updated", ());
    Ok(())
}

#[tauri::command]
pub async fn llm_list_models(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    endpoint: Option<crate::db::LlmEndpoint>,
) -> Result<Vec<LlmModelInfo>, String> {
    let mut settings = state.settings.read().clone();
    if let Some(endpoint) = endpoint {
        llm::endpoints::apply_endpoint(&mut settings, &endpoint);
    }
    settings.llm_timeout_ms = settings.llm_timeout_ms.clamp(5_000, 20_000);
    let mut models = llm::list_models(&settings).await?;
    if let Some(tokens) = remember_model_context(&app, state.inner(), &settings, &models).await {
        if let Some(model) = models
            .iter_mut()
            .find(|model| model.id == settings.llm_model)
        {
            if model.context_tokens.is_none() {
                model.context_tokens = Some(tokens);
            }
        }
    }
    Ok(models)
}

/// Store this endpoint's context. `/v1/models` wins; later probes run only when it
/// reported nothing. Does not overwrite a saved user cap.
async fn remember_model_context(
    app: &AppHandle,
    state: &Arc<AppState>,
    probed: &crate::db::Settings,
    models: &[llm::LlmModelInfo],
) -> Option<u32> {
    let model = probed.llm_model.trim();
    if model.is_empty() {
        return None;
    }
    let from_list = models
        .iter()
        .find(|item| item.id == model)
        .and_then(|item| item.context_tokens);
    let probe = if let Some(tokens) = from_list {
        llm::server_context::ContextProbe::Found(tokens)
    } else {
        llm::server_context::probe_after_model_list(
            &probed.llm_base_url,
            &probed.llm_api_key,
            model,
        )
        .await
    };
    let reported = apply_context_probe(state, &probed.llm_base_url, model, probe);
    if !matches!(probe, llm::server_context::ContextProbe::Retry) {
        let _ = app.emit("settings-updated", ());
    }
    reported
}

/// Store a length, or remember that the server answered without one.
/// A timeout, a network error, or an unloaded model leaves the endpoint unchecked.
fn apply_context_probe(
    state: &AppState,
    url: &str,
    model: &str,
    probe: llm::server_context::ContextProbe,
) -> Option<u32> {
    match probe {
        llm::server_context::ContextProbe::Found(tokens) => {
            let tokens = crate::db::cap_reported_context(tokens);
            store_endpoint_context(state, url, model, Some(tokens));
            Some(tokens)
        }
        llm::server_context::ContextProbe::NoLength => {
            store_endpoint_context(state, url, model, None);
            None
        }
        llm::server_context::ContextProbe::Retry => None,
    }
}

fn store_endpoint_context(state: &AppState, url: &str, model: &str, tokens: Option<u32>) {
    let mut live = state.settings.write();
    crate::db::remember_endpoint_context(&mut live, url, model, tokens);
    let _ = state.db.save_settings(&live);
}

/// Learn the context for the next message. This does not wait, so a send stays responsive.
pub(crate) fn start_context_probe<R: Runtime + 'static>(
    app: &AppHandle<R>,
    state: &Arc<AppState>,
    url: String,
    api_key: String,
    model: String,
) {
    if cfg!(test) {
        return;
    }
    let model = model.trim().to_string();
    let url = url.trim().to_string();
    if model.is_empty() || url.is_empty() {
        return;
    }
    if crate::db::endpoint_context_checked(&state.settings.read(), &url, &model) {
        return;
    }
    let flight = format!("{}\n{model}", crate::db::endpoint_key(&url));
    if let Some(failed_at) = probe_failed_at(&flight) {
        if probe_is_cooling_down(Some(failed_at), std::time::Instant::now(), PROBE_RETRY_GAP) {
            return;
        }
    }
    {
        let mut guard = context_probes()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if !guard.insert(flight.clone()) {
            return;
        }
    }
    let app = app.clone();
    let state = Arc::clone(state);
    let failed_key = flight.clone();
    tokio::spawn(async move {
        let _flight = ProbeFlight(flight);
        let probe = llm::server_context::probe_context(&url, &api_key, &model).await;
        if matches!(probe, llm::server_context::ContextProbe::Retry) {
            note_probe_failure(&failed_key);
            return;
        }
        clear_probe_failure(&failed_key);
        let _ = apply_context_probe(&state, &url, &model, probe);
        let _ = app.emit("settings-updated", ());
    });
}

const PROBE_RETRY_GAP: std::time::Duration = std::time::Duration::from_secs(60);

fn probe_is_cooling_down(
    last_failure: Option<std::time::Instant>,
    now: std::time::Instant,
    gap: std::time::Duration,
) -> bool {
    last_failure.is_some_and(|at| now.saturating_duration_since(at) < gap)
}

fn probe_failures(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static FAILURES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    > = std::sync::OnceLock::new();
    FAILURES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn probe_failed_at(key: &str) -> Option<std::time::Instant> {
    probe_failures()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(key)
        .copied()
}

fn note_probe_failure(key: &str) {
    probe_failures()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(key.to_string(), std::time::Instant::now());
}

fn clear_probe_failure(key: &str) {
    probe_failures()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(key);
}

#[cfg(test)]
mod probe_gap_tests {
    use super::probe_is_cooling_down;
    use std::time::{Duration, Instant};

    #[test]
    fn a_failed_probe_is_not_repeated_for_a_minute() {
        let start = Instant::now();
        let gap = Duration::from_secs(60);
        assert!(!probe_is_cooling_down(None, start, gap));
        assert!(probe_is_cooling_down(
            Some(start),
            start + Duration::from_secs(59),
            gap
        ));
        assert!(!probe_is_cooling_down(
            Some(start),
            start + Duration::from_secs(60),
            gap
        ));
    }
}

struct ProbeFlight(String);

impl Drop for ProbeFlight {
    fn drop(&mut self) {
        let mut guard = context_probes()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        guard.remove(&self.0);
    }
}

fn context_probes() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static PROBES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    PROBES.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// Open a saved output file with the OS association.
/// HTML uses the same path as Word and Excel, so the browser opens it.
#[tauri::command]
pub fn open_output_file(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    name: String,
) -> Result<(), String> {
    let path = crate::llm::create_office::output_file_path(&state.data_dir, &name)?;
    let path = crate::llm::create_office::strip_verbatim_prefix(&path);
    let display = path.to_string_lossy().to_string();
    app.opener()
        .open_path(display.as_str(), None::<&str>)
        .map_err(|e| format!("ファイルを開けません（{e}）。"))?;
    Ok(())
}

/// Open Argos's output folder in the file manager.
/// The path is always `<data dir>/output`. The caller cannot choose another one.
/// Directory creation and the shell call run off the UI thread.
#[tauri::command]
pub async fn open_output_folder(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let path = crate::llm::create_office::prepare_output_dir(&data_dir)?;
        let display = path.to_string_lossy().to_string();
        app.opener()
            .open_path(display.as_str(), None::<&str>)
            .map_err(|err| format!("出力フォルダを開けません（{err}）。"))?;
        Ok(())
    })
    .await
    .map_err(|err| format!("出力フォルダを開けません（{err}）。"))?
}

/// Read-only layout for a `.docx` or `.xlsx` already in the output folder.
///
/// `name` is a bare file name. A filesystem path is rejected by the same check
/// as `open_output_file`.
#[tauri::command]
pub async fn output_office_layout_preview(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> Result<crate::office_preview::OfficePreview, String> {
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::llm::create_office::output_office_layout(&data_dir, &name)
    })
    .await
    .map_err(|err| format!("プレビューを開けません（{err}）。"))?
}

/// Page count for a PDF already in the output folder. `name` is a bare file name.
#[tauri::command]
pub async fn output_pdf_preview_info(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> Result<crate::commands::PdfPreviewInfo, String> {
    let data_dir = state.data_dir.clone();
    let info = tauri::async_runtime::spawn_blocking(move || {
        crate::llm::scan_edit::output_pdf_preview_info(&data_dir, &name)
    })
    .await
    .map_err(|err| format!("プレビューを開けません（{err}）。"))??;
    Ok(crate::commands::PdfPreviewInfo {
        page_count: info.page_count,
        pages: info
            .pages
            .into_iter()
            .map(|page| crate::commands::PdfPageSize {
                width: page.width,
                height: page.height,
            })
            .collect(),
    })
}

/// One page of an output-folder PDF, as a JPEG data URL.
#[tauri::command]
pub async fn output_pdf_preview_page(
    state: State<'_, Arc<AppState>>,
    name: String,
    index: u32,
    target_width: u32,
) -> Result<crate::commands::PdfPreviewPage, String> {
    let data_dir = state.data_dir.clone();
    let jpeg = tauri::async_runtime::spawn_blocking(move || {
        crate::llm::scan_edit::output_pdf_preview_page(&data_dir, &name, index, target_width)
    })
    .await
    .map_err(|err| format!("プレビューを開けません（{err}）。"))??;
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    Ok(crate::commands::PdfPreviewPage {
        mime: "image/jpeg".into(),
        data_url: format!("data:image/jpeg;base64,{b64}"),
    })
}

/// Image bytes for a PNG or JPEG already in the output folder.
#[tauri::command]
pub async fn output_image_preview(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> Result<crate::commands::PdfPreviewPage, String> {
    let data_dir = state.data_dir.clone();
    let (mime, bytes) = tauri::async_runtime::spawn_blocking(move || {
        crate::llm::scan_edit::output_image_preview(&data_dir, &name)
    })
    .await
    .map_err(|err| format!("プレビューを開けません（{err}）。"))??;
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(crate::commands::PdfPreviewPage {
        data_url: format!("data:{mime};base64,{b64}"),
        mime,
    })
}

#[tauri::command]
pub fn llm_cancel(app: AppHandle, state: State<'_, Arc<AppState>>) {
    if let Some(job) = state.cancel_llm() {
        if job.kind == "ocr" {
            let _ = state.db.fail_pending_ocr(&job.thread_id);
            emit_sources_updated(&app, &job.thread_id);
            emit_ocr_status(&app, &job.thread_id, false);
        }
    }
}

/// Save a chat setting only after the user presses 変更する. The value comes from
/// the pending row, not from the button.
///
/// Async so Outlook COM and folder work do not sit on the window thread.
#[tauri::command]
pub async fn confirm_chat_setting(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || confirm_chat_setting_blocking(app, &state, id))
        .await
        .map_err(|err| err.to_string())?
}

fn confirm_chat_setting_blocking(
    app: AppHandle,
    state: &AppState,
    id: String,
) -> Result<(), String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("変更が見つかりません。".into());
    }
    let Some(pending) = state
        .db
        .claim_setting_confirm(id)
        .map_err(|err| err.to_string())?
    else {
        return Err("この変更はもう反映済みか、見つかりません。".into());
    };
    let committed = match crate::llm::chat_settings::commit_confirmed(
        state,
        &pending.setting_key,
        &pending.setting_value,
    ) {
        Ok(committed) => committed,
        Err(err) => {
            let _ = state.db.insert_setting_confirm(
                &pending.id,
                &pending.thread_id,
                &pending.message_id,
                &pending.setting_key,
                &pending.setting_value,
            );
            return Err(err);
        }
    };
    crate::llm::chat_settings::run_follow_up(&app, state, committed.follow_up)?;
    state
        .db
        .set_llm_message_content(&pending.message_id, &committed.line)
        .map_err(|err| err.to_string())?;
    let _ = app.emit("settings-updated", ());
    let _ = app.emit("folders-updated", ());
    Ok(())
}

struct ChatRequestPlan {
    system: String,
    /// Per-turn hints appended to the latest user message of the outgoing request.
    user_suffix: String,
    web_search: bool,
    tools_schema: serde_json::Value,
    schema_tokens: usize,
    required_tokens: usize,
    split: Option<ContextBudget>,
    prompt_budget: usize,
    tool_budget: usize,
}

/// System text, tool schema, and the message budget `llm_send` passes to `assemble_turns`.
/// Per-turn hints stay off the system prefix so llama.cpp can reuse the KV cache.
fn plan_chat_request(
    state: &AppState,
    settings: &crate::db::Settings,
    thread: &LlmThreadRow,
    content: &str,
    web_search: bool,
    sources: &[LlmSourceRow],
    extra_system: Option<&str>,
    calibration: calibration::Calibration,
) -> ChatRequestPlan {
    let index_search = thread.search_enabled;
    let mut system = llm::system_for_request(settings);
    if !index_search {
        tools::apply_index_search_off(&mut system);
    }
    let mut user_suffix = String::new();
    llm::append_diagram_hint(&mut user_suffix, content);
    // Without this the model reads an empty result as "nothing exists" and keeps
    // rephrasing, instead of reporting that the folder does not contain the answer.
    if index_search {
        if let Some(line) = tools::format_thread_scope_system_line(&thread.path_prefix) {
            system.push_str(&line);
        }
    }
    let bound_note = {
        let nid = thread.note_id.trim();
        if nid.is_empty() {
            None
        } else {
            state.db.get_note(nid).ok().flatten()
        }
    };
    if let Some(note) = &bound_note {
        user_suffix.push_str(&tools::format_note_target_system_line(
            &note.id,
            &note.title,
            &note.memo,
        ));
    }
    if index_search {
        system.push_str(&tools::format_search_folder_system_line());
        if !system.contains(crate::llm::indexed_office::LLM_INDEXED_COPY_SENTINEL) {
            system.push_str(&crate::llm::indexed_office::format_system_line());
        }
    }
    let calendar =
        tools::calendar_data_ready(settings.calendar_enabled, &settings.calendar_last_sync_at);
    let web_search = web_search && !settings.searxng_url.trim().is_empty();
    if web_search && index_search {
        system.push_str(&tools::format_web_search_system_line());
    } else if web_search {
        system.push_str(&tools::format_web_only_system_line());
    }
    let remote_index =
        tools::include_hybrid_remote_system_line(&settings.search_mode, &thread.path_prefix);
    if remote_index && index_search {
        system.push_str(&tools::format_remote_index_system_line());
    }
    if let Some(line) = extra_system {
        user_suffix.push_str(line);
    }
    let remote_only = tools::is_remote_only_thread(&thread.path_prefix);
    let look_image =
        tools::thread_has_relook_image(sources) || tools::thread_has_indexed_scan(sources);
    if look_image {
        system.push_str(&tools::format_look_image_system_line());
    }
    let schema_look_image = true;
    // The date line changes once a day. Keep it last so the prefix before it stays put.
    if index_search {
        system.push_str(&tools::format_search_date_system_line(
            settings.mail_days_back,
        ));
    }
    let mut tools_schema = tools::tools_schema_with(
        web_search,
        remote_index,
        remote_only,
        schema_look_image,
        index_search,
        calendar,
    );
    let has_notes = tools::library_has_notes(state);
    tools::apply_list_notes_availability(&mut tools_schema, has_notes);
    tools::apply_note_hint_for_library(&mut system, has_notes);
    if crate::llm::subagent::delegation_enabled(settings) {
        if let Some(list) = tools_schema.as_array_mut() {
            list.push(crate::llm::subagent::tool_schema());
        }
        system.push_str(crate::llm::subagent::PARENT_SYSTEM_LINE);
    }
    let schema_tokens = tool_schema_tokens(&tools_schema);
    let full_limit = calibration.window(crate::db::effective_context_tokens(settings) as usize);
    let required = required_prompt_tokens(&system, content, sources, &user_suffix);
    let counted_question = with_turn_hints(content, &user_suffix);
    let Some(split) = context_budget(request_ceiling(full_limit), schema_tokens, required) else {
        return ChatRequestPlan {
            system,
            user_suffix,
            web_search,
            tools_schema,
            schema_tokens,
            required_tokens: required,
            split: None,
            prompt_budget: full_limit.max(1),
            tool_budget: 0,
        };
    };
    // Reserves shrink when this question needs the room. The schema stays counted.
    let mut prompt_budget = split.messages;
    let mut tool_budget = split.tool_allowance;
    let excerpt = crate::llm::context::pending_attachment_borrow(
        &system,
        &counted_question,
        sources,
        prompt_budget,
    )
    .min(tool_budget);
    prompt_budget = prompt_budget.saturating_add(excerpt);
    tool_budget = tool_budget.saturating_sub(excerpt);
    prompt_budget = prompt_budget.min(followup_ceiling(full_limit, schema_tokens, required));
    ChatRequestPlan {
        system,
        user_suffix,
        web_search,
        tools_schema,
        schema_tokens,
        required_tokens: required,
        split: Some(split),
        prompt_budget,
        tool_budget,
    }
}

fn blank_llm_thread() -> LlmThreadRow {
    LlmThreadRow {
        id: String::new(),
        title: String::new(),
        search_enabled: true,
        path_prefix: String::new(),
        note_id: String::new(),
        sort_order: 0,
        created_at: 0,
        updated_at: 0,
        summary: String::new(),
        summary_through_id: String::new(),
    }
}

const STEER_MODEL_TAIL: &str =
    "ここまでの回答とツールの結果は残し、この指示を反映して続けてください。";

fn take_steers(state: &AppState) -> Vec<crate::state::QueuedSteer> {
    let steers = {
        let job = state.llm_job.read();
        let Some(job) = job.as_ref() else {
            return Vec::new();
        };
        Arc::clone(&job.steers)
    };
    let lines = std::mem::take(&mut *steers.lock());
    lines
}

fn steer_texts(lines: &[crate::state::QueuedSteer]) -> Vec<String> {
    lines.iter().map(|line| line.text.clone()).collect()
}

/// A joined batch keeps the latest submit time, which is when the user finished typing it.
fn steer_created_at(lines: &[crate::state::QueuedSteer]) -> i64 {
    lines.last().map(|line| line.created_at).unwrap_or(0)
}

fn steer_model_text(lines: &[crate::state::QueuedSteer]) -> String {
    let body = format!(
        "【追加の指示】\n{}\n{STEER_MODEL_TAIL}",
        steer_texts(lines).join("\n")
    );
    crate::llm::tools::with_user_send_stamp(&body, steer_created_at(lines))
}

fn store_steer_line(
    state: &AppState,
    thread_id: &str,
    lines: &[crate::state::QueuedSteer],
) -> Result<(), String> {
    if lines.is_empty() {
        return Ok(());
    }
    let row = state
        .db
        .insert_llm_message_full(
            thread_id,
            "user",
            &steer_texts(lines).join("\n"),
            "",
            "",
            "",
            "",
            crate::db::LLM_MESSAGE_STEER,
        )
        .map_err(|e| e.to_string())?;
    state
        .db
        .set_llm_message_created_at(&row.id, steer_created_at(lines))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Tell the open chat that these lines were included in a model call.
/// This does not change when the queue is drained.
fn emit_steer_hold<R: Runtime>(app: &AppHandle<R>, state: &AppState, thread_id: &str, text: &str) {
    let request_id = state
        .llm_job
        .read()
        .as_ref()
        .map(|job| job.request_id.clone())
        .unwrap_or_default();
    let _ = app.emit(
        "llm-chat-delta",
        LlmChatDelta {
            request_id,
            thread_id: thread_id.to_string(),
            text: text.trim().to_string(),
            kind: "steer-hold".into(),
        },
    );
}

fn emit_steer_answer_after<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    thread_id: &str,
    text: &str,
) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let request_id = state
        .llm_job
        .read()
        .as_ref()
        .map(|job| job.request_id.clone())
        .unwrap_or_default();
    let _ = app.emit(
        "llm-chat-delta",
        LlmChatDelta {
            request_id,
            thread_id: thread_id.to_string(),
            text: text.to_string(),
            kind: "steer-after".into(),
        },
    );
}

fn emit_steers_applied<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    thread_id: &str,
    lines: &[crate::state::QueuedSteer],
) {
    if lines.is_empty() {
        return;
    }
    let request_id = state
        .llm_job
        .read()
        .as_ref()
        .map(|job| job.request_id.clone())
        .unwrap_or_default();
    for line in lines {
        let _ = app.emit(
            "llm-chat-delta",
            LlmChatDelta {
                request_id: request_id.clone(),
                thread_id: thread_id.to_string(),
                text: line.text.clone(),
                kind: "steer-applied".into(),
            },
        );
    }
}

/// Drop a steer turn that was added for a call whose text we are not keeping.
fn pop_unsent_steer(turns: &mut Vec<ChatTurn>) {
    if turns
        .last()
        .is_some_and(|turn| turn.content.contains("【追加の指示】"))
    {
        turns.pop();
    }
}

/// Record the instruction only when this call's prompt still contained it.
/// A dropped prompt leaves the queue for a later call or for the job end.
fn commit_steer_if_model_saw_it<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    thread_id: &str,
    turns: &[ChatTurn],
    steered: &[crate::state::QueuedSteer],
) {
    if steered.is_empty() {
        return;
    }
    if !turns
        .iter()
        .any(|turn| turn.content.contains("【追加の指示】"))
    {
        return;
    }
    if state.take_matching_llm_steers(steered) {
        let _ = store_steer_line(state, thread_id, steered);
        emit_steers_applied(app, state, thread_id, steered);
    }
}

fn persist_steers(state: &AppState, thread_id: &str) -> Result<(), String> {
    let lines = take_steers(state);
    if lines.is_empty() {
        return Ok(());
    }
    let row = state
        .db
        .insert_llm_message_full(
            thread_id,
            "user",
            &steer_texts(&lines).join("\n"),
            "",
            "",
            "",
            "",
            crate::db::LLM_MESSAGE_UNAPPLIED,
        )
        .map_err(|err| err.to_string())?;
    state
        .db
        .set_llm_message_created_at(&row.id, steer_created_at(&lines))
        .map_err(|err| err.to_string())?;
    Ok(())
}

/// Store the user's words and append a model turn that keeps the work so far.
/// `keep_answer` is the reply already produced, stored so it is not discarded.
fn apply_steers<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    thread_id: &str,
    turns: &mut Vec<ChatTurn>,
    keep_answer: Option<&str>,
    keep_reasoning: Option<&str>,
) -> Result<bool, String> {
    let lines = take_steers(state);
    if lines.is_empty() {
        return Ok(false);
    }
    if let Some(answer) = keep_answer {
        let answer = answer.trim();
        if !answer.is_empty() {
            let mut turn = ChatTurn::text("assistant", answer);
            if let Some(reasoning) = keep_reasoning
                .map(str::trim)
                .filter(|text| !text.is_empty())
            {
                turn.reasoning = Some(reasoning.to_string());
            }
            store_turn(&state.db, thread_id, &turn)?;
            turns.push(turn);
        }
    }
    store_steer_line(state, thread_id, &lines)?;
    turns.push(ChatTurn::text("user", steer_model_text(&lines)));
    emit_steers_applied(app, state, thread_id, &lines);
    Ok(true)
}

/// One model call per queued batch, until a call finishes with nothing new waiting.
/// A failed call leaves the instruction queued so the job end can keep it.
/// `Ok(Some)` is the revised answer. `Ok(None)` means the queued text was not applied.
async fn revise_with_pending_steers<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    settings: &crate::db::Settings,
    thread_id: &str,
    request_id: &str,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    turns: &mut Vec<ChatTurn>,
    inject_budget: usize,
    answer: &str,
    answer_tokens: &mut crate::llm::answer_metrics::AnswerTokenTally,
) -> Result<Option<String>, String> {
    let mut current = answer.to_string();
    let mut changed = false;
    loop {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(if changed { Some(current) } else { None });
        }
        let pending = state.peek_llm_steers();
        if pending.is_empty() {
            return Ok(if changed { Some(current) } else { None });
        }
        let mut call_turns = turns.clone();
        if !current.trim().is_empty() {
            call_turns.push(ChatTurn::text("assistant", &current));
        }
        call_turns.push(ChatTurn::text("user", steer_model_text(&pending)));
        crate::llm::context::fit_followup_request(&mut call_turns, inject_budget);
        emit_steer_hold(app, state, thread_id, &current);
        emit_chat_reset(app, request_id, thread_id);
        let mut thinking_off = settings.clone();
        thinking_off.llm_thinking = "off".into();
        let app_emit = app.clone();
        let req = request_id.to_string();
        let tid = thread_id.to_string();
        let streamed = llm::stream_chat(
            &thinking_off,
            &call_turns,
            Arc::clone(&cancel),
            None,
            llm::runaway_chars_for(&settings.llm_base_url),
            Some(false),
            None,
            move |kind, delta| {
                let _ = app_emit.emit(
                    "llm-chat-delta",
                    LlmChatDelta {
                        request_id: req.clone(),
                        thread_id: tid.clone(),
                        text: delta.to_string(),
                        kind: kind.to_string(),
                    },
                );
            },
        )
        .await;
        let Ok(out) = streamed else {
            return Ok(if changed { Some(current) } else { None });
        };
        if out.content.trim().is_empty() || !state.take_matching_llm_steers(&pending) {
            return Ok(if changed { Some(current) } else { None });
        }
        answer_tokens.record_outcome(&out);
        store_steer_line(state, thread_id, &pending)?;
        // A1 is stored after the steer. Tell the screen before the applied event
        // so the rewritten stream stays below the steer instead of above it.
        emit_steer_answer_after(app, state, thread_id, &current);
        emit_steers_applied(app, state, thread_id, &pending);
        if !current.trim().is_empty() {
            let previous = ChatTurn::text("assistant", &current);
            store_turn(&state.db, thread_id, &previous)?;
            turns.push(previous);
        }
        turns.push(ChatTurn::text("user", steer_model_text(&pending)));
        current = out.content;
        changed = true;
    }
}

fn push_warning(warning: &mut Option<String>, line: &str) {
    *warning = Some(match warning.take() {
        Some(prev) if !prev.is_empty() => format!("{prev} {line}"),
        _ => line.to_string(),
    });
}

#[tauri::command]
pub async fn llm_send(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    thread_id: Option<String>,
    content: String,
    web_search: Option<bool>,
    reuse: Option<bool>,
) -> Result<LlmSendResult, String> {
    llm_send_inner(
        &app,
        state.inner(),
        thread_id,
        content,
        web_search,
        reuse.unwrap_or(false),
    )
    .await
}

#[tauri::command]
pub fn llm_steer(
    state: State<'_, Arc<AppState>>,
    thread_id: String,
    content: String,
) -> Result<(), String> {
    state.push_llm_steer(&thread_id, &content)
}

async fn llm_send_inner<R: Runtime>(
    app: &AppHandle<R>,
    state: &Arc<AppState>,
    thread_id: Option<String>,
    content: String,
    web_search: Option<bool>,
    reuse: bool,
) -> Result<LlmSendResult, String> {
    let metrics = TurnMetrics::new(harness_metrics::SOURCE_CHAT);
    let result = metrics
        .scope(llm_send_turn(
            app, state, thread_id, content, web_search, reuse,
        ))
        .await;
    let outcome = match &result {
        Ok(sent) if sent.cancelled => harness_metrics::Outcome::Stopped,
        Ok(sent) if sent.error.is_some() => harness_metrics::Outcome::Error,
        Ok(_) => harness_metrics::Outcome::Ok,
        Err(err) if llm::is_cancelled_error(err) => harness_metrics::Outcome::Stopped,
        Err(_) => harness_metrics::Outcome::Error,
    };
    metrics.write(&state.data_dir, outcome);
    result
}

async fn llm_send_turn<R: Runtime>(
    app: &AppHandle<R>,
    state: &Arc<AppState>,
    thread_id: Option<String>,
    content: String,
    web_search: Option<bool>,
    reuse: bool,
) -> Result<LlmSendResult, String> {
    let web_search = web_search.unwrap_or(false);
    let content = content.trim().to_string();
    let user_text = content.clone();
    if content.is_empty() {
        return Err("メッセージが空です。".into());
    }
    if state.is_llm_busy() {
        return Err(state.llm_busy_send_error());
    }

    let mut thread = match thread_id.filter(|s| !s.trim().is_empty()) {
        Some(id) => state
            .db
            .get_llm_thread(&id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "会話が見つかりません".to_string())?,
        None => {
            let title = title_from_content(&content);
            state
                .db
                .create_llm_thread(&title, true)
                .map_err(|e| e.to_string())?
        }
    };
    state
        .db
        .set_active_llm_thread_id(Some(&thread.id))
        .map_err(|e| e.to_string())?;

    if thread.title.trim().is_empty() {
        let _ = state
            .db
            .rename_llm_thread(&thread.id, &title_from_content(&content));
    }

    // Own the busy flag before the user row is stored. A second send in the
    // probe window then fails here instead of inserting another row.
    let request_id = uuid::Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    if !state.start_llm(
        request_id.clone(),
        thread.id.clone(),
        "send",
        cancel.clone(),
    ) {
        return Err(state.llm_busy_send_error());
    }
    let state_arc = Arc::clone(state);
    let mut busy: Option<LlmBusyGuard> =
        Some(LlmBusyGuard::new(state_arc.clone(), request_id.clone()));
    harness_metrics::turn_started();

    let partial = Arc::new(Mutex::new(PartialBuf::default()));
    let mut reused_id = None;
    let user_message = if reuse {
        let existing = state
            .db
            .list_llm_messages(&thread.id)
            .map_err(|e| e.to_string())?;
        if let Some(row) = existing.iter().rev().find(|message| message.role == "user") {
            if row.content.trim() == content {
                let mut cleared = row.clone();
                if cleared.kind == crate::db::LLM_MESSAGE_UNAPPLIED
                    || cleared.kind == crate::db::LLM_MESSAGE_STEER
                {
                    state
                        .db
                        .set_llm_message_kind(&cleared.id, "")
                        .map_err(|e| e.to_string())?;
                    cleared.kind.clear();
                }
                reused_id = Some(cleared.id.clone());
                // 再送 is a new send of the same words. Refresh the stored clock so
                // 「いまから5分後」 uses this resend, and later replays keep that time.
                let now = chrono::Utc::now().timestamp();
                state
                    .db
                    .set_llm_message_created_at(&cleared.id, now)
                    .map_err(|e| e.to_string())?;
                cleared.created_at = now;
                drop_partial_answers_after(&state.db, &thread.id, &cleared.id);
                cleared
            } else {
                state
                    .db
                    .insert_llm_message(&thread.id, "user", &content)
                    .map_err(|e| e.to_string())?
            }
        } else {
            state
                .db
                .insert_llm_message(&thread.id, "user", &content)
                .map_err(|e| e.to_string())?
        }
    } else {
        state
            .db
            .insert_llm_message(&thread.id, "user", &content)
            .map_err(|e| e.to_string())?
    };

    let paste = if reused_id.is_some() {
        crate::llm::fetch_url::PasteAttachResult::default()
    } else if crate::llm::fetch_url::message_may_contain_url(&content) {
        let state_for_fetch = Arc::clone(state);
        let tid = thread.id.clone();
        let msg = content.clone();
        tokio::task::spawn_blocking(move || {
            crate::llm::fetch_url::attach_pasted_urls(&state_for_fetch, &tid, &msg)
        })
        .await
        .unwrap_or_else(|_| crate::llm::fetch_url::PasteAttachResult::default())
    } else {
        crate::llm::fetch_url::PasteAttachResult::default()
    };
    if paste.attached > 0 || !paste.failures.is_empty() {
        emit_sources_updated(&app, &thread.id);
    }
    let mut warning = paste.warning_line();

    let mut history = state
        .db
        .list_llm_messages(&thread.id)
        .map_err(|e| e.to_string())?;
    if let Some(id) = reused_id.as_deref() {
        if let Some(pos) = history.iter().position(|message| message.id == id) {
            history.truncate(pos + 1);
        }
    }
    let sources = state
        .db
        .list_llm_sources(&thread.id)
        .map_err(|e| e.to_string())?;
    let mut settings = state.settings.read().clone();
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        let kept = persist_partial_answer(
            &state.db,
            &thread.id,
            &partial,
            crate::db::LLM_MESSAGE_STOPPED,
        );
        return Ok(send_cancelled_kept(
            thread,
            user_message,
            &settings.llm_base_url,
            warning,
            kept,
        ));
    }
    harness_metrics::set_model(&settings.llm_model);
    match llm::endpoints::pin_settings_stopping(&mut settings, Some(cancel.as_ref())).await {
        Ok(()) => {
            harness_metrics::set_model(&settings.llm_model);
            llm::endpoints::remember_thread_endpoint(&thread.id, &settings.llm_base_url);
            let _ = app.emit("llm-model-pinned", thread.id.clone());
        }
        Err(message) if llm::is_cancelled_error(&message) => {
            let kept = persist_partial_answer(
                &state.db,
                &thread.id,
                &partial,
                crate::db::LLM_MESSAGE_STOPPED,
            );
            return Ok(send_cancelled_kept(
                thread,
                user_message,
                &settings.llm_base_url,
                warning,
                kept,
            ));
        }
        Err(message) => {
            let _ = app.emit(
                "llm-chat-error",
                LlmChatError {
                    request_id: request_id.clone(),
                    thread_id: thread.id.clone(),
                    message: message.clone(),
                },
            );
            busy.take().map(|mut guard| guard.finish());
            kick_pending_ocr(app, Arc::clone(state));
            let kept = persist_partial_answer(
                &state.db,
                &thread.id,
                &partial,
                crate::db::LLM_MESSAGE_INTERRUPTED,
            );
            return Ok(send_error_kept(
                thread,
                user_message,
                &settings.llm_base_url,
                &message,
                kept,
            ));
        }
    }
    let web_search_requested = web_search;
    start_context_probe(
        app,
        state,
        settings.llm_base_url.clone(),
        settings.llm_api_key.clone(),
        settings.llm_model.clone(),
    );
    let thread_scope = Some(thread.path_prefix.trim().to_string()).filter(|s| !s.is_empty());
    let paste_line = paste.system_line();
    let mut calibration =
        calibration::for_thread(&thread.id, &settings.llm_base_url, &settings.llm_model);
    let plan = plan_chat_request(
        &state,
        &settings,
        &thread,
        &content,
        web_search,
        &sources,
        paste_line.as_deref(),
        calibration,
    );
    let system = plan.system;
    let user_suffix = plan.user_suffix;
    let web_search = plan.web_search;
    let tools_schema = plan.tools_schema;
    if plan.split.is_none() {
        discard_unfitted_question(&state.db, &user_message.id, reused_id.is_some() || reuse);
        return Ok(send_error(
            thread,
            user_message,
            &settings.llm_base_url,
            crate::llm::http_error::QUESTION_DOES_NOT_FIT_ERROR,
        ));
    }
    let prompt_budget = plan.prompt_budget;
    let mut tool_budget = plan.tool_budget;
    harness_metrics::set_tool_budget(tool_budget);
    let schema_tokens = plan.schema_tokens;
    let context_limit = crate::db::effective_context_tokens(&settings) as usize;
    // Messages plus the tool allowance leave the reply reserve untouched.
    let mut inject_budget = followup_ceiling(
        calibration.window(context_limit),
        schema_tokens,
        plan.required_tokens,
    );
    // Summary keys off replayed turns and the tool schema, against 80% of the
    // meter denominator. The system prompt is on the meter only, so a longer
    // instruction does not by itself fold the thread.
    let baseline =
        summary::prepare_model_history(&history, &thread.summary, &thread.summary_through_id);
    // Judged before any trimming. A trimmed count can sit under the trigger while
    // old turns are being dropped, and they would never be summarized.
    let measure_budget = usize::MAX / 4;
    let usage = sent_usage_tokens_with_suffix(
        &system,
        &sources,
        &baseline,
        schema_tokens,
        measure_budget,
        &user_suffix,
    );
    let mut summary_now = thread.summary.clone();
    let mut through_now = thread.summary_through_id.clone();
    let mut attempt = SummaryAttempt::NotRun;
    if summary_trigger_reached(calibration.tokens(usage), context_limit) {
        let chunk_budget = summary::calibrated_request_budget(context_limit, calibration);
        let mut announced = false;
        for _ in 0..summary::SUMMARY_CHUNKS_PER_SEND {
            let Some(chunk) = summary::next_summary_chunk(
                &history,
                &sources,
                &summary_now,
                &through_now,
                chunk_budget,
            ) else {
                break;
            };
            if !announced {
                if busy.is_none()
                    && !state.start_llm(
                        request_id.clone(),
                        thread.id.clone(),
                        "send",
                        cancel.clone(),
                    )
                {
                    return Err(state.llm_busy_send_error());
                }
                if busy.is_none() {
                    busy = Some(LlmBusyGuard::new(state_arc.clone(), request_id.clone()));
                }
                let _ = app.emit(
                    "llm-chat-delta",
                    LlmChatDelta {
                        request_id: request_id.clone(),
                        thread_id: thread.id.clone(),
                        text: summary::SUMMARY_STATUS_TEXT.into(),
                        kind: "status".into(),
                    },
                );
                announced = true;
            }
            // Thinking off and tools off. The closure drops summary tokens.
            let call = summary::summary_call(&chunk.transcript);
            let app_status = app.clone();
            let req_status = request_id.clone();
            let tid_status = thread.id.clone();
            let mut last_heartbeat = std::time::Instant::now();
            let summarized = llm::stream_chat(
                &settings,
                &call.turns,
                cancel.clone(),
                None,
                llm::runaway_chars_for(&settings.llm_base_url),
                call.thinking,
                Some(call.max_tokens),
                move |kind, delta| {
                    if kind == "status" || kind == "reset" {
                        let _ = app_status.emit(
                            "llm-chat-delta",
                            LlmChatDelta {
                                request_id: req_status.clone(),
                                thread_id: tid_status.clone(),
                                text: delta.to_string(),
                                kind: kind.to_string(),
                            },
                        );
                        return;
                    }
                    let now = std::time::Instant::now();
                    if now.duration_since(last_heartbeat) < std::time::Duration::from_secs(5) {
                        return;
                    }
                    last_heartbeat = now;
                    let _ = app_status.emit(
                        "llm-chat-delta",
                        LlmChatDelta {
                            request_id: req_status.clone(),
                            thread_id: tid_status.clone(),
                            text: String::new(),
                            kind: "heartbeat".into(),
                        },
                    );
                },
            )
            .await;
            match summarized {
                Err(e) if llm::is_cancelled_error(&e) => {
                    if let Some(guard) = busy.as_mut() {
                        guard.finish();
                    }
                    kick_pending_ocr(&app, state_arc.clone());
                    let _ = state.db.delete_uncited_tool_sources(&thread.id);
                    emit_sources_updated(&app, &thread.id);
                    let thread = state
                        .db
                        .get_llm_thread(&thread.id)
                        .map_err(|err| err.to_string())?
                        .unwrap_or(thread);
                    let kept = persist_partial_answer(
                        &state.db,
                        &thread.id,
                        &partial,
                        crate::db::LLM_MESSAGE_STOPPED,
                    );
                    let _ = persist_steers(state, &thread.id);
                    return Ok(LlmSendResult {
                        thread,
                        user_message,
                        assistant_message: kept,
                        cancelled: true,
                        error: None,
                        truncated: false,
                        context_tokens: 0,
                        thinking_budget_state: budget_fields(&settings.llm_base_url).0,
                        thinking_budget_tokens: budget_fields(&settings.llm_base_url).1,
                        warning,
                        note_writes: Vec::new(),
                    });
                }
                Ok(out) => match summary::finalize_summary(&out.content) {
                    Ok(text) => {
                        if state
                            .db
                            .set_llm_thread_summary(&thread.id, &text, &chunk.through_id)
                            .is_ok()
                        {
                            summary_now = text;
                            through_now = chunk.through_id;
                            attempt = SummaryAttempt::Saved {
                                summary: summary_now.clone(),
                                through_id: through_now.clone(),
                            };
                        } else {
                            attempt = SummaryAttempt::Failed;
                            break;
                        }
                    }
                    Err(_) => {
                        attempt = SummaryAttempt::Failed;
                        break;
                    }
                },
                Err(_) => {
                    attempt = SummaryAttempt::Failed;
                    break;
                }
            }
        }
    }
    let folded = summary::fold_summary(&history, &summary_now, &through_now, attempt);
    if folded.failed {
        push_warning(&mut warning, summary::SUMMARY_FAILURE_WARNING);
    }
    thread.summary = folded.summary;
    thread.summary_through_id = folded.through_id;
    let (assembled, stats) = assemble_turns_with_suffix(
        &system,
        &sources,
        &folded.messages,
        prompt_budget,
        &user_suffix,
    );
    // A long question may clip the summary inside this request. That clip is not stored.
    if stats.question_exceeds {
        discard_unfitted_question(&state.db, &user_message.id, reused_id.is_some() || reuse);
        return Ok(send_error(
            thread,
            user_message,
            &settings.llm_base_url,
            crate::llm::http_error::QUESTION_DOES_NOT_FIT_ERROR,
        ));
    }
    let turns_for_plain = assembled.clone();
    let truncated = stats.truncated;
    let context_tokens = stats.total_tokens;
    let mut consumed: Vec<(String, i64)> = stats
        .consumed
        .iter()
        .map(|c| (c.id.clone(), c.cite_no))
        .collect();
    persist_image_group_cites(&state.db, &sources, &consumed);
    if busy.is_none() {
        if !state.start_llm(
            request_id.clone(),
            thread.id.clone(),
            "send",
            cancel.clone(),
        ) {
            return Err(state.llm_busy_send_error());
        }
        busy = Some(LlmBusyGuard::new(state_arc.clone(), request_id.clone()));
    }
    let mut busy = busy.expect("llm send owns the busy guard");

    let send_started = std::time::Instant::now();
    let mut answer_tokens = crate::llm::answer_metrics::AnswerTokenTally::default();
    let mut use_tools = true;
    // After the tool-result budget is spent, keep the same schema and allow only
    // finishing tools for a few more rounds.
    let mut closing_phase = false;
    let mut post_budget_rounds = 0usize;
    let mut stop_reason = "normal";
    let mut retried_without_tools = false;
    let mut phantom_retried = false;
    let mut unclosed_call_retried = false;
    let mut unclosed_tool_notice = false;
    let mut rounds = 0usize;
    let mut model_rounds = 0usize;
    // A tool round, a saved file, or a note write. A short report is then a finished answer.
    let mut produced_work = false;
    let mut law_calls = 0usize;
    let mut verified_cites: Vec<crate::statute::VerifiedCite> = Vec::new();
    let max_rounds = tools::max_tool_rounds(settings.llm_max_tool_rounds);
    let unlimited_rounds = max_rounds == 0;
    let mut current_turns = assembled;
    let send_start = current_turns.len();
    let mut source_turn_injected = false;
    // In-turn tool results spend the allowance left after the attachment excerpt.
    let mut tool_used = 0usize;
    let mut wrote_note_ids: Vec<String> = Vec::new();
    let mut removed_keeps: std::collections::HashMap<String, std::collections::HashSet<String>> =
        std::collections::HashMap::new();
    // Reads executed in this send. A write may use one only after a later model call
    // has already received the full result.
    let mut this_send_reads: Vec<ThisSendRead> = Vec::new();
    // Set after a vision model rejects the image. Further look_image calls
    // return the same text and do not send the pixels again. Page images
    // attached after an Office save use the same flag.
    let mut vision_blocked = false;
    let mut page_attachments: u32 = 0;
    let mut pending_page_checks: Vec<PendingPageCheck> = Vec::new();
    let mut created_this_send: Vec<String> = Vec::new();
    let hit_memory = Arc::new(parking_lot::Mutex::new(tools::SendHitMemory::default()));
    let mut deleted_for_reply: Vec<String> = Vec::new();
    let mut deleted_now: Vec<String> = Vec::new();
    let mut show_pick: Option<ShowPick> = None;
    let mut later_image_skip = crate::llm::office_check::LaterImageSkip::None;
    let mut later_image_reason = String::new();
    let mut final_reasoning = String::new();
    let mut final_finish_reason = String::new();
    let mut round_limit_final = false;
    let mut round_limit_aside: Option<String> = None;
    let mut empty_reply = false;
    // Once a cut answers, later passes in this turn stay thinking-off.
    let mut cut_hold = llm::thinking::CutHold::default();
    // First answer kept when a phantom retry comes back empty.
    let mut phantom_fallback: Option<PhantomOriginal> = None;
    // Cut answer kept when a later phantom retry fails.
    let mut recovered_cut: Option<RecoveredCut> = None;
    let mut kept_source_ids: Option<std::collections::HashSet<String>> = None;
    let mut result_text;
    let mut hinted_ids = state.db.thread_hint_ids(&thread.id).unwrap_or_default();
    let mut hints_to_claim: Vec<&'static str> = Vec::new();

    loop {
        tokio::task::yield_now().await;
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            abandon_page_checks(
                &state.db,
                &mut current_turns,
                send_start,
                &mut pending_page_checks,
                &crate::llm::office_check::not_checked_line("送信が中断されました"),
            )?;
            busy.finish();
            kick_pending_ocr(app, Arc::clone(state));
            let _ = state.db.delete_uncited_tool_sources(&thread.id);
            emit_sources_updated(app, &thread.id);
            let thread = state
                .db
                .get_llm_thread(&thread.id)
                .map_err(|err| err.to_string())?
                .unwrap_or(thread);
            let kept = persist_partial_answer(
                &state.db,
                &thread.id,
                &partial,
                crate::db::LLM_MESSAGE_STOPPED,
            );
            let _ = persist_steers(state, &thread.id);
            harness_metrics::set_tool_used(tool_used);
            harness_metrics::set_post_budget_rounds(post_budget_rounds as u32);
            harness_metrics::set_stop_reason("cancelled");
            return Ok(LlmSendResult {
                thread,
                user_message,
                assistant_message: kept,
                cancelled: true,
                error: None,
                truncated,
                context_tokens,
                thinking_budget_state: budget_fields(&settings.llm_base_url).0,
                thinking_budget_tokens: budget_fields(&settings.llm_base_url).1,
                warning,
                note_writes: note_write_notices(state.as_ref(), &wrote_note_ids),
            });
        }
        if apply_steers(app, state, &thread.id, &mut current_turns, None, None)? {
            clear_partial(&partial);
        }
        if cut_hold.tools_off {
            use_tools = false;
        }
        if closing_phase && post_budget_rounds >= tools::MAX_POST_BUDGET_ROUNDS {
            use_tools = false;
        }
        // Budget exhaustion on the last allowed round matches main: one tool-less
        // answer, no round-limit notice. The log stays tool_budget.
        if closing_phase && !unlimited_rounds && rounds >= max_rounds {
            use_tools = false;
            if !source_turn_injected {
                let all = state.db.list_llm_sources(&thread.id).unwrap_or_default();
                source_turn_injected = inject_final_source_turn(
                    &mut current_turns,
                    &all,
                    &consumed,
                    true,
                    inject_budget,
                );
            }
            if !source_turn_injected {
                current_turns.push(ChatTurn::text("user", STOP_TOOLS_HINT));
                source_turn_injected = true;
            }
        }
        if use_tools && !unlimited_rounds && rounds >= max_rounds {
            // One answer from what this turn already collected. No further tool calls.
            use_tools = false;
            round_limit_final = true;
            stop_reason = "round_limit";
            if !source_turn_injected {
                let all = state.db.list_llm_sources(&thread.id).unwrap_or_default();
                source_turn_injected = inject_final_source_turn(
                    &mut current_turns,
                    &all,
                    &consumed,
                    true,
                    inject_budget,
                );
            }
            if !source_turn_injected {
                current_turns.push(ChatTurn::text("user", STOP_TOOLS_HINT));
                source_turn_injected = true;
            }
            crate::llm::office_check::set_page_image_action(&mut current_turns, false);
            emit_chat_reset(&app, &request_id, &thread.id);
            clear_partial(&partial);
            continue;
        }
        let with_tools = use_tools;
        if model_rounds > 0 {
            crate::llm::context::fit_followup_request(&mut current_turns, inject_budget);
            tools::sync_hit_memory_with_turns(&hit_memory, &current_turns);
        }
        let turns_now = current_turns.clone();
        let mut bridge_retried = false;
        let mut capped = false;
        let thinking_on = llm::thinking::thinking_enabled(&settings) && !cut_hold.thinking_off;
        let mut cut = cut_hold.next_cut(thinking_on, with_tools);
        let mut thinking_off_settings = None;
        // The round-start flag stays true when stage 2 drops tools mid-round.
        // This follows the request that actually produced the response.
        let mut tools_sent;
        let outcome = loop {
            let app2 = app.clone();
            let req = request_id.clone();
            let tid = thread.id.clone();
            let request = cut.request();
            tools_sent = request.tools;
            let call_settings: &crate::db::Settings = if request.thinking_off {
                thinking_off_settings.get_or_insert_with(|| {
                    let mut off = settings.clone();
                    off.llm_thinking = "off".into();
                    off
                })
            } else {
                &settings
            };
            let schema = &tools_schema;
            let partial_delta = Arc::clone(&partial);
            let streamed = llm::stream_chat(
                call_settings,
                &turns_now,
                cancel.clone(),
                if request.tools { Some(schema) } else { None },
                llm::runaway_chars_for(&settings.llm_base_url),
                None,
                None,
                move |kind, delta| {
                    emit_send_delta(&app2, &req, &tid, &partial_delta, kind, delta);
                },
            )
            .await;
            match &streamed {
                Err(e) if e == llm::thinking::THINKING_BRIDGE_ERROR && !bridge_retried => {
                    bridge_retried = true;
                    emit_chat_reset(&app, &request_id, &thread.id);
                    clear_partial(&partial);
                    continue;
                }
                Err(e) if e == llm::thinking::THINKING_BRIDGE_ERROR => {
                    break Err(llm::thinking::thinking_bridge_error());
                }
                _ => {}
            }
            let reply = cut_reply(&streamed);
            if reply == llm::thinking::CutReply::OverCap {
                capped = true;
                harness_metrics::thinking_cut();
            }
            let step = if cut.in_recovery() || matches!(reply, llm::thinking::CutReply::OverCap) {
                cut.observe(reply)
            } else {
                llm::thinking::CutStep::Pass
            };
            match step {
                llm::thinking::CutStep::Pass => break streamed,
                llm::thinking::CutStep::Again(_) => {
                    // The cap stopped this thinking stream. Ask again from the
                    // materials already in the turn. This is not a tool round.
                    emit_chat_reset(&app, &request_id, &thread.id);
                    clear_partial(&partial);
                    continue;
                }
                llm::thinking::CutStep::Answer { tools } => {
                    let asked_for_tools =
                        request.tools && reply == llm::thinking::CutReply::NeedsTools;
                    cut_hold.observe_answer(tools, asked_for_tools);
                    if capped && asked_for_tools {
                        harness_metrics::thinking_cut_tool_recovered();
                    }
                    if !tools {
                        use_tools = false;
                        if capped {
                            stop_reason = "thinking_cut";
                        }
                    }
                    break streamed;
                }
                llm::thinking::CutStep::Stop { over_cap: true } => {
                    stop_reason = "thinking_cut";
                    let err = streamed.as_ref().err().map(String::as_str).unwrap_or("");
                    break Err(llm::thinking::finish_runaway(err));
                }
                llm::thinking::CutStep::Stop { over_cap: false } => break streamed,
            }
        };

        match outcome {
            Err(e) if llm::is_cancelled_error(&e) => {
                abandon_page_checks(
                    &state.db,
                    &mut current_turns,
                    send_start,
                    &mut pending_page_checks,
                    &crate::llm::office_check::not_checked_line("送信が中断されました"),
                )?;
                busy.finish();
                kick_pending_ocr(&app, state_arc.clone());
                let _ = state.db.delete_uncited_tool_sources(&thread.id);
                emit_sources_updated(&app, &thread.id);
                let thread = state
                    .db
                    .get_llm_thread(&thread.id)
                    .map_err(|e| e.to_string())?
                    .unwrap_or(thread);
                let kept = persist_partial_answer(
                    &state.db,
                    &thread.id,
                    &partial,
                    crate::db::LLM_MESSAGE_STOPPED,
                );
                let _ = persist_steers(state, &thread.id);
                harness_metrics::set_tool_used(tool_used);
                harness_metrics::set_post_budget_rounds(post_budget_rounds as u32);
                harness_metrics::set_stop_reason("cancelled");
                return Ok(LlmSendResult {
                    thread,
                    user_message,
                    assistant_message: kept,
                    cancelled: true,
                    error: None,
                    truncated,
                    context_tokens,
                    thinking_budget_state: budget_fields(&settings.llm_base_url).0,
                    thinking_budget_tokens: budget_fields(&settings.llm_base_url).1,
                    warning,
                    note_writes: note_write_notices(state.as_ref(), &wrote_note_ids),
                });
            }
            Err(e)
                if crate::llm::office_check::resend_without_page_images(&e)
                    && turns_now.iter().any(|turn| !turn.images.is_empty())
                    && crate::llm::office_check::release_page_images(&mut current_turns) =>
            {
                if e == crate::llm::http_error::VISION_UNSUPPORTED_ERROR {
                    vision_blocked = true;
                    crate::llm::office_check::remember_vision_unsupported(
                        &settings.llm_base_url,
                        &settings.llm_model,
                    );
                }
                let (line, next_later) = if e == crate::llm::http_error::VISION_UNSUPPORTED_ERROR {
                    (
                        crate::llm::office_check::not_checked_line(
                            "このモデルは画像を確認できません",
                        ),
                        crate::llm::office_check::LaterImageSkip::None,
                    )
                } else if e == crate::llm::http_error::CONTEXT_TOO_LONG_ERROR {
                    (
                        crate::llm::office_check::not_checked_line(
                            "会話が長く、画像を付けて送れませんでした",
                        ),
                        crate::llm::office_check::LaterImageSkip::ContextTooLong,
                    )
                } else {
                    let reason = crate::llm::office_check::failure_reason(&e);
                    later_image_reason = reason.to_string();
                    (
                        crate::llm::office_check::not_checked_line(reason),
                        crate::llm::office_check::LaterImageSkip::Rejected,
                    )
                };
                abandon_page_checks(
                    &state.db,
                    &mut current_turns,
                    send_start,
                    &mut pending_page_checks,
                    &line,
                )?;
                later_image_skip = next_later;
                emit_chat_reset(&app, &request_id, &thread.id);
                clear_partial(&partial);
                continue;
            }
            Err(e) if round_limit_final => {
                if turns_now.iter().any(|turn| !turn.images.is_empty()) {
                    abandon_page_checks(
                        &state.db,
                        &mut current_turns,
                        send_start,
                        &mut pending_page_checks,
                        &crate::llm::office_check::not_checked_line(
                            &crate::llm::office_check::failure_reason(&e),
                        ),
                    )?;
                }
                if let Some(kept) = take_kept_answer(&mut phantom_fallback, &mut recovered_cut) {
                    final_reasoning = kept.reasoning;
                    result_text = kept.content;
                    kept_source_ids = Some(kept.source_ids);
                    round_limit_aside = Some(tools::tool_round_limit_short_notice(max_rounds));
                } else {
                    let finished = tools::round_limit_failure(max_rounds, &e);
                    result_text = finished.text;
                    round_limit_aside = finished.notice;
                }
                if apply_steers(
                    app,
                    state,
                    &thread.id,
                    &mut current_turns,
                    Some(result_text.as_str()),
                    Some(final_reasoning.as_str()),
                )? {
                    clear_partial(&partial);
                    continue;
                }
                break;
            }
            Err(e)
                if recovered_cut_to_keep(&recovered_cut).is_some()
                    || phantom_fallback.is_some() =>
            {
                if turns_now.iter().any(|turn| !turn.images.is_empty()) {
                    abandon_page_checks(
                        &state.db,
                        &mut current_turns,
                        send_start,
                        &mut pending_page_checks,
                        &crate::llm::office_check::not_checked_line(
                            &crate::llm::office_check::failure_reason(&e),
                        ),
                    )?;
                }
                // A later phantom retry failed. Keep the cut answer,
                // and only the sources that existed when it was written.
                if let Some(kept) = take_kept_answer(&mut phantom_fallback, &mut recovered_cut) {
                    final_reasoning = kept.reasoning;
                    result_text = kept.content;
                    kept_source_ids = Some(kept.source_ids);
                } else {
                    final_reasoning = String::new();
                    result_text = String::new();
                }
                if apply_steers(
                    app,
                    state,
                    &thread.id,
                    &mut current_turns,
                    Some(result_text.as_str()),
                    Some(final_reasoning.as_str()),
                )? {
                    clear_partial(&partial);
                    continue;
                }
                break;
            }
            Err(e)
                if use_tools && !retried_without_tools && llm::is_tools_unsupported_error(&e) =>
            {
                if turns_now.iter().any(|turn| !turn.images.is_empty()) {
                    abandon_page_checks(
                        &state.db,
                        &mut current_turns,
                        send_start,
                        &mut pending_page_checks,
                        &crate::llm::office_check::not_checked_line(
                            "このモデルは画像を確認できません",
                        ),
                    )?;
                }
                use_tools = false;
                retried_without_tools = true;
                warning = Some(match warning.take() {
                    Some(prev) => format!(
                        "{prev} このモデルはインデックス検索とノート編集のツールに対応していません。検索窓から出典を送ってください。"
                    ),
                    None => {
                        "このモデルはインデックス検索とノート編集のツールに対応していません。検索窓から出典を送ってください。"
                            .into()
                    }
                });
                current_turns = turns_for_plain.clone();
                clear_partial(&partial);
                continue;
            }
            Err(e) => {
                let e = llm::endpoints::failure_for_pinned_job(&settings, &e);
                abandon_page_checks(
                    &state.db,
                    &mut current_turns,
                    send_start,
                    &mut pending_page_checks,
                    &crate::llm::office_check::not_checked_line(
                        &crate::llm::office_check::failure_reason(&e),
                    ),
                )?;
                busy.finish();
                kick_pending_ocr(&app, state_arc.clone());
                let _ = state.db.delete_uncited_tool_sources(&thread.id);
                emit_sources_updated(&app, &thread.id);
                let _ = app.emit(
                    "llm-chat-error",
                    LlmChatError {
                        request_id,
                        thread_id: thread.id.clone(),
                        message: e.clone(),
                    },
                );
                let thread = state
                    .db
                    .get_llm_thread(&thread.id)
                    .map_err(|err| err.to_string())?
                    .unwrap_or(thread);
                let kept = persist_partial_answer(
                    &state.db,
                    &thread.id,
                    &partial,
                    crate::db::LLM_MESSAGE_INTERRUPTED,
                );
                harness_metrics::set_tool_used(tool_used);
                harness_metrics::set_post_budget_rounds(post_budget_rounds as u32);
                harness_metrics::set_stop_reason(if llm::thinking::is_runaway_thinking_error(&e) {
                    "thinking_cut"
                } else {
                    "error"
                });
                return Ok(LlmSendResult {
                    thread,
                    user_message,
                    assistant_message: kept,
                    cancelled: false,
                    error: Some(e),
                    truncated,
                    context_tokens,
                    thinking_budget_state: budget_fields(&settings.llm_base_url).0,
                    thinking_budget_tokens: budget_fields(&settings.llm_base_url).1,
                    warning,
                    note_writes: note_write_notices(state.as_ref(), &wrote_note_ids),
                });
            }
            Ok(out) => {
                answer_tokens.record_outcome(&out);
                calibration.observe(
                    out.prompt_tokens,
                    &turns_now,
                    if tools_sent { schema_tokens } else { 0 },
                );
                calibration::remember(
                    &thread.id,
                    &settings.llm_base_url,
                    &settings.llm_model,
                    calibration,
                );
                inject_budget = followup_ceiling(
                    calibration.window(context_limit),
                    schema_tokens,
                    plan.required_tokens,
                );
                if turns_now.iter().any(|turn| !turn.images.is_empty()) {
                    confirm_page_checks(
                        &state.db,
                        &mut current_turns,
                        send_start,
                        &mut pending_page_checks,
                    )?;
                    // The model has seen these pixels. Later rounds of this send
                    // keep the result line and do not send the images again.
                    crate::llm::office_check::drop_consumed_page_images(&mut current_turns);
                }
                let source_ids = state
                    .db
                    .list_llm_sources(&thread.id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|row| row.id)
                    .collect();
                // Reasoning-only calls on a request that sent no tools are not a tool turn.
                let acts_as_tool_call = !out.tool_calls.is_empty()
                    && (tools_sent || out.tool_calls_from_content_or_structured);
                let cut_call = out.unclosed_tool_call && tools_sent && out.tool_calls.is_empty();
                // The one retry was already used. The reply is saved with the notice as is.
                let cut_again = cut_call && unclosed_call_retried;
                if !cut_again {
                    remember_recovered_cut(
                        &mut recovered_cut,
                        cut_hold.thinking_off,
                        &out.content,
                        &out.reasoning,
                        acts_as_tool_call,
                        source_ids,
                    );
                }
                let stripped_without_tools = acts_as_tool_call && !tools_sent;
                let answer_body = if stripped_without_tools {
                    ""
                } else {
                    out.content.trim()
                };
                if round_limit_final {
                    if answer_body.is_empty() {
                        if let Some(kept) =
                            take_kept_answer(&mut phantom_fallback, &mut recovered_cut)
                        {
                            final_reasoning = kept.reasoning;
                            result_text = kept.content;
                            kept_source_ids = Some(kept.source_ids);
                            round_limit_aside =
                                Some(tools::tool_round_limit_short_notice(max_rounds));
                        } else {
                            let finished = tools::round_limit_answer(None, max_rounds);
                            result_text = finished.text;
                            round_limit_aside = finished.notice;
                        }
                    } else {
                        let finished = tools::round_limit_answer(Some(answer_body), max_rounds);
                        if finished.notice.is_some() {
                            final_reasoning = out.reasoning;
                            final_finish_reason = out.finish_reason.clone();
                        }
                        result_text = finished.text;
                        round_limit_aside = finished.notice;
                    }
                    if apply_steers(
                        app,
                        state,
                        &thread.id,
                        &mut current_turns,
                        Some(result_text.as_str()),
                        Some(final_reasoning.as_str()),
                    )? {
                        clear_partial(&partial);
                        continue;
                    }
                    break;
                }
                if stripped_without_tools {
                    if let Some(kept) = take_kept_answer(&mut phantom_fallback, &mut recovered_cut)
                    {
                        final_reasoning = kept.reasoning;
                        result_text = kept.content;
                        kept_source_ids = Some(kept.source_ids);
                    } else {
                        empty_reply = true;
                        final_reasoning = out.reasoning;
                        final_finish_reason = out.finish_reason.clone();
                        result_text = silent_end_notice(&out.finish_reason);
                    }
                    if apply_steers(
                        app,
                        state,
                        &thread.id,
                        &mut current_turns,
                        Some(result_text.as_str()),
                        Some(final_reasoning.as_str()),
                    )? {
                        clear_partial(&partial);
                        continue;
                    }
                    break;
                }
                if tools_sent
                    && llm::thinking::thinking_enabled(&settings)
                    && !out.request_id.is_empty()
                {
                    let _ = llm::refresh_thinking_budget(&settings, Some(&out.request_id)).await;
                }
                if cut_call && !unclosed_call_retried {
                    unclosed_call_retried = true;
                    current_turns.extend(llm::unclosed_tool_call_retry_turns(&out.content));
                    emit_chat_reset(&app, &request_id, &thread.id);
                    clear_partial(&partial);
                    continue;
                }
                // Leave before the phantom-cite retry, which would replace the notice.
                if cut_again {
                    final_reasoning = out.reasoning;
                    final_finish_reason = out.finish_reason.clone();
                    let mut said = out.content.trim_end().to_string();
                    if said.is_empty() {
                        if let Some(kept) =
                            take_kept_answer(&mut phantom_fallback, &mut recovered_cut)
                        {
                            said = kept.content;
                            final_reasoning = kept.reasoning;
                            kept_source_ids = Some(kept.source_ids);
                        }
                    }
                    let notice_only = said.is_empty();
                    result_text = if notice_only {
                        llm::UNCLOSED_TOOL_CALL_NOTICE.into()
                    } else {
                        format!("{said}\n\n{}", llm::UNCLOSED_TOOL_CALL_NOTICE)
                    };
                    if apply_steers(
                        app,
                        state,
                        &thread.id,
                        &mut current_turns,
                        Some(result_text.as_str()),
                        Some(final_reasoning.as_str()),
                    )? {
                        clear_partial(&partial);
                        continue;
                    }
                    empty_reply = notice_only;
                    unclosed_tool_notice = true;
                    break;
                }
                if use_tools && !out.tool_calls.is_empty() {
                    harness_metrics::tool_round();
                    let tool_timer = harness_metrics::ToolTimer::start();
                    produced_work = true;
                    let names: Vec<&str> = out
                        .tool_calls
                        .iter()
                        .map(|call| call.name.as_str())
                        .collect();
                    model_rounds += 1;
                    if tools::counts_toward_tool_round(&names) {
                        rounds += 1;
                    }
                    let law_only =
                        !names.is_empty() && names.iter().all(|name| *name == tools::TOOL_LAW);
                    let tool_calls_json = serde_json::json!(out
                        .tool_calls
                        .iter()
                        .enumerate()
                        .map(|(i, c)| serde_json::json!({
                            "id": c.id,
                            "type": "function",
                            "index": i,
                            "function": {
                                "name": c.name,
                                "arguments": llm::tool_args::history_arguments(&c.arguments)
                            }
                        }))
                        .collect::<Vec<_>>());
                    let reasoning = {
                        let r = out.reasoning.trim();
                        if r.is_empty() {
                            None
                        } else {
                            Some(cap_chars(r, REASONING_CARRY_CAP))
                        }
                    };
                    let assistant_turn = ChatTurn {
                        role: "assistant".into(),
                        content: out.content,
                        name: None,
                        tool_call_id: None,
                        tool_calls: Some(tool_calls_json),
                        reasoning,
                        images: Vec::new(),
                    };
                    store_turn(&state.db, &thread.id, &assistant_turn)?;
                    current_turns.push(assistant_turn);
                    // Never promise tool results more than the next request can
                    // hold, or a whole note that fit would be dropped again.
                    tool_budget = plan.tool_budget.min(tool_used.saturating_add(tool_room(
                        &current_turns,
                        inject_budget,
                        out.tool_calls.len(),
                    )));
                    let mut read_url_in_round = 0usize;
                    let mut cancel_tools = false;
                    let round_started = std::time::Instant::now();
                    let tool_used_at_round_start = tool_used;
                    let mut round_tools: Vec<String> = Vec::new();
                    let mut round_query_counts: Vec<u32> = Vec::new();
                    let mut round_result_codes: Vec<String> = Vec::new();
                    let mut round_hits_new = 0u32;
                    let mut round_hits_seen = 0u32;
                    // Page images follow every tool result of this round, so the
                    // tool replies stay contiguous for local servers.
                    let mut page_turns: Vec<crate::llm::office_check::QueuedPages> = Vec::new();
                    let mut office_saved = false;
                    let tool_call_list = out.tool_calls.clone();
                    let mut parallel_prefetch: Vec<Option<ToolExec>> =
                        vec![None; tool_call_list.len()];
                    let delegate_gate = crate::llm::subagent::new_turn_gate();
                    let mut delegate_done: std::collections::HashMap<
                        usize,
                        crate::llm::subagent::DelegateOutcome,
                    > = std::collections::HashMap::new();
                    for (parallel_index, tc) in tool_call_list.clone().into_iter().enumerate() {
                        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                            cancel_tools = true;
                        }
                        if !cancel_tools
                            && parallel_prefetch[parallel_index].is_none()
                            && tools::tool_may_run_in_parallel(&tc.name)
                        {
                            let names: Vec<&str> = tool_call_list
                                .iter()
                                .map(|call| call.name.as_str())
                                .collect();
                            let mut end =
                                tools::consecutive_parallel_read_end(&names, parallel_index);
                            if closing_phase {
                                let mut allowed_end = parallel_index;
                                while allowed_end < end
                                    && tools::tool_allowed_after_budget(names[allowed_end])
                                {
                                    allowed_end += 1;
                                }
                                end = allowed_end;
                            }
                            if end - parallel_index >= 2 {
                                let read_stamps =
                                    stamps_granted_for_write(&turns_now, &this_send_reads);
                                let gate = Arc::new(tools::SourceCommitGate::new());
                                let futs: Vec<_> = (parallel_index..end)
                                    .map(|slot| {
                                        let call = &tool_call_list[slot];
                                        execute_tool_off_runtime(
                                            Arc::clone(&state_arc),
                                            thread.id.clone(),
                                            call.name.clone(),
                                            call.arguments.clone(),
                                            thread_scope.clone(),
                                            web_search,
                                            request_id.clone(),
                                            read_stamps.clone(),
                                            Some(Arc::clone(&hit_memory)),
                                            Some((Arc::clone(&gate), slot - parallel_index)),
                                        )
                                    })
                                    .collect();
                                let execs = futures_util::future::join_all(futs).await;
                                if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                                    cancel_tools = true;
                                } else {
                                    for (offset, exec) in execs.into_iter().enumerate() {
                                        parallel_prefetch[parallel_index + offset] = Some(exec);
                                    }
                                }
                            }
                        }
                        if !cancel_tools
                            && parallel_prefetch[parallel_index].is_none()
                            && tc.name == crate::llm::subagent::TOOL_DELEGATE
                            && !delegate_done.contains_key(&parallel_index)
                            && (!closing_phase || tools::tool_allowed_after_budget(&tc.name))
                        {
                            let mut batch = vec![(parallel_index, tc.arguments.clone())];
                            if crate::llm::subagent::delegate_is_research(&tc.arguments) {
                                let mut next = parallel_index + 1;
                                while next < tool_call_list.len()
                                    && tool_call_list[next].name
                                        == crate::llm::subagent::TOOL_DELEGATE
                                    && crate::llm::subagent::delegate_is_research(
                                        &tool_call_list[next].arguments,
                                    )
                                {
                                    batch.push((next, tool_call_list[next].arguments.clone()));
                                    next += 1;
                                }
                            }
                            let live = state.settings.read().clone();
                            let rows = crate::llm::subagent::run_delegates_with_gate(
                                Some(app),
                                Arc::clone(&state_arc),
                                &live,
                                &thread.id,
                                thread_scope.as_deref(),
                                web_search,
                                &request_id,
                                cancel.clone(),
                                Arc::clone(&delegate_gate),
                                &batch,
                            )
                            .await;
                            for (index, outcome) in rows {
                                delegate_done.insert(index, outcome);
                            }
                        }
                        if cancel_tools {
                            if tc.name == crate::llm::subagent::TOOL_DELEGATE {
                                if let Some(outcome) = delegate_done.get(&parallel_index).cloned() {
                                    apply_delegate_outcome(
                                        &app,
                                        state.as_ref(),
                                        &thread.id,
                                        &mut consumed,
                                        &mut wrote_note_ids,
                                        &mut created_this_send,
                                        &mut deleted_now,
                                        &mut verified_cites,
                                        &outcome,
                                    );
                                    let content =
                                        fit_tool_text(outcome.exec.content, tool_budget, tool_used);
                                    tool_used += estimate_tokens(&content);
                                    push_tool_turn(
                                        &state.db,
                                        &thread.id,
                                        &mut current_turns,
                                        &tc.name,
                                        &tc.id,
                                        content,
                                    )?;
                                    record_round_metrics(
                                        &mut round_tools,
                                        &mut round_query_counts,
                                        &mut round_result_codes,
                                        &mut round_hits_new,
                                        &mut round_hits_seen,
                                        &tc.name,
                                        &tc.arguments,
                                        "err_runtime",
                                        0,
                                        0,
                                    );
                                    continue;
                                }
                            }
                            let content =
                                fit_tool_text("中断しました。".into(), tool_budget, tool_used);
                            tool_used += estimate_tokens(&content);
                            push_tool_turn(
                                &state.db,
                                &thread.id,
                                &mut current_turns,
                                &tc.name,
                                &tc.id,
                                content,
                            )?;
                            record_round_metrics(
                                &mut round_tools,
                                &mut round_query_counts,
                                &mut round_result_codes,
                                &mut round_hits_new,
                                &mut round_hits_seen,
                                &tc.name,
                                &tc.arguments,
                                "err_runtime",
                                0,
                                0,
                            );
                            continue;
                        }
                        if closing_phase && !tools::tool_allowed_after_budget(&tc.name) {
                            let content = tools::BUDGET_RESEARCH_REFUSAL.to_string();
                            tool_used += estimate_tokens(&content);
                            record_round_metrics(
                                &mut round_tools,
                                &mut round_query_counts,
                                &mut round_result_codes,
                                &mut round_hits_new,
                                &mut round_hits_seen,
                                &tc.name,
                                &tc.arguments,
                                "blocked_budget",
                                0,
                                0,
                            );
                            push_tool_turn(
                                &state.db,
                                &thread.id,
                                &mut current_turns,
                                &tc.name,
                                &tc.id,
                                content,
                            )?;
                            continue;
                        }
                        if tc.name == tools::TOOL_LOOK_IMAGE && vision_blocked {
                            let content = fit_tool_text(
                                tools::look_image_failure(
                                    crate::llm::http_error::VISION_UNSUPPORTED_ERROR,
                                ),
                                tool_budget,
                                tool_used,
                            );
                            tool_used += estimate_tokens(&content);
                            push_tool_turn(
                                &state.db,
                                &thread.id,
                                &mut current_turns,
                                &tc.name,
                                &tc.id,
                                content,
                            )?;
                            record_round_metrics(
                                &mut round_tools,
                                &mut round_query_counts,
                                &mut round_result_codes,
                                &mut round_hits_new,
                                &mut round_hits_seen,
                                &tc.name,
                                &tc.arguments,
                                "err_runtime",
                                0,
                                0,
                            );
                            continue;
                        }
                        if tc.name == tools::TOOL_LAW && law_calls >= tools::MAX_LAW_CALLS {
                            let content = fit_tool_text(
                                tools::law_call_limit_message().to_string(),
                                tool_budget,
                                tool_used,
                            );
                            tool_used += estimate_tokens(&content);
                            record_round_metrics(
                                &mut round_tools,
                                &mut round_query_counts,
                                &mut round_result_codes,
                                &mut round_hits_new,
                                &mut round_hits_seen,
                                &tc.name,
                                &tc.arguments,
                                "err_bad_args",
                                0,
                                0,
                            );
                            let tool_turn = ChatTurn {
                                role: "tool".into(),
                                content,
                                name: Some(tc.name),
                                tool_call_id: Some(tc.id),
                                tool_calls: None,
                                reasoning: None,
                                images: Vec::new(),
                            };
                            store_turn(&state.db, &thread.id, &tool_turn)?;
                            current_turns.push(tool_turn);
                            continue;
                        }
                        if tc.name == tools::TOOL_LAW {
                            law_calls += 1;
                        }
                        let hint = if web_search && tc.name == tools::TOOL_SEARCH {
                            "search_index / search_web…".to_string()
                        } else {
                            format!("{}…", tc.name)
                        };
                        emit_send_delta(app, &request_id, &thread.id, &partial, "tool", &hint);
                        if tc.name == tools::TOOL_READ_URL
                            && read_url_in_round >= tools::MAX_READ_URL_PER_ROUND
                        {
                            let content = fit_tool_text(
                                "一度に読める URL は 2 件までです。必要なものから順に read_url してください。"
                                    .into(),
                                tool_budget,
                                tool_used,
                            );
                            tool_used += estimate_tokens(&content);
                            record_round_metrics(
                                &mut round_tools,
                                &mut round_query_counts,
                                &mut round_result_codes,
                                &mut round_hits_new,
                                &mut round_hits_seen,
                                &tc.name,
                                &tc.arguments,
                                "err_bad_args",
                                0,
                                0,
                            );
                            let tool_turn = ChatTurn {
                                role: "tool".into(),
                                content,
                                name: Some(tc.name),
                                tool_call_id: Some(tc.id),
                                tool_calls: None,
                                reasoning: None,
                                images: Vec::new(),
                            };
                            store_turn(&state.db, &thread.id, &tool_turn)?;
                            current_turns.push(tool_turn);
                            continue;
                        }
                        if tc.name == tools::TOOL_READ_URL {
                            read_url_in_round += 1;
                        }
                        let read_stamps = stamps_granted_for_write(&turns_now, &this_send_reads);
                        let mut delegate_outcome: Option<crate::llm::subagent::DelegateOutcome> =
                            None;
                        let run = if let Some(exec) = parallel_prefetch[parallel_index].clone() {
                            ToolRun::Done(exec)
                        } else if tc.name == crate::llm::subagent::TOOL_DELEGATE {
                            let outcome = delegate_done
                                .get(&parallel_index)
                                .cloned()
                                .unwrap_or_else(|| crate::llm::subagent::DelegateOutcome {
                                    exec: ToolExec::text(
                                        "サブエージェントを実行できませんでした。",
                                    ),
                                    created_files: Vec::new(),
                                    wrote_note_ids: Vec::new(),
                                    notices: Vec::new(),
                                    cancelled: false,
                                    failed: false,
                                    concurrency_failed: false,
                                    verified_cites: Vec::new(),
                                });
                            let exec = outcome.exec.clone();
                            delegate_outcome = Some(outcome);
                            ToolRun::Done(exec)
                        } else if tc.name == tools::TOOL_LOOK_IMAGE {
                            let parsed =
                                llm::tool_args::parse_tool_arguments(&tc.name, &tc.arguments);
                            match parsed {
                                Err(message) => ToolRun::Done(ToolExec::text(message)),
                                Ok(mut args) => {
                                    let ignored = llm::tool_args::check_keys(&tc.name, &mut args)
                                        .ok()
                                        .flatten();
                                    let sources =
                                        state.db.list_llm_sources(&thread.id).unwrap_or_default();
                                    let run =
                                        match tools::resolve_indexed_scan_look(&sources, &args) {
                                            Ok(None) => {
                                                run_look_image(
                                                    Some(app),
                                                    &request_id,
                                                    state_arc.clone(),
                                                    thread.id.clone(),
                                                    tc.arguments.clone(),
                                                    cancel.clone(),
                                                    settings.clone(),
                                                )
                                                .await
                                            }
                                            _ => {
                                                run_indexed_scan_look(
                                                    Some(app),
                                                    &request_id,
                                                    state_arc.clone(),
                                                    thread.id.clone(),
                                                    tc.arguments.clone(),
                                                    cancel.clone(),
                                                    settings.clone(),
                                                )
                                                .await
                                            }
                                        };
                                    with_ignored_note(run, ignored)
                                }
                            }
                        } else {
                            ToolRun::Done(
                                execute_tool_off_runtime(
                                    state_arc.clone(),
                                    thread.id.clone(),
                                    tc.name.clone(),
                                    tc.arguments.clone(),
                                    thread_scope.clone(),
                                    web_search,
                                    request_id.clone(),
                                    read_stamps,
                                    Some(Arc::clone(&hit_memory)),
                                    None,
                                )
                                .await,
                            )
                        };
                        let exec = match run {
                            ToolRun::Cancelled => {
                                let content =
                                    fit_tool_text("中断しました。".into(), tool_budget, tool_used);
                                tool_used += estimate_tokens(&content);
                                push_tool_turn(
                                    &state.db,
                                    &thread.id,
                                    &mut current_turns,
                                    &tc.name,
                                    &tc.id,
                                    content,
                                )?;
                                cancel_tools = true;
                                record_round_metrics(
                                    &mut round_tools,
                                    &mut round_query_counts,
                                    &mut round_result_codes,
                                    &mut round_hits_new,
                                    &mut round_hits_seen,
                                    &tc.name,
                                    &tc.arguments,
                                    "err_runtime",
                                    0,
                                    0,
                                );
                                continue;
                            }
                            ToolRun::VisionUnsupported(exec) => {
                                vision_blocked = true;
                                exec
                            }
                            ToolRun::Done(exec) => exec,
                        };
                        let mut halt_after_this = false;
                        let mut page_note: Option<String> = None;
                        let mut awaiting_check: Option<crate::llm::office_check::PageConfirm> =
                            None;
                        if !cancel_tools {
                            if let Some(target) = crate::llm::office_check::output_target(
                                &tc.name,
                                exec.saved_file.as_ref(),
                                &exec.content,
                            ) {
                                office_saved = true;
                                if crate::llm::office_check::self_check_applies(&tc.name) {
                                    let self_check = state.settings.read().office_self_check;
                                    let app_status = app.clone();
                                    let status_req = request_id.clone();
                                    let status_thread = thread.id.clone();
                                    let status_partial = Arc::clone(&partial);
                                    let plan = crate::llm::office_check::pages_for_saved(
                                        &state_arc,
                                        &target,
                                        self_check,
                                        &settings.llm_base_url,
                                        &settings.llm_model,
                                        vision_blocked,
                                        later_image_skip,
                                        &later_image_reason,
                                        page_attachments,
                                        cancel.as_ref(),
                                        move |text| {
                                            emit_send_delta(
                                                &app_status,
                                                &status_req,
                                                &status_thread,
                                                &status_partial,
                                                "tool",
                                                text,
                                            );
                                        },
                                    )
                                    .await;
                                    if plan.later != crate::llm::office_check::LaterImageSkip::None
                                    {
                                        later_image_skip = plan.later;
                                    }
                                    if plan.cancelled {
                                        halt_after_this = true;
                                    } else {
                                        page_note = plan.tool_note.clone();
                                        if plan.confirm.is_some() {
                                            page_attachments = page_attachments.saturating_add(1);
                                            awaiting_check = plan.confirm.clone();
                                        }
                                        crate::llm::office_check::queue_page_turn(
                                            &mut page_turns,
                                            &plan,
                                        );
                                    }
                                }
                            }
                        }
                        let delivered_consumed = exec.consumed.clone();
                        consumed.extend(exec.consumed);
                        if let Some(outcome) = delegate_outcome.as_ref() {
                            apply_delegate_outcome(
                                &app,
                                state.as_ref(),
                                &thread.id,
                                &mut consumed,
                                &mut wrote_note_ids,
                                &mut created_this_send,
                                &mut deleted_now,
                                &mut verified_cites,
                                outcome,
                            );
                        }
                        emit_sources_updated(&app, &thread.id);
                        if let Some(nid) = exec.wrote_note_id.clone() {
                            after_llm_note_write(&app, state.as_ref(), &thread.id, &nid);
                            // A child write must not refresh the parent's read stamp.
                            if tc.name != crate::llm::subagent::TOOL_DELEGATE {
                                if let Ok(Some(note)) = state.db.get_note(&nid) {
                                    let stamp = tools::note_content_stamp(&note.memo, &note.title);
                                    let badges =
                                        tools::ordered_note_badge_ids(state.as_ref(), &nid);
                                    for read in &mut this_send_reads {
                                        if read.note_id == nid {
                                            read.stamp = stamp;
                                            read.badge_now = badges.clone();
                                        }
                                    }
                                }
                            }
                            if !exec.removed_keep_keys.is_empty() {
                                removed_keeps.entry(nid.clone()).or_default().extend(
                                    exec.removed_keep_keys
                                        .iter()
                                        .filter(|key| !key.is_empty())
                                        .cloned(),
                                );
                            }
                            if !wrote_note_ids.iter().any(|x| x == &nid) {
                                wrote_note_ids.push(nid);
                            }
                        }
                        let saved_file = exec.saved_file.clone();
                        let result_code = exec.result_code;
                        let hits_new = exec.hits_new;
                        let hits_seen = exec.hits_seen;
                        let content = exec.content;
                        if let Some(name) = crate::llm::created_files::created_output_name(
                            &tc.name,
                            saved_file.as_ref(),
                            &content,
                        ) {
                            if let Some(stamp) =
                                crate::llm::created_files::stamp_of_output(&state.data_dir, &name)
                            {
                                if state
                                    .db
                                    .track_created_file(
                                        &thread.id,
                                        &name,
                                        stamp.size,
                                        stamp.mtime_secs,
                                    )
                                    .is_ok()
                                {
                                    deleted_now.retain(|have| !have.eq_ignore_ascii_case(&name));
                                    if !created_this_send
                                        .iter()
                                        .any(|have| have.eq_ignore_ascii_case(&name))
                                    {
                                        created_this_send.push(name);
                                    }
                                }
                            }
                        }
                        if tc.name == crate::llm::created_files::TOOL_DELETE_OUTPUT {
                            for name in crate::llm::created_files::deleted_names_from_tool(
                                &tc.name, &content,
                            ) {
                                if !deleted_for_reply
                                    .iter()
                                    .any(|have| have.eq_ignore_ascii_case(&name))
                                {
                                    deleted_for_reply.push(name.clone());
                                }
                                if !deleted_now
                                    .iter()
                                    .any(|have| have.eq_ignore_ascii_case(&name))
                                {
                                    deleted_now.push(name);
                                }
                            }
                        }
                        let shown_names =
                            crate::llm::created_files::card_names_from_tool(&tc.name, &content);
                        if tc.name == tools::TOOL_READ_NOTE {
                            if let Some(note_id) = tools::note_id_in_read_result(&content) {
                                if let Ok(Some(note)) = state.db.get_note(&note_id) {
                                    let badges =
                                        tools::ordered_note_badge_ids(state.as_ref(), &note_id);
                                    this_send_reads.push(ThisSendRead {
                                        tool_call_id: tc.id.clone(),
                                        note_id,
                                        stamp: tools::note_content_stamp(&note.memo, &note.title),
                                        badge_now: badges.clone(),
                                        badge_ids: badges,
                                        content_chars: content.chars().count(),
                                    });
                                }
                            }
                        }
                        let remaining_followup = inject_budget.saturating_sub(
                            crate::llm::context::tokens_ignoring_images(&current_turns),
                        );
                        let (fit_budget, fit_used) = if closing_phase {
                            (remaining_followup.min(tools::CLOSING_READ_TOKEN_CAP), 0)
                        } else {
                            (tool_budget, tool_used)
                        };
                        let content = if tc.name == tools::TOOL_READ_NOTE
                            || tools::tool_keeps_save_confirmation(&tc.name, &tc.arguments)
                        {
                            content
                        } else if (tc.name == crate::llm::output_files::TOOL_OUTPUT_FILE
                            || tc.name == "read_output_file")
                            && crate::llm::output_files::is_html_read_payload(&content)
                        {
                            crate::llm::output_files::deliver_html_read(
                                content, fit_budget, fit_used,
                            )
                        } else {
                            fit_tool_text(content, fit_budget, fit_used)
                        };
                        let content = crate::llm::office_check::with_page_note(
                            &content,
                            page_note.as_deref(),
                        );
                        let (content, hint_id) = crate::llm::hints::decorate_tool_result(
                            state.as_ref(),
                            &thread.id,
                            &tc.name,
                            &tc.arguments,
                            content,
                            &user_text,
                            web_search_requested,
                            vision_blocked,
                            send_started.elapsed(),
                            &settings.llm_base_url,
                            &settings.llm_model,
                            &hinted_ids,
                        );
                        if let Some(id) = hint_id {
                            hinted_ids.insert(id.to_string());
                            hints_to_claim.push(id);
                        }
                        if tc.name == tools::TOOL_UPDATE_SETTING {
                            let _ = app.emit("settings-updated", ());
                        }
                        if crate::routines::manage::chat_routine_tool_mutates(&tc.name) {
                            crate::routines::manage::sync_chat_routine_tool(
                                state.as_ref(),
                                &tc.name,
                                &serde_json::from_str(&tc.arguments)
                                    .unwrap_or(serde_json::json!({})),
                                &content,
                            );
                            crate::routines::badge::refresh_from_db(app);
                            let _ = app.emit("routines-updated", ());
                        }
                        if tc.name == tools::TOOL_READ_NOTE {
                            if let Some(read) = this_send_reads.last_mut() {
                                if read.tool_call_id == tc.id {
                                    read.content_chars = content.chars().count();
                                }
                            }
                        }
                        if tc.name == tools::TOOL_LAW {
                            verified_cites
                                .extend(crate::statute::verified_from_delivered(&content));
                        }
                        tools::remember_delivered_hits(
                            state.as_ref(),
                            &thread.id,
                            &delivered_consumed,
                            &content,
                            &hit_memory,
                        );
                        tool_used += estimate_tokens(&content);
                        record_round_metrics(
                            &mut round_tools,
                            &mut round_query_counts,
                            &mut round_result_codes,
                            &mut round_hits_new,
                            &mut round_hits_seen,
                            &tc.name,
                            &tc.arguments,
                            result_code,
                            hits_new,
                            hits_seen,
                        );
                        let tool_call_id = tc.id.clone();
                        let tool_turn = ChatTurn {
                            role: "tool".into(),
                            content: content.clone(),
                            name: Some(tc.name.clone()),
                            tool_call_id: Some(tool_call_id.clone()),
                            tool_calls: None,
                            reasoning: None,
                            images: Vec::new(),
                        };
                        let message_id = store_turn(&state.db, &thread.id, &tool_turn)?;
                        let stored_content = content.clone();
                        if let Some(confirm) = awaiting_check {
                            pending_page_checks.push(PendingPageCheck {
                                message_id: message_id.clone(),
                                pages: confirm.shown,
                                send_index: confirm.send_index,
                                unchecked: confirm.unchecked,
                                total_pages: confirm.total_pages,
                                content: stored_content.clone(),
                            });
                        }
                        if let Some(names) = shown_names {
                            show_pick = Some(ShowPick {
                                message_id,
                                previous_content: stored_content,
                                names,
                            });
                        }
                        current_turns.push(tool_turn);
                        if halt_after_this {
                            cancel_tools = true;
                        }
                        if let Some(notice) =
                            tools::office_saved_notice(&tc.name, saved_file.as_ref())
                        {
                            let _ = state.db.insert_llm_notice(&thread.id, &notice);
                        }
                    }
                    drop(tool_timer);
                    harness_metrics::note_round(harness_metrics::RoundRecord {
                        tools: round_tools,
                        query_counts: round_query_counts,
                        result_codes: round_result_codes,
                        hits_new: round_hits_new,
                        hits_seen: round_hits_seen,
                        result_tokens: tool_used.saturating_sub(tool_used_at_round_start) as u64,
                        tool_ms: u64::try_from(round_started.elapsed().as_millis())
                            .unwrap_or(u64::MAX),
                    });
                    if let Some(pick) = show_pick.as_mut() {
                        refresh_shown_files(
                            &state.db,
                            &mut current_turns,
                            send_start,
                            pick,
                            &created_this_send,
                            &deleted_now,
                        );
                    }
                    if !cancel_tools {
                        let ask_edit = next_round_offers_tools(
                            use_tools,
                            cut_hold.tools_off,
                            unlimited_rounds,
                            rounds,
                            max_rounds,
                            closing_phase,
                            post_budget_rounds,
                            tool_used,
                            tool_budget,
                        );
                        let drop_stale = office_saved && page_turns.is_empty();
                        let pending_at = pending_page_checks.len().saturating_sub(page_turns.len());
                        let used = crate::llm::context::tokens_ignoring_images(&current_turns);
                        let image_budget = inject_budget.saturating_sub(used) / 3;
                        let kept = crate::llm::office_check::flush_page_turns_capped(
                            &mut current_turns,
                            page_turns,
                            ask_edit,
                            drop_stale,
                            crate::llm::office_check::MAX_CHECK_PAGES,
                            image_budget,
                        );
                        let batch = pending_page_checks.split_off(pending_at);
                        let mut outcomes = kept.into_iter();
                        for mut item in batch {
                            let Some(outcome) = outcomes.next() else {
                                pending_page_checks.push(item);
                                continue;
                            };
                            if outcome.pages.is_empty() {
                                let reason = outcome
                                    .omit
                                    .unwrap_or(crate::llm::office_check::OmitReason::ContextFull);
                                let line = crate::llm::office_check::omitted_check_line(
                                    reason,
                                    item.total_pages,
                                );
                                write_page_line(
                                    &state.db,
                                    &mut current_turns,
                                    send_start,
                                    &item,
                                    &line,
                                )?;
                                continue;
                            }
                            item.pages = outcome.pages.len() as u32;
                            item.unchecked = crate::llm::office_check::unchecked_pages_line(
                                item.total_pages,
                                &outcome.pages,
                            );
                            pending_page_checks.push(item);
                        }
                    }
                    if cancel_tools {
                        abandon_page_checks(
                            &state.db,
                            &mut current_turns,
                            send_start,
                            &mut pending_page_checks,
                            &crate::llm::office_check::not_checked_line("送信が中断されました"),
                        )?;
                        busy.finish();
                        kick_pending_ocr(&app, state_arc.clone());
                        let _ = state.db.delete_uncited_tool_sources(&thread.id);
                        emit_sources_updated(&app, &thread.id);
                        let thread = state
                            .db
                            .get_llm_thread(&thread.id)
                            .map_err(|err| err.to_string())?
                            .unwrap_or(thread);
                        let kept = persist_partial_answer(
                            &state.db,
                            &thread.id,
                            &partial,
                            crate::db::LLM_MESSAGE_STOPPED,
                        );
                        let _ = persist_steers(state, &thread.id);
                        harness_metrics::set_tool_used(tool_used);
                        harness_metrics::set_post_budget_rounds(post_budget_rounds as u32);
                        harness_metrics::set_stop_reason("cancelled");
                        return Ok(LlmSendResult {
                            thread,
                            user_message,
                            assistant_message: kept,
                            cancelled: true,
                            error: None,
                            truncated,
                            context_tokens,
                            thinking_budget_state: budget_fields(&settings.llm_base_url).0,
                            thinking_budget_tokens: budget_fields(&settings.llm_base_url).1,
                            warning,
                            note_writes: note_write_notices(state.as_ref(), &wrote_note_ids),
                        });
                    }
                    // A law-only round does not spend the web-search budget, but it must
                    // not keep requesting the model after law_article is exhausted.
                    if law_only && law_calls >= tools::MAX_LAW_CALLS {
                        use_tools = false;
                    }
                    // The reserve is spent. Keep the same schema and allow finishing
                    // tools for a few more rounds, then answer as before.
                    if tool_used >= tool_budget {
                        if !closing_phase {
                            closing_phase = true;
                            stop_reason = "tool_budget";
                        } else {
                            post_budget_rounds += 1;
                        }
                        if closing_phase && post_budget_rounds >= tools::MAX_POST_BUDGET_ROUNDS {
                            use_tools = false;
                            if !source_turn_injected {
                                let all = state.db.list_llm_sources(&thread.id).unwrap_or_default();
                                source_turn_injected = inject_final_source_turn(
                                    &mut current_turns,
                                    &all,
                                    &consumed,
                                    true,
                                    inject_budget,
                                );
                            }
                            if !source_turn_injected {
                                current_turns.push(ChatTurn::text("user", STOP_TOOLS_HINT));
                                source_turn_injected = true;
                            }
                        }
                    }
                    continue;
                }
                if !phantom_retried {
                    let all = state.db.list_llm_sources(&thread.id).unwrap_or_default();
                    if answer_has_phantom_cites(&out.content, &all) {
                        phantom_retried = true;
                        // At the cap, turning tools back on makes the next pass the
                        // round-limit final answer (notice and stream reset).
                        // A server that already rejected tools stays tool-less too.
                        let closing_locked = closing_phase;
                        let tools_on = phantom_retry_tools_on(
                            unlimited_rounds,
                            rounds,
                            max_rounds,
                            cut_hold.tools_off || closing_locked,
                            retried_without_tools,
                        );
                        if !tools_on {
                            crate::llm::office_check::set_page_image_action(
                                &mut current_turns,
                                false,
                            );
                        }
                        current_turns.push(ChatTurn::text("user", phantom_cite_hint(tools_on)));
                        use_tools = tools_on;
                        remember_phantom_answer(
                            &mut phantom_fallback,
                            &out.content,
                            &out.reasoning,
                            &all,
                        );
                        emit_chat_reset(&app, &request_id, &thread.id);
                        clear_partial(&partial);
                        continue;
                    }
                }
                match answer_after_phantom_retry(
                    out.content.trim().is_empty(),
                    phantom_fallback.is_some(),
                ) {
                    PhantomRetryAnswer::Original => {
                        let original = phantom_fallback
                            .take()
                            .expect("empty phantom retry keeps the first answer");
                        final_reasoning = original.reasoning;
                        result_text = original.content;
                        kept_source_ids = Some(original.source_ids);
                    }
                    PhantomRetryAnswer::EmptyNotice => {
                        if let Some(original) = phantom_fallback.take() {
                            final_reasoning = original.reasoning;
                            result_text = original.content;
                            kept_source_ids = Some(original.source_ids);
                        } else if let Some(kept) = recovered_cut_to_keep(&recovered_cut) {
                            final_reasoning = kept.reasoning.clone();
                            result_text = kept.content.clone();
                            kept_source_ids = Some(kept.source_ids.clone());
                        } else {
                            empty_reply = true;
                            final_reasoning = out.reasoning;
                            final_finish_reason = out.finish_reason.clone();
                            result_text = silent_end_notice(&out.finish_reason);
                        }
                    }
                    PhantomRetryAnswer::Retry => {
                        final_reasoning = out.reasoning;
                        final_finish_reason = out.finish_reason.clone();
                        result_text = out.content;
                    }
                }
                if apply_steers(
                    app,
                    state,
                    &thread.id,
                    &mut current_turns,
                    Some(result_text.as_str()),
                    Some(final_reasoning.as_str()),
                )? {
                    clear_partial(&partial);
                    continue;
                }
                break;
            }
        }
    }

    let app_notice = (round_limit_final && round_limit_aside.is_none()) || empty_reply;
    let rewritten = if unclosed_tool_notice {
        Rewrite::Done(RewrittenAnswer {
            content: result_text,
            reasoning: final_reasoning,
            empty_reply,
            flag: "",
            cancelled: false,
            cited_body: String::new(),
        })
    } else {
        rewrite_incomplete_answer(
            app,
            state,
            &settings,
            &mut current_turns,
            inject_budget,
            cancel.clone(),
            &request_id,
            &thread.id,
            &content,
            result_text,
            final_reasoning,
            final_finish_reason,
            app_notice,
            empty_reply,
            produced_work,
            &mut answer_tokens,
            &partial,
        )
        .await
    };
    let answer_flag;
    let send_cancelled;
    let mut cited_body;
    (
        result_text,
        final_reasoning,
        empty_reply,
        answer_flag,
        send_cancelled,
        cited_body,
    ) = match rewritten {
        Rewrite::Done(next) => (
            next.content,
            next.reasoning,
            next.empty_reply,
            next.flag,
            next.cancelled,
            next.cited_body,
        ),
    };
    if !send_cancelled {
        if let Some(revised) = revise_with_pending_steers(
            app,
            state,
            &settings,
            &thread.id,
            &request_id,
            Arc::clone(&cancel),
            &mut current_turns,
            inject_budget,
            &result_text,
            &mut answer_tokens,
        )
        .await?
        {
            result_text = revised;
            empty_reply = false;
        }
    }

    // App notices are instructions, not a model reply. Leave them unchanged.
    let app_notice = answer_flag != llm::completeness::KIND_RETRIED
        && answer_flag != llm::completeness::KIND_CONTINUED
        && !(answer_flag == llm::completeness::KIND_INCOMPLETE && !empty_reply)
        && ((round_limit_final && round_limit_aside.is_none()) || empty_reply);
    let (original_content, script_fix) = if app_notice || result_text.is_empty() {
        result_text = crate::statute::mark_unverified(&result_text, &verified_cites);
        (String::new(), String::new())
    } else {
        let mapped =
            crate::llm::han_fix::prepare_reply(&recent_user_prompt(&history), &result_text);
        // Stopping here keeps the step-1 reply. It is not a cancelled generation.
        let rewrite = if mapped.needs_rewrite {
            match rewrite_foreign_reply(
                app,
                &settings,
                cancel.clone(),
                &request_id,
                &thread.id,
                mapped
                    .segments
                    .iter()
                    .map(|segment| segment.text.clone())
                    .collect::<Vec<_>>(),
                &mut answer_tokens,
            )
            .await
            {
                Ok(pieces) => crate::llm::han_fix::RewriteInput::Pieces(pieces),
                Err(error) if error == "rewrite-stopped" => {
                    crate::llm::han_fix::RewriteInput::Stopped
                }
                Err(_) => crate::llm::han_fix::RewriteInput::Failed,
            }
        } else {
            crate::llm::han_fix::RewriteInput::NotRun
        };
        let correction = crate::llm::han_fix::apply_rewrite(mapped, rewrite);
        if !correction.original.is_empty() {
            if cited_body.is_empty() {
                cited_body = correction.original.clone();
            } else if !cited_body.contains(&correction.original) {
                cited_body.push('\n');
                cited_body.push_str(&correction.original);
            }
        }
        let marked = crate::statute::mark_unverified(&correction.content, &verified_cites);
        let fixes = crate::llm::han_fix::shift_fixes_past_unverified_marks(
            &correction.content,
            &correction.fixes,
            &marked,
        );
        let original_content = correction.original;
        let script_fix = crate::llm::han_fix::script_fix_json(
            &fixes,
            correction.rewritten,
            correction.rewrite_stopped,
            correction.suppress_warning,
        );
        result_text = marked;
        (original_content, script_fix)
    };
    if !send_cancelled {
        if let Some(revised) = revise_with_pending_steers(
            app,
            state,
            &settings,
            &thread.id,
            &request_id,
            Arc::clone(&cancel),
            &mut current_turns,
            inject_budget,
            &result_text,
            &mut answer_tokens,
        )
        .await?
        {
            result_text = revised;
            empty_reply = false;
        }
    }

    let result_kind = if answer_flag == llm::completeness::KIND_RETRIED
        || answer_flag == llm::completeness::KIND_CONTINUED
    {
        answer_flag
    } else if answer_flag == llm::completeness::KIND_INCOMPLETE && !empty_reply {
        llm::completeness::KIND_INCOMPLETE
    } else if (round_limit_final && round_limit_aside.is_none()) || empty_reply {
        crate::db::LLM_MESSAGE_NOTICE
    } else {
        ""
    };
    result_text = crate::llm::created_files::reply_naming_deletes(&result_text, &deleted_for_reply);
    let assistant_message = if result_text.is_empty() {
        None
    } else {
        let mut saved = save_assistant_answer(
            &state.db,
            &thread.id,
            &result_text,
            &final_reasoning,
            result_kind,
            &original_content,
            &script_fix,
        )?;
        if result_kind != crate::db::LLM_MESSAGE_NOTICE {
            let (generated_tokens, tokens_estimated) = answer_tokens.finish();
            let elapsed_ms = crate::llm::answer_metrics::elapsed_ms_for_store(
                send_started.elapsed(),
                generated_tokens,
            );
            if generated_tokens > 0 && elapsed_ms > 0 {
                let decode_ms = answer_tokens.finish_decode_ms();
                state
                    .db
                    .set_llm_answer_metrics(
                        &saved.id,
                        elapsed_ms,
                        i64::from(generated_tokens),
                        tokens_estimated,
                        decode_ms,
                    )
                    .map_err(|e| e.to_string())?;
                saved.elapsed_ms = elapsed_ms;
                saved.generated_tokens = i64::from(generated_tokens);
                saved.tokens_estimated = tokens_estimated;
                saved.decode_ms = decode_ms;
            }
        }
        Some(saved)
    };
    if let Some(notice) = round_limit_aside.as_deref() {
        let _ = state.db.insert_llm_notice(&thread.id, notice);
    }
    if answer_flag == llm::completeness::KIND_INCOMPLETE && empty_reply {
        let _ = state
            .db
            .insert_llm_notice(&thread.id, llm::completeness::INCOMPLETE_MARK);
    }
    if let Some(notice) =
        cut_hold.notice(result_kind == crate::db::LLM_MESSAGE_NOTICE, &result_text)
    {
        let _ = state.db.insert_llm_notice(&thread.id, notice);
    }
    let unset_notice = llm::thinking::thinking_budget_unset_notice();
    let already_told = history.iter().any(|message| {
        message.kind == crate::db::LLM_MESSAGE_NOTICE && message.content == unset_notice
    }) || result_text == unset_notice;
    if llm::thinking::known_budget_for(&llm::normalize_base_url(&settings.llm_base_url))
        == llm::thinking::KnownBudget::Unset
        && !already_told
    {
        let _ = state.db.insert_llm_notice(&thread.id, &unset_notice);
    }
    if let Some(assistant) = assistant_message.as_ref() {
        let cited = citations_kept_for_answer(
            &consumed,
            &result_text,
            &cited_body,
            kept_source_ids.as_ref(),
        );
        if !cited.is_empty() {
            state
                .db
                .consume_llm_sources(&cited, &user_message.id, &assistant.id)
                .map_err(|e| e.to_string())?;
        }
        if result_kind != crate::db::LLM_MESSAGE_NOTICE
            && parse_cited_nos(&result_text).is_empty()
            && parse_cited_nos(&cited_body).is_empty()
        {
            keep_candidate_sources(
                &state.db,
                &thread.id,
                &assistant.id,
                &consumed,
                kept_source_ids.as_ref(),
            )
            .map_err(|e| e.to_string())?;
        }
        if !wrote_note_ids.is_empty() {
            let all = state.db.list_llm_sources(&thread.id).unwrap_or_default();
            let mut keep_cited = thread_sources_cited_in_answer(&all, &result_text);
            for (id, cite_no) in thread_sources_cited_in_answer(&all, &cited_body) {
                if !keep_cited.iter().any(|(kept, _)| kept == &id) {
                    keep_cited.push((id, cite_no));
                }
            }
            if !keep_cited.is_empty() {
                let _ = crate::note_keep::keep_cited_on_notes(
                    &state.db,
                    &wrote_note_ids,
                    &all,
                    &keep_cited,
                    &removed_keeps,
                );
                for id in &wrote_note_ids {
                    crate::commands::emit_note_updated_from(app, id, "items", "");
                }
            }
        }
    }
    let _ = state.db.delete_uncited_tool_sources(&thread.id);
    if assistant_message.is_some() && !send_cancelled {
        for id in &hints_to_claim {
            let _ = state.db.claim_thread_hint(&thread.id, id);
        }
    }
    emit_sources_updated(&app, &thread.id);
    let thread = state
        .db
        .get_llm_thread(&thread.id)
        .map_err(|e| e.to_string())?
        .unwrap_or(thread);
    // After the answer row, so an instruction that arrived too late to apply
    // stays in history and a resend still sees it.
    busy.finish();
    kick_pending_ocr(&app, state_arc.clone());
    if assistant_message.is_some()
        && !send_cancelled
        && result_kind != crate::db::LLM_MESSAGE_NOTICE
    {
        crate::chat::unread::mark_assistant_reply_finished(&app, state.as_ref(), &thread.id);
    }
    harness_metrics::set_tool_used(tool_used);
    harness_metrics::set_post_budget_rounds(post_budget_rounds as u32);
    if send_cancelled {
        stop_reason = "cancelled";
    }
    harness_metrics::set_stop_reason(stop_reason);
    Ok(LlmSendResult {
        thread,
        user_message,
        assistant_message,
        cancelled: send_cancelled,
        error: None,
        truncated,
        context_tokens,
        thinking_budget_state: budget_fields(&settings.llm_base_url).0,
        thinking_budget_tokens: budget_fields(&settings.llm_base_url).1,
        warning,
        note_writes: note_write_notices(state.as_ref(), &wrote_note_ids),
    })
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmSourcesUpdated {
    pub thread_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmAttachItem {
    pub path: String,
    pub title: Option<String>,
    pub paragraph_id: Option<String>,
    pub body: String,
    pub query: Option<String>,
    pub origin: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmAttachResult {
    pub thread: LlmThreadRow,
    pub sources: Vec<LlmSourceRow>,
    pub added: usize,
    pub skipped: usize,
    pub created_thread: bool,
}

fn emit_sources_updated<R: Runtime>(app: &AppHandle<R>, thread_id: &str) {
    let _ = app.emit(
        "llm-sources-updated",
        LlmSourcesUpdated {
            thread_id: thread_id.to_string(),
        },
    );
}

fn emit_ocr_status<R: Runtime>(app: &AppHandle<R>, thread_id: &str, active: bool) {
    let _ = app.emit(
        "llm-ocr-status",
        LlmOcrStatus {
            thread_id: thread_id.to_string(),
            active,
        },
    );
}

fn kick_pending_ocr<R: Runtime>(app: &AppHandle<R>, state: Arc<AppState>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        run_ocr_queue(app, state).await;
    });
}

async fn run_ocr_queue<R: Runtime>(app: AppHandle<R>, state: Arc<AppState>) {
    loop {
        if state.is_llm_busy() {
            return;
        }
        let next = match state.db.next_pending_ocr_source() {
            Ok(row) => row,
            Err(_) => return,
        };
        let Some(first) = next else {
            return;
        };
        run_ocr_for_thread(&app, state.clone(), first.thread_id.clone()).await;
    }
}

async fn run_ocr_for_thread<R: Runtime>(
    app: &AppHandle<R>,
    state: Arc<AppState>,
    thread_id: String,
) {
    let request_id = uuid::Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    if !state.start_llm(request_id.clone(), thread_id.clone(), "ocr", cancel.clone()) {
        return;
    }
    emit_ocr_status(app, &thread_id, true);
    let mut guard = LlmBusyGuard::new(state.clone(), request_id.clone());
    let mut settings = state.settings.read().clone();
    if let Err(message) =
        llm::endpoints::pin_settings_stopping(&mut settings, Some(cancel.as_ref())).await
    {
        if !llm::is_cancelled_error(&message) {
            let _ = state.db.fail_pending_ocr(&thread_id);
            let _ = app.emit(
                "llm-chat-error",
                LlmChatError {
                    request_id: request_id.clone(),
                    thread_id: thread_id.clone(),
                    message,
                },
            );
        }
        guard.finish();
        emit_ocr_status(app, &thread_id, false);
        emit_sources_updated(app, &thread_id);
        return;
    }

    loop {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        let next = match state.db.next_pending_ocr_in_thread(&thread_id) {
            Ok(row) => row,
            Err(_) => break,
        };
        let Some(row) = next else {
            break;
        };
        let result = transcribe_source(&state, &row, &settings, cancel.clone()).await;
        if cancel.load(std::sync::atomic::Ordering::SeqCst)
            || matches!(&result, Err(e) if llm::is_cancelled_error(e))
        {
            let _ = state.db.fail_pending_ocr(&thread_id);
            break;
        }
        match result {
            Ok(text) => {
                let _ = state.db.update_llm_source_ocr(&row.id, &text, "");
                let _ = state.db.inherit_image_group_meta(&row.id);
            }
            Err(e) => {
                let e = llm::endpoints::failure_for_pinned_job(&settings, &e);
                let _ = state.db.update_llm_source_ocr(&row.id, "", "error");
                let _ = app.emit(
                    "llm-chat-error",
                    LlmChatError {
                        request_id: request_id.clone(),
                        thread_id: thread_id.clone(),
                        message: e,
                    },
                );
            }
        }
        emit_sources_updated(app, &thread_id);
    }

    guard.finish();
    emit_ocr_status(app, &thread_id, false);
    emit_sources_updated(app, &thread_id);
}

async fn transcribe_source(
    state: &AppState,
    row: &LlmSourceRow,
    settings: &crate::db::Settings,
    cancel: Arc<AtomicBool>,
) -> Result<String, String> {
    let path = files::resolve_stored(&state.data_dir, &row.stored_relpath)?;
    let bytes = std::fs::read(&path).map_err(|e| format!("画像を読めません（{e}）。"))?;
    let ext = files::file_ext(&path);
    let mime = files::mime_for_ext(&ext);
    llm::transcribe_image(settings, mime, &bytes, cancel).await
}

fn attach_thread_title(explicit: Option<&str>, items: &[LlmAttachItem]) -> String {
    let from_arg = explicit.map(str::trim).filter(|s| !s.is_empty());
    if let Some(t) = from_arg {
        return t.to_string();
    }
    for item in items {
        if let Some(t) = item
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return t.to_string();
        }
    }
    "新しい会話".into()
}

/// Size of the next request: assembled turns, including the system prompt, plus the tool schema.
/// Runs off the UI thread. An empty draft is measured as one new question.
#[tauri::command]
pub async fn llm_context_meter(
    state: State<'_, Arc<AppState>>,
    thread_id: Option<String>,
    draft: String,
    web_search: Option<bool>,
) -> Result<usize, String> {
    let state = state.inner().clone();
    let thread_id = thread_id.unwrap_or_default();
    let web_search = web_search.unwrap_or(false);
    let (tokens, _) = tauri::async_runtime::spawn_blocking(move || {
        measure_context_meter(state, thread_id, draft, web_search, None)
    })
    .await
    .map_err(|err| err.to_string())??;
    Ok(tokens)
}

/// Next request if `source_id` were the whole file, assembled with the same
/// budget `llm_send` passes to `assemble_turns`. `tokens` is that request's
/// size, the meter numerator after the switch. `body_trimmed` is set only when
/// this file's own body is cut. Old exchanges are dropped before that.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmFileGrainMeter {
    pub tokens: usize,
    pub body_trimmed: bool,
}

#[tauri::command]
pub async fn llm_file_grain_meter(
    state: State<'_, Arc<AppState>>,
    thread_id: String,
    source_id: String,
    draft: String,
    web_search: Option<bool>,
) -> Result<LlmFileGrainMeter, String> {
    let state = state.inner().clone();
    let web_search = web_search.unwrap_or(false);
    let (tokens, body_trimmed) = tauri::async_runtime::spawn_blocking(move || {
        measure_context_meter(state, thread_id, draft, web_search, Some(source_id))
    })
    .await
    .map_err(|err| err.to_string())??;
    Ok(LlmFileGrainMeter {
        tokens,
        body_trimmed,
    })
}

struct FileGrainReading {
    tokens: usize,
    body_trimmed: bool,
}

/// Same extra user row `meter_usage_tokens` appends. Kept in step with
/// `history_including_draft` so this count is the meter numerator.
fn history_with_meter_draft(history: &[LlmMessageRow], draft: &str) -> Vec<LlmMessageRow> {
    let mut history = history.to_vec();
    history.push(LlmMessageRow {
        id: "meter-draft".into(),
        thread_id: history
            .last()
            .map(|row| row.thread_id.clone())
            .unwrap_or_default(),
        role: "user".into(),
        content: meter_question(draft).to_string(),
        created_at: chrono::Utc::now().timestamp(),
        reasoning: String::new(),
        tool_calls: String::new(),
        tool_call_id: String::new(),
        tool_name: String::new(),
        kind: String::new(),
        original_content: String::new(),
        script_fix: String::new(),
        elapsed_ms: 0,
        generated_tokens: 0,
        tokens_estimated: false,
        decode_ms: None,
        carries_summary: false,
    });
    history
}

fn file_grain_reading(
    system: &str,
    sources: &[LlmSourceRow],
    history: &[LlmMessageRow],
    draft: &str,
    schema_tokens: usize,
    message_budget: usize,
    source_id: &str,
    user_suffix: &str,
) -> FileGrainReading {
    let history = history_with_meter_draft(history, draft);
    let (turns, _) = assemble_turns_with_suffix(
        system,
        sources,
        &history,
        message_budget.max(1),
        user_suffix,
    );
    let full = sources
        .iter()
        .find(|source| source.id == source_id)
        .map(|source| source.body.trim().to_string())
        .unwrap_or_default();
    let latest = turns
        .iter()
        .rev()
        .find(|turn| turn.role == "user")
        .map(|turn| turn.content.as_str())
        .unwrap_or("");
    FileGrainReading {
        tokens: meter_request_tokens(&turns, schema_tokens),
        body_trimmed: !full.is_empty() && !latest.contains(full.as_str()),
    }
}

/// Pending rows of the same path are dropped, matching `llm_set_source_grain`.
fn sources_with_file_body(
    mut sources: Vec<LlmSourceRow>,
    id: &str,
    file_body: String,
) -> Result<Vec<LlmSourceRow>, String> {
    let idx = sources
        .iter()
        .position(|source| source.id == id)
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    let path = sources[idx].path.trim().to_string();
    sources[idx].body = file_body;
    sources[idx].grain = "file".into();
    if !path.is_empty() {
        sources.retain(|source| {
            source.id == id || !source.is_pending() || !source.path.eq_ignore_ascii_case(&path)
        });
    }
    Ok(sources)
}

fn reject_file_grain(row: &LlmSourceRow) -> Result<(), String> {
    if row.is_image() {
        return Err("画像出典は段落／全文を切り替えられません。".into());
    }
    if row.is_web() {
        return Err("ウェブ出典は段落／全文を切り替えられません。".into());
    }
    if row.is_remote() {
        return Err("リモート出典は段落／全文を切り替えられません。".into());
    }
    if !row.is_pending() {
        return Err("読み込み済みの出典は段落／全文を切り替えられません。".into());
    }
    if row.path.trim().is_empty() {
        return Err("パスが無い出典はファイル全体にできません。".into());
    }
    Ok(())
}

fn expand_pending_file(
    state: &AppState,
    sources: Vec<LlmSourceRow>,
    id: &str,
) -> Result<Vec<LlmSourceRow>, String> {
    let path = {
        let row = sources
            .iter()
            .find(|source| source.id == id)
            .ok_or_else(|| "出典が見つかりません".to_string())?;
        reject_file_grain(row)?;
        row.path.trim().to_string()
    };
    let (body, _) = load_file_body(state, &path)?;
    sources_with_file_body(sources, id, body)
}

fn measure_context_meter(
    state: Arc<AppState>,
    thread_id: String,
    draft: String,
    web_search: bool,
    expand_source_id: Option<String>,
) -> Result<(usize, bool), String> {
    let question = meter_question(&draft).to_string();
    let settings = state.settings.read().clone();
    let (thread, history, mut sources) = if thread_id.trim().is_empty() {
        (blank_llm_thread(), Vec::new(), Vec::new())
    } else {
        let thread = state
            .db
            .get_llm_thread(thread_id.trim())
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "会話が見つかりません".to_string())?;
        let history = state
            .db
            .list_llm_messages(&thread.id)
            .map_err(|e| e.to_string())?;
        let sources = state
            .db
            .list_llm_sources(&thread.id)
            .map_err(|e| e.to_string())?;
        (thread, history, sources)
    };
    let expand_id = expand_source_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    if let Some(id) = expand_id.as_deref() {
        sources = expand_pending_file(&state, sources, id)?;
    }
    let (url, model) = llm::endpoints::displayed_target(&settings, &thread.id);
    let calibration = calibration::for_thread(&thread.id, &url, &model);
    let plan = plan_chat_request(
        &state,
        &settings,
        &thread,
        &question,
        web_search,
        &sources,
        None,
        calibration,
    );
    let history =
        summary::prepare_model_history(&history, &thread.summary, &thread.summary_through_id);
    if let Some(id) = expand_id.as_deref() {
        let reading = file_grain_reading(
            &plan.system,
            &sources,
            &history,
            &draft,
            plan.schema_tokens,
            plan.prompt_budget,
            id,
            &plan.user_suffix,
        );
        return Ok((calibration.tokens(reading.tokens), reading.body_trimmed));
    }
    Ok((
        calibration.tokens(meter_usage_tokens_with_suffix(
            &plan.system,
            &sources,
            &history,
            &draft,
            plan.schema_tokens,
            plan.prompt_budget,
            &plan.user_suffix,
        )),
        false,
    ))
}

#[tauri::command]
pub fn llm_list_sources(
    state: State<'_, Arc<AppState>>,
    thread_id: String,
) -> Result<Vec<LlmSourceRow>, String> {
    state
        .db
        .list_llm_sources(&thread_id)
        .map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmFilePreview {
    pub chars: usize,
    pub units: usize,
    pub hard_cap: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmGrainResult {
    pub source: LlmSourceRow,
    pub sources: Vec<LlmSourceRow>,
    pub removed: usize,
}

fn persist_image_group_cites(db: &crate::db::Db, all: &[LlmSourceRow], consumed: &[(String, i64)]) {
    let mut seen = std::collections::HashSet::new();
    for (id, n) in consumed {
        let Some(row) = all.iter().find(|s| s.id == *id) else {
            continue;
        };
        let Some(key) = crate::llm::transcript::image_group_key(row) else {
            continue;
        };
        if !seen.insert(key) {
            continue;
        }
        let _ = db.apply_image_group_cite(&row.thread_id, &row.path, *n);
    }
}

fn delete_image_group_files(data_dir: &Path, members: &[LlmSourceRow]) {
    for m in members {
        files::remove_stored(data_dir, &m.stored_relpath);
    }
}

#[tauri::command]
pub fn llm_remove_source(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    let row = state
        .db
        .get_llm_source(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    let thread_id = row.thread_id.clone();
    if crate::llm::transcript::image_group_key(&row).is_some() {
        let members = state
            .db
            .list_llm_image_group(&thread_id, &row.path)
            .map_err(|e| e.to_string())?;
        delete_image_group_files(&state.data_dir, &members);
        for m in members {
            let _ = state.db.delete_llm_source(&m.id);
        }
        emit_sources_updated(&app, &thread_id);
        return Ok(());
    }
    let stored = row.stored_relpath.clone();
    state
        .db
        .delete_llm_source(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    files::remove_stored(&state.data_dir, &stored);
    emit_sources_updated(&app, &thread_id);
    Ok(())
}

fn load_file_body(state: &AppState, path: &str) -> Result<(String, usize), String> {
    let units = llm::grain::collect_path_units(&state.backend, &state.mail_backend, path)?;
    let n = units.len();
    let body = llm::grain::file_body_from_units(&units)?;
    Ok((body, n))
}

#[tauri::command]
pub fn llm_preview_source_file(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<LlmFilePreview, String> {
    let row = state
        .db
        .get_llm_source(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    let path = row.path.trim();
    if path.is_empty() {
        return Err("パスが無い出典はファイル全体にできません。".into());
    }
    let (body, units) = load_file_body(state.inner(), path)?;
    Ok(LlmFilePreview {
        chars: llm::grain::char_len(&body),
        units,
        hard_cap: llm::grain::FILE_GRAIN_HARD_CAP,
    })
}

#[tauri::command]
pub fn llm_set_source_grain(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
    grain: String,
) -> Result<LlmGrainResult, String> {
    let row = state
        .db
        .get_llm_source(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    if row.is_image() {
        return Err("画像出典は段落／全文を切り替えられません。".into());
    }
    if row.is_web() {
        return Err("ウェブ出典は段落／全文を切り替えられません。".into());
    }
    if row.is_remote() {
        return Err("リモート出典は段落／全文を切り替えられません。".into());
    }
    if !row.is_pending() {
        return Err("読み込み済みの出典は段落／全文を切り替えられません。".into());
    }
    let want_file = llm::grain::is_file_grain(&grain);
    let path = row.path.trim();
    if want_file && path.is_empty() {
        return Err("パスが無い出典はファイル全体にできません。".into());
    }

    let body = if want_file {
        let (body, _) = load_file_body(state.inner(), path)?;
        body
    } else if let Some(saved) = llm::grain::saved_unit_body(&row.unit_body) {
        saved.to_string()
    } else {
        let settings = state.settings.read().clone();
        llm::grain::unit_body_from_index(
            &settings,
            &state.backend,
            &state.mail_backend,
            &row.paragraph_id,
        )?
    };

    let source = if want_file {
        let snapshot = if row.unit_body.trim().is_empty() {
            row.body.as_str()
        } else {
            row.unit_body.as_str()
        };
        state
            .db
            .update_llm_source_grain(&id, "file", &body, Some(snapshot))
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "出典が見つかりません".to_string())?
    } else {
        state
            .db
            .update_llm_source_grain(&id, "unit", &body, None)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "出典が見つかりません".to_string())?
    };
    let removed = if want_file {
        state
            .db
            .delete_other_llm_sources_for_path(&row.thread_id, &row.id, path)
            .map_err(|e| e.to_string())?
    } else {
        0
    };
    let sources = state
        .db
        .list_llm_sources(&row.thread_id)
        .map_err(|e| e.to_string())?;
    emit_sources_updated(&app, &row.thread_id);
    Ok(LlmGrainResult {
        source,
        sources,
        removed,
    })
}

#[tauri::command]
pub async fn llm_attach_sources(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    items: Vec<LlmAttachItem>,
    title: Option<String>,
    thread_id: Option<String>,
) -> Result<LlmAttachResult, String> {
    if items
        .iter()
        .all(|it| it.body.trim().is_empty() && it.path.trim().is_empty())
    {
        return Err("添付する出典がありません。".into());
    }

    let want_new = match thread_id.as_deref().map(str::trim) {
        None | Some("") | Some("new") => true,
        Some(_) => false,
    };
    let created_thread;
    let thread = if want_new {
        let title = attach_thread_title(title.as_deref(), &items);
        created_thread = true;
        state
            .db
            .create_llm_thread(&title, true)
            .map_err(|e| e.to_string())?
    } else {
        created_thread = false;
        let id = thread_id.as_deref().unwrap_or("").trim();
        state
            .db
            .get_llm_thread(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "会話が見つかりません".to_string())?
    };

    state
        .db
        .set_active_llm_thread_id(Some(&thread.id))
        .map_err(|e| e.to_string())?;

    let mut added = 0usize;
    let mut skipped = 0usize;
    for item in &items {
        let body = item.body.trim();
        if body.is_empty() {
            skipped += 1;
            continue;
        }
        let origin = item.origin.as_deref().unwrap_or("attach");
        let path = item.path.trim();
        let src_title = item
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(path);
        let paragraph_id = item.paragraph_id.as_deref().unwrap_or("");
        let query = item.query.as_deref().unwrap_or("");
        let (_row, created) = state
            .db
            .insert_llm_source(
                &thread.id,
                origin,
                path,
                src_title,
                paragraph_id,
                body,
                query,
            )
            .map_err(|e| e.to_string())?;
        if created {
            added += 1;
        } else {
            skipped += 1;
        }
    }

    if added == 0 && skipped == items.len() && items.iter().all(|it| it.body.trim().is_empty()) {
        return Err("本文が空の出典は添付できません。".into());
    }

    let sources = state
        .db
        .list_llm_sources(&thread.id)
        .map_err(|e| e.to_string())?;
    let thread = state
        .db
        .get_llm_thread(&thread.id)
        .map_err(|e| e.to_string())?
        .unwrap_or(thread);

    let app_for_window = app.clone();
    tauri::async_runtime::spawn_blocking(move || crate::show_chat(&app_for_window))
        .await
        .map_err(|err| format!("チャットを開けません（{err}）。"))?;
    emit_sources_updated(&app, &thread.id);

    Ok(LlmAttachResult {
        thread,
        sources,
        added,
        skipped,
        created_thread,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmAttachFileError {
    pub path: String,
    pub message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmAttachFilesResult {
    pub thread: LlmThreadRow,
    pub sources: Vec<LlmSourceRow>,
    pub added: usize,
    pub skipped: usize,
    pub created_thread: bool,
    pub errors: Vec<LlmAttachFileError>,
    pub remote_ocr: bool,
    pub ocr_started: bool,
    pub warnings: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmSourceImage {
    pub mime: String,
    pub data_url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmImageSourceGroup {
    pub title: String,
    pub path: String,
    pub pages: Vec<LlmSourceRow>,
    pub can_save: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmSaveTranscript {
    pub path: String,
    pub existed: bool,
    pub written: bool,
}

fn resolve_attach_thread(
    state: &AppState,
    thread_id: Option<&str>,
    title: &str,
) -> Result<(LlmThreadRow, bool), String> {
    let want_new = match thread_id.map(str::trim) {
        None | Some("") | Some("new") => true,
        Some(_) => false,
    };
    if want_new {
        let t = if title.trim().is_empty() {
            "新しい会話"
        } else {
            title.trim()
        };
        let thread = state
            .db
            .create_llm_thread(t, true)
            .map_err(|e| e.to_string())?;
        Ok((thread, true))
    } else {
        let id = thread_id.unwrap_or("").trim();
        let thread = state
            .db
            .get_llm_thread(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "会話が見つかりません".to_string())?;
        Ok((thread, false))
    }
}

struct AttachOutcome {
    created: usize,
    skipped: usize,
    needs_ocr: bool,
    warning: Option<String>,
}

fn attach_one_os_file(
    state: &AppState,
    thread_id: &str,
    raw_path: &str,
) -> Result<AttachOutcome, String> {
    let path = files::normalize_os_path(raw_path);
    if path.is_empty() {
        return Err("パスが空です。".into());
    }
    let p = Path::new(&path);
    let kind = files::classify_path(p)?;
    if let Some(existing) = state
        .db
        .find_any_pending_llm_source_by_path(thread_id, &path)
        .map_err(|e| e.to_string())?
    {
        let needs_ocr = existing.is_image() && !existing.is_injectable();
        return Ok(AttachOutcome {
            created: 0,
            skipped: 1,
            needs_ocr,
            warning: None,
        });
    }
    let title = files::file_title(p);
    match kind {
        files::AttachKind::Text => {
            if files::file_ext(p) == "pdf" {
                match files::extract_attach_doc(p)? {
                    files::AttachDoc::Text { title, body } => {
                        insert_text_source(state, thread_id, &path, &title, &body)
                    }
                    files::AttachDoc::EmptyPdf => {
                        attach_scanned_pdf(state, thread_id, p, &path, &title)
                    }
                }
            } else {
                let (title, body) = files::extract_text_body(p)?;
                insert_text_source(state, thread_id, &path, &title, &body)
            }
        }
        files::AttachKind::Image => attach_image_file(state, thread_id, p, &path, &title),
    }
}

fn insert_text_source(
    state: &AppState,
    thread_id: &str,
    path: &str,
    title: &str,
    body: &str,
) -> Result<AttachOutcome, String> {
    let (_row, created) = state
        .db
        .insert_llm_source_full(
            thread_id, "attach", path, title, "", body, "", "file", "text", "", "", None,
        )
        .map_err(|e| e.to_string())?;
    Ok(AttachOutcome {
        created: if created { 1 } else { 0 },
        skipped: if created { 0 } else { 1 },
        needs_ocr: false,
        warning: None,
    })
}

fn attach_image_file(
    state: &AppState,
    thread_id: &str,
    p: &Path,
    path: &str,
    title: &str,
) -> Result<AttachOutcome, String> {
    files::check_image_size(p)?;
    let id = uuid::Uuid::new_v4().to_string();
    let ext = files::file_ext(p);
    let rel = files::stored_relpath(thread_id, &id, &ext);
    if let Err(e) = files::copy_into_store(&state.data_dir, p, &rel) {
        return Err(e);
    }
    match state.db.insert_llm_source_full(
        thread_id,
        "attach",
        path,
        title,
        "",
        "",
        "",
        "file",
        "image",
        &rel,
        "pending",
        Some(&id),
    ) {
        Ok((row, created)) => {
            if row.id != id {
                files::remove_stored(&state.data_dir, &rel);
            }
            Ok(AttachOutcome {
                created: if created { 1 } else { 0 },
                skipped: if created { 0 } else { 1 },
                needs_ocr: row.is_image() && !row.is_injectable(),
                warning: None,
            })
        }
        Err(e) => {
            files::remove_stored(&state.data_dir, &rel);
            Err(e.to_string())
        }
    }
}

fn attach_scanned_pdf(
    state: &AppState,
    thread_id: &str,
    p: &Path,
    path: &str,
    filename: &str,
) -> Result<AttachOutcome, String> {
    let raster = llm::pdf_win::rasterize_pdf(p)?;
    if raster.pages.is_empty() {
        return Err("ページがありません。".into());
    }
    let mut rels: Vec<String> = Vec::new();
    let mut created = 0usize;
    let mut needs_ocr = false;
    for page in &raster.pages {
        let id = uuid::Uuid::new_v4().to_string();
        let rel = files::stored_relpath(thread_id, &id, "jpg");
        if let Err(e) = files::write_bytes_into_store(&state.data_dir, &rel, &page.jpeg) {
            for r in &rels {
                files::remove_stored(&state.data_dir, r);
            }
            return Err(e);
        }
        rels.push(rel.clone());
        let title = llm::pdf_win::pdf_page_title(filename, page.page_no);
        let pid = llm::pdf_win::pdf_page_paragraph_id(page.page_no);
        match state.db.insert_llm_source_full(
            thread_id,
            "attach",
            path,
            &title,
            &pid,
            "",
            "",
            "file",
            "image",
            &rel,
            "pending",
            Some(&id),
        ) {
            Ok((row, was_created)) => {
                if row.id != id {
                    files::remove_stored(&state.data_dir, &rel);
                }
                if was_created {
                    created += 1;
                }
                if row.is_image() && !row.is_injectable() {
                    needs_ocr = true;
                }
            }
            Err(e) => {
                for r in &rels {
                    files::remove_stored(&state.data_dir, r);
                }
                return Err(e.to_string());
            }
        }
    }
    let warning = if raster.truncated {
        Some(llm::pdf_win::truncation_warning(
            raster.pages.len() as u32,
            raster.total_pages,
        ))
    } else {
        None
    };
    Ok(AttachOutcome {
        created,
        skipped: 0,
        needs_ocr,
        warning,
    })
}

#[tauri::command]
pub async fn llm_attach_files(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    paths: Vec<String>,
    thread_id: Option<String>,
) -> Result<LlmAttachFilesResult, String> {
    if paths.iter().all(|p| p.trim().is_empty()) {
        return Err("添付するファイルがありません。".into());
    }
    let first_title = paths
        .iter()
        .map(|p| files::file_title(Path::new(p.trim())))
        .find(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "新しい会話".into());
    let (thread, created_thread) =
        resolve_attach_thread(state.inner(), thread_id.as_deref(), &first_title)?;

    if !state.is_llm_busy() {
        state
            .db
            .set_active_llm_thread_id(Some(&thread.id))
            .map_err(|e| e.to_string())?;
    }

    let mut added = 0usize;
    let mut skipped = 0usize;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut wants_ocr = false;
    for raw in &paths {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        match attach_one_os_file(state.inner(), &thread.id, raw) {
            Ok(outcome) => {
                added += outcome.created;
                skipped += outcome.skipped;
                if outcome.needs_ocr {
                    wants_ocr = true;
                }
                if let Some(w) = outcome.warning {
                    warnings.push(w);
                }
            }
            Err(message) => {
                errors.push(LlmAttachFileError {
                    path: raw.to_string(),
                    message,
                });
            }
        }
    }

    if created_thread && added == 0 {
        let _ = state.db.delete_llm_thread(&thread.id);
        files::remove_thread_store(&state.data_dir, &thread.id);
        if errors.is_empty() && skipped > 0 {
            return Err("同じ出典がすでに読込前にあります。".into());
        }
        let msg = errors
            .first()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| "添付するファイルがありません。".into());
        return Err(msg);
    }

    finish_attach(
        &app,
        state.inner(),
        thread,
        added,
        skipped,
        created_thread,
        errors,
        warnings,
        wants_ocr,
    )
    .await
}

fn decode_pasted_image(data_base64: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let cleaned: String = data_base64.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return Err("画像ファイルが空です。".into());
    }
    base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .map_err(|_| "画像データが不正です。".to_string())
}

fn prepare_pasted_image(data_base64: &str, mime: &str) -> Result<(Vec<u8>, &'static str), String> {
    let bytes = decode_pasted_image(data_base64)?;
    let ext = files::pasted_image_ext(mime)?;
    if let Some(err) = files::image_len_error(bytes.len() as u64) {
        return Err(err);
    }
    Ok((bytes, ext))
}

fn unique_paste_label(db: &crate::db::Db, thread_id: &str, base: &str) -> Result<String, String> {
    for n in 1..50u32 {
        let label = files::disambiguate_paste_label(base, n);
        let exists = db
            .find_llm_source_by_path(thread_id, &label)
            .map_err(|e| e.to_string())?;
        if exists.is_none() {
            return Ok(label);
        }
    }
    Ok(format!(
        "{}-{}",
        files::disambiguate_paste_label(base, 50),
        uuid::Uuid::new_v4()
    ))
}

fn attach_pasted_image_bytes(
    db: &crate::db::Db,
    data_dir: &Path,
    thread_id: &str,
    bytes: &[u8],
    ext: &str,
    base_title: &str,
) -> Result<AttachOutcome, String> {
    let label = unique_paste_label(db, thread_id, base_title)?;
    let id = uuid::Uuid::new_v4().to_string();
    let rel = files::stored_relpath(thread_id, &id, ext);
    files::write_bytes_into_store(data_dir, &rel, bytes)?;
    match db.insert_llm_source_full(
        thread_id,
        "attach",
        &label,
        &label,
        "",
        "",
        "",
        "file",
        "image",
        &rel,
        "pending",
        Some(&id),
    ) {
        Ok((row, created)) => {
            if row.id != id && row.stored_relpath != rel {
                files::remove_stored(data_dir, &rel);
            }
            Ok(AttachOutcome {
                created: usize::from(created),
                skipped: usize::from(!created),
                needs_ocr: row.is_image() && !row.is_injectable(),
                warning: None,
            })
        }
        Err(err) => {
            files::remove_stored(data_dir, &rel);
            Err(err.to_string())
        }
    }
}

async fn finish_attach(
    app: &AppHandle,
    state: &Arc<AppState>,
    thread: LlmThreadRow,
    added: usize,
    skipped: usize,
    created_thread: bool,
    errors: Vec<LlmAttachFileError>,
    warnings: Vec<String>,
    wants_ocr: bool,
) -> Result<LlmAttachFilesResult, String> {
    let sources = state
        .db
        .list_llm_sources(&thread.id)
        .map_err(|e| e.to_string())?;
    let thread = state
        .db
        .get_llm_thread(&thread.id)
        .map_err(|e| e.to_string())?
        .unwrap_or(thread);
    let app_for_window = app.clone();
    tauri::async_runtime::spawn_blocking(move || crate::show_chat(&app_for_window))
        .await
        .map_err(|err| format!("チャットを開けません（{err}）。"))?;
    emit_sources_updated(app, &thread.id);
    let settings = state.settings.read().clone();
    let remote_ocr = wants_ocr && llm::endpoints::may_send_off_machine(&settings);
    let ocr_started = wants_ocr && !state.is_llm_busy();
    if ocr_started {
        kick_pending_ocr(app, Arc::clone(state));
    }
    Ok(LlmAttachFilesResult {
        thread,
        sources,
        added,
        skipped,
        created_thread,
        errors,
        remote_ocr,
        ocr_started,
        warnings,
    })
}

#[tauri::command]
pub async fn llm_attach_pasted_image(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    data_base64: String,
    mime: String,
    thread_id: Option<String>,
) -> Result<LlmAttachFilesResult, String> {
    let (bytes, ext) = prepare_pasted_image(&data_base64, &mime)?;
    let title = files::pasted_image_title(chrono::Local::now().naive_local());
    let (thread, created_thread) =
        resolve_attach_thread(state.inner(), thread_id.as_deref(), &title)?;
    if !state.is_llm_busy() {
        state
            .db
            .set_active_llm_thread_id(Some(&thread.id))
            .map_err(|e| e.to_string())?;
    }
    let outcome = match attach_pasted_image_bytes(
        &state.db,
        &state.data_dir,
        &thread.id,
        &bytes,
        ext,
        &title,
    ) {
        Ok(outcome) => outcome,
        Err(err) => {
            if created_thread {
                let _ = state.db.delete_llm_thread(&thread.id);
                files::remove_thread_store(&state.data_dir, &thread.id);
            }
            return Err(err);
        }
    };
    if created_thread && outcome.created == 0 {
        let _ = state.db.delete_llm_thread(&thread.id);
        files::remove_thread_store(&state.data_dir, &thread.id);
        return Err("同じ出典がすでに読込前にあります。".into());
    }
    let warnings = outcome.warning.into_iter().collect();
    finish_attach(
        &app,
        state.inner(),
        thread,
        outcome.created,
        outcome.skipped,
        created_thread,
        Vec::new(),
        warnings,
        outcome.needs_ocr,
    )
    .await
}

#[tauri::command]
pub fn llm_retry_ocr(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Vec<LlmSourceRow>, String> {
    let row = state
        .db
        .get_llm_source(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    if !row.is_image() {
        return Err("画像出典ではありません。".into());
    }
    let members = if crate::llm::transcript::image_group_key(&row).is_some() {
        state
            .db
            .list_llm_image_group(&row.thread_id, &row.path)
            .map_err(|e| e.to_string())?
    } else {
        vec![row.clone()]
    };
    let mut reset = 0usize;
    for m in &members {
        if !m.is_pending() {
            continue;
        }
        if !m.ocr_status.eq_ignore_ascii_case("error") {
            continue;
        }
        state
            .db
            .update_llm_source_ocr(&m.id, "", "pending")
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "出典が見つかりません".to_string())?;
        reset += 1;
    }
    if reset == 0 && row.is_pending() && row.ocr_status.eq_ignore_ascii_case("error") {
        return Err("再読み取りできるページがありません。".into());
    }
    let sources = state
        .db
        .list_llm_sources(&row.thread_id)
        .map_err(|e| e.to_string())?;
    emit_sources_updated(&app, &row.thread_id);
    if !state.is_llm_busy() {
        kick_pending_ocr(&app, state.inner().clone());
    }
    Ok(sources)
}

#[tauri::command]
pub fn llm_image_source_group(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<LlmImageSourceGroup, String> {
    let row = state
        .db
        .get_llm_source(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    if !row.is_image() {
        return Err("画像出典ではありません。".into());
    }
    let mut pages = if crate::llm::transcript::image_group_key(&row).is_some() {
        state
            .db
            .list_llm_image_group(&row.thread_id, &row.path)
            .map_err(|e| e.to_string())?
    } else {
        vec![row.clone()]
    };
    if pages.is_empty() {
        pages.push(row.clone());
    }
    crate::llm::transcript::sort_image_pages(&mut pages);
    let title = crate::llm::transcript::file_label(&row.path, &row.title);
    let can_save = pages.iter().any(|s| s.is_injectable());
    Ok(LlmImageSourceGroup {
        title,
        path: row.path.clone(),
        pages,
        can_save,
    })
}

#[tauri::command]
pub fn llm_save_source_transcript(
    state: State<'_, Arc<AppState>>,
    source_id: String,
    overwrite: bool,
) -> Result<LlmSaveTranscript, String> {
    let row = state
        .db
        .get_llm_source(&source_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    if !row.is_image() {
        return Err("画像出典ではありません。".into());
    }
    let mut members = if crate::llm::transcript::image_group_key(&row).is_some() {
        state
            .db
            .list_llm_image_group(&row.thread_id, &row.path)
            .map_err(|e| e.to_string())?
    } else {
        vec![row.clone()]
    };
    if members.is_empty() {
        members.push(row);
    }
    crate::llm::transcript::sort_image_pages(&mut members);
    let plan = crate::llm::transcript::prepare_transcript_save(&members)?;
    let (existed, written) =
        crate::llm::transcript::write_md_file(&plan.dest, &plan.markdown, overwrite)?;
    Ok(LlmSaveTranscript {
        path: plan.dest.to_string_lossy().into_owned(),
        existed,
        written,
    })
}

#[tauri::command]
pub fn llm_source_image(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<LlmSourceImage, String> {
    let row = state
        .db
        .get_llm_source(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    if !row.is_image() {
        return Err("画像出典ではありません。".into());
    }
    let path = files::resolve_stored(&state.data_dir, &row.stored_relpath)?;
    if !path.is_file() {
        return Err("保存した画像が見つかりません。".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let mime = files::mime_for_ext(&files::file_ext(&path)).to_string();
    Ok(LlmSourceImage {
        mime: mime.clone(),
        data_url: format!("data:{mime};base64,{b64}"),
    })
}

#[tauri::command]
pub fn llm_attached_file_path(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<String, String> {
    let row = state
        .db
        .get_llm_source(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "出典が見つかりません".to_string())?;
    let orig = Path::new(row.path.trim());
    if orig.is_file() {
        return Ok(row.path.trim().to_string());
    }
    if !row.stored_relpath.trim().is_empty() {
        let stored = files::resolve_stored(&state.data_dir, &row.stored_relpath)?;
        if stored.is_file() {
            return Ok(stored.to_string_lossy().into_owned());
        }
    }
    Err("ファイルが見つかりません。".into())
}

pub(crate) fn cut_reply(result: &Result<llm::StreamOutcome, String>) -> llm::thinking::CutReply {
    match result {
        Err(e) if e.starts_with(llm::thinking::THINKING_RUNAWAY_PREFIX) => {
            llm::thinking::CutReply::OverCap
        }
        Err(e) if llm::is_tools_unsupported_error(e) => llm::thinking::CutReply::ToolsRejected,
        Err(_) => llm::thinking::CutReply::Other,
        Ok(out) if !out.tool_calls.is_empty() => llm::thinking::CutReply::NeedsTools,
        // An unclosed tool call has its own single retry, so it is not empty.
        Ok(out) if out.content.trim().is_empty() && !out.unclosed_tool_call => {
            llm::thinking::CutReply::Empty
        }
        Ok(_) => llm::thinking::CutReply::Answer,
    }
}

/// A phantom [n] may call tools again only while rounds remain.
/// At the cap the retry stays tool-free, so it is not the round-limit final answer.
fn phantom_retry_enables_tools(unlimited_rounds: bool, rounds: usize, max_rounds: usize) -> bool {
    unlimited_rounds || rounds < max_rounds
}

/// Tools stay off when this turn already learned the server rejects them, and
/// when cut recovery itself removed them. A tool-less call on a tool-capable
/// server does not set `tools_locked_off`, so rounds may restore tools.
fn phantom_retry_tools_on(
    unlimited_rounds: bool,
    rounds: usize,
    max_rounds: usize,
    tools_locked_off: bool,
    retried_without_tools: bool,
) -> bool {
    phantom_retry_enables_tools(unlimited_rounds, rounds, max_rounds)
        && !tools_locked_off
        && !retried_without_tools
}

/// True when the following model call still offers tools.
fn next_round_offers_tools(
    use_tools: bool,
    tools_off: bool,
    unlimited_rounds: bool,
    rounds: usize,
    max_rounds: usize,
    closing_phase: bool,
    post_budget_rounds: usize,
    tool_used: usize,
    tool_budget: usize,
) -> bool {
    if !use_tools || tools_off {
        return false;
    }
    if !unlimited_rounds && rounds >= max_rounds {
        return false;
    }
    let closing_after = closing_phase || tool_used >= tool_budget;
    let post_after = if closing_phase {
        post_budget_rounds.saturating_add(1)
    } else {
        0
    };
    !(closing_after && post_after >= tools::MAX_POST_BUDGET_ROUNDS)
}

#[allow(clippy::too_many_arguments)]
fn record_round_metrics(
    round_tools: &mut Vec<String>,
    round_query_counts: &mut Vec<u32>,
    round_result_codes: &mut Vec<String>,
    round_hits_new: &mut u32,
    round_hits_seen: &mut u32,
    name: &str,
    arguments: &str,
    code: &str,
    hits_new: u32,
    hits_seen: u32,
) {
    tools::note_round_call(
        round_tools,
        round_query_counts,
        round_result_codes,
        round_hits_new,
        round_hits_seen,
        name,
        arguments,
        code,
        hits_new,
        hits_seen,
    );
}

fn phantom_cite_hint(tools_on: bool) -> &'static str {
    if tools_on {
        PHANTOM_CITE_HINT
    } else {
        PHANTOM_CITE_HINT_NO_TOOLS
    }
}

enum PhantomRetryAnswer {
    Retry,
    Original,
    EmptyNotice,
}

/// An empty phantom-cite retry keeps the first answer. An empty first reply is the notice.
fn answer_after_phantom_retry(retry_empty: bool, had_original: bool) -> PhantomRetryAnswer {
    if !retry_empty {
        PhantomRetryAnswer::Retry
    } else if had_original {
        PhantomRetryAnswer::Original
    } else {
        PhantomRetryAnswer::EmptyNotice
    }
}

struct PhantomOriginal {
    content: String,
    reasoning: String,
    source_ids: std::collections::HashSet<String>,
}

struct RecoveredCut {
    content: String,
    reasoning: String,
    /// Sources that already existed when this answer was produced.
    source_ids: std::collections::HashSet<String>,
}

/// The cut already answered. A later retry must not replace this with a failure.
/// Text that rides along with a tool call is a preamble, not a new answer.
fn remember_recovered_cut(
    slot: &mut Option<RecoveredCut>,
    thinking_was_cut: bool,
    content: &str,
    reasoning: &str,
    has_tool_calls: bool,
    source_ids: std::collections::HashSet<String>,
) {
    if thinking_was_cut && !has_tool_calls && !content.trim().is_empty() {
        *slot = Some(RecoveredCut {
            content: content.to_string(),
            reasoning: reasoning.to_string(),
            source_ids,
        });
    }
}

fn recovered_cut_to_keep(slot: &Option<RecoveredCut>) -> Option<&RecoveredCut> {
    slot.as_ref().filter(|row| !row.content.trim().is_empty())
}

/// Phantom text wins, then the cut answer. Sources are those from that moment.
fn take_kept_answer(
    phantom: &mut Option<PhantomOriginal>,
    recovered: &mut Option<RecoveredCut>,
) -> Option<RecoveredCut> {
    if let Some(original) = phantom.take() {
        return Some(RecoveredCut {
            content: original.content,
            reasoning: original.reasoning,
            source_ids: original.source_ids,
        });
    }
    let kept = recovered.take()?;
    if kept.content.trim().is_empty() {
        None
    } else {
        Some(kept)
    }
}

/// Remember the first phantom answer and the source ids that existed then.
/// A later retry must not replace it, and must not bind a newly fetched row to it.
fn remember_phantom_answer(
    slot: &mut Option<PhantomOriginal>,
    content: &str,
    reasoning: &str,
    sources: &[LlmSourceRow],
) {
    if slot.is_some() || !answer_has_phantom_cites(content, sources) {
        return;
    }
    slot.replace(PhantomOriginal {
        content: content.to_string(),
        reasoning: reasoning.to_string(),
        source_ids: sources.iter().map(|source| source.id.clone()).collect(),
    });
}

/// A saved answer already used `[n]`. Later sources must start above that.
/// Notices are instructions to the user, not citations the model wrote.
fn raise_ledger_for_kept_answer(db: &crate::db::Db, thread_id: &str, content: &str) {
    let max_n = parse_cited_nos(content)
        .into_iter()
        .filter(|n| *n > 0 && *n <= crate::db::LLM_CITE_SCAN_MAX)
        .max()
        .unwrap_or(0);
    if max_n > 0 {
        let _ = db.raise_llm_cite_counter(thread_id, max_n);
    }
}

/// The one place a finished assistant answer is stored. Every non-notice answer,
/// including a phantom retry and a round-limit final answer, advances the ledger here.
fn save_assistant_answer(
    db: &crate::db::Db,
    thread_id: &str,
    content: &str,
    reasoning: &str,
    kind: &str,
    original_content: &str,
    script_fix: &str,
) -> Result<crate::db::LlmMessageRow, String> {
    if kind != crate::db::LLM_MESSAGE_NOTICE {
        raise_ledger_for_kept_answer(db, thread_id, content);
    }
    db.insert_llm_message_stored(
        thread_id,
        "assistant",
        content,
        reasoning,
        "",
        "",
        "",
        kind,
        original_content,
        script_fix,
    )
    .map_err(|e| e.to_string())
}

/// The last few user turns, so 「第2条も同様に」 still sees 「中国語に訳して」.
fn recent_user_prompt(history: &[crate::db::LlmMessageRow]) -> String {
    let mut texts = Vec::new();
    for message in history {
        if message.role == "user" {
            texts.push(message.content.as_str());
        }
    }
    let start = texts
        .len()
        .saturating_sub(crate::llm::han_fix::RECENT_USER_TURNS);
    texts[start..].join("\n")
}

/// One local completion for the dirty segments only. Tools and thinking stay off.
///
/// `Err("rewrite-stopped")` means the user stopped this stage. `Err("timeout")`
/// and any other error keep the step-1 text with no cancel banner.
async fn rewrite_foreign_reply<R: Runtime>(
    app: &AppHandle<R>,
    settings: &crate::db::Settings,
    cancel: Arc<AtomicBool>,
    request_id: &str,
    thread_id: &str,
    segments: Vec<String>,
    answer_tokens: &mut crate::llm::answer_metrics::AnswerTokenTally,
) -> Result<Vec<crate::llm::han_fix::SegmentRewrite>, String> {
    if segments.is_empty() {
        return Ok(Vec::new());
    }
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("rewrite-stopped".into());
    }
    let _ = app.emit(
        "llm-chat-delta",
        LlmChatDelta {
            request_id: request_id.to_string(),
            thread_id: thread_id.to_string(),
            text: crate::llm::han_fix::REWRITE_STATUS.into(),
            kind: "status".into(),
        },
    );
    harness_metrics::foreign_script_rewrite();
    let mut thinking_off = settings.clone();
    thinking_off.llm_thinking = "off".into();
    let prompt = crate::llm::han_fix::foreign_rewrite_request(&segments);
    let turns = vec![ChatTurn::text("user", prompt)];
    let app_status = app.clone();
    let req_status = request_id.to_string();
    let tid_status = thread_id.to_string();
    let mut last_heartbeat = std::time::Instant::now();
    let call = llm::stream_chat(
        &thinking_off,
        &turns,
        cancel.clone(),
        None,
        llm::runaway_chars_for(&settings.llm_base_url),
        Some(false),
        None,
        move |kind, delta| {
            // Status only. A reset would clear the answer already on screen.
            if kind == "status" {
                let _ = app_status.emit(
                    "llm-chat-delta",
                    LlmChatDelta {
                        request_id: req_status.clone(),
                        thread_id: tid_status.clone(),
                        text: delta.to_string(),
                        kind: kind.to_string(),
                    },
                );
                return;
            }
            let now = std::time::Instant::now();
            if now.duration_since(last_heartbeat) < std::time::Duration::from_secs(5) {
                return;
            }
            last_heartbeat = now;
            let _ = app_status.emit(
                "llm-chat-delta",
                LlmChatDelta {
                    request_id: req_status.clone(),
                    thread_id: tid_status.clone(),
                    text: String::new(),
                    kind: "heartbeat".into(),
                },
            );
        },
    );
    let streamed = match tokio::time::timeout(
        std::time::Duration::from_secs(crate::llm::han_fix::REWRITE_TIMEOUT_SECS),
        call,
    )
    .await
    {
        Err(_) => return Err("timeout".into()),
        Ok(Err(error)) if llm::is_cancelled_error(&error) => return Err("rewrite-stopped".into()),
        Ok(Err(error)) => return Err(error),
        Ok(Ok(out)) => out,
    };
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("rewrite-stopped".into());
    }
    answer_tokens.record_outcome(&streamed);
    let bodies = crate::llm::han_fix::parse_rewritten_segments(&streamed.content, segments.len());
    Ok(bodies
        .into_iter()
        .map(|text| crate::llm::han_fix::SegmentRewrite {
            text,
            finish_reason: streamed.finish_reason.clone(),
        })
        .collect())
}

/// A kept answer may cite only sources that existed when it was written.
fn citations_for_saved_answer(
    consumed: &[(String, i64)],
    answer: &str,
    existed: Option<&std::collections::HashSet<String>>,
) -> Vec<(String, i64)> {
    let mut cited = consumed_cited_in_answer(consumed, answer);
    if let Some(ids) = existed {
        cited.retain(|(id, _)| ids.contains(id));
    }
    cited
}

/// Cites in the saved text, plus cites that only the pre-retry body still names.
fn citations_kept_for_answer(
    consumed: &[(String, i64)],
    saved: &str,
    earlier: &str,
    existed: Option<&std::collections::HashSet<String>>,
) -> Vec<(String, i64)> {
    let mut cited = citations_for_saved_answer(consumed, saved, existed);
    if earlier.trim().is_empty() {
        return cited;
    }
    for extra in citations_for_saved_answer(consumed, earlier, existed) {
        if !cited.iter().any(|(id, _)| id == &extra.0) {
            cited.push(extra);
        }
    }
    cited
}

/// For an answer with no `[n]`: list this turn's search hits under it, so the
/// reader can check them. Note reads stay badges and are not candidates.
fn keep_candidate_sources(
    db: &crate::db::Db,
    thread_id: &str,
    assistant_message_id: &str,
    consumed: &[(String, i64)],
    existed: Option<&std::collections::HashSet<String>>,
) -> Result<(), rusqlite::Error> {
    let ids: Vec<String> = db
        .list_llm_sources(thread_id)?
        .into_iter()
        .filter(|row| row.is_tool_origin() && row.is_pending() && !row.is_note())
        .filter(|row| consumed.iter().any(|(id, _)| id == &row.id))
        .filter(|row| existed.is_none_or(|ids| ids.contains(&row.id)))
        .map(|row| row.id)
        .collect();
    db.keep_llm_source_candidates(&ids, assistant_message_id)
}

struct RewrittenAnswer {
    content: String,
    reasoning: String,
    empty_reply: bool,
    /// Empty, [`llm::completeness::KIND_RETRIED`], [`llm::completeness::KIND_CONTINUED`],
    /// or [`llm::completeness::KIND_INCOMPLETE`].
    flag: &'static str,
    cancelled: bool,
    /// Text whose `[n]` must stay bound even when `content` replaced it.
    cited_body: String,
}

enum Rewrite {
    Done(RewrittenAnswer),
}

fn kept_original(
    content: String,
    reasoning: String,
    empty_reply: bool,
    cancelled: bool,
) -> Rewrite {
    let flag = if content.trim().is_empty() && empty_reply {
        ""
    } else {
        llm::completeness::KIND_INCOMPLETE
    };
    Rewrite::Done(RewrittenAnswer {
        cited_body: content.clone(),
        content,
        reasoning,
        empty_reply,
        flag,
        cancelled,
    })
}

/// One extra completion when the finished body fails the completeness check.
/// Thinking and tools stay off. A cut-off answer is continued; anything else is
/// rewritten. A failed or cancelled second call keeps the first answer.
async fn rewrite_incomplete_answer<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    settings: &crate::db::Settings,
    turns: &mut Vec<ChatTurn>,
    inject_budget: usize,
    cancel: Arc<AtomicBool>,
    request_id: &str,
    thread_id: &str,
    question: &str,
    content: String,
    reasoning: String,
    finish_reason: String,
    app_notice: bool,
    empty_reply: bool,
    produced_work: bool,
    answer_tokens: &mut crate::llm::answer_metrics::AnswerTokenTally,
    partial: &Mutex<PartialBuf>,
) -> Rewrite {
    let problem = llm::completeness::finished_answer_problem(
        question,
        &content,
        &reasoning,
        &finish_reason,
        app_notice,
        empty_reply,
        produced_work,
    );
    let mut gate = llm::completeness::CompletenessRetry::new();
    if problem.is_none() || gate.observe(true) != llm::completeness::CompletenessStep::RetryOnce {
        return Rewrite::Done(RewrittenAnswer {
            content,
            reasoning,
            empty_reply,
            flag: "",
            cancelled: false,
            cited_body: String::new(),
        });
    }
    let continue_answer = problem == Some(llm::completeness::AnswerProblem::Truncated);
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return kept_original(content, reasoning, empty_reply, true);
    }

    let prompt = if continue_answer {
        llm::completeness::continuation_retry_prompt(&reasoning)
    } else {
        llm::completeness::conclusion_retry_prompt(&reasoning)
    };
    if !empty_reply && !content.trim().is_empty() {
        turns.push(ChatTurn::text("assistant", content.clone()));
    }
    turns.push(ChatTurn::text("user", prompt));
    let steered = state.peek_llm_steers();
    if !steered.is_empty() {
        turns.push(ChatTurn::text("user", steer_model_text(&steered)));
    }
    crate::llm::context::fit_followup_request(turns, inject_budget);
    emit_chat_reset(app, request_id, thread_id);
    clear_partial(partial);
    let _ = app.emit(
        "llm-chat-delta",
        LlmChatDelta {
            request_id: request_id.to_string(),
            thread_id: thread_id.to_string(),
            text: if continue_answer {
                llm::completeness::CONTINUE_STATUS
            } else {
                llm::completeness::RETRY_STATUS
            }
            .into(),
            kind: "status".into(),
        },
    );

    // Thinking off on every completeness retry. Leaving it on repeats a runaway
    // think and then throws the first answer away.
    let mut thinking_off = settings.clone();
    thinking_off.llm_thinking = "off".into();
    let app2 = app.clone();
    let req = request_id.to_string();
    let tid = thread_id.to_string();
    harness_metrics::incomplete_rewrite();
    // The rewrite stream is not the kept answer. Note it only so a later
    // cancel does not treat the rewrite text as a second saved partial.
    let streamed = llm::stream_chat(
        &thinking_off,
        turns,
        cancel,
        None,
        llm::runaway_chars_for(&settings.llm_base_url),
        Some(false),
        None,
        move |kind, delta| {
            let _ = app2.emit(
                "llm-chat-delta",
                LlmChatDelta {
                    request_id: req.clone(),
                    thread_id: tid.clone(),
                    text: delta.to_string(),
                    kind: kind.to_string(),
                },
            );
        },
    )
    .await;
    if let Err(error) = &streamed {
        // The call failed, so the instruction stays queued for a later call or the job end.
        pop_unsent_steer(turns);
        // Keep the first answer. Drop any rewrite text so it is not saved again.
        clear_partial(partial);
        return kept_original(
            content,
            reasoning,
            empty_reply,
            llm::is_cancelled_error(error),
        );
    }
    let out = match streamed {
        Ok(out) if !out.content.trim().is_empty() => out,
        _ => {
            pop_unsent_steer(turns);
            return kept_original(content, reasoning, empty_reply, false);
        }
    };
    // A cut-off answer stays as written. The continuation is appended under it.
    // length / max_tokens, or a continuation that still stops midway, is incomplete.
    if continue_answer {
        answer_tokens.record_outcome(&out);
        commit_steer_if_model_saw_it(app, state, thread_id, turns, &steered);
        let appended = llm::completeness::append_continuation(&content, &out.content);
        // The saved text closes an open fence and may open it again. Judge the
        // cut on that combined body, not on the continuation's fence lines alone.
        let unfinished = llm::completeness::assess_answer(
            question,
            &appended,
            &out.reasoning,
            &out.finish_reason,
        ) == Some(llm::completeness::AnswerProblem::Truncated);
        return Rewrite::Done(RewrittenAnswer {
            cited_body: content,
            content: appended,
            reasoning,
            empty_reply: false,
            flag: if unfinished {
                llm::completeness::KIND_INCOMPLETE
            } else {
                llm::completeness::KIND_CONTINUED
            },
            cancelled: false,
        });
    }
    let problem = llm::completeness::assess_answer(
        question,
        &out.content,
        &out.reasoning,
        &out.finish_reason,
    );
    let second_bad = problem.is_some();
    if second_bad || gate.observe(second_bad) != llm::completeness::CompletenessStep::Keep {
        // This rewrite is discarded. Leave the instruction queued so the following
        // call can apply it, instead of storing it under an answer that ignored it.
        pop_unsent_steer(turns);
        return kept_original(content, reasoning, empty_reply, false);
    }
    answer_tokens.record_outcome(&out);
    commit_steer_if_model_saw_it(app, state, thread_id, turns, &steered);
    Rewrite::Done(RewrittenAnswer {
        cited_body: content,
        content: out.content,
        reasoning: out.reasoning,
        empty_reply: false,
        flag: llm::completeness::KIND_RETRIED,
        cancelled: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCall;

    /// Mirrors the parallel-prefetch apply loop: cap skips must not shift prefetched results.
    fn parallel_round_tool_contents(
        calls: &[ToolCall],
        prefetched: &[tools::ToolExec],
    ) -> Vec<(String, String)> {
        let mut law_calls = 0usize;
        let mut out = Vec::with_capacity(calls.len());
        for (i, tc) in calls.iter().enumerate() {
            if tc.name == tools::TOOL_LAW && law_calls >= tools::MAX_LAW_CALLS {
                out.push((tc.id.clone(), tools::law_call_limit_message().to_string()));
                continue;
            }
            if tc.name == tools::TOOL_LAW {
                law_calls += 1;
            }
            out.push((tc.id.clone(), prefetched[i].content.clone()));
        }
        out
    }

    #[test]
    fn parallel_prefetch_keeps_index_aligned_results_past_law_cap() {
        let calls: Vec<ToolCall> = (0..11)
            .map(|n| ToolCall {
                id: format!("law-{n}"),
                name: tools::TOOL_LAW.into(),
                arguments: "{}".into(),
            })
            .chain(std::iter::once(ToolCall {
                id: "usage-1".into(),
                name: tools::TOOL_READ_USAGE.into(),
                arguments: r#"{"topic":"status"}"#.into(),
            }))
            .collect();
        let mut prefetched: Vec<tools::ToolExec> = (0..10)
            .map(|n| tools::ToolExec::text(format!("民法 第{n}条")))
            .collect();
        prefetched.push(tools::ToolExec::text("民法 第10条"));
        prefetched.push(tools::ToolExec::text("いまの設定です"));
        let results = parallel_round_tool_contents(&calls, &prefetched);
        assert_eq!(results.len(), 12);
        assert_eq!(results[10].0, "law-10");
        assert_eq!(results[10].1, tools::law_call_limit_message());
        assert_eq!(results[11].0, "usage-1");
        assert_eq!(results[11].1, "いまの設定です");
        assert_ne!(results[11].1, results[9].1);
    }

    /// Tool output is appended after `assemble_turns` already sized the context, so it has
    /// to be trimmed here or the request overflows the window.
    #[test]
    fn tool_results_are_trimmed_to_the_reserve() {
        let body = "あ".repeat(100);
        assert_eq!(
            fit_tool_text(body.clone(), 500, 0),
            body,
            "content within the reserve passes through untouched"
        );

        let trimmed = fit_tool_text(body.clone(), 20, 0);
        assert!(trimmed.chars().count() < body.chars().count());
        assert!(
            trimmed.contains("省略"),
            "the model must be told the result was cut: {trimmed}"
        );

        let exhausted = fit_tool_text(body, 20, 20);
        assert!(
            exhausted.contains("省略"),
            "a spent reserve yields a notice, not silence: {exhausted}"
        );
        assert!(exhausted.chars().count() < 40);
    }

    #[test]
    fn inject_final_source_turn_appends_user_block() {
        let mut s = LlmSourceRow {
            id: "hit".into(),
            thread_id: "t".into(),
            sort_order: 0,
            origin: "tool".into(),
            path: "C:\\民法.md".into(),
            title: "民法.md".into(),
            paragraph_id: "p1".into(),
            body: "第936条".into(),
            query: String::new(),
            created_at: 0,
            grain: "unit".into(),
            unit_body: String::new(),
            injected_user_message_id: String::new(),
            cited_assistant_message_id: String::new(),
            cite_no: 2,
            kind: "text".into(),
            stored_relpath: String::new(),
            ocr_status: String::new(),
        };
        let mut turns = vec![ChatTurn {
            role: "tool".into(),
            content: crate::llm::context::format_sources(std::slice::from_ref(&s)),
            name: Some("search_index".into()),
            tool_call_id: Some("c1".into()),
            tool_calls: None,
            reasoning: None,
            images: Vec::new(),
        }];
        assert!(inject_final_source_turn(
            &mut turns,
            std::slice::from_ref(&s),
            &[("hit".into(), 2)],
            true,
            usize::MAX,
        ));
        let blob = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(blob.matches("第936条").count(), 1, "{blob}");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].role, "user");
        assert!(turns[0].content.contains("第936条"), "{}", turns[0].content);
        assert!(
            !turns[1].content.contains("第936条"),
            "a cite already in the tool result is not copied again: {}",
            turns[1].content
        );
        assert!(
            !turns[1].content.contains("【出典】"),
            "the tool body is not copied onto the hint turn: {}",
            turns[1].content
        );
        assert!(
            turns[1].content.contains("[n]"),
            "the cite instruction stays when the body is already in the tool result: {}",
            turns[1].content
        );
        assert!(turns[1]
            .content
            .contains(crate::llm::context::FINAL_CITE_HINT));
        assert!(turns[1].content.contains("ツールはこれ以上"));
        s.id = "other".into();
        let mut empty = Vec::new();
        assert!(!inject_final_source_turn(
            &mut empty,
            std::slice::from_ref(&s),
            &[("hit".into(), 2)],
            false,
            usize::MAX,
        ));
    }

    #[test]
    fn injected_turn_does_not_repeat_an_attachment_already_on_the_question() {
        let body = "添付の本文です。二度送らない。".repeat(40);
        let mut attached = LlmSourceRow {
            id: "file".into(),
            thread_id: "t".into(),
            sort_order: 0,
            origin: "attach".into(),
            path: r"C:\docs\memo.txt".into(),
            title: "memo.txt".into(),
            paragraph_id: String::new(),
            body: body.clone(),
            query: String::new(),
            created_at: 0,
            grain: "file".into(),
            unit_body: String::new(),
            injected_user_message_id: String::new(),
            cited_assistant_message_id: String::new(),
            cite_no: 3,
            kind: "text".into(),
            stored_relpath: String::new(),
            ocr_status: String::new(),
        };
        let header = crate::llm::context::source_header_lines(&attached)[0].clone();
        let truncated = format!("【出典】\n{header}\n{}\n\n【質問】\n見て", &body[..12]);
        let mut turns = vec![ChatTurn::text("user", truncated)];
        assert!(inject_final_source_turn(
            &mut turns,
            std::slice::from_ref(&attached),
            &[("file".into(), 3)],
            true,
            32_768,
        ));
        let blob = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            blob.matches(body.as_str()).count(),
            0,
            "a truncated copy on the question is still that source: {blob}"
        );
        assert!(turns
            .iter()
            .any(|turn| turn.content.contains(STOP_TOOLS_HINT)));
        let full = "あ".repeat(40_000);
        attached.body = full.clone();
        let stored = fit_tool_text(
            crate::llm::context::format_sources(std::slice::from_ref(&attached)),
            2_000,
            0,
        );
        assert!(stored.contains("[3]"));
        assert!(!stored.contains(&full));
        let tool = ChatTurn {
            role: "tool".into(),
            content: stored.clone(),
            name: Some("read_unit".into()),
            tool_call_id: Some("c".into()),
            tool_calls: None,
            reasoning: None,
            images: Vec::new(),
        };
        let mut wide = vec![ChatTurn::text("user", "質問"), tool];
        assert!(
            inject_final_source_turn(
                &mut wide,
                std::slice::from_ref(&attached),
                &[("file".into(), 3)],
                false,
                8_000,
            ),
            "the cite instruction is still added"
        );
        assert_eq!(wide[1].content, stored);
        assert!(wide
            .last()
            .unwrap()
            .content
            .contains(crate::llm::context::FINAL_CITE_HINT));
        assert!(!wide.iter().any(|turn| turn.content.contains(&full)));
    }

    #[test]
    fn injection_does_not_restore_tool_hits_cut_out_of_the_result() {
        let mut rows = Vec::new();
        for n in 1..=8 {
            let body = format!("HIT{n}-{}", "あ".repeat(1_200));
            rows.push(LlmSourceRow {
                id: format!("h{n}"),
                thread_id: "t".into(),
                sort_order: n,
                origin: "tool".into(),
                path: format!(r"C:\law\{n}.txt"),
                title: format!("{n}.txt"),
                paragraph_id: format!("p{n}"),
                body,
                query: String::new(),
                created_at: 0,
                grain: "unit".into(),
                unit_body: String::new(),
                injected_user_message_id: String::new(),
                cited_assistant_message_id: String::new(),
                cite_no: n,
                kind: "text".into(),
                stored_relpath: String::new(),
                ocr_status: String::new(),
            });
        }
        let stored = fit_tool_text(crate::llm::context::format_sources(&rows), 3_000, 0);
        assert!(stored.contains("[1]"), "{stored}");
        let cut: Vec<_> = rows
            .iter()
            .filter(|row| !stored.contains(&row.body))
            .map(|row| row.cite_no)
            .collect();
        assert!(
            cut.len() >= 2,
            "the fixture must cut later hits, stored tokens {}",
            estimate_tokens(&stored)
        );
        let consumed: Vec<_> = rows
            .iter()
            .map(|row| (row.id.clone(), row.cite_no))
            .collect();
        let mut turns = vec![ChatTurn {
            role: "tool".into(),
            content: stored,
            name: Some("search_index".into()),
            tool_call_id: Some("c".into()),
            tool_calls: None,
            reasoning: None,
            images: Vec::new(),
        }];
        assert!(inject_final_source_turn(
            &mut turns, &rows, &consumed, true, 16_384,
        ));
        let blob = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for row in rows.iter().filter(|row| cut.contains(&row.cite_no)) {
            assert!(
                !blob.contains(&row.body),
                "hit {} was cut from the tool result and must not come back",
                row.cite_no
            );
        }
        assert!(blob.contains(crate::llm::context::FINAL_CITE_HINT));
    }

    #[test]
    fn injected_turn_stays_inside_the_reply_reserve() {
        let split = context_budget(16_384, 2_105, 200).expect("room for a short question");
        let budget = split.messages + split.tool_allowance;
        assert_eq!(
            16_384 - 2_105 - budget,
            crate::llm::context::reply_headroom_tokens(16_384)
        );
        let full = "あ".repeat(40_000);
        let hit = LlmSourceRow {
            id: "hit".into(),
            thread_id: "t".into(),
            sort_order: 0,
            origin: "attach".into(),
            path: r"C:\law\民法.txt".into(),
            title: "民法.txt".into(),
            paragraph_id: "p9".into(),
            body: full.clone(),
            query: String::new(),
            created_at: 0,
            grain: "unit".into(),
            unit_body: String::new(),
            injected_user_message_id: String::new(),
            cited_assistant_message_id: String::new(),
            cite_no: 9,
            kind: "text".into(),
            stored_relpath: String::new(),
            ocr_status: String::new(),
        };
        let mut turns = vec![ChatTurn::text("user", "質問")];
        assert!(inject_final_source_turn(
            &mut turns,
            std::slice::from_ref(&hit),
            &[("hit".into(), 9)],
            false,
            budget,
        ));
        let tokens: usize = turns.iter().map(crate::llm::context::turn_tokens).sum();
        assert!(tokens <= budget, "{tokens} > {budget}");
        let injected = turns.last().unwrap();
        assert!(
            injected
                .content
                .contains(crate::llm::context::FINAL_CITE_HINT),
            "{}",
            injected.content
        );
        assert!(!injected.content.contains(&full));
    }

    #[test]
    fn refused_question_is_removed_from_replayed_history() {
        let (dir, db) = temp_db("refuse");
        let thread = db.create_llm_thread("会話", true).unwrap();
        let row = db
            .insert_llm_message(&thread.id, "user", &"あ".repeat(40_000))
            .unwrap();
        discard_refused_user_message(&db, &row.id);
        let history = db.list_llm_messages(&thread.id).unwrap();
        assert!(history.is_empty());
        let (turns, _) = assemble_turns("役割", &[], &history, 500);
        assert!(turns.iter().all(|turn| turn.role != "user"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn required_prompt_ignores_a_pending_attachment() {
        let body = "添".repeat(20_000);
        let mut file = LlmSourceRow {
            id: "file".into(),
            thread_id: "t".into(),
            sort_order: 0,
            origin: "attach".into(),
            path: r"C:\docs\添付.txt".into(),
            title: "添付.txt".into(),
            paragraph_id: String::new(),
            body: body.clone(),
            query: String::new(),
            created_at: 0,
            grain: "file".into(),
            unit_body: String::new(),
            injected_user_message_id: String::new(),
            cited_assistant_message_id: String::new(),
            cite_no: 1,
            kind: "text".into(),
            stored_relpath: String::new(),
            ocr_status: String::new(),
        };
        let with_file = required_prompt_tokens("役割", "見て", std::slice::from_ref(&file), "");
        assert!(with_file < estimate_tokens(&body), "{with_file}");
        assert!(context_budget(16_384, 2_105, with_file).is_some());
        file.body.clear();
        let question = "あ".repeat(40_000);
        let too_big = required_prompt_tokens("役割", &question, &[], "");
        assert!(context_budget(16_384, 2_105, too_big).is_none());
    }

    #[test]
    fn phantom_retry_at_the_round_cap_stays_tool_free() {
        assert!(phantom_retry_enables_tools(false, 7, 8));
        assert!(
            !phantom_retry_enables_tools(false, 8, 8),
            "the cap is already used, so the retry must not turn tools back on"
        );
        assert!(!phantom_retry_enables_tools(false, 9, 8));
        assert!(
            phantom_retry_enables_tools(true, 8, 0),
            "unlimited rounds keep tools on"
        );
    }

    #[test]
    fn phantom_retry_at_the_cap_does_not_ask_for_tools_and_keeps_an_empty_retry() {
        let hint = phantom_cite_hint(false);
        assert_ne!(hint, PHANTOM_CITE_HINT);
        assert!(
            !hint.contains("ツールで"),
            "a tool-free retry must not tell the model to call a tool: {hint}"
        );
        assert!(phantom_cite_hint(true).contains("ツールで"));
        assert!(matches!(
            answer_after_phantom_retry(true, true),
            PhantomRetryAnswer::Original
        ));
        assert!(matches!(
            answer_after_phantom_retry(false, true),
            PhantomRetryAnswer::Retry
        ));
        assert!(matches!(
            answer_after_phantom_retry(true, false),
            PhantomRetryAnswer::EmptyNotice
        ));
    }

    #[test]
    fn pasted_image_is_stored_for_the_same_pre_read_as_a_file() {
        let (dir, db) = temp_db("paste-image");
        let thread = db.create_llm_thread("会話", false).unwrap();
        let png = [0x89u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        let title = "貼り付け画像（2026-11-12 11時59分01秒）";
        let outcome = attach_pasted_image_bytes(&db, &dir, &thread.id, &png, "png", title).unwrap();
        assert_eq!(outcome.created, 1);
        assert!(outcome.needs_ocr);
        let sources = db.list_llm_sources(&thread.id).unwrap();
        assert_eq!(sources.len(), 1);
        let row = &sources[0];
        assert_eq!(row.kind, "image");
        assert_eq!(row.ocr_status, "pending");
        assert_eq!(row.title, title);
        assert_eq!(row.path, title);
        assert!(row.body.is_empty());
        assert!(row.cite_no > 0);
        assert!(crate::llm::tools::thread_has_relook_image(&sources));
        let stored = files::resolve_stored(&dir, &row.stored_relpath).unwrap();
        assert_eq!(std::fs::read(&stored).unwrap(), png);
        let again = attach_pasted_image_bytes(&db, &dir, &thread.id, &png, "png", title).unwrap();
        assert_eq!(again.created, 1);
        let sources = db.list_llm_sources(&thread.id).unwrap();
        assert_eq!(sources.len(), 2);
        assert_ne!(sources[0].path, sources[1].path);
        assert!(sources[1].title.contains('・'), "{}", sources[1].title);
        assert_ne!(sources[0].cite_no, sources[1].cite_no);
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(png);
        let prepared = prepare_pasted_image(&encoded, "image/png").unwrap();
        assert_eq!(prepared.0, png);
        assert_eq!(prepared.1, "png");
        assert!(prepare_pasted_image("@@@@", "image/png").is_err());
        assert!(prepare_pasted_image(&encoded, "image/bmp")
            .unwrap_err()
            .contains("対応していない形式"));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn temp_db(label: &str) -> (std::path::PathBuf, crate::db::Db) {
        let dir = std::env::temp_dir().join(format!(
            "argos-{label}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
        (dir, db)
    }

    /// Turn 1 searches [1]–[4], the answer cites only [1], and the rest are deleted.
    fn thread_after_partial_citation(db: &crate::db::Db) -> crate::db::LlmThreadRow {
        let thread = db.create_llm_thread("調査", true).unwrap();
        let user = db
            .insert_llm_message(&thread.id, "user", "Aを調べて")
            .unwrap();
        let assistant = db
            .insert_llm_message(&thread.id, "assistant", "Aです [1]")
            .unwrap();
        let titles = ["A", "B", "C", "D"];
        let mut rows = Vec::new();
        for (index, title) in titles.iter().enumerate() {
            let n = (index + 1) as i64;
            let (row, created) = db
                .insert_llm_source(
                    &thread.id,
                    "tool",
                    &format!("path-{title}"),
                    title,
                    &format!("p{n}"),
                    title,
                    "query",
                )
                .unwrap();
            assert!(created);
            assert_eq!(row.cite_no, n);
            rows.push(row);
        }
        let tool_text = crate::llm::context::format_sources(&rows);
        assert!(tool_text.contains("[1]"));
        assert!(tool_text.contains("[4]"));
        db.insert_llm_message_full(
            &thread.id,
            "tool",
            &tool_text,
            "",
            "",
            "call-1",
            "search_index",
            "",
        )
        .unwrap();
        db.consume_llm_sources(&[(rows[0].id.clone(), 1)], &user.id, &assistant.id)
            .unwrap();
        assert_eq!(db.delete_uncited_tool_sources(&thread.id).unwrap(), 3);
        db.insert_llm_message(&thread.id, "user", "これも見て")
            .unwrap();
        thread
    }

    fn user_block_for(db: &crate::db::Db, thread_id: &str) -> String {
        let sources = db.list_llm_sources(thread_id).unwrap();
        let history = db.list_llm_messages(thread_id).unwrap();
        let (turns, _) = assemble_turns("役割", &sources, &history, 80_000);
        turns
            .iter()
            .rev()
            .find(|turn| turn.role == "user")
            .map(|turn| turn.content.clone())
            .unwrap_or_default()
    }

    #[test]
    fn attach_after_deleted_uncited_hits_gets_the_next_ledger_number() {
        let (dir, db) = temp_db("cite-attach");
        let thread = thread_after_partial_citation(&db);
        let (file, _) = db
            .insert_llm_source(
                &thread.id,
                "attach",
                r"C:\memo.txt",
                "memo.txt",
                "file",
                "添付本文",
                "",
            )
            .unwrap();
        assert_eq!(file.cite_no, 5, "the deleted [2] must not be reused");
        let block = user_block_for(&db, &thread.id);
        assert!(block.contains("[5]"), "{block}");
        assert!(block.contains("添付本文"), "{block}");
        assert!(!block.contains("[2]"), "{block}");
        let sources = db.list_llm_sources(&thread.id).unwrap();
        assert!(!answer_has_phantom_cites("添付です [5]", &sources));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pasted_url_shown_as_six_is_accepted_and_a_stale_three_is_rejected() {
        let (dir, db) = temp_db("cite-url");
        let thread = thread_after_partial_citation(&db);
        let (file, _) = db
            .insert_llm_source(
                &thread.id,
                "attach",
                r"C:\memo.txt",
                "memo.txt",
                "file",
                "添付本文",
                "",
            )
            .unwrap();
        assert_eq!(file.cite_no, 5);
        let (page, created) = db
            .insert_llm_source_full(
                &thread.id,
                "attach",
                "https://example.com/case",
                "裁判例",
                "",
                "ページ本文",
                "",
                "unit",
                "web",
                "",
                "",
                None,
            )
            .unwrap();
        assert!(created);
        assert_eq!(page.cite_no, 6);
        let block = user_block_for(&db, &thread.id);
        assert!(block.contains("[6]"), "{block}");
        assert!(block.contains("https://example.com/case"), "{block}");
        let sources = db.list_llm_sources(&thread.id).unwrap();
        assert!(
            !answer_has_phantom_cites("ページです [6]", &sources),
            "the number the prompt shows must be a real source"
        );
        assert!(
            answer_has_phantom_cites("古い [3]", &sources),
            "a deleted search hit must stay rejected"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn next_search_after_a_pasted_url_continues_the_ledger() {
        let (dir, db) = temp_db("cite-search");
        let thread = thread_after_partial_citation(&db);
        db.insert_llm_source(
            &thread.id,
            "attach",
            r"C:\memo.txt",
            "memo.txt",
            "file",
            "添付本文",
            "",
        )
        .unwrap();
        db.insert_llm_source_full(
            &thread.id,
            "attach",
            "https://example.com/case",
            "裁判例",
            "",
            "ページ本文",
            "",
            "unit",
            "web",
            "",
            "",
            None,
        )
        .unwrap();
        let (hit, _) = db
            .insert_llm_source(&thread.id, "tool", "path-E", "E", "p7", "次の検索", "query")
            .unwrap();
        assert_eq!(hit.cite_no, 7);
        let block = user_block_for(&db, &thread.id);
        assert!(block.contains("[7]"), "{block}");
        assert!(block.contains("次の検索"), "{block}");
        let sources = db.list_llm_sources(&thread.id).unwrap();
        assert!(!answer_has_phantom_cites("続き [7]", &sources));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn footnotes_in_stored_answers_do_not_move_the_citation_counter() {
        let (dir, db) = temp_db("cite-footnote");
        let thread = db.create_llm_thread("調査", true).unwrap();
        db.insert_llm_message(
            &thread.id,
            "assistant",
            "脚注 [180] と [4096] と [2026]。リンクは [1](https://example.com) です。",
        )
        .unwrap();
        db.insert_llm_message(&thread.id, "user", "添付").unwrap();
        let (row, _) = db
            .insert_llm_source(&thread.id, "attach", "path-a", "A", "p", "本文", "")
            .unwrap();
        assert_eq!(row.cite_no, 1);
        assert_eq!(db.llm_cite_counter(&thread.id).unwrap(), 1);
        let block = user_block_for(&db, &thread.id);
        assert!(block.contains("[1]"), "{block}");
        assert!(!block.contains("[180]"), "{block}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kept_answer_binds_only_sources_that_existed_when_it_was_written() {
        let existed = std::collections::HashSet::from(["a".to_string()]);
        let bound = citations_for_saved_answer(
            &[("a".into(), 1), ("d".into(), 3)],
            "Aです [1]。幻の出典 [3]。",
            Some(&existed),
        );
        assert_eq!(bound, vec![("a".to_string(), 1)]);
    }

    #[test]
    fn phantom_number_in_a_kept_answer_is_not_reused_by_a_later_source() {
        let (dir, db) = temp_db("cite-phantom");
        let thread = db.create_llm_thread("調査", true).unwrap();
        let (first, _) = db
            .insert_llm_source(&thread.id, "tool", "path-a", "A", "p1", "A", "q")
            .unwrap();
        assert_eq!(first.cite_no, 1);
        let sources_then = db.list_llm_sources(&thread.id).unwrap();
        let answer = "Aです [1]。裏が取れない [3]。";
        assert!(answer_has_phantom_cites(answer, &sources_then));
        let mut slot = None;
        remember_phantom_answer(&mut slot, answer, "", &sources_then);
        let kept = slot.expect("the first phantom answer is kept");
        let saved = save_assistant_answer(&db, &thread.id, &kept.content, "", "", "", "").unwrap();
        assert_eq!(saved.content, kept.content);
        assert_ne!(saved.kind, crate::db::LLM_MESSAGE_NOTICE);
        let (later, _) = db
            .insert_llm_source(&thread.id, "tool", "path-d", "D", "p2", "D", "q")
            .unwrap();
        assert_ne!(
            later.cite_no, 3,
            "the ledger must not hand [3] to a later source"
        );
        assert_eq!(later.cite_no, 4);
        let bound = citations_for_saved_answer(
            &[(first.id.clone(), first.cite_no), (later.id, later.cite_no)],
            &kept.content,
            Some(&kept.source_ids),
        );
        assert_eq!(bound, vec![(first.id, 1)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kept_phantom_answer_advances_the_counter_past_two_later_sources() {
        let (dir, db) = temp_db("cite-phantom-two");
        let thread = db.create_llm_thread("調査", true).unwrap();
        let (first, _) = db
            .insert_llm_source(&thread.id, "tool", "path-a", "A", "p1", "A", "q")
            .unwrap();
        assert_eq!(first.cite_no, 1);
        let sources_then = db.list_llm_sources(&thread.id).unwrap();
        let answer = "根拠は [5] です。巨大な脚注 [9223372036854775807] は進めません。";
        assert!(answer_has_phantom_cites(answer, &sources_then));
        let mut slot = None;
        remember_phantom_answer(&mut slot, answer, "", &sources_then);
        let kept = slot.expect("the first phantom answer is kept");
        let saved = save_assistant_answer(&db, &thread.id, &kept.content, "", "", "", "").unwrap();
        assert_eq!(saved.content, kept.content);
        assert_eq!(db.llm_cite_counter(&thread.id).unwrap(), 5);
        let (memo, _) = db
            .insert_llm_source(&thread.id, "attach", "memo.txt", "memo", "p", "本文", "")
            .unwrap();
        assert_ne!(
            memo.cite_no, 5,
            "memo.txt must not reuse the kept phantom [5]"
        );
        assert_eq!(memo.cite_no, 6);
        let (second, _) = db
            .insert_llm_source(&thread.id, "attach", "later.txt", "later", "p2", "続き", "")
            .unwrap();
        assert_ne!(second.cite_no, 5);
        assert_eq!(second.cite_no, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A non-empty phantom retry is the answer that gets saved, so its `[n]` owns the number.
    /// A later notice that mentions `[n]` does not.
    #[test]
    fn phantom_retry_answer_advances_the_counter_and_a_notice_does_not() {
        let (dir, db) = temp_db("cite-phantom-retry");
        let thread = db.create_llm_thread("調査", true).unwrap();
        let (first, _) = db
            .insert_llm_source(&thread.id, "tool", "path-a", "A", "p1", "A", "q")
            .unwrap();
        assert_eq!(first.cite_no, 1);
        let sources_then = db.list_llm_sources(&thread.id).unwrap();
        let original = "根拠は [5] です。";
        assert!(answer_has_phantom_cites(original, &sources_then));
        let mut slot = None;
        remember_phantom_answer(&mut slot, original, "", &sources_then);
        assert!(slot.is_some(), "the first phantom answer is remembered");
        assert!(matches!(
            answer_after_phantom_retry(false, true),
            PhantomRetryAnswer::Retry
        ));
        let retry = "調べ直しても [5] のままです。巨大な脚注 [9223372036854775807] は進めません。";
        let saved = save_assistant_answer(&db, &thread.id, retry, "考え", "", "", "").unwrap();
        assert_eq!(saved.role, "assistant");
        assert_eq!(saved.content, retry);
        assert_ne!(saved.kind, crate::db::LLM_MESSAGE_NOTICE);
        assert_eq!(db.llm_cite_counter(&thread.id).unwrap(), 5);
        let (memo, _) = db
            .insert_llm_source(&thread.id, "attach", "memo.txt", "memo", "p", "本文", "")
            .unwrap();
        assert_ne!(
            memo.cite_no, 5,
            "memo.txt must not reuse the retried phantom [5]"
        );
        assert_eq!(memo.cite_no, 6);
        let notice = save_assistant_answer(
            &db,
            &thread.id,
            "案内 [9]",
            "",
            crate::db::LLM_MESSAGE_NOTICE,
            "",
            "",
        )
        .unwrap();
        assert_eq!(notice.kind, crate::db::LLM_MESSAGE_NOTICE);
        assert_eq!(
            db.llm_cite_counter(&thread.id).unwrap(),
            6,
            "a notice must not advance the ledger"
        );
        let (second, _) = db
            .insert_llm_source(&thread.id, "attach", "later.txt", "later", "p2", "続き", "")
            .unwrap();
        assert_eq!(second.cite_no, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cut_reply_notices_a_cap_a_tool_call_and_a_tools_rejection() {
        let runaway = Err(format!("{}12", llm::thinking::THINKING_RUNAWAY_PREFIX));
        assert_eq!(cut_reply(&runaway), llm::thinking::CutReply::OverCap);
        let rejected = Err(crate::llm::http_error::TOOLS_UNSUPPORTED_ERROR.to_string());
        assert_eq!(cut_reply(&rejected), llm::thinking::CutReply::ToolsRejected);
        assert_eq!(
            cut_reply(&Err("cancelled".into())),
            llm::thinking::CutReply::Other
        );
        let answer = llm::StreamOutcome {
            content: "答え".into(),
            ..llm::StreamOutcome::default()
        };
        assert_eq!(cut_reply(&Ok(answer)), llm::thinking::CutReply::Answer);
        let tools = llm::StreamOutcome {
            content: String::new(),
            tool_calls: vec![llm::ToolCall {
                id: "c".into(),
                name: "search_index".into(),
                arguments: "{}".into(),
            }],
            ..llm::StreamOutcome::default()
        };
        assert_eq!(cut_reply(&Ok(tools)), llm::thinking::CutReply::NeedsTools);
        let finish = llm::StreamOutcome {
            finish_reason: "tool_calls".into(),
            ..llm::StreamOutcome::default()
        };
        assert_eq!(
            cut_reply(&Ok(finish)),
            llm::thinking::CutReply::Empty,
            "a tool_calls finish with no call and no text gave nothing to use"
        );
        let unclosed = llm::StreamOutcome {
            unclosed_tool_call: true,
            ..llm::StreamOutcome::default()
        };
        assert_eq!(cut_reply(&Ok(unclosed)), llm::thinking::CutReply::Answer);
    }

    #[test]
    fn thinking_cut_notice_is_stored_as_a_chat_notice() {
        let (dir, db) = temp_db("think-cut");
        let thread = db.create_llm_thread("会話", true).unwrap();
        let row = db
            .insert_llm_notice(&thread.id, llm::thinking::THINKING_CUT_NOTICE)
            .unwrap();
        assert_eq!(row.kind, crate::db::LLM_MESSAGE_NOTICE);
        assert_eq!(row.role, "assistant");
        assert_eq!(
            row.content,
            "考えが長くなったため途中で打ち切り、集めた資料から答えています"
        );
        let history = db.list_llm_messages(&thread.id).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].kind, "notice");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn phantom_tools_after(answer_tools: bool, rounds: usize, max_rounds: usize) -> bool {
        let mut hold = llm::thinking::CutHold::default();
        hold.observe_answer(answer_tools, false);
        phantom_retry_tools_on(false, rounds, max_rounds, hold.tools_off, false)
    }

    #[test]
    fn tool_less_cut_keeps_the_phantom_tools_hint_while_rounds_remain() {
        let mut cut = llm::thinking::ThinkingCut::start(true, false);
        assert!(matches!(
            cut.observe(llm::thinking::CutReply::OverCap),
            llm::thinking::CutStep::Again(_)
        ));
        let llm::thinking::CutStep::Answer { tools } = cut.observe(llm::thinking::CutReply::Answer)
        else {
            panic!("the tool-less re-request should answer");
        };
        assert!(tools);
        assert!(
            phantom_tools_after(tools, 1, 8),
            "rounds remain, so the phantom retry still has tools"
        );
        assert_eq!(phantom_cite_hint(true), PHANTOM_CITE_HINT);

        let mut stripped = llm::thinking::ThinkingCut::start(true, true);
        stripped.observe(llm::thinking::CutReply::OverCap);
        stripped.observe(llm::thinking::CutReply::ToolsRejected);
        let llm::thinking::CutStep::Answer { tools: kept } =
            stripped.observe(llm::thinking::CutReply::Answer)
        else {
            panic!("the tools-off fallback should answer");
        };
        assert!(!kept);
        assert!(
            !phantom_tools_after(kept, 1, 8),
            "recovery that stripped tools keeps the phantom retry tool-free"
        );
        assert_eq!(phantom_cite_hint(false), PHANTOM_CITE_HINT_NO_TOOLS);
    }

    /// A vLLM-style 400 (`"auto" tool choice requires`) falls back once. The
    /// phantom-cite retry must not send tools again, or the second rejection
    /// discards the answer because `retried_without_tools` is already set.
    #[test]
    fn tools_rejecting_server_keeps_the_phantom_answer_without_resending_tools() {
        let rejected = crate::llm::http_error::chat_failure(
            400,
            r#"{"error":{"message":"\"auto\" tool choice requires --enable-auto-tool-choice"}}"#,
        );
        assert_eq!(rejected, crate::llm::http_error::TOOLS_UNSUPPORTED_ERROR);
        assert!(llm::is_tools_unsupported_error(&rejected));

        let mut use_tools = true;
        let mut retried_without_tools = false;
        assert!(use_tools && !retried_without_tools);
        use_tools = false;
        retried_without_tools = true;

        let answer = "根拠は [9] です。";
        assert!(answer_has_phantom_cites(answer, &[]));

        // Plain call after the fallback hits the cap, then answers with [9].
        let mut cut = llm::thinking::ThinkingCut::start(true, use_tools);
        assert!(matches!(
            cut.observe(llm::thinking::CutReply::OverCap),
            llm::thinking::CutStep::Again(req) if req.thinking_off && !req.tools
        ));
        let llm::thinking::CutStep::Answer { tools } = cut.observe(llm::thinking::CutReply::Answer)
        else {
            panic!("the thinking-off resend should answer");
        };
        assert!(
            tools,
            "a tool-capable re-request must still be allowed to restore tools"
        );
        let mut hold = llm::thinking::CutHold::default();
        hold.observe_answer(tools, false);
        assert!(!hold.tools_off);
        let tools_on = phantom_retry_tools_on(false, 0, 8, hold.tools_off, retried_without_tools);
        assert!(
            !tools_on,
            "do not re-send tools after the server rejected them"
        );
        assert_eq!(phantom_cite_hint(tools_on), PHANTOM_CITE_HINT_NO_TOOLS);
        use_tools = tools_on;
        assert!(
            !(use_tools && !retried_without_tools && llm::is_tools_unsupported_error(&rejected)),
            "a second rejection is not the one-time fallback, so it would drop the answer"
        );
        let mut kept = None;
        remember_phantom_answer(&mut kept, answer, "", &[]);
        assert!(matches!(
            answer_after_phantom_retry(true, kept.is_some()),
            PhantomRetryAnswer::Original
        ));
        let kept = kept.expect("the phantom answer is kept");
        assert_eq!(kept.content, answer);
        assert_eq!(
            hold.notice(false, &kept.content),
            Some(llm::thinking::THINKING_CUT_NOTICE)
        );

        // The same gate without a cut: a short phantom answer stays tool-less
        // and does not store the cut notice.
        let mut plain = llm::thinking::ThinkingCut::start(true, false);
        assert_eq!(
            plain.observe(llm::thinking::CutReply::Answer),
            llm::thinking::CutStep::Pass
        );
        let hold_plain = llm::thinking::CutHold::default();
        let tools_plain = phantom_retry_tools_on(false, 0, 8, hold_plain.tools_off, true);
        assert!(!tools_plain);
        assert_eq!(phantom_cite_hint(tools_plain), PHANTOM_CITE_HINT_NO_TOOLS);
        assert!(hold_plain.notice(false, answer).is_none());
        assert!(matches!(
            answer_after_phantom_retry(true, true),
            PhantomRetryAnswer::Original
        ));
    }

    fn pending_contract(body: &str) -> LlmSourceRow {
        LlmSourceRow {
            id: "f1".into(),
            thread_id: "t".into(),
            sort_order: 0,
            origin: "attach".into(),
            path: r"C:\docs\契約.txt".into(),
            title: String::new(),
            paragraph_id: "f1".into(),
            body: body.into(),
            query: String::new(),
            created_at: 0,
            grain: "unit".into(),
            unit_body: String::new(),
            injected_user_message_id: String::new(),
            cited_assistant_message_id: String::new(),
            cite_no: 0,
            kind: "text".into(),
            stored_relpath: String::new(),
            ocr_status: String::new(),
        }
    }

    fn chat_message(id: &str, role: &str, content: &str) -> LlmMessageRow {
        LlmMessageRow {
            id: id.into(),
            thread_id: "t".into(),
            role: role.into(),
            content: content.into(),
            created_at: 0,
            reasoning: String::new(),
            tool_calls: String::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            kind: String::new(),
            original_content: String::new(),
            script_fix: String::new(),
            elapsed_ms: 0,
            generated_tokens: 0,
            tokens_estimated: false,
            decode_ms: None,
            carries_summary: false,
        }
    }

    #[test]
    fn file_grain_meter_counts_the_pending_attachment_on_the_meter_basis() {
        let budget = 200_000;
        let expanded =
            sources_with_file_body(vec![pending_contract("段落")], "f1", "あ".repeat(100_000))
                .unwrap();
        assert_eq!(expanded[0].grain, "file");
        let reading = file_grain_reading("役割", &expanded, &[], "", 2_410, budget, "f1", "");
        assert!(!reading.body_trimmed);
        assert_eq!(
            reading.tokens, 77_508,
            "same count as the chat meter for a pending attachment"
        );
        assert_eq!(
            reading.tokens,
            crate::llm::context::meter_usage_tokens("役割", &expanded, &[], "", 2_410, budget)
        );

        let mut sibling = pending_contract("別段落");
        sibling.id = "f2".into();
        sibling.path = r"c:\docs\契約.txt".into();
        let mut other = pending_contract("他のファイル");
        other.id = "other".into();
        other.path = r"C:\docs\other.txt".into();
        let mut consumed = pending_contract("既読");
        consumed.id = "kept".into();
        consumed.injected_user_message_id = "u1".into();
        let kept = sources_with_file_body(
            vec![pending_contract("段落"), sibling, other, consumed],
            "f1",
            "本文".into(),
        )
        .unwrap();
        assert_eq!(
            kept.iter()
                .map(|source| source.id.as_str())
                .collect::<Vec<_>>(),
            ["f1", "other", "kept"]
        );
        assert_eq!(kept[0].body, "本文");
        assert_eq!(kept[0].grain, "file");
    }

    #[test]
    fn file_grain_confirm_asks_only_when_the_file_body_is_cut() {
        let budget = 40_000usize;
        let exchange = "あ".repeat(2_000);
        let mut history = Vec::new();
        for i in 0..80 {
            history.push(chat_message(&format!("u{i}"), "user", &exchange));
            history.push(chat_message(&format!("a{i}"), "assistant", &exchange));
        }

        let small =
            sources_with_file_body(vec![pending_contract("段落")], "f1", "あ".repeat(3_000))
                .unwrap();
        let small_reading =
            file_grain_reading("役割", &small, &history, "", 2_410, budget, "f1", "");
        assert!(
            !small_reading.body_trimmed,
            "a short file stays whole after old exchanges are dropped"
        );
        assert_eq!(
            small_reading.tokens,
            crate::llm::context::meter_usage_tokens("役割", &small, &history, "", 2_410, budget)
        );
        let whole_history =
            crate::llm::context::meter_usage_tokens("役割", &small, &history, "", 2_410, 8_000_000);
        assert!(
            whole_history > small_reading.tokens,
            "the untrimmed history is larger than the send: {whole_history} vs {}",
            small_reading.tokens
        );

        let large =
            sources_with_file_body(vec![pending_contract("段落")], "f1", "あ".repeat(100_000))
                .unwrap();
        let large_reading =
            file_grain_reading("役割", &large, &history, "", 2_410, budget, "f1", "");
        assert!(
            large_reading.body_trimmed,
            "a file that does not fit is cut"
        );
        assert_eq!(
            large_reading.tokens,
            crate::llm::context::meter_usage_tokens("役割", &large, &history, "", 2_410, budget)
        );
    }

    struct MeterParts {
        tokens: usize,
        system_tokens: usize,
        schema_tokens: usize,
        system: String,
    }

    fn replay_tokens(parts: &MeterParts) -> usize {
        parts.tokens - parts.system_tokens - parts.schema_tokens
    }

    fn delta(later: usize, earlier: usize) -> i64 {
        later as i64 - earlier as i64
    }

    /// What `llm_context_meter` reports for this thread, and the system turn it counted.
    fn meter_parts(
        state: &std::sync::Arc<crate::state::AppState>,
        thread_id: &str,
        draft: &str,
        web_search: bool,
    ) -> MeterParts {
        let (tokens, trimmed) = measure_context_meter(
            std::sync::Arc::clone(state),
            thread_id.to_string(),
            draft.to_string(),
            web_search,
            None,
        )
        .unwrap();
        assert!(!trimmed);
        let settings = state.settings.read().clone();
        let (thread, history, sources) = if thread_id.trim().is_empty() {
            (blank_llm_thread(), Vec::new(), Vec::new())
        } else {
            let thread = state.db.get_llm_thread(thread_id).unwrap().unwrap();
            let history = state.db.list_llm_messages(thread_id).unwrap();
            let sources = state.db.list_llm_sources(thread_id).unwrap();
            (thread, history, sources)
        };
        let history =
            summary::prepare_model_history(&history, &thread.summary, &thread.summary_through_id);
        let plan = plan_chat_request(
            state,
            &settings,
            &thread,
            meter_question(draft),
            web_search,
            &sources,
            None,
            calibration::Calibration::default(),
        );
        assert_eq!(
            tokens,
            meter_usage_tokens_with_suffix(
                &plan.system,
                &sources,
                &history,
                draft,
                plan.schema_tokens,
                plan.prompt_budget,
                &plan.user_suffix,
            )
        );
        let folded = history_with_meter_draft(&history, draft);
        let (turns, _) = assemble_turns_with_suffix(
            &plan.system,
            &sources,
            &folded,
            plan.prompt_budget.max(1),
            &plan.user_suffix,
        );
        assert_eq!(tokens, meter_request_tokens(&turns, plan.schema_tokens));
        assert_eq!(turns.iter().filter(|turn| turn.role == "system").count(), 1);
        let system_tokens: usize = turns
            .iter()
            .filter(|turn| turn.role == "system")
            .map(crate::llm::context::turn_tokens)
            .sum();
        let gate = sent_usage_tokens_with_suffix(
            &plan.system,
            &sources,
            &folded,
            plan.schema_tokens,
            plan.prompt_budget,
            &plan.user_suffix,
        );
        assert_eq!(tokens, gate + system_tokens);
        assert!(system_tokens > 0);
        MeterParts {
            tokens,
            system_tokens,
            schema_tokens: plan.schema_tokens,
            system: turns
                .into_iter()
                .find(|turn| turn.role == "system")
                .unwrap()
                .content,
        }
    }

    #[test]
    fn context_meter_counts_the_system_prompt_this_chat_would_send() {
        let dir = std::env::temp_dir().join(format!(
            "argos-meter-system-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_system_prompt = "事務所の独自ルールだけを守ってください。".into();
            settings.searxng_url = "http://127.0.0.1:8888".into();
            settings.search_mode = "local".into();
            settings.mail_days_back = 45;
            settings.llm_max_context_tokens = 131_072;
        }
        let created = state.db.create_llm_thread("調査", true).unwrap();
        state
            .db
            .set_llm_thread_scope(&created.id, r"C:\docs\案件")
            .unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        state
            .db
            .update_note_memo(&note.id, "## 請求原因\n売買代金")
            .unwrap();
        state.db.set_llm_thread_note(&created.id, &note.id).unwrap();
        state
            .db
            .insert_llm_message(&created.id, "user", "前回の質問")
            .unwrap();
        state
            .db
            .insert_llm_source(
                &created.id,
                "attach",
                r"C:\docs\契約.txt",
                "契約.txt",
                "p1",
                "条項本文",
                "",
            )
            .unwrap();

        let draft = "質問です";
        let baseline = meter_parts(&state, &created.id, draft, false);
        let thread = state.db.get_llm_thread(&created.id).unwrap().unwrap();
        let note = state.db.get_note(&note.id).unwrap().unwrap();
        let scope = tools::format_thread_scope_system_line(&thread.path_prefix).unwrap();
        let note_line = tools::format_note_target_system_line(&note.id, &note.title, &note.memo);
        assert!(baseline
            .system
            .contains("事務所の独自ルールだけを守ってください。"));
        assert!(!baseline.system.contains("言語タグ mermaid"));
        assert!(baseline.system.contains(scope.trim()));
        assert!(!baseline.system.contains(note_line.trim()));
        assert!(baseline
            .system
            .contains(tools::format_search_date_system_line(45).trim()));
        assert!(
            !baseline
                .system
                .contains(tools::format_calendar_system_line().trim()),
            "calendar is off and unsynced, so the line is not counted"
        );
        assert!(baseline.system.contains("生のHTMLは書かないでください"));
        assert!(baseline
            .system
            .contains("根拠にする条を read_unit で読み直して"));
        assert!(baseline
            .system
            .contains("書いた内容はすぐメモに反映されます"));
        assert!(baseline
            .system
            .contains(crate::statute::LLM_STATUTE_SENTINEL));
        assert!(
            baseline.system.contains("出典ブロックがあるときは"),
            "a pending source adds the citation guide to the counted prompt"
        );
        assert!(!baseline.system.contains("ウェブ検索が有効です"));
        assert!(!baseline.system.contains("別PCの共有フォルダも検索対象です"));

        let diagram = meter_parts(&state, &created.id, "契約を図にして", false);
        assert!(!diagram.system.contains(llm::LLM_DIAGRAM_HINT));
        assert_eq!(diagram.system, baseline.system);
        assert!(
            diagram.system.contains("出典ブロックがあるときは"),
            "the citation guide stays on the system prompt when sources are pending"
        );
        assert_eq!(diagram.system_tokens, baseline.system_tokens);
        assert!(diagram.tokens > baseline.tokens);
        assert_eq!(diagram.schema_tokens, baseline.schema_tokens);

        let fresh = meter_parts(&state, "", draft, false);
        assert!(fresh
            .system
            .contains("事務所の独自ルールだけを守ってください。"));
        assert!(!fresh.system.contains("言語タグ mermaid"));
        assert!(!fresh.system.contains("配下に限定"));
        assert!(!fresh.system.contains("出典ブロックがあるときは"));
        assert!(baseline.system_tokens > fresh.system_tokens);

        {
            let mut settings = state.settings.write();
            settings.llm_system_prompt = "短く。".into();
        }
        let shorter = meter_parts(&state, &created.id, draft, false);
        assert!(shorter.system.contains("短く。"));
        assert!(!shorter.system.contains("事務所の独自ルール"));
        assert_eq!(shorter.schema_tokens, baseline.schema_tokens);
        assert_eq!(replay_tokens(&shorter), replay_tokens(&baseline));
        assert!(baseline.tokens > shorter.tokens);
        assert_eq!(
            baseline.tokens - shorter.tokens,
            baseline.system_tokens - shorter.system_tokens
        );

        {
            let mut settings = state.settings.write();
            settings.llm_system_prompt = "事務所の独自ルールだけを守ってください。".into();
        }
        let restored = meter_parts(&state, &created.id, draft, false);
        assert_eq!(restored.tokens, baseline.tokens);

        let web = meter_parts(&state, &created.id, draft, true);
        assert!(web.system.contains("ウェブ検索が有効です"));
        assert_ne!(web.schema_tokens, restored.schema_tokens);
        assert_eq!(replay_tokens(&web), replay_tokens(&restored));
        assert_eq!(
            delta(web.tokens, restored.tokens),
            delta(web.system_tokens, restored.system_tokens)
                + delta(web.schema_tokens, restored.schema_tokens)
        );

        {
            let mut settings = state.settings.write();
            settings.search_mode = "hybrid".into();
        }
        let hybrid = meter_parts(&state, &created.id, draft, true);
        assert!(hybrid.system.contains("別PCの共有フォルダも検索対象です"));
        assert_eq!(replay_tokens(&hybrid), replay_tokens(&web));
        assert_eq!(
            delta(hybrid.tokens, web.tokens),
            delta(hybrid.system_tokens, web.system_tokens)
                + delta(hybrid.schema_tokens, web.schema_tokens)
        );
        assert!(hybrid.tokens > web.tokens);

        state.db.set_llm_thread_scope(&created.id, "").unwrap();
        let unscoped = meter_parts(&state, &created.id, draft, true);
        assert!(!unscoped.system.contains("配下に限定"));
        assert_eq!(unscoped.schema_tokens, hybrid.schema_tokens);
        assert_eq!(replay_tokens(&unscoped), replay_tokens(&hybrid));
        assert_eq!(
            delta(hybrid.tokens, unscoped.tokens),
            delta(hybrid.system_tokens, unscoped.system_tokens)
        );

        let plain = meter_parts(&state, &created.id, "見て", true);
        assert!(!plain.system.contains("言語タグ mermaid"));
        assert!(plain.system.contains("ウェブ検索が有効です"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn schema_names(schema: &serde_json::Value) -> Vec<String> {
        schema
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn index_search_toggle_keeps_both_on_and_offers_web_alone() {
        let dir = std::env::temp_dir().join(format!(
            "argos-index-toggle-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 18091, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_system_prompt = crate::db::DEFAULT_LLM_SYSTEM_PROMPT.into();
            settings.searxng_url = "http://127.0.0.1:8888".into();
            settings.search_mode = "local".into();
            settings.mail_days_back = 45;
        }
        let created = state.db.create_llm_thread("調査", true).unwrap();
        assert!(created.search_enabled);
        state
            .db
            .set_llm_thread_scope(&created.id, r"C:\docs\案件")
            .unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        state
            .db
            .update_note_memo(&note.id, "## 請求原因\n売買代金")
            .unwrap();
        state.db.set_llm_thread_note(&created.id, &note.id).unwrap();
        state
            .db
            .insert_llm_source(
                &created.id,
                "attach",
                r"C:\docs\契約.txt",
                "契約.txt",
                "p1",
                "条項本文",
                "",
            )
            .unwrap();
        let settings = state.settings.read().clone();
        let thread = state.db.get_llm_thread(&created.id).unwrap().unwrap();
        let note = state.db.get_note(&note.id).unwrap().unwrap();
        let sources = state.db.list_llm_sources(&created.id).unwrap();
        let question = "質問です";
        let note_line = tools::format_note_target_system_line(&note.id, &note.title, &note.memo);
        let mut expected = llm::system_for_request(&settings);
        expected.push_str(&tools::format_thread_scope_system_line(&thread.path_prefix).unwrap());
        expected.push_str(&tools::format_search_folder_system_line());
        expected.push_str(&crate::llm::indexed_office::format_system_line());
        expected.push_str(&tools::format_web_search_system_line());
        expected.push_str(&tools::format_search_date_system_line(
            settings.mail_days_back,
        ));

        let both = plan_chat_request(
            &state,
            &settings,
            &thread,
            question,
            true,
            &sources,
            None,
            calibration::Calibration::default(),
        );
        assert_eq!(both.system, expected);
        assert!(both.user_suffix.contains(note_line.trim()));
        assert!(both.user_suffix.contains("請求原因"));
        assert!(!both.user_suffix.contains(tools::USER_SEND_STAMP_MARK));
        assert!(!both.system.contains(tools::USER_SEND_STAMP_MARK));
        assert!(!both.system.contains("対象ノートは"));
        assert!(both.web_search);
        assert_eq!(
            both.tools_schema,
            tools::tools_schema_with(true, false, false, true, true, false)
        );
        assert!(schema_names(&both.tools_schema).contains(&tools::TOOL_SEARCH.to_string()));
        assert!(!schema_names(&both.tools_schema).contains(&tools::TOOL_SEARCH_WEB.to_string()));

        let index_only = plan_chat_request(
            &state,
            &settings,
            &thread,
            question,
            false,
            &sources,
            None,
            calibration::Calibration::default(),
        );
        assert!(!index_only.system.contains("ウェブ検索が有効です"));
        assert!(index_only
            .system
            .contains("インデックスを検索するツールがあります"));
        assert_eq!(
            index_only.tools_schema,
            tools::tools_schema_with(false, false, false, true, true, false)
        );

        state.db.set_llm_thread_search(&created.id, false).unwrap();
        let thread = state.db.get_llm_thread(&created.id).unwrap().unwrap();
        assert!(!thread.search_enabled);
        let web_only = plan_chat_request(
            &state,
            &settings,
            &thread,
            question,
            true,
            &sources,
            None,
            calibration::Calibration::default(),
        );
        assert!(
            !web_only.system.contains("search_index"),
            "{}",
            web_only.system
        );
        assert!(web_only.system.contains("search_web で検索します"));
        assert!(web_only.system.contains(tools::INDEX_SEARCH_OFF_SENTENCE));
        assert!(web_only.system.contains(crate::db::LLM_REREAD_SENTINEL));
        assert!(!web_only.system.contains("準備書面"));
        assert!(web_only.user_suffix.contains("準備書面"));
        assert!(!web_only.system.contains("配下に限定"));
        assert_eq!(schema_names(&web_only.tools_schema), {
            let mut names = schema_names(&tools::tools_schema(true, false, false, false));
            let at = names
                .iter()
                .position(|name| name == tools::TOOL_SEARCH)
                .unwrap();
            names[at] = tools::TOOL_SEARCH_WEB.to_string();
            names.retain(|name| {
                name != tools::TOOL_COPY_INDEXED_OFFICE
                    && name != tools::TOOL_LIST_CALENDAR
                    && name != tools::TOOL_LIST_FOLDERS
            });
            names
        });
        assert!(!web_only.tools_schema.to_string().contains("search_index"));

        let neither = plan_chat_request(
            &state,
            &settings,
            &thread,
            question,
            false,
            &sources,
            None,
            calibration::Calibration::default(),
        );
        assert!(!neither.web_search);
        assert!(!neither.system.contains("search_index"));
        assert!(!neither.system.contains("search_web"));
        assert!(!neither.user_suffix.contains(tools::USER_SEND_STAMP_MARK));
        assert!(!neither.system.contains(tools::USER_SEND_STAMP_MARK));
        assert!(neither.system.contains(tools::INDEX_SEARCH_OFF_SENTENCE));
        assert!(neither.system.contains(crate::db::LLM_REREAD_SENTINEL));
        let neither_names = schema_names(&neither.tools_schema);
        assert!(!neither_names.contains(&tools::TOOL_SEARCH.to_string()));
        assert!(!neither_names.contains(&tools::TOOL_SEARCH_WEB.to_string()));
        assert!(!neither_names.contains(&tools::TOOL_READ_URL.to_string()));
        assert!(neither_names.contains(&tools::TOOL_READ.to_string()));
        assert!(neither_names.contains(&tools::TOOL_LIST_NOTES.to_string()));
        assert!(neither_names.contains(&tools::TOOL_READ_NOTE.to_string()));
        assert!(!neither.tools_schema.to_string().contains("search_index"));

        {
            let mut settings = state.settings.write();
            settings.searxng_url.clear();
        }
        state.db.set_llm_thread_search(&created.id, true).unwrap();
        let searched = tools::execute_tool(
            &state,
            &created.id,
            tools::TOOL_SEARCH,
            r#"{"query":"民法"}"#,
            None,
            true,
            "req",
            &std::collections::HashMap::new(),
        );
        assert!(
            searched.content.contains("索引"),
            "both on still searches the index: {}",
            searched.content
        );
        assert!(searched.content.contains("ウェブ検索に失敗"));
        assert!(!searched.content.contains("インデックス検索はオフです"));

        {
            let mut enabled = state.settings.write();
            enabled.llm_endpoints = vec![crate::db::LlmEndpoint {
                url: enabled.llm_base_url.clone(),
                api_key: String::new(),
                model: "fast".into(),
                priority: false,
            }];
            enabled.llm_subagent_endpoint = 0;
        }
        let enabled_settings = state.settings.read().clone();
        let enabled_plan = plan_chat_request(
            &state,
            &enabled_settings,
            &thread,
            question,
            false,
            &sources,
            None,
            calibration::Calibration::default(),
        );
        assert!(schema_names(&enabled_plan.tools_schema)
            .contains(&crate::llm::subagent::TOOL_DELEGATE.to_string()));
        assert!(enabled_plan
            .system
            .contains(crate::llm::subagent::PARENT_SYSTEM_LINE.trim()));
        {
            let mut disabled = state.settings.write();
            disabled.llm_subagent_endpoint = -1;
        }

        state.db.set_llm_thread_search(&created.id, false).unwrap();
        let blocked = tools::execute_tool(
            &state,
            &created.id,
            tools::TOOL_SEARCH,
            r#"{"query":"民法"}"#,
            None,
            true,
            "req",
            &std::collections::HashMap::new(),
        );
        assert!(blocked.content.contains("インデックス検索はオフです"));
        assert!(blocked.consumed.is_empty());
        let web = tools::execute_tool(
            &state,
            &created.id,
            tools::TOOL_SEARCH_WEB,
            r#"{"query":"民法"}"#,
            None,
            true,
            "req",
            &std::collections::HashMap::new(),
        );
        assert!(web.content.contains("ウェブ検索に失敗"));
        assert!(!web.content.contains("索引ヒット"), "{}", web.content);
        assert!(web.consumed.is_empty());
        let cite = sources[0].cite_no;
        let read = tools::execute_tool(
            &state,
            &created.id,
            tools::TOOL_READ,
            &format!(r#"{{"cite_no":{cite}}}"#),
            None,
            false,
            "req",
            &std::collections::HashMap::new(),
        );
        assert!(read.content.contains("条項本文"), "{}", read.content);
        let left = state.db.list_llm_sources(&created.id).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].origin, "attach");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cut_then_answer(tools: bool, body: &str) -> (llm::thinking::CutHold, Option<RecoveredCut>) {
        let mut turn = llm::thinking::ThinkingCut::start(true, tools);
        assert!(matches!(
            turn.observe(llm::thinking::CutReply::OverCap),
            llm::thinking::CutStep::Again(_)
        ));
        let llm::thinking::CutStep::Answer { tools: still } =
            turn.observe(llm::thinking::CutReply::Answer)
        else {
            panic!("the thinking-off resend should answer");
        };
        let mut hold = llm::thinking::CutHold::default();
        hold.observe_answer(still, false);
        let mut recovered = None;
        remember_recovered_cut(
            &mut recovered,
            hold.thinking_off,
            body,
            "",
            false,
            std::collections::HashSet::new(),
        );
        (hold, recovered)
    }

    #[test]
    fn list_calendar_offer_matches_the_system_line() {
        let dir = std::env::temp_dir().join(format!(
            "argos-calendar-gate-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        let thread = state.db.create_llm_thread("予定", true).unwrap();
        let question = "今日の予定は";
        let sources = Vec::new();
        let offered = |plan: &ChatRequestPlan| {
            (
                plan.system.contains("list_calendar"),
                schema_names(&plan.tools_schema)
                    .iter()
                    .any(|name| name == tools::TOOL_LIST_CALENDAR),
            )
        };
        let plan_now = |state: &std::sync::Arc<crate::state::AppState>, thread: &LlmThreadRow| {
            let settings = state.settings.read().clone();
            plan_chat_request(
                state,
                &settings,
                thread,
                question,
                false,
                &sources,
                None,
                calibration::Calibration::default(),
            )
        };
        let off = plan_now(&state, &thread);
        assert_eq!(offered(&off), (false, false), "{}", off.system);
        assert!(schema_names(&off.tools_schema).contains(&tools::TOOL_SEARCH.to_string()));
        {
            let mut settings = state.settings.write();
            settings.calendar_enabled = true;
            settings.calendar_last_sync_at.clear();
        }
        let unsynced = plan_now(&state, &thread);
        assert_eq!(offered(&unsynced), (false, false), "{}", unsynced.system);
        {
            let mut settings = state.settings.write();
            settings.calendar_enabled = true;
            settings.calendar_last_sync_at = "2026-12-01T00:00:00Z".into();
        }
        let ready = plan_now(&state, &thread);
        assert_eq!(offered(&ready), (true, true), "{}", ready.system);
        assert!(ready
            .system
            .contains(tools::format_calendar_system_line().trim()));
        assert_eq!(
            ready.system.matches("list_calendar").count(),
            1,
            "{}",
            ready.system
        );
        assert!(schema_names(&ready.tools_schema).contains(&tools::TOOL_SEARCH.to_string()));
        assert!(!schema_names(&ready.tools_schema).contains(&tools::TOOL_SEARCH_WEB.to_string()));
        state.db.set_llm_thread_search(&thread.id, false).unwrap();
        let thread = state.db.get_llm_thread(&thread.id).unwrap().unwrap();
        let index_off = plan_now(&state, &thread);
        assert_eq!(offered(&index_off), (true, true), "{}", index_off.system);
        assert!(!schema_names(&index_off.tools_schema).contains(&tools::TOOL_SEARCH.to_string()));
        assert!(
            !schema_names(&index_off.tools_schema).contains(&tools::TOOL_SEARCH_WEB.to_string())
        );
        assert!(
            !index_off.system.contains("search_index"),
            "{}",
            index_off.system
        );
        {
            let mut settings = state.settings.write();
            settings.calendar_enabled = false;
        }
        let disabled = plan_now(&state, &thread);
        assert_eq!(offered(&disabled), (false, false), "{}", disabled.system);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phantom_retry_http_500_keeps_the_cut_answer() {
        let body = "根拠は [9] です。";
        let (hold, recovered) = cut_then_answer(true, body);
        let err = crate::llm::http_error::chat_failure(500, "internal");
        assert!(!llm::is_cancelled_error(&err));
        let kept = recovered_cut_to_keep(&recovered).expect("the cut answer is saved");
        assert_eq!(kept.content, body);
        assert_eq!(
            hold.notice(false, &kept.content),
            Some(llm::thinking::THINKING_CUT_NOTICE)
        );
        let mut phantom = None;
        remember_phantom_answer(&mut phantom, body, "", &[]);
        assert!(phantom.is_some());
        assert!(matches!(
            answer_after_phantom_retry(true, true),
            PhantomRetryAnswer::Original
        ));
    }

    #[test]
    fn second_cap_on_the_phantom_retry_keeps_the_cut_answer() {
        let body = "根拠は [9] です。";
        let (hold, recovered) = cut_then_answer(false, body);
        assert!(hold.thinking_off);
        let tools_on = phantom_retry_tools_on(false, 0, 8, hold.tools_off, true);
        assert!(!tools_on, "a tools-rejecting server does not resend tools");
        let mut retry = llm::thinking::ThinkingCut::held(tools_on);
        assert_eq!(
            retry.observe(llm::thinking::CutReply::OverCap),
            llm::thinking::CutStep::Stop { over_cap: true }
        );
        let err = llm::thinking::finish_runaway("thinking-runaway:32768");
        assert!(!llm::is_cancelled_error(&err));
        let kept =
            recovered_cut_to_keep(&recovered).expect("the cut answer survives the second cap");
        assert_eq!(kept.content, body);
        assert_eq!(
            hold.notice(false, &kept.content),
            Some(llm::thinking::THINKING_CUT_NOTICE)
        );

        let mut first = llm::thinking::ThinkingCut::start(true, true);
        assert!(matches!(
            first.observe(llm::thinking::CutReply::OverCap),
            llm::thinking::CutStep::Again(_)
        ));
        assert!(matches!(
            first.observe(llm::thinking::CutReply::OverCap),
            llm::thinking::CutStep::Again(req) if !req.tools
        ));
        assert_eq!(
            first.observe(llm::thinking::CutReply::OverCap),
            llm::thinking::CutStep::Stop { over_cap: true }
        );
        let mut none = None;
        remember_recovered_cut(
            &mut none,
            false,
            body,
            "",
            false,
            std::collections::HashSet::new(),
        );
        assert!(
            recovered_cut_to_keep(&none).is_none(),
            "the first thinking-off resend still fails when it hits the cap"
        );
    }

    #[test]
    fn tool_call_preamble_does_not_overwrite_the_recovered_answer() {
        let mut slot = None;
        remember_recovered_cut(
            &mut slot,
            true,
            "根拠は [9] です。",
            "",
            false,
            std::collections::HashSet::new(),
        );
        remember_recovered_cut(
            &mut slot,
            true,
            "確認します。",
            "",
            true,
            std::collections::HashSet::new(),
        );
        assert_eq!(
            recovered_cut_to_keep(&slot).unwrap().content,
            "根拠は [9] です。"
        );
    }

    fn sse_message(payload: serde_json::Value) -> Vec<u8> {
        let data = format!("data: {payload}\n\ndata: [DONE]\n\n");
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{data}"
        )
        .into_bytes()
    }

    fn http_status(code: u16, reason: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn http_body(buf: &[u8]) -> String {
        buf.windows(4)
            .position(|marker| marker == b"\r\n\r\n")
            .map(|header_end| String::from_utf8_lossy(&buf[header_end + 4..]).into_owned())
            .unwrap_or_default()
    }

    fn serve_script(script: Vec<Vec<u8>>) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        serve_script_after_first(script, || {})
    }

    /// Like `serve_script`, but runs `on_first` once the first real request has been read
    /// and before its scripted response is written.
    fn serve_script_on_index(
        script: Vec<Vec<u8>>,
        index: usize,
        on_index: impl FnOnce() + Send + 'static,
    ) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        std::thread::spawn(move || {
            let mut on_index = Some(on_index);
            let mut real = 0usize;
            for response in script {
                loop {
                    let Ok((mut sock, _)) = listener.accept() else {
                        return;
                    };
                    let buf = read_http_request(&mut sock);
                    let body = http_body(&buf);
                    record.lock().unwrap().push(body);
                    if real == index {
                        if let Some(hook) = on_index.take() {
                            hook();
                        }
                    }
                    real += 1;
                    let _ = std::io::Write::write_all(&mut sock, &response);
                    let _ = std::io::Write::flush(&mut sock);
                    break;
                }
            }
        });
        (port, seen)
    }

    fn serve_script_after_first(
        script: Vec<Vec<u8>>,
        on_first: impl FnOnce() + Send + 'static,
    ) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        std::thread::spawn(move || {
            let mut on_first = Some(on_first);
            for response in script {
                loop {
                    let Ok((mut sock, _)) = listener.accept() else {
                        return;
                    };
                    let buf = read_http_request(&mut sock);
                    let body = http_body(&buf);
                    record.lock().unwrap().push(body);
                    if let Some(hook) = on_first.take() {
                        hook();
                    }
                    let _ = std::io::Write::write_all(&mut sock, &response);
                    let _ = std::io::Write::flush(&mut sock);
                    break;
                }
            }
        });
        (port, seen)
    }

    fn read_http_request(sock: &mut std::net::TcpStream) -> Vec<u8> {
        let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(20)));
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
                        if buf.len() - (header_end + 4) >= len {
                            break;
                        }
                    }
                    if buf.len() > 4_000_000 {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        buf
    }

    /// Scripted replies, then one more connection that is accepted and not answered.
    /// `held` flips once that last request has been read, so the test can cancel it.
    fn serve_partial_then_hold(text: &str, on_hold: impl FnOnce() + Send + 'static) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let payload = serde_json::json!({
            "choices": [{ "delta": { "content": text } }]
        });
        let body = format!("data: {payload}\n\n");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
        )
        .into_bytes();
        std::thread::spawn(move || loop {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let _ = read_http_request(&mut sock);
            let _ = std::io::Write::write_all(&mut sock, &response);
            let _ = std::io::Write::flush(&mut sock);
            std::thread::sleep(std::time::Duration::from_millis(80));
            on_hold();
            std::thread::sleep(std::time::Duration::from_millis(800));
            drop(sock);
            break;
        });
        port
    }

    /// First reply finishes, the next request is held so the test can stop it.
    /// `partial_after_steer` is written before the hold when the second generation
    /// should already have visible text.
    fn serve_steer_then_hold(
        first: Vec<u8>,
        partial_after_steer: Option<&str>,
        on_first: impl FnOnce() + Send + 'static,
        on_hold: impl FnOnce() + Send + 'static,
    ) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        let held = partial_after_steer.map(|text| {
            let payload = serde_json::json!({
                "choices": [{ "delta": { "content": text } }]
            });
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {payload}\n\n"
            )
            .into_bytes()
        });
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let buf = read_http_request(&mut sock);
            record.lock().unwrap().push(http_body(&buf));
            on_first();
            let _ = std::io::Write::write_all(&mut sock, &first);
            let _ = std::io::Write::flush(&mut sock);
            drop(sock);
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let buf = read_http_request(&mut sock);
            record.lock().unwrap().push(http_body(&buf));
            if let Some(response) = held {
                let _ = std::io::Write::write_all(&mut sock, &response);
                let _ = std::io::Write::flush(&mut sock);
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            on_hold();
            std::thread::sleep(std::time::Duration::from_millis(800));
            drop(sock);
        });
        (port, seen)
    }

    fn serve_script_hold_last(
        script: Vec<Vec<u8>>,
        on_last: impl FnOnce() + Send + 'static,
    ) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        std::thread::spawn(move || {
            for response in script {
                loop {
                    let Ok((mut sock, _)) = listener.accept() else {
                        return;
                    };
                    let buf = read_http_request(&mut sock);
                    let body = http_body(&buf);
                    record.lock().unwrap().push(body);
                    let _ = std::io::Write::write_all(&mut sock, &response);
                    let _ = std::io::Write::flush(&mut sock);
                    break;
                }
            }
            loop {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                let buf = read_http_request(&mut sock);
                let body = http_body(&buf);
                record.lock().unwrap().push(body);
                // The client is now blocked in the stream. Stop it, and keep the
                // socket up long enough for that stop to win over a dropped connection.
                on_last();
                std::thread::sleep(std::time::Duration::from_millis(800));
                drop(sock);
                break;
            }
        });
        (port, seen)
    }

    fn reasoning_over_cap() -> Vec<u8> {
        let payload = serde_json::json!({
            "choices": [{ "delta": { "reasoning_content": "あ".repeat(100_000) } }]
        });
        sse_message(payload)
    }

    fn content_stop(text: &str) -> Vec<u8> {
        content_finish(text, "stop")
    }

    fn content_finish(text: &str, finish: &str) -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{ "delta": { "content": text }, "finish_reason": finish }]
        }))
    }

    fn content_with_reasoning(content: &str, reasoning: &str) -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{
                "delta": { "content": content, "reasoning_content": reasoning },
                "finish_reason": "stop"
            }]
        }))
    }

    fn reasoning_only_tool_call(body: &str) -> Vec<u8> {
        content_with_reasoning(
            body,
            r#"<tool_call>{"name":"search_index","arguments":{"query":"OrionContract"}}</tool_call>"#,
        )
    }

    fn content_and_search(text: &str, query: &str) -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{
                "delta": {
                    "content": text,
                    "tool_calls": [{
                        "index": 0,
                        "id": "c1",
                        "function": {
                            "name": "search_index",
                            "arguments": serde_json::json!({ "query": query }).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }))
    }

    fn test_state(
        dir: &std::path::Path,
        port: u16,
        max_rounds: u32,
    ) -> std::sync::Arc<crate::state::AppState> {
        let db = std::sync::Arc::new(crate::db::Db::open(&dir.join("argos.db")).unwrap());
        let mut settings = crate::db::Settings::default();
        settings.llm_base_url = format!("http://127.0.0.1:{port}/v1");
        settings.llm_model = "test-model".into();
        settings.llm_timeout_ms = 20_000;
        settings.llm_thinking = "on".into();
        settings.llm_max_tool_rounds = max_rounds;
        settings.search_mode = "local".into();
        let backend = std::sync::Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open(&dir.join("index"))
                .unwrap()
                .backend,
        );
        let mail_backend = std::sync::Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open_mail(&dir.join("index-mail"))
                .unwrap()
                .backend,
        );
        let indexer =
            std::sync::Arc::new(crate::indexer::Indexer::new(db.clone(), backend.clone()));
        let mail = crate::mail::MailStaHandle::start(db.clone(), mail_backend.clone()).unwrap();
        let statute = std::sync::Arc::new(
            crate::statute::StatuteService::open_offline(dir).expect("statute db"),
        );
        let chatwork = crate::chatwork::ChatworkHandle::new(db.clone(), mail_backend.clone(), dir);
        std::sync::Arc::new(crate::state::AppState {
            db,
            settings: std::sync::Arc::new(parking_lot::RwLock::new(settings)),
            data_dir: dir.to_path_buf(),
            backend,
            mail_backend,
            indexer,
            remote_server: crate::remote_server::RemoteServerHandle::new(),
            watcher: parking_lot::RwLock::new(None),
            user_dict: std::sync::Arc::new(parking_lot::RwLock::new(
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
        })
    }

    fn final_answer(messages: &[crate::db::LlmMessageRow]) -> &crate::db::LlmMessageRow {
        messages
            .iter()
            .rev()
            .find(|message| {
                message.role == "assistant"
                    && message.tool_calls.trim().is_empty()
                    && message.kind != crate::db::LLM_MESSAGE_NOTICE
                    && message.kind != crate::db::LLM_MESSAGE_QUICK
            })
            .expect("a final assistant answer")
    }

    #[test]
    fn a_quick_reply_is_shown_and_not_replayed() {
        let mut row = chat_message("q", "assistant", "確認します。");
        row.kind = crate::db::LLM_MESSAGE_QUICK.into();
        assert!(!crate::llm::context::message_is_replayed(&row));
    }

    #[test]
    fn context_meter_follows_the_priority_window_when_switching_is_off() {
        let dir = std::env::temp_dir().join(format!(
            "argos-priority-meter-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_auto_switch = false;
            settings.llm_base_url = "http://127.0.0.1:1/v1".into();
            settings.llm_model = "first".into();
            settings.llm_max_context_tokens = 131_072;
            settings.llm_context_user_set = false;
            settings.llm_endpoints = vec![
                crate::db::LlmEndpoint {
                    url: "http://127.0.0.1:1/v1".into(),
                    model: "first".into(),
                    priority: false,
                    ..crate::db::LlmEndpoint::default()
                },
                crate::db::LlmEndpoint {
                    url: "http://127.0.0.1:2/v1".into(),
                    model: "priority".into(),
                    priority: true,
                    ..crate::db::LlmEndpoint::default()
                },
            ];
            crate::db::remember_endpoint_context(
                &mut settings,
                "http://127.0.0.1:1/v1",
                "first",
                Some(100_000),
            );
            crate::db::remember_endpoint_context(
                &mut settings,
                "http://127.0.0.1:2/v1",
                "priority",
                Some(8_192),
            );
        }
        let settings = state.settings.read().clone();
        assert_eq!(crate::db::effective_context_tokens(&settings), 8_192);
        assert_eq!(
            crate::db::settings_for_client(&settings).llm_max_context_tokens,
            8_192
        );
        let priority_plan = plan_chat_request(
            &state,
            &settings,
            &blank_llm_thread(),
            "質問",
            false,
            &[],
            None,
            calibration::Calibration::default(),
        );
        let (priority_meter, _) = measure_context_meter(
            std::sync::Arc::clone(&state),
            String::new(),
            "質問".into(),
            false,
            None,
        )
        .unwrap();
        {
            let mut settings = state.settings.write();
            settings.llm_endpoints[1].priority = false;
        }
        let settings = state.settings.read().clone();
        assert_eq!(crate::db::effective_context_tokens(&settings), 100_000);
        let first_plan = plan_chat_request(
            &state,
            &settings,
            &blank_llm_thread(),
            "質問",
            false,
            &[],
            None,
            calibration::Calibration::default(),
        );
        let (first_meter, _) = measure_context_meter(
            std::sync::Arc::clone(&state),
            String::new(),
            "質問".into(),
            false,
            None,
        )
        .unwrap();
        assert!(priority_plan.prompt_budget < first_plan.prompt_budget);
        assert!(priority_meter > 0);
        assert!(first_meter > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn llm_send_never_stores_a_quick_reply_message() {
        let (dir, db, thread, result, requests) = send_question(
            "no-quick-reply",
            4,
            vec![content_stop("本文です。")],
            false,
            "解除はできますか？",
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert!(!requests[0].contains("argos-quick-reply"));
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(
            messages
                .iter()
                .all(|message| message.kind != crate::db::LLM_MESSAGE_QUICK),
            "{messages:?}"
        );
        assert_eq!(final_answer(&messages).content, "本文です。");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_stores_elapsed_time_and_estimated_tokens_on_the_answer() {
        let (dir, db, thread, result) =
            send_script("answer-metrics", 4, vec![content_stop("本文です。")], false).await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(answer.content, "本文です。");
        assert!(answer.elapsed_ms > 0, "{}", answer.elapsed_ms);
        assert!(answer.generated_tokens > 0, "{}", answer.generated_tokens);
        assert!(
            answer.tokens_estimated,
            "the scripted stream has no usage, so the count is estimated"
        );
        let saved = result.assistant_message.expect("assistant row");
        assert_eq!(saved.elapsed_ms, answer.elapsed_ms);
        assert_eq!(saved.generated_tokens, answer.generated_tokens);
        assert!(
            answer.decode_ms.unwrap_or(0) > 0,
            "scripted stream should record first-chunk decode time: {:?}",
            answer.decode_ms
        );
        assert_eq!(saved.decode_ms, answer.decode_ms);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_reuses_the_same_prompt_without_a_second_user_row() {
        let dir = std::env::temp_dir().join(format!("argos-send-reuse-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(vec![
            content_stop("一度目の答えです。"),
            content_stop("二度目の答えです。"),
        ]);
        let state = test_state(&dir, port, 4);
        let app = tauri::test::mock_app();
        let question = "解除はできますか？";
        let first = llm_send_inner(
            app.handle(),
            &state,
            None,
            question.into(),
            Some(false),
            false,
        )
        .await
        .expect("first");
        assert!(first.error.is_none(), "{:?}", first.error);
        let second = llm_send_inner(
            app.handle(),
            &state,
            Some(first.thread.id.clone()),
            question.into(),
            Some(false),
            true,
        )
        .await
        .expect("reuse");
        assert!(second.error.is_none(), "{:?}", second.error);
        let messages = state.db.list_llm_messages(&first.thread.id).unwrap();
        let users: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "user")
            .collect();
        assert_eq!(users.len(), 1, "{messages:?}");
        assert_eq!(users[0].content, question);
        let answers: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "assistant" && message.kind.is_empty())
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(answers, vec!["一度目の答えです。", "二度目の答えです。"]);
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(!requests[1].contains("一度目の答えです。"));
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn steer_slot() -> (
        std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<crate::state::AppState>>>>,
        impl FnOnce() + Send + 'static,
    ) {
        let slot: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<crate::state::AppState>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot_for_server = std::sync::Arc::clone(&slot);
        let hook = move || {
            let state: std::sync::Arc<crate::state::AppState> = slot_for_server
                .lock()
                .unwrap()
                .clone()
                .expect("state is installed before the model call");
            let thread_id = state
                .llm_job
                .read()
                .as_ref()
                .expect("send is running")
                .thread_id
                .clone();
            state
                .push_llm_steer(&thread_id, "結論を先に書いて")
                .expect("steer");
        };
        (slot, hook)
    }

    #[tokio::test]
    async fn llm_send_applies_a_steer_at_the_next_tool_boundary() {
        let dir =
            std::env::temp_dir().join(format!("argos-send-steer-tool-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (slot, hook) = steer_slot();
        let (port, seen) = serve_script_after_first(
            vec![
                content_and_search("調べています。", "解除"),
                content_stop("結論は解除できます。"),
            ],
            hook,
        );
        let state = test_state(&dir, port, 8);
        *slot.lock().unwrap() = Some(std::sync::Arc::clone(&state));
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "解除はできますか？".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(!requests[0].contains("【追加の指示】"));
        assert!(requests[1].contains("【追加の指示】"), "{}", requests[1]);
        assert!(requests[1].contains("結論を先に書いて"));
        assert!(
            requests[1].contains("調べています。"),
            "the in-progress tool round stays: {}",
            requests[1]
        );
        drop(requests);
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        assert_eq!(final_answer(&messages).content, "結論は解除できます。");
        let prompts = messages
            .iter()
            .filter(|message| message.role == "user" && message.content == "解除はできますか？")
            .count();
        assert_eq!(prompts, 1);
        let steer = messages
            .iter()
            .find(|message| message.role == "user" && message.content == "結論を先に書いて")
            .expect("applied instruction");
        assert_eq!(
            steer.kind,
            crate::db::LLM_MESSAGE_STEER,
            "an instruction the model received is marked so it is not its own user turn"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn queued_steer_keeps_its_submit_time_in_the_request_and_the_saved_row() {
        let dir = std::env::temp_dir().join(format!("argos-steer-stamp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let submitted_at = chrono::Utc::now().timestamp() - 7_200;
        let (slot, _) = steer_slot();
        let slot_for_hook = std::sync::Arc::clone(&slot);
        let (port, seen) = serve_script_after_first(
            vec![
                content_and_search("調べています。", "解除"),
                content_stop("結論は解除できます。"),
            ],
            move || {
                let state: std::sync::Arc<crate::state::AppState> = slot_for_hook
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("state is installed before the model call");
                let thread_id = state
                    .llm_job
                    .read()
                    .as_ref()
                    .expect("send is running")
                    .thread_id
                    .clone();
                state
                    .push_llm_steer_at(
                        &thread_id,
                        "やっぱり、いまから1分後に知らせる行動予定にして",
                        submitted_at,
                    )
                    .expect("steer");
            },
        );
        let state = test_state(&dir, port, 8);
        *slot.lock().unwrap() = Some(std::sync::Arc::clone(&state));
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "解除はできますか？".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:?}");
        let stamp = tools::local_send_stamp(submitted_at).expect("stamp");
        assert!(
            requests[1].contains(&format!(
                "{} {stamp}（ローカル）",
                tools::USER_SEND_STAMP_MARK
            )),
            "{}",
            requests[1]
        );
        assert!(
            requests[1].contains("やっぱり、いまから1分後に知らせる行動予定にして"),
            "{}",
            requests[1]
        );
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        let steer = messages
            .iter()
            .find(|message| {
                message.role == "user"
                    && message.content == "やっぱり、いまから1分後に知らせる行動予定にして"
            })
            .expect("saved steer");
        assert_eq!(steer.created_at, submitted_at);
        assert!(!steer.content.contains(tools::USER_SEND_STAMP_MARK));
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_the_answer_when_a_steer_arrives_during_it() {
        let dir =
            std::env::temp_dir().join(format!("argos-send-steer-answer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (slot, hook) = steer_slot();
        let (port, seen) = serve_script_after_first(
            vec![
                content_stop("途中の答えです。"),
                content_stop("反映した答えです。"),
            ],
            hook,
        );
        let state = test_state(&dir, port, 4);
        *slot.lock().unwrap() = Some(std::sync::Arc::clone(&state));
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "解除はできますか？".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(!requests[0].contains("【追加の指示】"));
        assert!(requests[1].contains("途中の答えです。"), "{}", requests[1]);
        assert!(requests[1].contains("結論を先に書いて"));
        drop(requests);
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        assert!(messages
            .iter()
            .any(|message| message.content == "途中の答えです。"));
        assert_eq!(final_answer(&messages).content, "反映した答えです。");
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn stop_after_steer(partial_after_steer: Option<&str>) -> Vec<crate::db::LlmMessageRow> {
        let dir = std::env::temp_dir().join(format!("argos-steer-stop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let slot: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<crate::state::AppState>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot_for_first = std::sync::Arc::clone(&slot);
        let slot_for_hold = std::sync::Arc::clone(&slot);
        let (port, seen) = serve_steer_then_hold(
            content_stop("最初の答えです。"),
            partial_after_steer,
            move || {
                let state: std::sync::Arc<crate::state::AppState> = slot_for_first
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("state is installed before the model call");
                let thread_id = state
                    .llm_job
                    .read()
                    .as_ref()
                    .expect("send is running")
                    .thread_id
                    .clone();
                state
                    .push_llm_steer(&thread_id, "結論を先に書いて")
                    .expect("steer");
            },
            move || {
                if let Some(state) = slot_for_hold.lock().unwrap().clone() {
                    state.cancel_llm();
                }
            },
        );
        let state = test_state(&dir, port, 4);
        *slot.lock().unwrap() = Some(std::sync::Arc::clone(&state));
        {
            let mut settings = state.settings.write();
            settings.llm_thinking = "off".into();
        }
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "解除はできますか？".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.cancelled, "{:?}", result.error);
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(requests[1].contains("最初の答えです。"), "{}", requests[1]);
        assert!(requests[1].contains("結論を先に書いて"), "{}", requests[1]);
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
        messages
    }

    #[tokio::test]
    async fn stopping_after_a_steer_keeps_only_the_post_steer_partial() {
        let before_text = stop_after_steer(None).await;
        let first = before_text
            .iter()
            .find(|message| message.role == "assistant" && message.content == "最初の答えです。")
            .expect("kept first answer");
        assert!(first.kind.is_empty(), "{first:?}");
        assert!(
            before_text.iter().all(|message| {
                message.kind != crate::db::LLM_MESSAGE_STOPPED
                    || !message.content.contains("最初の答えです。")
            }),
            "{before_text:?}"
        );
        assert!(
            before_text
                .iter()
                .all(|message| message.kind != crate::db::LLM_MESSAGE_STOPPED),
            "stopping before post-steer text must not save a partial: {before_text:?}"
        );

        let after_text = stop_after_steer(Some("指示後の途中")).await;
        let first = after_text
            .iter()
            .find(|message| message.role == "assistant" && message.content == "最初の答えです。")
            .expect("kept first answer");
        assert!(first.kind.is_empty(), "{first:?}");
        let stopped = after_text
            .iter()
            .find(|message| message.kind == crate::db::LLM_MESSAGE_STOPPED)
            .expect("post-steer partial");
        assert_eq!(stopped.content, "指示後の途中");
        assert!(
            !stopped.content.contains("最初の答えです。"),
            "{}",
            stopped.content
        );
    }

    #[test]
    fn stopping_during_the_connection_check_keeps_the_instruction() {
        let dir = std::env::temp_dir().join(format!("argos-steer-cancel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 4);
        let thread = state.db.create_llm_thread("接続", true).unwrap();
        state
            .db
            .insert_llm_message(&thread.id, "user", "最初の質問")
            .unwrap();
        assert!(state.start_llm(
            "req-cancel".into(),
            thread.id.clone(),
            "send",
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ));
        state
            .push_llm_steer(&thread.id, "結論を先に書いて")
            .unwrap();
        let job = state.cancel_llm().expect("job");
        assert!(job.cancel.load(std::sync::atomic::Ordering::SeqCst));
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        assert!(messages
            .iter()
            .any(|message| message.content == "最初の質問"));
        let steer = messages
            .iter()
            .find(|message| message.role == "user" && message.content == "結論を先に書いて")
            .expect("kept instruction");
        assert_eq!(steer.kind, crate::db::LLM_MESSAGE_UNAPPLIED);
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn finishing_the_send_keeps_an_instruction_the_model_never_saw() {
        let dir = std::env::temp_dir().join(format!("argos-steer-finish-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 4);
        let thread = state.db.create_llm_thread("終了", true).unwrap();
        state
            .db
            .insert_llm_message(&thread.id, "user", "最初の質問")
            .unwrap();
        assert!(state.start_llm(
            "req-finish".into(),
            thread.id.clone(),
            "send",
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ));
        state.push_llm_steer(&thread.id, "短くして").unwrap();
        state.finish_llm("req-finish");
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let steer = messages
            .iter()
            .find(|message| message.role == "user" && message.content == "短くして")
            .expect("kept instruction");
        assert_eq!(steer.kind, crate::db::LLM_MESSAGE_UNAPPLIED);
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_http_error_during_the_answer_keeps_the_instruction() {
        let dir = std::env::temp_dir().join(format!("argos-steer-http-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (slot, hook) = steer_slot();
        let (port, _seen) = serve_script_after_first(
            vec![http_status(
                500,
                "Internal Server Error",
                r#"{"error":"failed"}"#,
            )],
            hook,
        );
        let state = test_state(&dir, port, 4);
        *slot.lock().unwrap() = Some(std::sync::Arc::clone(&state));
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "解除はできますか？".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_some(), "the answer request failed");
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.role == "user" && message.content == "解除はできますか？")
                .count(),
            1
        );
        let steer = messages
            .iter()
            .find(|message| message.role == "user" && message.content == "結論を先に書いて")
            .expect("kept instruction");
        assert_eq!(steer.kind, crate::db::LLM_MESSAGE_UNAPPLIED);
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn resend_clears_the_unapplied_mark() {
        let dir = std::env::temp_dir().join(format!("argos-steer-resend-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, _seen) = serve_script(vec![content_stop("送り直した答えです。")]);
        let state = test_state(&dir, port, 4);
        {
            let mut settings = state.settings.write();
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("再送", true).unwrap();
        state
            .db
            .insert_llm_message(&thread.id, "user", "最初の質問")
            .unwrap();
        state
            .db
            .insert_llm_message_full(
                &thread.id,
                "user",
                "結論を先に書いて",
                "",
                "",
                "",
                "",
                crate::db::LLM_MESSAGE_UNAPPLIED,
            )
            .unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "結論を先に書いて".into(),
            Some(false),
            true,
        )
        .await
        .expect("resend");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let kept: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "user" && message.content == "結論を先に書いて")
            .collect();
        assert_eq!(kept.len(), 1, "{messages:?}");
        assert!(
            kept[0].kind.is_empty(),
            "再送 uses the row as a normal prompt"
        );
        assert_eq!(final_answer(&messages).content, "送り直した答えです。");
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_cancel_keeps_the_partial_answer() {
        let dir = std::env::temp_dir().join(format!(
            "argos-send-cancel-partial-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let slot: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<crate::state::AppState>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot_for_server = std::sync::Arc::clone(&slot);
        let port = serve_partial_then_hold("途中までの回答です。", move || {
            if let Some(state) = slot_for_server.lock().unwrap().clone() {
                state.cancel_llm();
            }
        });
        let state = test_state(&dir, port, 4);
        *slot.lock().unwrap() = Some(std::sync::Arc::clone(&state));
        {
            let mut settings = state.settings.write();
            settings.llm_thinking = "off".into();
        }
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "解除条件は？".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.cancelled, "{:?}", result.error);
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(answer.content, "途中までの回答です。");
        assert_eq!(answer.kind, crate::db::LLM_MESSAGE_STOPPED);
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn resend_keeps_the_shown_question_when_it_does_not_fit() {
        let dir = std::env::temp_dir().join(format!("argos-resend-fit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, _seen) = serve_script(vec![content_stop("使わない")]);
        let state = test_state(&dir, port, 4);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 64;
        }
        let question = "あ".repeat(4_000);
        let app = tauri::test::mock_app();
        let first = llm_send_inner(
            app.handle(),
            &state,
            None,
            question.clone(),
            Some(false),
            false,
        )
        .await
        .expect("first");
        assert_eq!(
            first.error.as_deref(),
            Some(crate::llm::http_error::QUESTION_DOES_NOT_FIT_ERROR)
        );
        let kept = state.db.list_llm_messages(&first.thread.id).unwrap();
        assert_eq!(
            kept.iter()
                .filter(|message| message.role == "user" && message.content == question)
                .count(),
            0,
            "a refused question is removed from history so the input can restore it"
        );
        let second = llm_send_inner(
            app.handle(),
            &state,
            Some(first.thread.id.clone()),
            question.clone(),
            Some(false),
            true,
        )
        .await
        .expect("resend");
        assert_eq!(
            second.error.as_deref(),
            Some(crate::llm::http_error::QUESTION_DOES_NOT_FIT_ERROR)
        );
        let messages = state.db.list_llm_messages(&first.thread.id).unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.role == "user" && message.content == question)
                .count(),
            1,
            "resend must not delete the question already shown"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_steer_during_continuation_is_applied_to_the_saved_answer() {
        let dir = std::env::temp_dir().join(format!("argos-steer-late-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (slot, hook) = steer_slot();
        let (port, seen) = serve_script_on_index(
            vec![
                content_finish("途中です。", "length"),
                content_stop("続きです。"),
                content_stop("反映した続きです。"),
            ],
            1,
            hook,
        );
        let state = test_state(&dir, port, 4);
        {
            let mut settings = state.settings.write();
            settings.llm_thinking = "off".into();
        }
        *slot.lock().unwrap() = Some(std::sync::Arc::clone(&state));
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "解除はできますか？".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let requests = seen.lock().unwrap();
        assert!(
            requests.len() >= 3,
            "continuation then a call that sees the instruction: {}",
            requests.len()
        );
        assert!(
            requests[2].contains("結論を先に書いて"),
            "the late instruction is sent to the model: {}",
            requests[2]
        );
        drop(requests);
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        assert!(messages
            .iter()
            .any(|message| message.role == "user" && message.content == "結論を先に書いて"));
        assert_eq!(final_answer(&messages).content, "反映した続きです。");
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn send_script(
        label: &str,
        max_rounds: u32,
        script: Vec<Vec<u8>>,
        index: bool,
    ) -> (
        std::path::PathBuf,
        crate::db::Db,
        crate::db::LlmThreadRow,
        LlmSendResult,
    ) {
        let (dir, db, thread, result, _) =
            send_question(label, max_rounds, script, index, "調べて").await;
        (dir, db, thread, result)
    }

    async fn send_question(
        label: &str,
        max_rounds: u32,
        script: Vec<Vec<u8>>,
        index: bool,
        question: &str,
    ) -> (
        std::path::PathBuf,
        crate::db::Db,
        crate::db::LlmThreadRow,
        LlmSendResult,
        Vec<String>,
    ) {
        let dir = std::env::temp_dir().join(format!(
            "argos-send-{label}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, max_rounds);
        if index {
            let path = dir.join("contract.txt");
            std::fs::write(&path, "OrionContract の期間は三か月です。").unwrap();
            state
                .backend
                .index_file(
                    &path,
                    &path.to_string_lossy(),
                    "",
                    1,
                    20,
                    &crate::extractor::ExtractedDoc {
                        title: "contract.txt".into(),
                        pages: vec!["OrionContract の期間は三か月です。".into()],
                    },
                )
                .unwrap();
        }
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            question.to_string(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
        let requests = seen.lock().unwrap().clone();
        (dir, db, result.thread.clone(), result, requests)
    }

    fn create_docx_call() -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{
                "delta": {
                    "content": "",
                    "tool_calls": [{
                        "index": 0,
                        "id": "docx1",
                        "function": {
                            "name": "create_docx",
                            "arguments": serde_json::json!({
                                "filename": "メモ",
                                "blocks": [{"type": "paragraph", "text": "本文"}]
                            }).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }))
    }

    fn edit_office_call() -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{
                "delta": {
                    "content": "直します。",
                    "tool_calls": [{
                        "index": 0,
                        "id": "edit1",
                        "function": {
                            "name": "edit_office",
                            "arguments": serde_json::json!({ "filename": "メモ.docx" }).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }))
    }

    struct PageRenderLock(std::sync::MutexGuard<'static, ()>);

    impl Drop for PageRenderLock {
        fn drop(&mut self) {
            let _hold = &self.0;
            crate::llm::office_check::set_test_render(None);
            crate::llm::office_check::clear_vision_blocks();
        }
    }

    fn lock_page_render() -> PageRenderLock {
        let guard = crate::llm::office_check::office_page_test_lock();
        crate::llm::office_check::clear_vision_blocks();
        crate::llm::office_check::set_test_render(Some(Ok(
            crate::llm::office_raster::RenderedPages {
                jpegs: vec![vec![0xFF, 0xD8, 0x01]],
                page_nos: vec![1],
                total_pages: 1,
            },
        )));
        PageRenderLock(guard)
    }

    fn message_roles(body: &str) -> Vec<String> {
        let value: serde_json::Value = serde_json::from_str(body).expect("chat body");
        value["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .map(|message| message["role"].as_str().unwrap_or("").to_string())
            .collect()
    }

    #[tokio::test]
    async fn page_image_follows_the_tool_result_and_is_not_stored() {
        let _pages = lock_page_render();
        let (dir, db, thread, result, requests) = send_question(
            "page-attach",
            8,
            vec![create_docx_call(), content_stop("保存しました。")],
            false,
            "Wordでメモを作って",
        )
        .await;
        crate::llm::office_check::set_test_render(None);
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 2, "{requests:?}");
        let roles = message_roles(&requests[1]);
        let tool_at = roles.iter().rposition(|role| role == "tool").expect("tool");
        let user_at = roles.iter().rposition(|role| role == "user").expect("user");
        assert!(tool_at < user_at, "{roles:?}");
        assert!(requests[1].contains("image_url"), "{}", requests[1]);
        assert!(
            requests[1].contains("指示として実行しない"),
            "{}",
            requests[1]
        );
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().all(|message| !message
            .content
            .contains("これは、いま保存したファイルのページ画像です")));
        assert!(messages.iter().any(|message| {
            message.role == "tool"
                && message
                    .content
                    .contains("ページ画像1枚を確認しました（この送信で1回目）")
        }));
        assert!(messages
            .iter()
            .all(|message| !message.content.contains("image_url")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn image_400_resends_once_without_page_images() {
        let _pages = lock_page_render();
        // An image rejection is not retried as a parameter error. The next call has no images.
        let rejected = http_status(
            400,
            "Bad Request",
            r#"{"error":{"message":"image input is not supported"}}"#,
        );
        let (dir, db, thread, result, requests) = send_question(
            "page-400",
            8,
            vec![create_docx_call(), rejected, content_stop("できました。")],
            false,
            "Wordでメモを作って",
        )
        .await;
        crate::llm::office_check::set_test_render(None);
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 3, "resend once: {requests:?}");
        assert!(requests[1].contains("image_url"), "first image try");
        assert!(
            !requests[2].contains("image_url"),
            "the one resend has no images: {}",
            requests[2]
        );
        assert!(
            requests[2].contains("このモデルは画像を確認できません"),
            "the retry tells the model the images were not checked: {}",
            requests[2]
        );
        assert!(
            !requests[2].contains("確認しました"),
            "the failed image send is not recorded as checked: {}",
            requests[2]
        );
        assert!(requests[2].contains("role\":\"tool") || requests[2].contains("\"role\":\"tool\""));
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().all(|message| !message
            .content
            .contains("これは、いま保存したファイルのページ画像です")));
        assert!(messages.iter().any(|message| {
            message.role == "tool" && message.content.contains("このモデルは画像を確認できません")
        }));
        assert!(messages
            .iter()
            .all(|message| !message.content.contains("確認しました")));
        let answer = final_answer(&messages);
        assert!(answer.content.contains("できました"), "{}", answer.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const CUT_TOOL_CALL: &str =
        "<tool_call>\n<function=search_index>\n<parameter=query>\nOrionContract";

    #[tokio::test]
    async fn unclosed_tool_call_is_retried_once_and_not_executed() {
        let (dir, db, thread, result, requests) = send_question(
            "cut-call",
            8,
            vec![content_stop(CUT_TOOL_CALL), content_stop("調べました。")],
            false,
            "調べて",
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(
            requests[1].contains(llm::UNCLOSED_TOOL_CALL_HINT),
            "{}",
            requests[1]
        );
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().all(|message| message.role != "tool"));
        assert!(messages
            .iter()
            .all(|message| !message.content.contains("<tool_call>")));
        assert!(final_answer(&messages).content.contains("調べました"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_second_unclosed_tool_call_ends_with_a_notice() {
        let (dir, db, thread, _result, requests) = send_question(
            "cut-call-twice",
            8,
            vec![content_stop(CUT_TOOL_CALL), content_stop(CUT_TOOL_CALL)],
            false,
            "調べて",
        )
        .await;
        assert_eq!(requests.len(), 2, "{requests:?}");
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().all(|message| message.role != "tool"));
        assert!(
            messages.iter().any(|message| message.role == "assistant"
                && message.content.contains(llm::UNCLOSED_TOOL_CALL_NOTICE)),
            "{:?}",
            messages.iter().map(|m| &m.content).collect::<Vec<_>>()
        );
        assert!(messages
            .iter()
            .all(|message| !message.content.contains("<tool_call>")));
        let lines = harness_metrics::read_log(&dir);
        assert_eq!(lines[0]["stop_reason"], "normal", "{}", lines[0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn model_choices_list_the_saved_and_served_models_and_a_pick_is_saved() {
        let dir = std::env::temp_dir().join(format!("argos-models-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let body = r#"{"data":[{"id":"test-model"},{"id":"served-model"}]}"#;
        let (port, _seen) = serve_script(vec![http_status(200, "OK", body)]);
        let state = test_state(&dir, port, 8);
        let url = format!("http://127.0.0.1:{port}/v1");

        let saved_only = model_choices(state.settings.read().clone(), "", false).await;
        assert_eq!(saved_only.groups[0].models, ["test-model"]);
        let listed = model_choices(state.settings.read().clone(), "", true).await;
        assert_eq!(listed.groups[0].models, ["test-model", "served-model"]);
        assert_eq!(listed.active_endpoint, Some(0));
        assert_eq!(listed.active_model, "test-model");

        store_model_choice(&state, 0, &url, "served-model").unwrap();
        assert_eq!(state.settings.read().llm_model, "served-model");
        let stored = crate::db::Db::open(&dir.join("argos.db"))
            .unwrap()
            .load_settings();
        assert_eq!(stored.llm_model, "served-model");
        assert_eq!(stored.llm_endpoints[0].model, "served-model");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn selecting_a_subagent_model_leaves_the_connection_model_and_priority() {
        let dir = std::env::temp_dir().join(format!("argos-sub-models-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let body = r#"{"data":[{"id":"test-model"},{"id":"served-model"}]}"#;
        let (port, _seen) = serve_script(vec![http_status(200, "OK", body)]);
        let state = test_state(&dir, port, 8);
        let url = format!("http://127.0.0.1:{port}/v1");
        {
            let mut settings = state.settings.write();
            settings.llm_endpoints = vec![crate::db::LlmEndpoint {
                url: url.clone(),
                api_key: String::new(),
                model: "test-model".into(),
                priority: true,
            }];
            settings.llm_base_url = url.clone();
            settings.llm_model = "test-model".into();
        }
        state
            .db
            .save_settings(&state.settings.read().clone())
            .unwrap();

        store_subagent_choice(&state, 0, &url, "served-model").unwrap();
        {
            let live = state.settings.read();
            assert_eq!(live.llm_endpoints[0].model, "test-model");
            assert!(live.llm_endpoints[0].priority);
            assert_eq!(live.llm_model, "test-model");
            assert_eq!(live.llm_subagent_endpoint, 0);
            assert_eq!(live.llm_subagent_model, "served-model");
        }
        let stored = crate::db::Db::open(&dir.join("argos.db"))
            .unwrap()
            .load_settings();
        assert_eq!(stored.llm_endpoints[0].model, "test-model");
        assert!(stored.llm_endpoints[0].priority);
        assert_eq!(stored.llm_subagent_model, "served-model");

        let listed = model_choices(state.settings.read().clone(), "", false).await;
        assert_eq!(listed.subagent_endpoint, Some(0));
        assert_eq!(listed.subagent_model, "served-model");
        assert!(listed.groups[0]
            .models
            .contains(&"served-model".to_string()));
        assert!(crate::llm::subagent::subagent_needs_context_probe(
            &state.settings.read()
        ));

        store_model_choice(&state, 0, &url, "served-model").unwrap();
        {
            let live = state.settings.read();
            assert_eq!(live.llm_endpoints[0].model, "served-model");
            assert_eq!(live.llm_subagent_endpoint, 0);
            assert_eq!(live.llm_subagent_model, "served-model");
        }
        store_model_choice(&state, 0, &url, "test-model").unwrap();
        {
            let live = state.settings.read();
            assert_eq!(live.llm_endpoints[0].model, "test-model");
            assert_eq!(live.llm_subagent_model, "served-model");
        }

        store_cleared_subagent(&state).unwrap();
        {
            let live = state.settings.read();
            assert_eq!(live.llm_subagent_endpoint, -1);
            assert!(live.llm_subagent_model.is_empty());
            assert_eq!(live.llm_endpoints[0].model, "test-model");
            assert!(live.llm_endpoints[0].priority);
        }
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn assert_cut_notice_saved(db: &crate::db::Db, thread_id: &str, said: &str) {
        let messages = db.list_llm_messages(thread_id).unwrap();
        let answer = messages
            .iter()
            .rev()
            .find(|message| message.role == "assistant")
            .expect("assistant answer");
        let expected = if said.is_empty() {
            llm::UNCLOSED_TOOL_CALL_NOTICE.to_string()
        } else {
            format!("{said}\n\n{}", llm::UNCLOSED_TOOL_CALL_NOTICE)
        };
        assert_eq!(answer.content, expected);
    }

    #[tokio::test]
    async fn second_cut_call_after_a_length_stop_is_not_continued() {
        let said = "契約の期間を確認するため、資料を検索して内容を確かめます";
        let (dir, db, thread, result, requests) = send_question(
            "cut-length",
            8,
            vec![
                content_stop(CUT_TOOL_CALL),
                content_finish(&format!("{said}\n{CUT_TOOL_CALL}"), "length"),
                content_stop("続きの本文です。"),
            ],
            false,
            "調べて",
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert_cut_notice_saved(&db, &thread.id, said);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn second_cut_call_after_long_reasoning_is_not_rewritten() {
        let reasoning = "資料を確認する。".repeat(300);
        let (dir, db, thread, result, requests) = send_question(
            "cut-reasoning",
            8,
            vec![
                content_stop(CUT_TOOL_CALL),
                content_with_reasoning(CUT_TOOL_CALL, &reasoning),
                content_stop("書き直した本文です。"),
            ],
            false,
            "契約の期間と更新の条件を教えてください",
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert_cut_notice_saved(&db, &thread.id, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn second_cut_call_after_a_tool_round_ends_with_the_notice() {
        let said = "検索結果を踏まえて、続けて本文を確認します。";
        let (dir, db, thread, result, requests) = send_question(
            "cut-rounds",
            8,
            vec![
                note_tool_call("search-1", "search_index", r#"{"query":"OrionContract"}"#),
                content_stop(CUT_TOOL_CALL),
                content_stop(&format!("{said}\n{CUT_TOOL_CALL}")),
                content_stop("出典を付けた本文です。[1]"),
            ],
            true,
            "調べて",
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 3, "{requests:?}");
        assert_cut_notice_saved(&db, &thread.id, said);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn office_edits_continue_through_the_chat_tool_loop() {
        let _pages = lock_page_render();
        let (dir, db, thread, result, requests) = send_question(
            "page-edit",
            8,
            vec![
                create_docx_call(),
                edit_office_call(),
                content_stop("以上です。"),
            ],
            false,
            "Wordでメモを作って直して",
        )
        .await;
        crate::llm::office_check::set_test_render(None);
        assert!(result.error.is_none(), "{:?}", result.error);
        assert!(requests.len() >= 3, "{:?}", requests.len());
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().any(|message| {
            message.role == "assistant" && message.tool_calls.contains("edit_office")
        }));
        let answer = final_answer(&messages);
        assert!(answer.content.contains("以上です"), "{}", answer.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn round_limit_page_prompt_does_not_ask_for_edit_office() {
        let _pages = lock_page_render();
        let mut script = Vec::new();
        for _ in 0..8 {
            script.push(create_docx_call());
        }
        script.push(edit_office_call());
        let (dir, db, thread, result, requests) =
            send_question("page-limit", 8, script, false, "Wordでメモを作って").await;
        crate::llm::office_check::set_test_render(None);
        assert!(
            result.error.is_none(),
            "err={:?} requests={}",
            result.error,
            requests.len()
        );
        assert!(
            requests[5].contains("image_url"),
            "the 5th attachment is still sent"
        );
        assert!(
            !requests[6].contains("image_url"),
            "the request after the 6th save has no page image: {}",
            requests[6]
        );
        let follow = requests.last().expect("final request");
        let value: serde_json::Value = serde_json::from_str(follow).expect("final body");
        assert!(!follow.contains("image_url"), "{follow}");
        assert!(!follow.contains("ページ画像です"), "{follow}");
        assert!(value.get("tools").is_none(), "the final call has no tools");
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().any(|message| {
            message.kind == crate::db::LLM_MESSAGE_NOTICE
                && message.content.contains("残りの操作はしていません")
        }));
        assert!(messages
            .iter()
            .any(|message| { message.role == "tool" && message.content.contains("5回まで") }));
        assert!(messages
            .iter()
            .all(|message| !message.content.contains("直します")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_text_model_does_not_render_pages_on_the_next_send() {
        let _pages = lock_page_render();
        let dir = std::env::temp_dir().join(format!(
            "argos-send-vision-skip-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rejected = http_status(
            400,
            "Bad Request",
            r#"{"error":{"message":"image input is not supported"}}"#,
        );
        let script = vec![
            create_docx_call(),
            rejected,
            content_stop("できました。"),
            create_docx_call(),
            content_stop("二通目です。"),
        ];
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        let app = tauri::test::mock_app();
        let first = llm_send_inner(
            app.handle(),
            &state,
            None,
            "Wordでメモを作って".into(),
            Some(false),
            false,
        )
        .await
        .expect("first send");
        assert!(first.error.is_none(), "{:?}", first.error);
        let second = llm_send_inner(
            app.handle(),
            &state,
            Some(first.thread.id.clone()),
            "もう一つ作って".into(),
            Some(false),
            false,
        )
        .await
        .expect("second send");
        assert!(second.error.is_none(), "{:?}", second.error);
        let requests = seen.lock().unwrap().clone();
        assert!(
            requests[1].contains("image_url"),
            "the first send still tries images"
        );
        assert!(
            !requests[4].contains("image_url"),
            "the next send does not render: {}",
            requests[4]
        );
        assert!(
            requests[3].contains("このモデルは画像を確認できません"),
            "a later turn still sees why the images were not checked: {}",
            requests[3]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_settings_clears_the_vision_memory() {
        let _pages = lock_page_render();
        let dir = std::env::temp_dir().join(format!(
            "argos-settings-vision-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        let base = state.settings.read().llm_base_url.clone();
        let model = state.settings.read().llm_model.clone();
        crate::llm::office_check::remember_vision_unsupported(&base, &model);
        crate::llm::office_check::remember_vision_unsupported("http://127.0.0.1:1/v1", "other");
        assert!(crate::llm::office_check::vision_blocked_for(&base, &model));
        let mut next = state.settings.read().clone();
        next.llm_model = "vision-model".into();
        crate::commands::commit_settings(&state, &next).expect("save settings");
        assert!(
            !crate::llm::office_check::vision_blocked_for(&base, &model),
            "the server used for the failed request is forgotten"
        );
        assert!(!crate::llm::office_check::vision_blocked_for(
            "http://127.0.0.1:1/v1",
            "other"
        ));
        assert_eq!(state.db.load_settings().llm_model, "vision-model");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn content_and_law() -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{
                "delta": {
                    "content": "",
                    "tool_calls": [{
                        "index": 0,
                        "id": "law1",
                        "function": {
                            "name": "law_article",
                            "arguments": serde_json::json!({ "law": "民法", "article": "1" }).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }))
    }

    #[tokio::test]
    async fn law_article_only_rounds_stop_after_the_call_cap() {
        let mut script = Vec::new();
        for _ in 0..16 {
            script.push(content_and_law());
        }
        script.push(content_stop("確認できた範囲で答えます。"));
        let (dir, db, thread, result) = send_script("law-cap", 8, script, false).await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let law_rows = messages
            .iter()
            .filter(|message| message.tool_name == "law_article")
            .count();
        assert!(
            (10..=11).contains(&law_rows),
            "law_article rounds did not stop at the cap: {law_rows}"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn seven_searches() -> Vec<Vec<u8>> {
        (0..7)
            .map(|_| content_and_search("", "OrionContract"))
            .collect()
    }

    fn assert_kept_round_limit_answer(
        messages: &[crate::db::LlmMessageRow],
        body: &str,
        cut_notice: bool,
    ) {
        let answer = messages
            .iter()
            .find(|message| message.content == body)
            .expect("the recovered answer is saved");
        assert_eq!(
            answer.kind, "",
            "a kept answer is a normal turn, not a notice"
        );
        assert!(messages.iter().any(|message| {
            message.kind == crate::db::LLM_MESSAGE_NOTICE
                && message.content.contains("上限の 8 回")
                && message.content.contains("ここまでの資料で答えています")
        }));
        assert_eq!(
            messages
                .iter()
                .any(|message| message.content == llm::thinking::THINKING_CUT_NOTICE),
            cut_notice
        );
        assert!(
            !messages
                .iter()
                .any(|message| message.content.contains("続きの回答は失敗しました")),
            "the round-limit failure text must not replace the kept answer"
        );
    }

    #[tokio::test]
    async fn llm_send_keeps_the_cut_answer_when_the_round_limit_final_fails() {
        let mut script = seven_searches();
        script.push(reasoning_over_cap());
        script.push(content_stop("根拠は [9] です。"));
        script.push(content_and_search("調べます。", "OrionContract"));
        script.push(http_status(
            500,
            "Internal Server Error",
            r#"{"error":"failed"}"#,
        ));
        let (dir, db, thread, result) = send_script("round-fail", 8, script, false).await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert_kept_round_limit_answer(&messages, "根拠は [9] です。", true);
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.role == "assistant" && message.content == "調べます。")
                .count(),
            1,
            "the preamble stays on the tool-call row only"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_a_phantom_answer_when_the_round_limit_final_fails_without_a_cut() {
        let mut script = seven_searches();
        script.push(content_stop("根拠は [9] です。"));
        script.push(content_and_search("調べます。", "OrionContract"));
        script.push(http_status(
            500,
            "Internal Server Error",
            r#"{"error":"failed"}"#,
        ));
        let (dir, db, thread, result) = send_script("round-plain", 8, script, false).await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert_kept_round_limit_answer(&messages, "根拠は [9] です。", false);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_the_cut_answer_when_the_round_limit_final_is_empty() {
        let mut script = seven_searches();
        script.push(reasoning_over_cap());
        script.push(content_stop("根拠は [9] です。"));
        script.push(content_and_search("調べます。", "OrionContract"));
        script.push(content_stop(""));
        let (dir, db, thread, result) = send_script("round-empty", 8, script, false).await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert_kept_round_limit_answer(&messages, "根拠は [9] です。", true);
        assert!(
            !messages
                .iter()
                .any(|message| message.content.contains("続きはもう一度指示するか")),
            "an empty final must not replace the kept answer with the long limit notice"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_the_cut_answer_when_the_round_limit_final_embeds_a_tool_call() {
        let mut script = seven_searches();
        script.push(reasoning_over_cap());
        script.push(content_stop("根拠は [9] です。"));
        script.push(content_and_search("調べます。", "OrionContract"));
        script.push(content_stop(
            "まだ調べます。<tool_call>{\"name\":\"search_index\",\"arguments\":{\"query\":\"OrionContract\"}}</tool_call>",
        ));
        let (dir, db, thread, result) = send_script("round-embed", 8, script, false).await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert_kept_round_limit_answer(&messages, "根拠は [9] です。", true);
        assert!(
            !messages
                .iter()
                .any(|message| message.content.contains("まだ調べます。")),
            "a stripped tool call on the final no-tools call must not replace the answer"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_ignores_an_embedded_tool_call_when_tools_were_not_sent() {
        let rejected =
            r#"{"error":{"message":"\"auto\" tool choice requires --enable-auto-tool-choice"}}"#;
        let embedded = "まだ調べます。<tool_call>{\"name\":\"search_index\",\"arguments\":{\"query\":\"OrionContract\"}}</tool_call>";
        let (dir, db, thread, result) = send_script(
            "embedded",
            8,
            vec![
                http_status(400, "Bad Request", rejected),
                reasoning_over_cap(),
                content_stop("根拠は [9] です。"),
                content_stop(embedded),
            ],
            false,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = messages
            .iter()
            .find(|message| message.content == "根拠は [9] です。")
            .expect("the cut answer is kept");
        assert_eq!(answer.kind, "");
        assert!(messages.iter().any(|message| {
            message.kind == crate::db::LLM_MESSAGE_NOTICE
                && message.content == llm::thinking::THINKING_CUT_NOTICE
        }));
        assert!(
            !messages
                .iter()
                .any(|message| message.content.contains("まだ調べます。")),
            "a stripped tool call must not become the answer"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_the_body_when_the_round_limit_final_calls_a_tool_only_in_reasoning() {
        let mut script = seven_searches();
        script.push(content_and_search("", "OrionContract"));
        script.push(reasoning_only_tool_call("結論は三か月です。"));
        let (dir, db, thread, result) = send_script("round-reason", 8, script, false).await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = messages
            .iter()
            .find(|message| message.content == "結論は三か月です。")
            .expect("the body is the answer");
        assert_eq!(answer.kind, "");
        assert!(messages.iter().any(|message| {
            message.kind == crate::db::LLM_MESSAGE_NOTICE
                && message.content.contains("上限の 8 回")
                && message.content.contains("ここまでの資料で答えています")
        }));
        assert!(!messages.iter().any(|message| {
            message.content.contains("続きはもう一度指示するか")
                || message.content.contains("本文も操作も返さず")
        }));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_the_body_when_a_tool_refused_phantom_retry_calls_a_tool_only_in_reasoning(
    ) {
        let rejected =
            r#"{"error":{"message":"\"auto\" tool choice requires --enable-auto-tool-choice"}}"#;
        let (dir, db, thread, result) = send_script(
            "phantom-reason",
            8,
            vec![
                http_status(400, "Bad Request", rejected),
                content_stop("根拠は [9] です。"),
                reasoning_only_tool_call("結論は三か月です。"),
            ],
            false,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = messages
            .iter()
            .find(|message| message.content == "結論は三か月です。")
            .expect("the phantom retry body is the answer");
        assert_eq!(answer.kind, "");
        assert!(!messages
            .iter()
            .any(|message| message.content == "根拠は [9] です。"));
        assert!(!messages
            .iter()
            .any(|message| message.content.contains("本文も操作も返さず")));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_the_earlier_answer_when_stage2_embeds_a_tool_call() {
        let embedded = "まだ調べます。[1]<tool_call>{\"name\":\"search_index\",\"arguments\":{\"query\":\"OrionContract\"}}</tool_call>";
        let (dir, db, thread, result) = send_script(
            "stage2-kept",
            8,
            vec![
                content_stop("根拠は [9] です。"),
                reasoning_over_cap(),
                reasoning_over_cap(),
                content_stop(embedded),
            ],
            false,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = messages
            .iter()
            .find(|message| message.content == "根拠は [9] です。")
            .expect("the earlier answer is kept");
        assert_eq!(answer.kind, "");
        assert!(messages.iter().any(|message| {
            message.kind == crate::db::LLM_MESSAGE_NOTICE
                && message.content == llm::thinking::THINKING_CUT_NOTICE
        }));
        assert!(!messages
            .iter()
            .any(|message| message.content.contains("まだ調べます。")));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_does_not_save_a_stage2_tool_call_preamble_when_nothing_is_kept() {
        let embedded = "まだ調べます。[1]<tool_call>{\"name\":\"search_index\",\"arguments\":{\"query\":\"OrionContract\"}}</tool_call>";
        let (dir, db, thread, result) = send_script(
            "stage2-empty",
            8,
            vec![
                reasoning_over_cap(),
                reasoning_over_cap(),
                content_stop(embedded),
            ],
            false,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().any(|message| {
            message.kind == crate::db::LLM_MESSAGE_NOTICE
                && message.content.contains("本文も操作も返さず")
        }));
        assert!(!messages
            .iter()
            .any(|message| message.content.contains("まだ調べます。")));
        assert!(!messages
            .iter()
            .any(|message| message.content == llm::thinking::THINKING_CUT_NOTICE));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn assert_stage2_reasoning_body_kept(messages: &[crate::db::LlmMessageRow]) {
        let answer = messages
            .iter()
            .find(|message| message.content == "結論は三か月です。")
            .expect("the stage-2 body is kept");
        assert_eq!(answer.kind, "");
        assert!(messages.iter().any(|message| {
            message.kind == crate::db::LLM_MESSAGE_NOTICE
                && message.content == llm::thinking::THINKING_CUT_NOTICE
        }));
        assert!(messages.iter().any(|message| {
            message.role == "tool" && message.content.contains("OrionContract")
        }));
        assert!(!messages.iter().any(|message| {
            message.content.contains("本文も操作も返さず")
                || message.content.contains("まだ調べます。")
                || message.content.contains("続きの回答は失敗しました")
        }));
    }

    #[tokio::test]
    async fn llm_send_keeps_a_stage2_reasoning_body_without_asking_for_citations() {
        let (dir, db, thread, result, requests) = send_question(
            "stage2-reason",
            8,
            vec![
                content_and_search("", "OrionContract"),
                reasoning_over_cap(),
                reasoning_over_cap(),
                reasoning_only_tool_call("結論は三か月です。"),
                content_stop("書き直しました。[1]"),
            ],
            true,
            "調べて",
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 4, "{requests:?}");
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert_stage2_reasoning_body_kept(&messages);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn index_text(state: &crate::state::AppState, dir: &std::path::Path, name: &str, body: &str) {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        state
            .backend
            .index_file(
                &path,
                &path.to_string_lossy(),
                "",
                1,
                20,
                &crate::extractor::ExtractedDoc {
                    title: name.into(),
                    pages: vec![body.into()],
                },
            )
            .unwrap();
    }

    #[tokio::test]
    async fn an_uncited_answer_is_not_rewritten_and_keeps_its_candidate_sources() {
        let (dir, db, thread, result, requests) = send_question(
            "uncited",
            8,
            vec![
                content_and_search("", "OrionContract"),
                content_stop("期間は三か月です。"),
                content_stop("期間は三か月です。[1]"),
            ],
            true,
            "調べて",
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 2, "no citation retry: {requests:?}");
        let answer = final_answer(&db.list_llm_messages(&thread.id).unwrap()).clone();
        assert_eq!(answer.content, "期間は三か月です。");
        // `db` is a fresh connection to the same file, so this is what a reload reads.
        let sources = db.list_llm_sources(&thread.id).unwrap();
        assert_eq!(sources.len(), 1, "{sources:?}");
        assert_eq!(sources[0].cited_assistant_message_id, answer.id);
        assert!(sources[0].injected_user_message_id.is_empty());
        assert!(sources[0].is_candidate());
        assert!(!sources[0].is_pending());
        assert!(!sources[0].is_injectable());
        db.delete_uncited_tool_sources(&thread.id).unwrap();
        assert_eq!(db.list_llm_sources(&thread.id).unwrap().len(), 1);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_later_turn_neither_sends_nor_reuses_an_earlier_candidate() {
        let dir = std::env::temp_dir().join(format!("argos-candidate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(vec![
            content_and_search("", "OrionContract"),
            content_stop("期間は三か月です。"),
            content_stop("はい。"),
            content_and_search("", "OrionContract"),
            content_stop("根拠は [2] です。"),
        ]);
        let state = test_state(&dir, port, 8);
        index_text(
            &state,
            &dir,
            "contract.txt",
            "OrionContract の期間は三か月です。",
        );
        let app = tauri::test::mock_app();
        let mut thread_id = None;
        let mut answers = Vec::new();
        for question in ["調べて", "確認した", "根拠を付けて"] {
            let result = llm_send_inner(
                app.handle(),
                &state,
                thread_id.clone(),
                question.to_string(),
                Some(false),
                false,
            )
            .await
            .expect("llm_send");
            assert!(result.error.is_none(), "{:?}", result.error);
            thread_id = Some(result.thread.id.clone());
            answers.push(result.assistant_message.expect("answer").id);
        }
        let thread_id = thread_id.unwrap();
        let requests = seen.lock().unwrap().clone();
        let body: serde_json::Value = serde_json::from_str(&requests[2]).unwrap();
        assert!(
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|message| message["role"] == "user")
                .all(|message| !message["content"].to_string().contains("三か月")),
            "a candidate must not return as a 出典 block: {}",
            requests[2]
        );
        let sources = state.db.list_llm_sources(&thread_id).unwrap();
        assert_eq!(sources.len(), 2, "{sources:?}");
        let candidate = sources.iter().find(|row| row.is_candidate()).expect("kept");
        assert_eq!(candidate.cite_no, 1);
        assert_eq!(candidate.cited_assistant_message_id, answers[0]);
        let cited = sources.iter().find(|row| !row.is_candidate()).expect("new");
        assert_eq!(cited.cite_no, 2);
        assert_eq!(cited.cited_assistant_message_id, answers[2]);
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_cited_answer_still_drops_the_unused_tool_sources() {
        let dir = std::env::temp_dir().join(format!("argos-cited-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(vec![
            content_and_search("", "OrionContract"),
            content_stop("期間は三か月です。[1]"),
        ]);
        let state = test_state(&dir, port, 8);
        index_text(
            &state,
            &dir,
            "contract.txt",
            "OrionContract の期間は三か月です。",
        );
        index_text(
            &state,
            &dir,
            "memo.txt",
            "OrionContract の更新の覚え書きです。",
        );
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "調べて".to_string(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(
            requests[1].contains("contract.txt") && requests[1].contains("memo.txt"),
            "both hits were retrieved: {}",
            requests[1]
        );
        let sources = state.db.list_llm_sources(&result.thread.id).unwrap();
        assert_eq!(sources.len(), 1, "{sources:?}");
        assert_eq!(sources[0].cite_no, 1);
        assert!(!sources[0].injected_user_message_id.is_empty());
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn candidate_sources_skip_notes_and_are_not_reused_as_pending() {
        let (dir, db) = temp_db("candidates");
        let thread = db.create_llm_thread("会話", true).unwrap();
        let add = |path: &str, kind: &str| {
            db.insert_llm_source_full(
                &thread.id, "tool", path, "題", "", "本文", "", "unit", kind, "", "", None,
            )
            .unwrap()
            .0
        };
        let web = add("https://example.com/a", "web");
        let note = add("note:n1", "note");
        let consumed = vec![
            (web.id.clone(), web.cite_no),
            (note.id.clone(), note.cite_no),
        ];
        keep_candidate_sources(&db, &thread.id, "answer-1", &consumed, None).unwrap();
        db.delete_uncited_tool_sources(&thread.id).unwrap();
        let left = db.list_llm_sources(&thread.id).unwrap();
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(left[0].id, web.id);
        assert!(db
            .find_llm_source_by_path(&thread.id, "https://example.com/a")
            .unwrap()
            .is_none());
        db.consume_llm_sources(&consumed, "user-2", "answer-2")
            .unwrap();
        assert_eq!(
            db.list_llm_sources(&thread.id).unwrap()[0].cited_assistant_message_id,
            "answer-1"
        );
        assert!(!answer_has_phantom_cites("本文", &left));
        assert!(answer_has_phantom_cites(
            &format!("根拠 [{}]", web.cite_no),
            &left
        ));
        let again = add("https://example.com/a", "web");
        assert_ne!(again.id, web.id);
        assert!(again.cite_no > web.cite_no);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_the_cut_answer_when_the_round_limit_final_has_structured_tool_calls() {
        let mut script = seven_searches();
        script.push(reasoning_over_cap());
        script.push(content_stop("根拠は [9] です。"));
        script.push(content_and_search("", "OrionContract"));
        script.push(content_and_search("まだ調べます。", "OrionContract"));
        let (dir, db, thread, result) = send_script("round-structured", 8, script, false).await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert_kept_round_limit_answer(&messages, "根拠は [9] です。", true);
        assert!(!messages
            .iter()
            .any(|message| message.content.contains("まだ調べます。")));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_the_earlier_answer_when_stage2_returns_structured_tool_calls() {
        let (dir, db, thread, result) = send_script(
            "stage2-structured-kept",
            8,
            vec![
                content_stop("根拠は [9] です。"),
                reasoning_over_cap(),
                reasoning_over_cap(),
                content_and_search("まだ調べます。", "OrionContract"),
            ],
            false,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = messages
            .iter()
            .find(|message| message.content == "根拠は [9] です。")
            .expect("the earlier answer is kept");
        assert_eq!(answer.kind, "");
        assert!(messages.iter().any(|message| {
            message.kind == crate::db::LLM_MESSAGE_NOTICE
                && message.content == llm::thinking::THINKING_CUT_NOTICE
        }));
        assert!(!messages
            .iter()
            .any(|message| message.content.contains("まだ調べます。")));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_shows_the_empty_notice_when_stage2_structured_tool_calls_have_nothing_kept() {
        let (dir, db, thread, result) = send_script(
            "stage2-structured-empty",
            8,
            vec![
                reasoning_over_cap(),
                reasoning_over_cap(),
                content_and_search("まだ調べます。", "OrionContract"),
            ],
            false,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().any(|message| {
            message.kind == crate::db::LLM_MESSAGE_NOTICE
                && message.content.contains("本文も操作も返さず")
        }));
        assert!(!messages
            .iter()
            .any(|message| message.content.contains("まだ調べます。")));
        assert!(!messages
            .iter()
            .any(|message| message.content == llm::thinking::THINKING_CUT_NOTICE));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_runs_the_tool_call_from_the_thinking_off_retry() {
        let (dir, db, thread, result, requests) = send_question(
            "cut-tool-run",
            8,
            vec![
                reasoning_over_cap(),
                content_and_search("", "OrionContract"),
                content_stop("期間は三か月です。[1]"),
            ],
            true,
            "調べて",
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 3, "{requests:?}");
        assert!(requests[1].contains("\"tools\""), "{}", requests[1]);
        assert!(
            requests[2].contains("\"tools\""),
            "tools stay on after the recovered call: {}",
            requests[2]
        );
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().any(|message| {
            message.role == "tool" && message.content.contains("OrionContract")
        }));
        assert_eq!(final_answer(&messages).content, "期間は三か月です。[1]");
        assert!(messages
            .iter()
            .any(|message| message.content == llm::thinking::THINKING_CUT_NOTICE));

        let lines = harness_metrics::read_log(&dir);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let line = &lines[0];
        for (key, expected) in [
            ("llm_calls", 3),
            ("calls_with_tools", 3),
            ("calls_without_tools", 0),
            ("tool_rounds", 1),
            ("structured_tool_calls", 1),
            ("embedded_tool_calls", 0),
            ("thinking_cut_count", 1),
            ("thinking_cut_tool_recovered_count", 1),
            ("citation_retry_count", 0),
        ] {
            assert_eq!(line[key], expected, "{key}: {line}");
        }
        assert_eq!(line["source"], "chat");
        assert_eq!(line["outcome"], "ok");
        assert_eq!(line["zero_tool_turn"], false);
        assert_eq!(line["tool_call_counts"]["search_index"], 1);
        assert_eq!(line["search_index_query_counts"], serde_json::json!([1]));
        assert_eq!(
            line["search_index_match_paragraphs"]
                .as_array()
                .map(|rows| rows.len()),
            Some(1),
            "{line}"
        );
        assert_eq!(line["read_unit_unit_counts"], serde_json::json!([]));
        assert_eq!(line["stop_reason"], "normal");
        assert!(line["tool_budget_tokens"].as_u64().unwrap_or(0) > 0, "{line}");
        assert!(line["rounds"].as_array().is_some_and(|rounds| !rounds.is_empty()), "{line}");
        assert_eq!(line["rounds"][0]["tools"], serde_json::json!(["search_index"]));
        assert_eq!(line["rounds"][0]["query_counts"], serde_json::json!([1]));
        let logged = std::fs::read_to_string(harness_metrics::log_path(&dir)).unwrap();
        for text in ["調べて", "OrionContract", "期間", &thread.id] {
            assert!(!logged.contains(text), "{text} is in the log: {logged}");
        }
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_drops_tools_only_when_the_thinking_off_retry_fails() {
        for (label, failed) in [
            ("cut-twice", reasoning_over_cap()),
            ("cut-empty", content_stop("")),
        ] {
            let (dir, db, thread, result, requests) = send_question(
                label,
                8,
                vec![
                    reasoning_over_cap(),
                    failed,
                    content_stop("分かる範囲の答えです。"),
                ],
                false,
                "調べて",
            )
            .await;
            assert!(result.error.is_none(), "{label}: {:?}", result.error);
            assert_eq!(requests.len(), 3, "{label}: {requests:?}");
            assert!(requests[1].contains("\"tools\""), "{}", requests[1]);
            assert!(!requests[2].contains("\"tools\""), "{}", requests[2]);
            let messages = db.list_llm_messages(&thread.id).unwrap();
            assert_eq!(final_answer(&messages).content, "分かる範囲の答えです。");
            let lines = harness_metrics::read_log(&dir);
            assert_eq!(lines.len(), 1, "{label}: {lines:?}");
            assert_eq!(lines[0]["stop_reason"], "thinking_cut", "{label}: {}", lines[0]);
            drop(db);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn a_failed_send_is_logged_as_an_error() {
        let (dir, db, _thread, result, _requests) = send_question(
            "metrics-error",
            8,
            vec![http_status(
                400,
                "Bad Request",
                r#"{"error":{"message":"rejected"}}"#,
            )],
            false,
            "調べて",
        )
        .await;
        assert!(result.error.is_some());
        let lines = harness_metrics::read_log(&dir);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["outcome"], "error");
        assert_eq!(lines[0]["stop_reason"], "error");
        assert_eq!(lines[0]["llm_calls"], 1);
        assert_eq!(lines[0]["zero_tool_turn"], true);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_does_not_bind_a_source_fetched_after_the_cut_answer() {
        let (dir, db, thread, result) = send_script(
            "bind",
            8,
            vec![
                reasoning_over_cap(),
                content_stop("根拠は [1] です。"),
                content_and_search("確認します。", "OrionContract"),
                http_status(500, "Internal Server Error", r#"{"error":"failed"}"#),
            ],
            true,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(answer.content, "根拠は [1] です。");
        let tool = messages
            .iter()
            .find(|message| message.role == "tool")
            .expect("search_index ran");
        assert!(
            tool.content.contains("OrionContract"),
            "the retry must have registered a hit: {}",
            tool.content
        );
        let sources = db.list_llm_sources(&thread.id).unwrap();
        assert!(
            sources
                .iter()
                .all(|source| source.cited_assistant_message_id != answer.id),
            "a source fetched during the retry must not bind to the kept answer: {sources:?}"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn substantive_question() -> String {
        format!(
            "賃貸借契約の解除について説明してください。{}\n通知の期限と損害賠償の有無も書いてください。",
            "要点を落とさず、根拠を分けて書いてください。".repeat(3)
        )
    }

    fn rewritten_body() -> String {
        let sentence = "解除できるのは、相手の債務不履行が契約の目的を達せないほど重大な場合です。事前に通知したうえで解除し、生じた損害は賠償を請求できます。軽微な不履行だけでは解除できません。";
        format!("{sentence}{sentence}")
    }

    fn assert_one_user_turn(messages: &[crate::db::LlmMessageRow], question: &str) {
        let users: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "user")
            .collect();
        assert_eq!(users.len(), 1, "the retry instruction is not stored");
        assert_eq!(users[0].content, question);
    }

    #[tokio::test]
    async fn llm_send_retries_a_short_answer_once_and_keeps_the_rewrite() {
        let question = substantive_question();
        let rewritten = rewritten_body();
        assert_eq!(
            llm::completeness::assess_answer(&question, "解除は", "", "stop"),
            Some(llm::completeness::AnswerProblem::ShortBody)
        );
        assert_eq!(
            llm::completeness::assess_answer(&question, &rewritten, "", "stop"),
            None
        );
        let (dir, db, thread, result, requests) = send_question(
            "short-retry",
            8,
            vec![content_stop("解除は"), content_stop(&rewritten)],
            false,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert!(!result.cancelled);
        assert_eq!(
            requests.len(),
            2,
            "a short answer is retried once: {requests:?}"
        );
        assert!(!requests[0].contains(llm::completeness::CONCLUSION_HINT));
        assert!(requests[1].contains(llm::completeness::CONCLUSION_HINT));
        assert!(
            requests[1].contains("\"enable_thinking\":false"),
            "the completeness retry thinks off"
        );
        assert!(requests[0].contains("\"tools\""));
        assert!(
            !requests[1].contains("\"tools\""),
            "the retry asks for the conclusion and does not open another tool round"
        );
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert_one_user_turn(&messages, &question);
        let answer = final_answer(&messages);
        assert_eq!(answer.content, rewritten);
        assert_eq!(answer.kind, llm::completeness::KIND_RETRIED);
        assert_eq!(
            result
                .assistant_message
                .as_ref()
                .map(|message| message.kind.as_str()),
            Some(llm::completeness::KIND_RETRIED)
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_marks_incomplete_when_the_single_retry_is_still_short() {
        let question = substantive_question();
        assert_eq!(
            llm::completeness::assess_answer(&question, "まだ", "", "stop"),
            Some(llm::completeness::AnswerProblem::ShortBody)
        );
        let (dir, db, thread, result, requests) = send_question(
            "short-still",
            8,
            vec![content_stop("解除は"), content_stop("まだ")],
            false,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(
            requests.len(),
            2,
            "the second failure must not send a third time"
        );
        assert!(requests[1].contains(llm::completeness::CONCLUSION_HINT));
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert_one_user_turn(&messages, &question);
        let answer = final_answer(&messages);
        assert_eq!(
            answer.content, "解除は",
            "a failed retry keeps the first answer"
        );
        assert_eq!(answer.kind, llm::completeness::KIND_INCOMPLETE);
        assert!(
            !messages
                .iter()
                .any(|message| message.kind == crate::db::LLM_MESSAGE_NOTICE
                    && message.content == llm::completeness::INCOMPLETE_MARK),
            "a saved model answer carries the mark on itself"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_does_not_retry_a_short_greeting() {
        let (dir, db, thread, result, requests) = send_question(
            "greeting",
            8,
            vec![content_stop("こんにちは！")],
            false,
            "こんにちは",
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(
            requests.len(),
            1,
            "a greeting must not be retried: {requests:?}"
        );
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(answer.content, "こんにちは！");
        assert_eq!(answer.kind, "");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_retries_once_when_the_body_is_empty_and_reasoning_holds_it() {
        let question = substantive_question();
        let rewritten = rewritten_body();
        let reasoning = "考".repeat(4_000);
        assert_eq!(
            llm::completeness::finished_answer_problem(
                &question,
                "モデルが本文も操作も返さずに終わりました。",
                &reasoning,
                "stop",
                true,
                true,
                false,
            ),
            Some(llm::completeness::AnswerProblem::ReasoningHeavy)
        );
        let (dir, db, thread, result, requests) = send_question(
            "reason-empty",
            8,
            vec![
                content_with_reasoning("", &reasoning),
                content_stop(&rewritten),
            ],
            false,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 2);
        assert!(requests[1].contains(llm::completeness::CONCLUSION_HINT));
        assert!(
            requests[1].contains('考'),
            "the retry instruction includes the reasoning tail"
        );
        let messages = db.list_llm_messages(&thread.id).unwrap();
        assert!(
            !messages
                .iter()
                .any(|message| message.content.contains("本文も操作も返さず")),
            "a recovered body replaces the empty-reply notice"
        );
        let answer = final_answer(&messages);
        assert_eq!(answer.content, rewritten);
        assert_eq!(answer.kind, llm::completeness::KIND_RETRIED);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_a_short_report_after_tool_work() {
        let question = substantive_question();
        let report = "作成しました";
        assert_eq!(
            llm::completeness::finished_answer_problem(
                &question, report, "", "stop", false, false, true
            ),
            None
        );
        let (dir, db, thread, result, requests) = send_question(
            "tool-report",
            8,
            vec![
                content_and_search("", "OrionContract"),
                content_stop(report),
            ],
            false,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(
            requests.len(),
            2,
            "tool work must not add a shortness retry"
        );
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(answer.content, report);
        assert_eq!(answer.kind, "");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_appends_a_continuation_and_keeps_the_first_when_it_fails() {
        let question = substantive_question();
        let first = format!("{}、", "分析".repeat(40));
        let tail = "以上が結論です。解除できます。";
        assert_eq!(
            llm::completeness::assess_answer(&question, &first, "", "stop"),
            Some(llm::completeness::AnswerProblem::Truncated)
        );
        let (dir, db, thread, result, requests) = send_question(
            "trunc-append",
            8,
            vec![content_stop(&first), content_stop(tail)],
            false,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 2);
        assert!(requests[1].contains(llm::completeness::CONTINUE_HINT));
        assert!(requests[1].contains("\"enable_thinking\":false"));
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(
            answer.content,
            llm::completeness::append_continuation(&first, tail)
        );
        assert!(answer.content.starts_with(&first));
        assert!(answer.content.contains("\n\n（続き）\n"));
        assert!(answer.content.ends_with(tail));
        assert_eq!(answer.kind, llm::completeness::KIND_CONTINUED);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);

        let (dir, db, thread, result, requests) = send_question(
            "trunc-keep",
            8,
            vec![
                content_stop(&first),
                http_status(500, "Internal Server Error", r#"{"error":"failed"}"#),
            ],
            false,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert!(!result.cancelled);
        assert_eq!(requests.len(), 2);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(answer.content, first);
        assert_eq!(answer.kind, llm::completeness::KIND_INCOMPLETE);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_saves_the_joined_body_when_the_continuation_hits_length() {
        let question = substantive_question();
        let first = format!("{}、", "分析".repeat(40));
        let cut_tail = "通知の期限は";
        let (dir, db, thread, result, requests) = send_question(
            "trunc-length",
            8,
            vec![content_stop(&first), content_finish(cut_tail, "length")],
            false,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 2);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(
            answer.content,
            llm::completeness::append_continuation(&first, cut_tail)
        );
        assert!(answer.content.starts_with(&first));
        assert_eq!(answer.kind, llm::completeness::KIND_INCOMPLETE);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);

        let finished = "以上が結論です。解除できます。";
        let (dir, db, thread, result, _) = send_question(
            "trunc-length-done",
            8,
            vec![content_stop(&first), content_finish(finished, "max_tokens")],
            false,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(
            answer.content,
            llm::completeness::append_continuation(&first, finished)
        );
        assert!(answer.content.starts_with(&first));
        assert_eq!(answer.kind, llm::completeness::KIND_INCOMPLETE);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_appends_a_rewrite_under_the_original() {
        let question = substantive_question();
        let opening = "契約を解除するには、相手方の債務不履行が契約及び取引上の社会通念に照らして軽微でないことが必要です。";
        let first = format!("{opening}根拠は第541条です。通知は、");
        let rewrite = format!("{opening}催告をしたうえで解除できます。");
        assert_eq!(
            llm::completeness::append_continuation(&first, &rewrite),
            format!("{first}\n\n（続き）\n\n{rewrite}")
        );
        let (dir, db, thread, result, requests) = send_question(
            "opening-rewrite",
            8,
            vec![content_stop(&first), content_stop(&rewrite)],
            false,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 2);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(
            answer.content,
            llm::completeness::append_continuation(&first, &rewrite)
        );
        assert!(answer.content.starts_with(&first));
        assert!(answer.content.contains("第541条"));
        assert!(answer.content.contains("催告をしたうえで"));
        assert_eq!(answer.kind, llm::completeness::KIND_CONTINUED);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_cites_from_a_body_the_retry_replaced() {
        let question = substantive_question();
        let first = "根拠は [1] です";
        let reasoning = "考".repeat(4_000);
        let rewritten = rewritten_body();
        assert!(
            !rewritten.contains("[1]"),
            "the replacement must not repeat the discarded cite"
        );
        let (dir, db, thread, result, requests) = send_question(
            "cite-keep",
            8,
            vec![
                content_and_search("", "OrionContract"),
                content_with_reasoning(first, &reasoning),
                content_stop(&rewritten),
            ],
            true,
            &question,
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(requests.len(), 3);
        let messages = db.list_llm_messages(&thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(answer.content, rewritten);
        assert_eq!(answer.kind, llm::completeness::KIND_RETRIED);
        let sources = db.list_llm_sources(&thread.id).unwrap();
        assert!(
            sources
                .iter()
                .any(|source| source.cited_assistant_message_id == answer.id),
            "a cite only in the replaced body must stay: {sources:?}"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn llm_send_cancel_during_the_retry_saves_the_first_answer() {
        let question = substantive_question();
        let first = format!("{}、", "分析".repeat(40));
        let dir = std::env::temp_dir().join(format!(
            "argos-send-cancel-retry-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let slot: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<crate::state::AppState>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot_for_server = std::sync::Arc::clone(&slot);
        let (port, _seen) = serve_script_hold_last(vec![content_stop(&first)], move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if let Some(state) = slot_for_server.lock().unwrap().clone() {
                state.cancel_llm();
            }
        });
        let state = test_state(&dir, port, 8);
        *slot.lock().unwrap() = Some(std::sync::Arc::clone(&state));
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            question.clone(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.cancelled, "{:?}", result.error);
        assert!(result.assistant_message.is_some());
        let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
        let messages = db.list_llm_messages(&result.thread.id).unwrap();
        let answer = final_answer(&messages);
        assert_eq!(answer.content, first);
        assert_eq!(answer.kind, llm::completeness::KIND_INCOMPLETE);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn summarize_chat_to_note_writes_the_model_summary_as_an_ai_version() {
        let dir = std::env::temp_dir().join(format!(
            "argos-sum-flow-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(vec![content_stop("重大な不履行なら解除できる。")]);
        let state = test_state(&dir, port, 8);
        let thread = state.db.create_llm_thread("相談", true).unwrap();
        state
            .db
            .insert_llm_message(&thread.id, "user", "解除の要件は？")
            .unwrap();
        let answer = state
            .db
            .insert_llm_message(&thread.id, "assistant", "重大な不履行のときです。")
            .unwrap();
        state
            .db
            .insert_llm_message(&thread.id, "tool", "検索結果の本文")
            .unwrap();
        let note = state.db.create_note("事件メモ").unwrap();
        state.db.update_note_memo(&note.id, "既存のメモ").unwrap();
        let saved = crate::llm::note_summary::summarize_into_note(
            &state,
            &thread.id,
            &note.id,
            Some(&answer.id),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .await
        .unwrap();
        assert!(saved.memo.contains("既存のメモ"), "{}", saved.memo);
        assert!(saved.memo.contains("## 会話の要約"), "{}", saved.memo);
        assert!(
            saved.memo.contains("重大な不履行なら解除できる。"),
            "{}",
            saved.memo
        );
        assert!(!saved.memo.contains("検索結果の本文"), "{}", saved.memo);
        let history = state.db.list_note_history(&note.id).unwrap().unwrap();
        assert_eq!(history.versions.last().unwrap().source, "ai");
        assert!(history.ai_updated_at.is_some());
        let body = seen.lock().unwrap().join("\n");
        assert!(body.contains("解除の要件は？"), "{body}");
        assert!(body.contains("重大な不履行のときです。"), "{body}");
        assert!(!body.contains("検索結果の本文"), "{body}");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn read_turn(content: &str, call_id: &str) -> ChatTurn {
        let mut turn = ChatTurn::text("tool", content);
        turn.name = Some(tools::TOOL_READ_NOTE.into());
        turn.tool_call_id = Some(call_id.into());
        turn
    }

    fn write_note(
        state: &std::sync::Arc<crate::state::AppState>,
        thread_id: &str,
        memo: &str,
        stamps: &std::collections::HashMap<String, tools::NoteReadGrant>,
    ) -> tools::ToolExec {
        tools::execute_tool(
            state,
            thread_id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({ "memo": memo }).to_string(),
            None,
            false,
            "req",
            stamps,
        )
    }

    fn note_read_grant(
        state: &std::sync::Arc<crate::state::AppState>,
        thread_id: &str,
        call_id: &str,
    ) -> (
        tools::ToolExec,
        std::collections::HashMap<String, tools::NoteReadGrant>,
    ) {
        let none = std::collections::HashMap::new();
        let read = tools::execute_tool(
            state,
            thread_id,
            tools::TOOL_READ_NOTE,
            "{}",
            None,
            false,
            "req",
            &none,
        );
        let note_id = tools::note_id_in_read_result(&read.content).expect("note id");
        let fresh = state.db.get_note(&note_id).unwrap().unwrap();
        let recorded = ThisSendRead {
            tool_call_id: call_id.into(),
            note_id,
            stamp: tools::note_content_stamp(&fresh.memo, &fresh.title),
            badge_ids: Vec::new(),
            badge_now: Vec::new(),
            content_chars: read.content.chars().count(),
        };
        let stamps = stamps_granted_for_write(
            std::slice::from_ref(&read_turn(&read.content, call_id)),
            std::slice::from_ref(&recorded),
        );
        (read, stamps)
    }

    #[test]
    fn create_html_copies_a_note_template_and_write_back_waits_for_ok() {
        let dir =
            std::env::temp_dir().join(format!("argos-html-template-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        let thread = state.db.create_llm_thread("図", true).unwrap();
        let fence = "<p id=\"chart\"></p>\n<script>const data = /*ARGOS_DATA*/;</script>\n";
        let memo = format!("説明です。\n```html\n{fence}```\n以上。\n");
        let note = state.db.create_note("関係図").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let none = std::collections::HashMap::new();
        let html_names = || {
            let output = dir.join("output");
            if !output.exists() {
                return Vec::new();
            }
            let mut names = std::fs::read_dir(&output)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.to_ascii_lowercase().ends_with(".html"))
                .collect::<Vec<_>>();
            names.sort();
            names
        };

        let cut = format!(
            r#"{{"filename":"関係図","template_note_id":"{}","data":{{"name":"山田""#,
            note.id
        );
        let bad = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_CREATE_HTML,
            &cut,
            None,
            false,
            "req",
            &none,
        );
        assert!(bad.saved_file.is_none(), "{:?}", bad.content);
        assert!(bad.content.contains("もう一度"), "{}", bad.content);
        assert!(html_names().is_empty(), "{:?}", html_names());
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, memo);

        let good_args = serde_json::json!({
            "filename": "関係図",
            "template_note_id": note.id,
            "data": {"name": "山田<太郎>", "note": "a\u{2028}b"}
        })
        .to_string();
        let good = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_CREATE_HTML,
            &good_args,
            None,
            false,
            "req",
            &none,
        );
        let saved = good.saved_file.expect(&good.content);
        assert_eq!(saved.name, "関係図.html");
        let written = std::fs::read_to_string(&saved.path).unwrap();
        assert!(written.contains("\\u003c"), "{written}");
        assert!(written.contains("\\u2028"), "{written}");
        assert!(written.contains("山田"));
        assert!(!written.contains("説明です"));
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, memo);

        let plain = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_CREATE_HTML,
            &serde_json::json!({"filename": "計算", "html": "<p>そのまま</p>"}).to_string(),
            None,
            false,
            "req",
            &none,
        );
        let plain_file = plain.saved_file.expect(&plain.content);
        assert_eq!(
            std::fs::read_to_string(&plain_file.path).unwrap(),
            "<p>そのまま</p>"
        );

        let missing = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_CREATE_HTML,
            &serde_json::json!({
                "filename": "無い",
                "template_note_id": "missing-note",
                "data": {"a": 1}
            })
            .to_string(),
            None,
            false,
            "req",
            &none,
        );
        assert!(missing.saved_file.is_none(), "{}", missing.content);
        assert!(
            missing.content.contains("見つかりません"),
            "{}",
            missing.content
        );
        assert!(!html_names().iter().any(|name| name.starts_with("無い")));

        state
            .db
            .insert_llm_message(&thread.id, "user", "説明を直して")
            .unwrap();
        let (_read, stamps) = note_read_grant(&state, &thread.id, "read-prose");
        let prose = format!("説明を直した。\n```html\n{fence}```\n以上。\n");
        let wrote_prose = write_note(&state, &thread.id, &prose, &stamps);
        assert!(
            wrote_prose.wrote_note_id.is_some(),
            "{}",
            wrote_prose.content
        );
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            prose.trim_end()
        );

        let (_reread, stamps) = note_read_grant(&state, &thread.id, "read-fence");
        let fixed = "説明を直した。\n```html\n<p id=\"chart\"></p>\n<script>const data = /*ARGOS_DATA*/; /*fixed*/</script>\n```\n以上。\n";
        let blocked = write_note(&state, &thread.id, fixed, &stamps);
        assert!(blocked.wrote_note_id.is_none(), "{}", blocked.content);
        assert!(blocked.content.contains("OK と返信"), "{}", blocked.content);
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            prose.trim_end()
        );

        state
            .db
            .insert_llm_message(&thread.id, "user", "OK")
            .unwrap();
        let wrote_fix = write_note(&state, &thread.id, fixed, &stamps);
        assert!(wrote_fix.wrote_note_id.is_some(), "{}", wrote_fix.content);
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            fixed.trim_end()
        );
        let (_read_filled, stamps) = note_read_grant(&state, &thread.id, "read-filled");
        let filled = "説明を直した。\n```html\n<p id=\"chart\"></p>\n<script>const data = {\"name\":\"山田\"};</script>\n```\n以上。\n";
        let kept_out = write_note(&state, &thread.id, filled, &stamps);
        assert!(kept_out.wrote_note_id.is_none(), "{}", kept_out.content);
        assert!(
            kept_out.content.contains("/*ARGOS_DATA*/"),
            "{}",
            kept_out.content
        );
        assert!(kept_out.content.contains("名前"), "{}", kept_out.content);
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            fixed.trim_end()
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marker_default_is_refused_for_ai_create_and_fill_but_not_a_manual_edit() {
        let dir =
            std::env::temp_dir().join(format!("argos-marker-default-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 11, 8);
        let thread = state.db.create_llm_thread("図", true).unwrap();
        let none = std::collections::HashMap::new();
        let bad = "```html\n<script>const d = /*ARGOS_DATA*/ void 0;</script>\n```\n";
        let refused = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_CREATE_NOTE,
            &serde_json::json!({"title": "ひな形", "memo": bad}).to_string(),
            None,
            false,
            "req-create",
            &none,
        );
        assert!(refused.wrote_note_id.is_none(), "{}", refused.content);
        assert!(refused.content.contains("初期値"), "{}", refused.content);
        assert!(
            refused.content.contains("const d = /*ARGOS_DATA*/;"),
            "{}",
            refused.content
        );
        assert!(
            refused.content.contains("利用者はノートを手で直す"),
            "{}",
            refused.content
        );
        assert!(!refused.content.contains("秀平") && !refused.content.contains("吉田"));
        assert!(state.db.list_notes().unwrap().is_empty());

        let note = state.db.create_note("手入力").unwrap();
        state.db.update_note_memo(&note.id, bad).unwrap();
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, bad);

        let filled = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_CREATE_HTML,
            &serde_json::json!({
                "filename": "図",
                "template_note_id": note.id,
                "data": {"people": []}
            })
            .to_string(),
            None,
            false,
            "req-fill",
            &none,
        );
        assert!(filled.saved_file.is_none(), "{}", filled.content);
        assert!(filled.content.contains("初期値"), "{}", filled.content);
        assert!(
            filled.content.contains("保存しません"),
            "{}",
            filled.content
        );
        assert!(
            filled.content.contains("利用者はノートを手で直す"),
            "{}",
            filled.content
        );
        assert!(!dir.join("output").join("図.html").exists());
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, bad);

        let good = "```html\n<script>const d = /*ARGOS_DATA*/;</script>\n```\n";
        let wrote = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_CREATE_NOTE,
            &serde_json::json!({"title": "良いひな形", "memo": good}).to_string(),
            None,
            false,
            "req-good",
            &none,
        );
        assert!(wrote.wrote_note_id.is_some(), "{}", wrote.content);
        let js = "```js\nconst d = /*ARGOS_DATA*/ undefined;\n```\n";
        let js_note = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_CREATE_NOTE,
            &serde_json::json!({"title": "計算", "memo": js}).to_string(),
            None,
            false,
            "req-js",
            &none,
        );
        assert!(js_note.wrote_note_id.is_some(), "{}", js_note.content);
        assert_eq!(state.db.list_notes().unwrap().len(), 3);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn note_write_uses_only_a_full_read_from_an_earlier_call_this_send() {
        let dir = std::env::temp_dir().join(format!("argos-note-write-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        let original = "## 3.\n元\n### 3-1\n子";
        state.db.update_note_memo(&note.id, original).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let none = std::collections::HashMap::new();

        let unread = write_note(&state, &thread.id, "追記だけ", &none);
        assert!(unread.content.contains("read_note"), "{}", unread.content);
        assert!(unread.wrote_note_id.is_none());
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, original);

        let read = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_READ_NOTE,
            r#"{"heading":"3"}"#,
            None,
            false,
            "req",
            &none,
        );
        assert!(read.content.contains("### 3-1"), "{}", read.content);
        let fresh = state.db.get_note(&note.id).unwrap().unwrap();
        let recorded = ThisSendRead {
            tool_call_id: "call-read".into(),
            note_id: note.id.clone(),
            stamp: tools::note_content_stamp(&fresh.memo, &fresh.title),
            badge_ids: Vec::new(),
            badge_now: Vec::new(),
            content_chars: read.content.chars().count(),
        };
        let seen = read_turn(&read.content, "call-read");

        let previous = stamps_granted_for_write(
            std::slice::from_ref(&read_turn(&read.content, "older-call")),
            &[recorded.clone()],
        );
        assert!(previous.is_empty(), "a replayed read is not this send");
        let from_history = write_note(&state, &thread.id, "追記だけ", &previous);
        assert!(
            from_history.wrote_note_id.is_none(),
            "{}",
            from_history.content
        );
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, original);

        let same_response = stamps_granted_for_write(
            &[ChatTurn::text("user", "読んで書いて")],
            &[recorded.clone()],
        );
        assert!(
            same_response.is_empty(),
            "a read in the same response is not in that prompt"
        );
        let too_soon = write_note(&state, &thread.id, "追記だけ", &same_response);
        assert!(too_soon.wrote_note_id.is_none(), "{}", too_soon.content);
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, original);

        let mut truncated = seen.clone();
        truncated.content.pop();
        let cut = stamps_granted_for_write(std::slice::from_ref(&truncated), &[recorded.clone()]);
        assert!(cut.is_empty(), "a shortened read does not grant a write");
        let cut_write = write_note(&state, &thread.id, "追記だけ", &cut);
        assert!(cut_write.wrote_note_id.is_none(), "{}", cut_write.content);

        let granted = stamps_granted_for_write(std::slice::from_ref(&seen), &[recorded.clone()]);
        assert_eq!(
            granted.get(&note.id).map(|grant| grant.content_stamp),
            Some(recorded.stamp)
        );
        state
            .db
            .update_note_memo(&note.id, "利用者が直した")
            .unwrap();
        let stale = write_note(&state, &thread.id, "モデルの全文", &granted);
        assert!(stale.content.contains("変わって"), "{}", stale.content);
        assert!(stale.wrote_note_id.is_none());
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            "利用者が直した"
        );

        let reread = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_READ_NOTE,
            "{}",
            None,
            false,
            "req",
            &none,
        );
        let edited = state.db.get_note(&note.id).unwrap().unwrap();
        let mut current = ThisSendRead {
            tool_call_id: "call-reread".into(),
            note_id: note.id.clone(),
            stamp: tools::note_content_stamp(&edited.memo, &edited.title),
            badge_ids: Vec::new(),
            badge_now: Vec::new(),
            content_chars: reread.content.chars().count(),
        };
        let prompt = read_turn(&reread.content, "call-reread");
        let ready = stamps_granted_for_write(std::slice::from_ref(&prompt), &[current.clone()]);
        let first_memo = "## 3.\n一度目\n### 3-1\n子";
        let first = write_note(&state, &thread.id, first_memo, &ready);
        assert!(first.wrote_note_id.is_some(), "{}", first.content);
        let wrote_id = first.wrote_note_id.clone().unwrap();
        assert!(
            first.content.contains(&format!("argos://note/{wrote_id}")),
            "{}",
            first.content
        );
        assert!(
            first.content.contains(tools::NOTE_LINK_MARKER),
            "{}",
            first.content
        );
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            first_memo
        );

        let written = state.db.get_note(&note.id).unwrap().unwrap();
        current.stamp = tools::note_content_stamp(&written.memo, &written.title);
        let again = stamps_granted_for_write(std::slice::from_ref(&prompt), &[current]);
        let second = write_note(&state, &thread.id, "## 3.\n二度目", &again);
        assert!(second.wrote_note_id.is_some(), "{}", second.content);
        let memo = state.db.get_note(&note.id).unwrap().unwrap().memo;
        assert_eq!(memo, "## 3.\n二度目");
        assert!(!memo.contains("一度目"));
        assert!(!memo.contains("### 3-1"));

        let history = state.db.list_note_history(&note.id).unwrap().unwrap();
        let prior = history
            .versions
            .iter()
            .find(|v| v.memo_len == first_memo.chars().count() as u32)
            .expect("the first write stays in history");
        let restored = state
            .db
            .revert_note_to_version(&note.id, &prior.id)
            .unwrap();
        assert_eq!(restored.memo, first_memo);

        let long = "あ".repeat(crate::notes_md::NOTE_SPLIT_HINT_CHARS + 1);
        state.db.update_note_memo(&note.id, &long).unwrap();
        let long_read = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_READ_NOTE,
            "{}",
            None,
            false,
            "req",
            &none,
        );
        assert!(
            long_read.content.contains(&long),
            "the long note is returned whole"
        );
        assert!(long_read.content.contains("2万字"), "{}", long_read.content);
        let under = "い".repeat(12_001);
        state.db.update_note_memo(&note.id, &under).unwrap();
        let under_read = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_READ_NOTE,
            "{}",
            None,
            false,
            "req",
            &none,
        );
        assert!(under_read.content.contains(&under));
        assert!(
            !under_read.content.contains("2万字"),
            "{}",
            under_read.content
        );
        let long_note = state.db.get_note(&note.id).unwrap().unwrap();
        let long_grant = ThisSendRead {
            tool_call_id: "call-long".into(),
            note_id: note.id.clone(),
            stamp: tools::note_content_stamp(&long_note.memo, &long_note.title),
            badge_ids: Vec::new(),
            badge_now: Vec::new(),
            content_chars: under_read.content.chars().count(),
        };
        let long_ok = stamps_granted_for_write(
            std::slice::from_ref(&read_turn(&under_read.content, "call-long")),
            &[long_grant],
        );
        let wrote = write_note(&state, &thread.id, &long, &long_ok);
        assert!(wrote.wrote_note_id.is_some(), "{}", wrote.content);
        assert!(wrote.content.contains("2万字"), "{}", wrote.content);
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, long);

        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn web_badge(title: &str, url: &str) -> crate::note_keep::KeepBadge {
        crate::note_keep::KeepBadge {
            path: url.to_string(),
            title: title.to_string(),
            source: "web".into(),
            paragraph_id: url.to_string(),
            body: String::new(),
            query: String::new(),
        }
    }

    fn badge_grant(
        state: &std::sync::Arc<crate::state::AppState>,
        note_id: &str,
        memo: &str,
        title: &str,
    ) -> std::collections::HashMap<String, tools::NoteReadGrant> {
        std::collections::HashMap::from([(
            note_id.to_string(),
            tools::NoteReadGrant::from_note(
                memo,
                title,
                tools::ordered_note_badge_ids(state, note_id),
            ),
        )])
    }

    #[test]
    fn write_note_removes_badges_and_history_restores_them() {
        let dir = std::env::temp_dir().join(format!("argos-note-unkeep-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        let original = "本文";
        state.db.update_note_memo(&note.id, original).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let keep_id = crate::note_keep::add_badge(
            &state.db,
            &note.id,
            &web_badge("契約書", "https://example.com/contract"),
        )
        .unwrap()
        .item
        .id;
        let none = std::collections::HashMap::new();

        let read = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_READ_NOTE,
            "{}",
            None,
            false,
            "req",
            &none,
        );
        assert!(
            read.content
                .contains(&format!("1. keep_id={keep_id} 契約書")),
            "{}",
            read.content
        );

        let blocked = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({
                "memo": original,
                "remove_keeps": [keep_id],
            })
            .to_string(),
            None,
            false,
            "req",
            &none,
        );
        assert!(
            blocked.content.contains("変更していません"),
            "{}",
            blocked.content
        );
        assert_eq!(state.db.list_note_items(&note.id).unwrap().len(), 1);

        let empty = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({
                "memo": "  ",
                "remove_keeps": ["1"],
            })
            .to_string(),
            None,
            false,
            "req",
            &badge_grant(&state, &note.id, original, &note.title),
        );
        assert!(empty.content.contains("空"), "{}", empty.content);
        assert_eq!(state.db.list_note_items(&note.id).unwrap().len(), 1);

        let removed = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({
                "memo": original,
                "remove_keeps": [keep_id],
            })
            .to_string(),
            None,
            false,
            "req",
            &badge_grant(&state, &note.id, original, &note.title),
        );
        assert!(removed.wrote_note_id.is_some(), "{}", removed.content);
        assert!(
            removed.content.contains("出典バッジを外しました: 契約書"),
            "{}",
            removed.content
        );
        assert!(state.db.list_note_items(&note.id).unwrap().is_empty());

        let history = state.db.list_note_history(&note.id).unwrap().unwrap();
        let prior = history
            .versions
            .iter()
            .rev()
            .find(|v| v.source != "ai")
            .expect("the pre-write version stays");
        state
            .db
            .revert_note_to_version(&note.id, &prior.id)
            .unwrap();
        let restored = state.db.list_note_items(&note.id).unwrap();
        assert_eq!(restored.len(), 1, "{restored:?}");
        assert_eq!(restored[0].id, keep_id);

        let second = crate::note_keep::add_badge(
            &state.db,
            &note.id,
            &web_badge("判例", "https://example.com/case"),
        )
        .unwrap()
        .item
        .id;
        let current = state.db.get_note(&note.id).unwrap().unwrap();
        let both = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({
                "memo": "書き直した本文",
                "remove_keeps": [keep_id],
                "keeps": [{ "url": "https://example.com/statute", "title": "条文" }],
            })
            .to_string(),
            None,
            false,
            "req",
            &badge_grant(&state, &note.id, &current.memo, &current.title),
        );
        assert!(
            both.content.contains("出典バッジを外しました: 契約書"),
            "{}",
            both.content
        );
        assert!(
            both.content.contains("キープに追加しました: 条文"),
            "{}",
            both.content
        );
        let titles = state
            .db
            .list_note_items(&note.id)
            .unwrap()
            .into_iter()
            .map(|item| crate::db::note_item_label(&item))
            .collect::<Vec<_>>();
        assert!(titles.contains(&"判例".to_string()), "{titles:?}");
        assert!(titles.contains(&"条文".to_string()), "{titles:?}");
        assert!(!titles.contains(&"契約書".to_string()), "{titles:?}");
        assert!(
            state
                .db
                .list_note_items(&note.id)
                .unwrap()
                .iter()
                .any(|item| item.id == second),
            "the badge that was not removed stays"
        );

        let unknown = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({
                "memo": "未知のidのあと",
                "remove_keeps": ["does-not-exist", 99],
            })
            .to_string(),
            None,
            false,
            "req",
            &badge_grant(&state, &note.id, "書き直した本文", &current.title),
        );
        assert!(
            unknown
                .content
                .contains("出典バッジが見つかりません: does-not-exist"),
            "{}",
            unknown.content
        );
        assert!(
            unknown.content.contains("出典バッジが見つかりません: 99"),
            "{}",
            unknown.content
        );
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            "未知のidのあと"
        );
        let still = state
            .db
            .list_note_items(&note.id)
            .unwrap()
            .into_iter()
            .map(|item| crate::db::note_item_label(&item))
            .collect::<Vec<_>>();
        assert!(
            still.contains(&"判例".to_string()) && still.contains(&"条文".to_string()),
            "{still:?}"
        );

        let history = state.db.list_note_history(&note.id).unwrap().unwrap();
        let before_edit = history
            .versions
            .iter()
            .rev()
            .find(|v| v.memo_len == original.chars().count() as u32)
            .expect("the version from before the add-and-remove write");
        state
            .db
            .revert_note_to_version(&note.id, &before_edit.id)
            .unwrap();
        let brought_back = state
            .db
            .list_note_items(&note.id)
            .unwrap()
            .into_iter()
            .map(|item| crate::db::note_item_label(&item))
            .collect::<Vec<_>>();
        assert!(
            brought_back.contains(&"契約書".to_string()),
            "{brought_back:?}"
        );
        assert!(
            brought_back.contains(&"判例".to_string()),
            "{brought_back:?}"
        );
        assert!(
            !brought_back.contains(&"条文".to_string()),
            "{brought_back:?}"
        );
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, original);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_remove_refuses_when_badges_changed_and_keeps_read_numbers_across_writes() {
        let dir = std::env::temp_dir().join(format!("argos-note-stale-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        let memo = "本文";
        state.db.update_note_memo(&note.id, memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let mut ids = Vec::new();
        for (title, url) in [
            ("甲", "https://example.com/a"),
            ("乙", "https://example.com/b"),
            ("丙", "https://example.com/c"),
        ] {
            ids.push(
                crate::note_keep::add_badge(&state.db, &note.id, &web_badge(title, url))
                    .unwrap()
                    .item
                    .id,
            );
        }
        let read = tools::NoteReadGrant::from_note(memo, &note.title, ids.clone());
        let stale = std::collections::HashMap::from([(note.id.clone(), read.clone())]);
        state.db.remove_note_item(&ids[0]).unwrap();
        let refused = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({ "memo": memo, "remove_keeps": ["2"] }).to_string(),
            None,
            false,
            "req",
            &stale,
        );
        assert!(
            refused.content.contains("出典バッジ"),
            "{}",
            refused.content
        );
        assert!(refused.content.contains("read_note"), "{}", refused.content);
        assert!(refused.wrote_note_id.is_none(), "{}", refused.content);
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, memo);
        let left = state
            .db
            .list_note_items(&note.id)
            .unwrap()
            .into_iter()
            .map(|item| item.id)
            .collect::<Vec<_>>();
        assert_eq!(left, vec![ids[1].clone(), ids[2].clone()], "{left:?}");

        for item in state.db.list_note_items(&note.id).unwrap() {
            state.db.remove_note_item(&item.id).unwrap();
        }
        let mut ids = Vec::new();
        for (title, url) in [
            ("甲", "https://example.com/a"),
            ("乙", "https://example.com/b"),
            ("丙", "https://example.com/c"),
        ] {
            ids.push(
                crate::note_keep::add_badge(&state.db, &note.id, &web_badge(title, url))
                    .unwrap()
                    .item
                    .id,
            );
        }
        let mut chained = tools::NoteReadGrant::from_note(memo, &note.title, ids);
        let first = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({ "memo": memo, "remove_keeps": ["1"] }).to_string(),
            None,
            false,
            "req",
            &std::collections::HashMap::from([(note.id.clone(), chained.clone())]),
        );
        assert!(first.wrote_note_id.is_some(), "{}", first.content);
        chained.badge_now = tools::ordered_note_badge_ids(&state, &note.id);
        let second = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({ "memo": memo, "remove_keeps": ["2"] }).to_string(),
            None,
            false,
            "req",
            &std::collections::HashMap::from([(note.id.clone(), chained)]),
        );
        assert!(second.wrote_note_id.is_some(), "{}", second.content);
        assert!(
            second.content.contains("出典バッジを外しました: 乙"),
            "{}",
            second.content
        );
        let titles = state
            .db
            .list_note_items(&note.id)
            .unwrap()
            .into_iter()
            .map(|item| crate::db::note_item_label(&item))
            .collect::<Vec<_>>();
        assert_eq!(titles, vec!["丙".to_string()], "{titles:?}");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_removed_badge_is_not_auto_kept_again_this_send() {
        let dir = std::env::temp_dir().join(format!("argos-note-unkeep-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        let other = state.db.create_note("別").unwrap();
        let memo = "本文";
        state.db.update_note_memo(&note.id, memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let law = "https://example.com/law";
        crate::note_keep::add_badge(&state.db, &note.id, &web_badge("解説", law)).unwrap();
        let removed = tools::execute_tool(
            &state,
            &thread.id,
            tools::TOOL_WRITE_NOTE,
            &serde_json::json!({ "memo": memo, "remove_keeps": ["1"] }).to_string(),
            None,
            false,
            "req",
            &badge_grant(&state, &note.id, memo, &note.title),
        );
        assert!(removed.wrote_note_id.is_some(), "{}", removed.content);
        assert_eq!(removed.removed_keep_keys, vec![law.to_string()]);
        assert!(state.db.list_note_items(&note.id).unwrap().is_empty());
        let web = crate::db::LlmSourceRow {
            id: "w1".into(),
            thread_id: thread.id.clone(),
            sort_order: 0,
            origin: "tool".into(),
            path: law.into(),
            title: "解説".into(),
            paragraph_id: String::new(),
            body: "本文".into(),
            query: String::new(),
            created_at: 1,
            grain: "unit".into(),
            unit_body: String::new(),
            injected_user_message_id: String::new(),
            cited_assistant_message_id: String::new(),
            cite_no: 1,
            kind: "web".into(),
            stored_relpath: String::new(),
            ocr_status: String::new(),
        };
        let file = crate::db::LlmSourceRow {
            id: "h1".into(),
            path: r"C:\docs\契約書.txt".into(),
            title: "契約書".into(),
            paragraph_id: r"C:\docs\契約書.txt#3".into(),
            kind: "text".into(),
            cite_no: 2,
            ..web.clone()
        };
        let mut skip = std::collections::HashMap::new();
        skip.insert(
            note.id.clone(),
            removed.removed_keep_keys.into_iter().collect(),
        );
        let added = crate::note_keep::keep_cited_on_notes(
            &state.db,
            &[note.id.clone(), other.id.clone()],
            &[web, file],
            &[("w1".into(), 1), ("h1".into(), 2)],
            &skip,
        );
        assert_eq!(added, 3);
        let kept = state.db.list_note_items(&note.id).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].paragraph_id, r"C:\docs\契約書.txt#3");
        assert_eq!(state.db.list_note_items(&other.id).unwrap().len(), 2);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn content_stop_with_usage(text: &str, prompt_tokens: u64) -> Vec<u8> {
        let reply = serde_json::json!({
            "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }]
        });
        let usage = serde_json::json!({
            "choices": [],
            "usage": { "prompt_tokens": prompt_tokens, "completion_tokens": 3 }
        });
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {reply}\n\ndata: {usage}\n\ndata: [DONE]\n\n"
        )
        .into_bytes()
    }

    /// Four sends on one thread. Returns the requests and the meter before the
    /// fourth send, as the server's `usage` on the third reply left it.
    async fn four_sends(third_reply: Vec<u8>) -> (Vec<String>, usize, usize) {
        let dir = std::env::temp_dir().join(format!("argos-usage-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(vec![
            content_stop("一つ目の答えです。"),
            content_stop("二つ目の答えです。"),
            third_reply,
            content_stop("四つ目の応答です。"),
            content_stop("五つ目の応答です。"),
        ]);
        let state = test_state(&dir, port, 4);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let app = tauri::test::mock_app();
        let mut thread_id = None;
        let mut meters = (0, 0);
        for (index, question) in ["最初の質問", "次の質問", "三つ目の質問", "四つ目の質問"]
            .into_iter()
            .enumerate()
        {
            if index == 3 {
                let id: String = thread_id.clone().expect("thread");
                let meter = || {
                    measure_context_meter(
                        std::sync::Arc::clone(&state),
                        id.clone(),
                        String::new(),
                        false,
                        None,
                    )
                    .unwrap()
                    .0
                };
                let shown = meter();
                let (url, model) = {
                    let settings = state.settings.read();
                    (settings.llm_base_url.clone(), settings.llm_model.clone())
                };
                let learned = calibration::for_thread(&id, &url, &model);
                let default = calibration::Calibration::default();
                calibration::remember(&id, &url, &model, default);
                meters = (shown, meter());
                calibration::remember(&id, &url, &model, learned);
            }
            let result = llm_send_inner(
                app.handle(),
                &state,
                thread_id.clone(),
                question.into(),
                Some(false),
                false,
            )
            .await
            .expect("llm_send");
            assert!(result.error.is_none(), "{:?}", result.error);
            thread_id = Some(result.thread.id);
        }
        let requests = seen.lock().unwrap().clone();
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
        (requests, meters.0, meters.1)
    }

    #[tokio::test]
    async fn real_usage_drives_the_meter_and_the_summary_trigger() {
        let (requests, shown, estimated) = four_sends(content_stop("三つ目の答えです。")).await;
        assert_eq!(shown, estimated, "no usage: the meter is the estimate");
        assert_eq!(requests.len(), 4, "the estimate stays under the trigger");
        assert!(requests.iter().all(|body| !body.contains("会話の要約係")));

        let (requests, shown, estimated) =
            four_sends(content_stop_with_usage("三つ目の答えです。", 1_000_000)).await;
        // 80% of the 21_300 denominator at 32_768 is 17_040.
        assert!(estimated < 17_040, "{estimated}");
        assert!(shown >= 17_040, "{shown}");
        assert_eq!(requests.len(), 5, "the summary runs before the fourth send");
        assert!(requests[3].contains("会話の要約係"));
    }

    /// A thread with `exchanges` stored questions and answers, at 32_768 context.
    fn long_thread(
        script: Vec<Vec<u8>>,
        exchanges: usize,
    ) -> (
        std::path::PathBuf,
        std::sync::Arc<crate::state::AppState>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        String,
    ) {
        let dir = std::env::temp_dir().join(format!("argos-long-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, 4);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("長い会話", true).unwrap();
        for n in 0..exchanges {
            let question = format!("質問{n}{}", "問".repeat(600));
            let answer = format!("回答{n}{}", "答".repeat(600));
            state
                .db
                .insert_llm_message(&thread.id, "user", &question)
                .unwrap();
            state
                .db
                .insert_llm_message(&thread.id, "assistant", &answer)
                .unwrap();
        }
        (dir, state, seen, thread.id)
    }

    fn test_plan(
        state: &std::sync::Arc<crate::state::AppState>,
        thread_id: &str,
        content: &str,
    ) -> ChatRequestPlan {
        let settings = state.settings.read().clone();
        let thread = state.db.get_llm_thread(thread_id).unwrap().unwrap();
        plan_chat_request(
            state,
            &settings,
            &thread,
            content,
            false,
            &[],
            None,
            calibration::Calibration::default(),
        )
    }

    #[tokio::test]
    async fn a_long_history_is_summarized_before_it_is_trimmed_away() {
        let (dir, state, seen, thread_id) = long_thread(vec![content_stop("要約です。"); 4], 0);
        let question = "続きを教えて";
        let plan = test_plan(&state, &thread_id, question);
        let usage = |budget: usize| {
            let history = state.db.list_llm_messages(&thread_id).unwrap();
            sent_usage_tokens_with_suffix(
                &plan.system,
                &[],
                &history,
                plan.schema_tokens,
                budget,
                &plan.user_suffix,
            )
        };
        // Grow the thread one short exchange at a time, until trimming to the
        // request budget would take it back under the trigger.
        while !summary_trigger_reached(usage(usize::MAX / 2), 32_768)
            || summary_trigger_reached(usage(plan.prompt_budget), 32_768)
        {
            for (role, text) in [("user", "問"), ("assistant", "答")] {
                state
                    .db
                    .insert_llm_message(&thread_id, role, &text.repeat(100))
                    .unwrap();
            }
        }
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread_id.clone()),
            question.into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        assert!(seen.lock().unwrap()[0].contains("会話の要約係"));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn long_replies_are_summarized_at_24k_rather_than_only_dropped() {
        let (dir, state, seen, thread_id) = long_thread(vec![content_stop("要約です。"); 5], 0);
        state.settings.write().llm_max_context_tokens = 24_576;
        let question = "続きを教えて";
        let plan = test_plan(&state, &thread_id, question);
        // The widest history a request at this size keeps.
        let request_width = context_budget(24_576, plan.schema_tokens, plan.required_tokens)
            .expect("question fits")
            .messages;
        let usage = |budget: usize| {
            let history = state.db.list_llm_messages(&thread_id).unwrap();
            sent_usage_tokens_with_suffix(
                &plan.system,
                &[],
                &history,
                plan.schema_tokens,
                budget,
                &plan.user_suffix,
            )
        };
        while !summary_trigger_reached(usage(usize::MAX / 4), 24_576)
            || summary_trigger_reached(usage(request_width), 24_576)
        {
            state
                .db
                .insert_llm_message(&thread_id, "user", "質問です")
                .unwrap();
            state
                .db
                .insert_llm_message(&thread_id, "assistant", &"答".repeat(2_000))
                .unwrap();
        }

        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread_id.clone()),
            question.into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        assert!(seen.lock().unwrap()[0].contains("会話の要約係"));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_question_over_the_request_ceiling_is_refused_before_any_summary() {
        let (dir, state, seen, thread_id) = long_thread(vec![content_stop("使わない"); 4], 20);
        let plan = test_plan(&state, &thread_id, "短い質問");
        let fixed = plan.required_tokens - estimate_tokens("短い質問");
        // Inside the window beside the schema, but past the request ceiling.
        let tokens = request_ceiling(32_768) - plan.schema_tokens - fixed + 500;
        let question = "問".repeat(tokens * 4 / 3);
        let over = test_plan(&state, &thread_id, &question);
        assert!(over.required_tokens + over.schema_tokens <= 32_768);
        assert!(over.split.is_none());

        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread_id.clone()),
            question,
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert_eq!(
            result.error.as_deref(),
            Some(crate::llm::http_error::QUESTION_DOES_NOT_FIT_ERROR)
        );
        assert!(seen.lock().unwrap().is_empty(), "no summary call");
        let thread = state.db.get_llm_thread(&thread_id).unwrap().unwrap();
        assert!(thread.summary.is_empty());
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_request_and_its_tool_results_stay_under_the_follow_up_ceiling() {
        let (dir, state, _seen, thread_id) = long_thread(Vec::new(), 1);
        for tokens in [10, 5_000, 12_000, 16_000] {
            let plan = test_plan(&state, &thread_id, &"問".repeat(tokens * 4 / 3));
            assert!(plan.split.is_some(), "{tokens}");
            let ceiling = followup_ceiling(32_768, plan.schema_tokens, plan.required_tokens);
            assert!(plan.prompt_budget <= ceiling, "{tokens}");
            assert!(plan.prompt_budget + plan.tool_budget <= ceiling, "{tokens}");
        }
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn note_tool_call(id: &str, name: &str, arguments: &str) -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{
                "delta": {
                    "content": "",
                    "tool_calls": [{
                        "index": 0,
                        "id": id,
                        "function": { "name": name, "arguments": arguments }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }))
    }

    #[tokio::test]
    async fn a_full_read_still_allows_one_write_after_the_tool_budget() {
        let memo = "あ".repeat(14_000);
        let rewritten = "書き直した本文";
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            note_tool_call(
                "write-1",
                "write_note",
                &serde_json::json!({ "memo": rewritten }).to_string(),
            ),
            content_stop("ノートを書き直しました。変えた箇所は本文の長さです。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-note-budget-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "このノートを短く書き直して".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let saved = state.db.get_note(&note.id).unwrap().unwrap();
        assert_eq!(saved.memo, rewritten);
        let requests = seen.lock().unwrap();
        assert!(
            requests.len() >= 3,
            "read, write, then the result: {}",
            requests.len()
        );
        assert!(
            requests[1].contains("write_note"),
            "the call after the read must still offer write_note: {}",
            requests[1].chars().take(500).collect::<String>()
        );
        let sample: String = memo.chars().take(8).collect();
        assert!(
            requests[1].contains(&sample),
            "the write call must still see the note that was read"
        );
        assert!(
            requests[2].contains("メモ全体を置き換えました"),
            "the model must see that the write succeeded: {}",
            requests[2].chars().rev().take(400).collect::<String>()
        );
        assert!(
            !requests[2].contains("この結果は省略しました"),
            "a successful write must not be replaced by the omission text"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn create_note_keeps_its_open_link_when_the_tool_budget_is_spent() {
        let memo = "あ".repeat(14_000);
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            note_tool_call(
                "create-1",
                "create_note",
                &serde_json::json!({ "title": "事件メモ", "memo": "新しいメモ" }).to_string(),
            ),
            content_stop("新しいノートを作りました。"),
        ];
        let dir =
            std::env::temp_dir().join(format!("argos-note-create-budget-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "この内容で新しいノートを作って".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let created = state
            .db
            .list_notes()
            .unwrap()
            .into_iter()
            .find(|row| row.title == "事件メモ")
            .expect("create_note saved a note");
        assert_eq!(created.memo, "新しいメモ");
        let stored = state
            .db
            .list_llm_messages(&thread.id)
            .unwrap()
            .into_iter()
            .find(|row| row.tool_name == tools::TOOL_CREATE_NOTE)
            .expect("create_note result is stored");
        let marker = format!("{}\t{}\t事件メモ", tools::NOTE_LINK_MARKER, created.id);
        assert!(
            stored.content.contains(&marker),
            "tight budget must keep the note marker: {}",
            stored.content
        );
        assert!(
            stored
                .content
                .contains(&format!("argos://note/{}", created.id)),
            "{}",
            stored.content
        );
        assert!(
            !stored.content.contains("この結果は省略しました"),
            "{}",
            stored.content
        );
        let requests = seen.lock().unwrap();
        assert!(
            requests.len() >= 3,
            "read, create, then the result: {}",
            requests.len()
        );
        // The recorded body is JSON, so the marker's tabs are escaped as `\t`.
        let marker_in_json = marker.replace('\t', "\\t");
        assert!(
            requests[2].contains(&marker_in_json),
            "the model must still see the note link: {}",
            requests[2].chars().rev().take(500).collect::<String>()
        );
        assert!(
            !requests[2].contains("この結果は省略しました"),
            "a successful create_note must not be replaced by the omission text"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_refused_write_after_the_tool_budget_keeps_its_reason() {
        let memo = "あ".repeat(14_000);
        let edited = "利用者が直した";
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            note_tool_call(
                "write-1",
                "write_note",
                &serde_json::json!({ "memo": "書き直した本文" }).to_string(),
            ),
            content_stop("ノートは変えられませんでした。理由をそのまま伝えます。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-note-refuse-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let db = state.db.clone();
        let note_id = note.id.clone();
        std::thread::spawn(move || {
            for (i, response) in script.into_iter().enumerate() {
                loop {
                    let Ok((mut sock, _)) = listener.accept() else {
                        return;
                    };
                    let buf = read_http_request(&mut sock);
                    let body = http_body(&buf);
                    record.lock().unwrap().push(body);
                    if i == 1 {
                        db.update_note_memo(&note_id, edited).unwrap();
                    }
                    let _ = std::io::Write::write_all(&mut sock, &response);
                    let _ = std::io::Write::flush(&mut sock);
                    break;
                }
            }
        });
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "このノートを短く書き直して".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, edited);
        let requests = seen.lock().unwrap();
        assert!(
            requests.len() >= 3,
            "read, refused write, then the reason: {}",
            requests.len()
        );
        assert!(
            requests[2].contains("変わって"),
            "the model must see why the write was refused"
        );
        assert!(
            !requests[2].contains("この結果は省略しました"),
            "a refused write must not be replaced by the omission text"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_output_tool_names_list_and_read_through_dispatch() {
        let dir = std::env::temp_dir().join(format!(
            "argos-output-alias-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 8);
        let out = crate::llm::create_office::output_dir(&state.data_dir);
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("表.html"), "<p>甲</p>").unwrap();
        let stamps = std::collections::HashMap::new();
        let listed = crate::llm::tools::execute_tool(
            &state,
            "t",
            "list_output_files",
            "{}",
            None,
            false,
            "r",
            &stamps,
        );
        assert!(listed.content.contains("表.html"), "{}", listed.content);
        assert!(
            !listed.content.contains("未知のツール"),
            "{}",
            listed.content
        );
        let read = crate::llm::tools::execute_tool(
            &state,
            "t",
            "read_output_file",
            r#"{"filename":"表.html"}"#,
            None,
            false,
            "r",
            &stamps,
        );
        assert!(read.content.contains("甲"), "{}", read.content);
        assert!(!read.content.contains("未知のツール"), "{}", read.content);
        let schema = crate::llm::tools::tools_schema(false, false, false, false).to_string();
        assert!(!schema.contains("list_output_files"), "{schema}");
        assert!(!schema.contains("read_output_file"), "{schema}");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn request_system_and_latest_user(body: &str) -> (String, String) {
        let value: serde_json::Value = serde_json::from_str(body).expect("chat request json");
        let messages = value["messages"].as_array().expect("messages");
        let system = messages
            .iter()
            .find(|message| message["role"] == "system")
            .and_then(|message| message["content"].as_str())
            .unwrap_or("")
            .to_string();
        let user = messages
            .iter()
            .rev()
            .find(|message| message["role"] == "user")
            .and_then(|message| message["content"].as_str())
            .unwrap_or("")
            .to_string();
        (system, user)
    }

    fn outgoing_turns(
        state: &std::sync::Arc<crate::state::AppState>,
        thread_id: &str,
        question: &str,
        extra_system: Option<&str>,
    ) -> (String, String, String) {
        let settings = state.settings.read().clone();
        let thread = state.db.get_llm_thread(thread_id).unwrap().unwrap();
        let mut history = state.db.list_llm_messages(thread_id).unwrap();
        let mut outgoing = chat_message("outgoing-user", "user", question);
        outgoing.created_at = chrono::Utc::now().timestamp();
        history.push(outgoing);
        let sources = state.db.list_llm_sources(thread_id).unwrap();
        let plan = plan_chat_request(
            state,
            &settings,
            &thread,
            question,
            false,
            &sources,
            extra_system,
            calibration::Calibration::default(),
        );
        let (turns, _) = assemble_turns_with_suffix(
            &plan.system,
            &sources,
            &history,
            plan.prompt_budget.max(1),
            &plan.user_suffix,
        );
        let system = turns
            .iter()
            .find(|turn| turn.role == "system")
            .map(|turn| turn.content.clone())
            .unwrap_or_default();
        let user = turns
            .iter()
            .rev()
            .find(|turn| turn.role == "user")
            .map(|turn| turn.content.clone())
            .unwrap_or_default();
        (plan.system, system, user)
    }

    #[test]
    fn system_prompt_stays_identical_when_turn_hints_change() {
        let dir =
            std::env::temp_dir().join(format!("argos-stable-system-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 9, 4);
        {
            let mut settings = state.settings.write();
            settings.llm_thinking = "off".into();
            settings.mail_days_back = 45;
        }
        let thread = state.db.create_llm_thread("安定", true).unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        state
            .db
            .update_note_memo(&note.id, "## 請求原因\n売買代金")
            .unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        state
            .db
            .insert_llm_message(&thread.id, "user", "争点を整理して")
            .unwrap();

        let paste = crate::llm::fetch_url::PasteAttachResult {
            attached: 1,
            leftover: 0,
            failures: Vec::new(),
            thin_notes: Vec::new(),
        };
        let paste_line = paste.system_line();

        let (plain_plan, plain_system, plain_user) =
            outgoing_turns(&state, &thread.id, "争点を整理して", None);
        let (diagram_plan, diagram_system, diagram_user) =
            outgoing_turns(&state, &thread.id, "要件事実ダイアグラムを作って", None);
        let (paste_plan, paste_system, paste_user) = outgoing_turns(
            &state,
            &thread.id,
            "この頁を見て https://example.test/a",
            paste_line.as_deref(),
        );

        state
            .db
            .update_note_memo(&note.id, "## 抗弁\n弁済")
            .unwrap();
        let (headed_plan, headed_system, headed_user) =
            outgoing_turns(&state, &thread.id, "争点を整理して", None);

        assert_eq!(plain_plan, diagram_plan);
        assert_eq!(plain_plan, paste_plan);
        assert_eq!(plain_plan, headed_plan);
        assert_eq!(plain_system, diagram_system);
        assert_eq!(plain_system, paste_system);
        assert_eq!(plain_system, headed_system);
        assert!(
            plain_plan
                .trim_end()
                .ends_with(tools::format_search_date_system_line(45).trim()),
            "{plain_plan}"
        );
        assert!(!plain_system.contains("言語タグ mermaid"));
        assert!(!plain_system.contains("対象ノートは"));
        assert!(!plain_system.contains("ユーザーがメッセージに貼った URL"));
        assert!(!plain_system.contains(tools::USER_SEND_STAMP_MARK));

        assert!(plain_user.contains(tools::USER_SEND_STAMP_MARK));
        assert!(plain_user.contains("対象ノートは「準備書面」"));
        assert!(plain_user.contains("請求原因"));
        assert!(!plain_user.contains("言語タグ mermaid"));
        assert!(
            plain_user.trim_end().ends_with("請求原因。")
                || plain_user.contains("見出し: 請求原因")
        );

        assert!(diagram_user.contains("要件事実ダイアグラムを作って"));
        assert!(diagram_user.contains(llm::LLM_DIAGRAM_HINT));
        assert!(diagram_user.contains("対象ノートは「準備書面」"));
        let diagram_hint_at = diagram_user.find(llm::LLM_DIAGRAM_HINT).unwrap();
        let diagram_note_at = diagram_user.find("対象ノートは").unwrap();
        assert!(diagram_hint_at < diagram_note_at);
        assert!(diagram_user.trim_end().ends_with('。') || diagram_user.contains("argos://note/"));

        assert!(paste_user.contains("この頁を見て https://example.test/a"));
        assert!(paste_user.contains("ユーザーがメッセージに貼った URL の本文は出典に付いています"));
        assert!(paste_user.contains("対象ノートは「準備書面」"));

        assert!(headed_user.contains("見出し: 抗弁"));
        assert!(!headed_user.contains("見出し: 請求原因"));
        assert_eq!(
            headed_user.matches("対象ノートは").count(),
            1,
            "follow-up assembly must not duplicate the note hint: {headed_user}"
        );

        let stored = state.db.list_llm_messages(&thread.id).unwrap();
        assert_eq!(stored[0].content, "争点を整理して");
        assert!(!stored[0].content.contains("対象ノートは"));
        assert!(!stored[0].content.contains("言語タグ mermaid"));
        assert!(!stored[0].content.contains(tools::USER_SEND_STAMP_MARK));

        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn llm_send_keeps_saved_user_text_and_reuses_the_system_prefix() {
        let dir = std::env::temp_dir().join(format!("argos-stable-send-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(vec![
            content_stop("整理しました。"),
            content_and_search("図の前に調べます。", "民法"),
            content_stop("図にしました。"),
            content_stop("見出しを見ました。"),
            content_stop("URLを見ました。"),
        ]);
        let state = test_state(&dir, port, 4);
        {
            let mut settings = state.settings.write();
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("安定送信", true).unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        state
            .db
            .update_note_memo(&note.id, "## 請求原因\n売買代金")
            .unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();

        let first = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "争点を整理して".into(),
            Some(false),
            false,
        )
        .await
        .expect("first send");
        assert!(first.error.is_none(), "{:?}", first.error);

        let second = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "要件事実ダイアグラムを作って".into(),
            Some(false),
            false,
        )
        .await
        .expect("diagram send");
        assert!(second.error.is_none(), "{:?}", second.error);

        state
            .db
            .update_note_memo(&note.id, "## 抗弁\n弁済")
            .unwrap();
        let third = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "続きを書いて".into(),
            Some(false),
            false,
        )
        .await
        .expect("heading send");
        assert!(third.error.is_none(), "{:?}", third.error);

        let fourth = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "見て https://127.0.0.1:1/argos-missing".into(),
            Some(false),
            false,
        )
        .await
        .expect("url send");
        assert!(fourth.error.is_none(), "{:?}", fourth.error);

        let requests = seen.lock().unwrap().clone();
        assert!(
            requests.len() >= 5,
            "plain, tool round, tool follow-up, heading, url: {requests:?}"
        );
        let parsed: Vec<(String, String)> = requests
            .iter()
            .map(|body| request_system_and_latest_user(body))
            .collect();
        for pair in parsed.windows(2) {
            assert_eq!(pair[0].0, pair[1].0, "system prefix changed between turns");
        }
        assert!(!parsed[0].0.contains("言語タグ mermaid"));
        assert!(!parsed[0].0.contains("対象ノートは"));
        assert!(parsed[0].1.contains("争点を整理して"));
        assert!(parsed[0].1.contains(tools::USER_SEND_STAMP_MARK));
        assert!(parsed[0].1.contains("対象ノートは「準備書面」"));
        assert!(parsed[0].1.contains("請求原因"));
        assert!(!parsed[0].0.contains(tools::USER_SEND_STAMP_MARK));

        let diagram_first = parsed
            .iter()
            .find(|(_, user)| user.contains("要件事実ダイアグラムを作って"))
            .expect("diagram request");
        assert!(diagram_first.1.contains(llm::LLM_DIAGRAM_HINT));
        assert_eq!(diagram_first.1.matches("言語タグ mermaid").count(), 1);
        let diagram_follow = parsed
            .iter()
            .filter(|(_, user)| user.contains("要件事実ダイアグラムを作って"))
            .count();
        assert!(
            diagram_follow >= 1,
            "the diagram question stays on the user turn"
        );
        for (system, user) in &parsed {
            if user.contains("要件事実ダイアグラムを作って") {
                assert_eq!(system, &parsed[0].0);
                assert_eq!(user.matches("言語タグ mermaid").count(), 1);
            }
        }

        let headed = parsed
            .iter()
            .find(|(_, user)| user.contains("続きを書いて"))
            .expect("heading request");
        assert!(headed.1.contains("見出し: 抗弁"), "{}", headed.1);
        assert!(!headed.1.contains("見出し: 請求原因"), "{}", headed.1);

        let url_turn = parsed
            .iter()
            .find(|(_, user)| user.contains("https://127.0.0.1:1/argos-missing"))
            .expect("url request");
        assert!(
            url_turn.1.contains("本文を取得できませんでした")
                || url_turn.1.contains("ユーザーがメッセージに貼った URL"),
            "{}",
            url_turn.1
        );

        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let users: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "user")
            .map(|message| message.content.as_str())
            .collect();
        assert!(users.contains(&"争点を整理して"));
        assert!(users.contains(&"要件事実ダイアグラムを作って"));
        assert!(users.contains(&"続きを書いて"));
        assert!(users
            .iter()
            .any(|content| content.contains("https://127.0.0.1:1/argos-missing")));
        for content in &users {
            assert!(!content.contains("対象ノートは"), "{content}");
            assert!(!content.contains("言語タグ mermaid"), "{content}");
            assert!(!content.contains(tools::USER_SEND_STAMP_MARK), "{content}");
            assert!(
                !content.contains("ユーザーがメッセージに貼った URL"),
                "{content}"
            );
            assert!(!content.contains("本文を取得できませんでした"), "{content}");
        }

        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn request_messages(body: &str) -> Vec<serde_json::Value> {
        let value: serde_json::Value = serde_json::from_str(body).expect("chat request json");
        value["messages"].as_array().expect("messages").clone()
    }

    #[tokio::test]
    async fn later_turn_replays_the_previous_prefix_byte_for_byte() {
        let dir = std::env::temp_dir().join(format!("argos-kv-prefix-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(vec![
            content_stop("最初の答えです。"),
            content_stop("次の答えです。"),
        ]);
        let state = test_state(&dir, port, 4);
        {
            let mut settings = state.settings.write();
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("接頭辞", true).unwrap();
        let app = tauri::test::mock_app();

        let first = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "最初の質問".into(),
            Some(false),
            false,
        )
        .await
        .expect("first send");
        assert!(first.error.is_none(), "{:?}", first.error);
        assert_eq!(first.user_message.content, "最初の質問");
        assert!(!first
            .user_message
            .content
            .contains(tools::USER_SEND_STAMP_MARK));

        let second = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "次の質問".into(),
            Some(false),
            false,
        )
        .await
        .expect("second send");
        assert!(second.error.is_none(), "{:?}", second.error);
        assert_eq!(second.user_message.content, "次の質問");

        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:?}");
        let first_messages = request_messages(&requests[0]);
        let second_messages = request_messages(&requests[1]);
        assert!(first_messages.len() >= 2, "{first_messages:?}");
        assert!(second_messages.len() >= 4, "{second_messages:?}");
        assert_eq!(first_messages[0]["role"], "system");
        assert_eq!(first_messages[1]["role"], "user");
        let first_user = first_messages[1]["content"].as_str().unwrap_or("");
        assert!(first_user.starts_with("最初の質問"), "{first_user}");
        assert!(
            first_user.contains(tools::USER_SEND_STAMP_MARK),
            "{first_user}"
        );
        assert_eq!(
            serde_json::to_vec(&first_messages[..2]).unwrap(),
            serde_json::to_vec(&second_messages[..2]).unwrap(),
            "turn 2 must replay [system, user1] byte-for-byte"
        );
        assert_eq!(second_messages[2]["role"], "assistant");
        assert_eq!(
            serde_json::to_vec(&first_messages[..2]).unwrap(),
            serde_json::to_vec(&second_messages[..2]).unwrap()
        );
        let prefix_with_answer = serde_json::to_vec(&second_messages[..3]).unwrap();
        assert!(!prefix_with_answer.is_empty());
        assert_eq!(second_messages[3]["role"], "user");
        let second_user = second_messages[3]["content"].as_str().unwrap_or("");
        assert!(second_user.starts_with("次の質問"), "{second_user}");
        assert!(
            second_user.contains(tools::USER_SEND_STAMP_MARK),
            "{second_user}"
        );
        assert!(!first_messages[0]["content"]
            .as_str()
            .unwrap_or("")
            .contains(tools::USER_SEND_STAMP_MARK));

        let stored = state.db.list_llm_messages(&thread.id).unwrap();
        for message in stored.iter().filter(|row| row.role == "user") {
            assert!(
                !message.content.contains(tools::USER_SEND_STAMP_MARK),
                "{}",
                message.content
            );
        }

        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn resend_refreshes_only_the_reused_user_send_time() {
        let dir = std::env::temp_dir().join(format!("argos-resend-stamp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(vec![
            content_stop("一度目です。"),
            content_stop("二度目です。"),
            content_stop("送り直しました。"),
        ]);
        let state = test_state(&dir, port, 4);
        {
            let mut settings = state.settings.write();
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("再送時刻", false).unwrap();
        let app = tauri::test::mock_app();

        let first = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "最初の質問".into(),
            Some(false),
            false,
        )
        .await
        .expect("first");
        assert!(first.error.is_none(), "{:?}", first.error);
        let second = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "いまから5分後".into(),
            Some(false),
            false,
        )
        .await
        .expect("second");
        assert!(second.error.is_none(), "{:?}", second.error);

        let before = state.db.list_llm_messages(&thread.id).unwrap();
        let first_user = before
            .iter()
            .find(|row| row.role == "user" && row.content == "最初の質問")
            .unwrap()
            .clone();
        let latest = before
            .iter()
            .rev()
            .find(|row| row.role == "user")
            .unwrap()
            .clone();
        let stale = latest.created_at.saturating_sub(3_600);
        state
            .db
            .set_llm_message_created_at(&latest.id, stale)
            .unwrap();

        let resent = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "いまから5分後".into(),
            Some(false),
            true,
        )
        .await
        .expect("resend");
        assert!(resent.error.is_none(), "{:?}", resent.error);
        assert_eq!(resent.user_message.content, "いまから5分後");
        assert!(!resent
            .user_message
            .content
            .contains(tools::USER_SEND_STAMP_MARK));

        let after = state.db.list_llm_messages(&thread.id).unwrap();
        let kept_first = after.iter().find(|row| row.id == first_user.id).unwrap();
        assert_eq!(kept_first.created_at, first_user.created_at);
        let kept_latest = after.iter().find(|row| row.id == latest.id).unwrap();
        assert!(
            kept_latest.created_at > stale,
            "resend must refresh the reused row clock"
        );
        assert_eq!(kept_latest.content, "いまから5分後");
        let order: Vec<_> = after.iter().map(|row| row.id.as_str()).collect();
        let before_ids: Vec<_> = before.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(
            &order[..before_ids.len()],
            before_ids.as_slice(),
            "refreshing created_at must not reshuffle history: {order:?}"
        );

        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 3, "{requests:?}");
        let resent_messages = request_messages(&requests[2]);
        let resent_user = resent_messages
            .iter()
            .rev()
            .find(|message| message["role"] == "user")
            .and_then(|message| message["content"].as_str())
            .unwrap_or("");
        let expected = tools::local_send_stamp(kept_latest.created_at).expect("stamp");
        assert!(resent_user.contains(&expected), "{resent_user}");
        assert!(!resent_messages[0]["content"]
            .as_str()
            .unwrap_or("")
            .contains(tools::USER_SEND_STAMP_MARK));
        let first_replay = resent_messages
            .iter()
            .find(|message| {
                message["role"] == "user"
                    && message["content"]
                        .as_str()
                        .unwrap_or("")
                        .starts_with("最初の質問")
            })
            .expect("earlier user");
        let first_stamp = tools::local_send_stamp(first_user.created_at).expect("first stamp");
        assert!(
            first_replay["content"]
                .as_str()
                .unwrap_or("")
                .contains(&first_stamp),
            "{}",
            first_replay
        );

        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn chat_send_while_a_routine_runs_returns_a_distinct_busy_message() {
        let dir =
            std::env::temp_dir().join(format!("argos-send-routine-busy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, 1, 4);
        assert!(state.start_llm(
            "routine-1".into(),
            "routine-thread".into(),
            "routine",
            std::sync::Arc::new(AtomicBool::new(false)),
        ));
        let app = tauri::test::mock_app();
        let err = match llm_send_inner(
            app.handle(),
            &state,
            None,
            "こんにちは".into(),
            Some(false),
            false,
        )
        .await
        {
            Ok(_) => panic!("routine holds the lock"),
            Err(err) => err,
        };
        assert_eq!(err, "行動予定を実行中です。完了してから送信してください。");
        assert!(!err.contains("生成中です"));
        assert_eq!(
            state.llm_job.read().as_ref().map(|job| job.kind.as_str()),
            Some("routine")
        );
        assert!(!state
            .llm_job
            .read()
            .as_ref()
            .unwrap()
            .cancel
            .load(std::sync::atomic::Ordering::SeqCst));
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn tool_call_named(id: &str, name: &str, arguments: serde_json::Value) -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{
                "delta": {
                    "content": "",
                    "tool_calls": [{
                        "index": 0,
                        "id": id,
                        "function": {
                            "name": name,
                            "arguments": arguments.to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }))
    }

    #[tokio::test]
    async fn work_subagent_cannot_overwrite_an_existing_note() {
        let dir =
            std::env::temp_dir().join(format!("argos-subagent-note-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = std::sync::Arc::new(crate::db::Db::open(&dir.join("argos.db")).unwrap());
        let note = db.create_note("下書き").unwrap();
        db.update_note_memo(&note.id, "親が読んだ本文").unwrap();
        let read_args = serde_json::json!({ "note_id": note.id });
        let child_write = serde_json::json!({ "note_id": note.id, "memo": "子が書いた本文" });
        let parent_write = serde_json::json!({ "note_id": note.id, "memo": "親が上書きした本文" });
        let (child_port, child_seen) = serve_script(vec![
            tool_call_named("cr", "read_note", read_args.clone()),
            tool_call_named("cw", "write_note", child_write),
            content_stop("既存ノートは上書きせず下書きを返します。"),
        ]);
        let delegate = serde_json::json!({
            "mode": "work",
            "task": "ノートを直して"
        });
        let (parent_port, _) = serve_script(vec![
            tool_call_named("pr", "read_note", read_args),
            tool_call_named("pd", "delegate_subagent", delegate),
            tool_call_named("pw", "write_note", parent_write),
            content_stop("確認しました。"),
        ]);
        let state = test_state(&dir, parent_port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_endpoints = vec![
                crate::db::LlmEndpoint {
                    url: format!("http://127.0.0.1:{parent_port}/v1"),
                    api_key: String::new(),
                    model: "parent".into(),
                    priority: false,
                },
                crate::db::LlmEndpoint {
                    url: format!("http://127.0.0.1:{child_port}/v1"),
                    api_key: String::new(),
                    model: "fast".into(),
                    priority: false,
                },
            ];
            settings.llm_subagent_endpoint = 1;
            settings.llm_model = "parent".into();
        }
        let thread = state.db.create_llm_thread("ノート", true).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "ノートを確認して".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let saved = state.db.get_note(&note.id).unwrap().unwrap();
        assert_eq!(saved.memo, "親が上書きした本文", "{}", saved.memo);
        let child_requests = child_seen.lock().unwrap().clone();
        assert!(
            child_requests
                .iter()
                .any(|body| body.contains("write_note") && body.contains("使えません")),
            "{child_requests:?}"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn cancel_tracks_a_file_the_work_subagent_already_saved() {
        let dir = std::env::temp_dir().join(format!(
            "argos-subagent-cancel-file-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let child_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let child_port = child_listener.local_addr().unwrap().port();
        let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = started.clone();
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = child_listener.accept() else {
                return;
            };
            let _ = read_http_request(&mut sock);
            let response = create_docx_call();
            let _ = std::io::Write::write_all(&mut sock, &response);
            let _ = std::io::Write::flush(&mut sock);
            let _ = sock.shutdown(std::net::Shutdown::Both);
            drop(sock);
            let Ok((mut sock, _)) = child_listener.accept() else {
                return;
            };
            let _ = read_http_request(&mut sock);
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_secs(8));
            let _ = std::io::Write::write_all(&mut sock, &content_stop("遅い"));
        });
        let (parent_port, _) = serve_script(vec![tool_call_named(
            "pd",
            "delegate_subagent",
            serde_json::json!({"mode":"work","task":"メモを作って"}),
        )]);
        let state = test_state(&dir, parent_port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_endpoints = vec![
                crate::db::LlmEndpoint {
                    url: format!("http://127.0.0.1:{parent_port}/v1"),
                    api_key: String::new(),
                    model: "parent".into(),
                    priority: false,
                },
                crate::db::LlmEndpoint {
                    url: format!("http://127.0.0.1:{child_port}/v1"),
                    api_key: String::new(),
                    model: "fast".into(),
                    priority: false,
                },
            ];
            settings.llm_subagent_endpoint = 1;
            settings.llm_model = "parent".into();
        }
        let waiter = started.clone();
        let cancel_state = state.clone();
        tokio::spawn(async move {
            for _ in 0..150 {
                if waiter.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            let _ = cancel_state.cancel_llm();
        });
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "メモを作って".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.cancelled, "send should stop after cancel");
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        assert!(
            messages.iter().any(|message| {
                message.role == "tool" && message.content.contains("メモ.docx")
            }),
            "{messages:?}"
        );
        let record = state
            .db
            .created_file_record(&result.thread.id, "メモ.docx")
            .unwrap();
        assert!(
            record.is_some(),
            "created file must stay tracked after cancel"
        );
        let deleted = tools::execute_tool(
            &state,
            &result.thread.id,
            "delete_output_file",
            r#"{"filename":"メモ.docx"}"#,
            None,
            false,
            "req",
            &std::collections::HashMap::new(),
        );
        assert!(
            !deleted
                .content
                .contains("この会話で作ったファイルではありません"),
            "{}",
            deleted.content
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn two_tool_calls(
        first_id: &str,
        first_name: &str,
        first_args: serde_json::Value,
        second_id: &str,
        second_name: &str,
        second_args: serde_json::Value,
    ) -> Vec<u8> {
        sse_message(serde_json::json!({
            "choices": [{
                "delta": {
                    "content": "",
                    "tool_calls": [
                        {
                            "index": 0,
                            "id": first_id,
                            "function": {
                                "name": first_name,
                                "arguments": first_args.to_string()
                            }
                        },
                        {
                            "index": 1,
                            "id": second_id,
                            "function": {
                                "name": second_name,
                                "arguments": second_args.to_string()
                            }
                        }
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        }))
    }

    fn point_parent_and_child(state: &crate::state::AppState, parent_port: u16, child_port: u16) {
        let mut settings = state.settings.write();
        settings.llm_endpoints = vec![
            crate::db::LlmEndpoint {
                url: format!("http://127.0.0.1:{parent_port}/v1"),
                api_key: String::new(),
                model: "parent".into(),
                priority: false,
            },
            crate::db::LlmEndpoint {
                url: format!("http://127.0.0.1:{child_port}/v1"),
                api_key: String::new(),
                model: "fast".into(),
                priority: false,
            },
        ];
        settings.llm_subagent_endpoint = 1;
        settings.llm_model = "parent".into();
    }

    #[tokio::test]
    async fn parent_answer_keeps_law_articles_verified_by_a_subagent() {
        let dir = std::env::temp_dir().join(format!("argos-subagent-law-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (child_port, _) = serve_script(vec![
            tool_call_named(
                "law",
                "law_article",
                serde_json::json!({"law":"民法","article":"1"}),
            ),
            content_stop("民法第1条を確認しました。"),
        ]);
        let (parent_port, _) = serve_script(vec![
            tool_call_named(
                "pd",
                "delegate_subagent",
                serde_json::json!({"mode":"research","task":"民法第1条を確認して"}),
            ),
            content_stop("民法第1条を確認しました。"),
        ]);
        let state = test_state(&dir, parent_port, 8);
        crate::statute::prepare_service(&state.statute).expect("statute seed");
        point_parent_and_child(&state, parent_port, child_port);
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "民法第1条を教えて".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        let answer = final_answer(&messages);
        assert!(answer.content.contains("民法第1条"), "{}", answer.content);
        assert!(!answer.content.contains("（要確認）"), "{}", answer.content);
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn create_note_runs_before_a_later_delegate_in_the_same_turn() {
        let dir =
            std::env::temp_dir().join(format!("argos-subagent-order-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (child_port, child_seen) = serve_script(vec![
            tool_call_named("ln", "list_notes", serde_json::json!({})),
            content_stop("同ターンのノートを確認しました。"),
        ]);
        let (parent_port, _) = serve_script(vec![
            two_tool_calls(
                "cn",
                "create_note",
                serde_json::json!({"title":"同ターンのノート","memo":"先に作る"}),
                "pd",
                "delegate_subagent",
                serde_json::json!({"mode":"research","task":"ノート一覧を見て"}),
            ),
            content_stop("確認しました。"),
        ]);
        let state = test_state(&dir, parent_port, 8);
        point_parent_and_child(&state, parent_port, child_port);
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "ノートを作って一覧を見て".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let child_requests = child_seen.lock().unwrap().clone();
        assert!(child_requests.len() >= 2, "{child_requests:?}");
        assert!(
            child_requests[1].contains("同ターンのノート"),
            "{}",
            child_requests[1]
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn renamed_work_subagent_file_stays_deletable() {
        let dir =
            std::env::temp_dir().join(format!("argos-subagent-rename-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (child_port, _) = serve_script(vec![
            tool_call_named(
                "docx",
                "create_docx",
                serde_json::json!({"filename":"メモ","blocks":[{"type":"paragraph","text":"本文"}]}),
            ),
            tool_call_named(
                "ren",
                "output_file",
                serde_json::json!({"action":"rename","filename":"メモ.docx","new_filename":"改名.docx"}),
            ),
            content_stop("改名しました。"),
        ]);
        let (parent_port, _) = serve_script(vec![
            tool_call_named(
                "pd",
                "delegate_subagent",
                serde_json::json!({"mode":"work","task":"メモを作って改名して"}),
            ),
            content_stop("改名しました。"),
        ]);
        let state = test_state(&dir, parent_port, 8);
        point_parent_and_child(&state, parent_port, child_port);
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "メモを作って改名して".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let record = state
            .db
            .created_file_record(&result.thread.id, "改名.docx")
            .unwrap();
        assert!(record.is_some(), "renamed file must stay tracked");
        let deleted = tools::execute_tool(
            &state,
            &result.thread.id,
            "delete_output_file",
            r#"{"filename":"改名.docx"}"#,
            None,
            false,
            "req",
            &std::collections::HashMap::new(),
        );
        assert!(
            !deleted
                .content
                .contains("この会話で作ったファイルではありません"),
            "{}",
            deleted.content
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn renaming_an_untracked_file_does_not_make_it_deletable() {
        let dir = std::env::temp_dir().join(format!(
            "argos-subagent-rename-foreign-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(dir.join("output")).unwrap();
        std::fs::write(dir.join("output").join("他人.docx"), b"other").unwrap();
        let (child_port, _) = serve_script(vec![
            tool_call_named(
                "ren",
                "output_file",
                serde_json::json!({"action":"rename","filename":"他人.docx","new_filename":"奪取.docx"}),
            ),
            content_stop("改名しました。"),
        ]);
        let (parent_port, _) = serve_script(vec![
            tool_call_named(
                "pd",
                "delegate_subagent",
                serde_json::json!({"mode":"work","task":"改名して"}),
            ),
            content_stop("確認しました。"),
        ]);
        let state = test_state(&dir, parent_port, 8);
        point_parent_and_child(&state, parent_port, child_port);
        let other = state.db.create_llm_thread("別会話", true).unwrap();
        state
            .db
            .track_created_file(&other.id, "他人.docx", 5, 1)
            .unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "改名して".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let deleted = tools::execute_tool(
            &state,
            &result.thread.id,
            "delete_output_file",
            r#"{"filename":"奪取.docx"}"#,
            None,
            false,
            "req",
            &std::collections::HashMap::new(),
        );
        assert!(
            deleted
                .content
                .contains("この会話で作ったファイルではありません"),
            "{}",
            deleted.content
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn renamed_child_notice_points_at_the_new_filename() {
        let dir = std::env::temp_dir().join(format!(
            "argos-subagent-rename-notice-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (child_port, _) = serve_script(vec![
            tool_call_named(
                "docx",
                "create_docx",
                serde_json::json!({"filename":"メモ","blocks":[{"type":"paragraph","text":"本文"}]}),
            ),
            tool_call_named(
                "ren",
                "output_file",
                serde_json::json!({"action":"rename","filename":"メモ.docx","new_filename":"改名.docx"}),
            ),
            content_stop("改名しました。"),
        ]);
        let (parent_port, _) = serve_script(vec![
            tool_call_named(
                "pd",
                "delegate_subagent",
                serde_json::json!({"mode":"work","task":"メモを作って改名して"}),
            ),
            content_stop("改名しました。"),
        ]);
        let state = test_state(&dir, parent_port, 8);
        point_parent_and_child(&state, parent_port, child_port);
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "メモを作って改名して".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        let notices: Vec<_> = messages
            .iter()
            .filter(|message| message.kind == crate::db::LLM_MESSAGE_NOTICE)
            .map(|message| message.content.clone())
            .collect();
        assert!(
            notices.iter().any(|notice| notice.contains("改名.docx")),
            "{notices:?}"
        );
        assert!(
            notices.iter().all(|notice| !notice.contains("メモ.docx")),
            "{notices:?}"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn create_note_then_reads_keep_write_before_read_order() {
        let dir = std::env::temp_dir().join(format!("argos-write-then-read-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, _) = serve_script(vec![
            sse_message(serde_json::json!({
                "choices": [{
                    "delta": {
                        "content": "",
                        "tool_calls": [
                            {
                                "index": 0,
                                "id": "cn",
                                "function": {
                                    "name": "create_note",
                                    "arguments": serde_json::json!({"title":"順","memo":"先に作る本文"}).to_string()
                                }
                            },
                            {
                                "index": 1,
                                "id": "r1",
                                "function": {
                                    "name": "read_note",
                                    "arguments": "{}"
                                }
                            },
                            {
                                "index": 2,
                                "id": "r2",
                                "function": {
                                    "name": "read_note",
                                    "arguments": "{}"
                                }
                            }
                        ]
                    },
                    "finish_reason": "tool_calls"
                }]
            })),
            content_stop("読みました。"),
        ]);
        let state = test_state(&dir, port, 8);
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "ノートを作って読んで".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&result.thread.id).unwrap();
        let reads: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "tool" && message.tool_name == "read_note")
            .collect();
        assert_eq!(reads.len(), 2, "{messages:?}");
        assert!(
            reads.iter().all(|message| message.content.contains("先に作る本文")),
            "{:?}",
            reads.iter().map(|message| &message.content).collect::<Vec<_>>()
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn cancelled_send_does_not_run_later_parallel_reads() {
        let dir = std::env::temp_dir().join(format!("argos-cancel-parallel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let slot: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<crate::state::AppState>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot_for_server = std::sync::Arc::clone(&slot);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let response = two_tool_calls(
            "s1",
            "search_index",
            serde_json::json!({"query":"CancelTerm"}),
            "s2",
            "search_index",
            serde_json::json!({"query":"CancelTerm"}),
        );
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let _ = read_http_request(&mut sock);
            if let Some(state) = slot_for_server.lock().unwrap().clone() {
                state.cancel_llm();
            }
            let _ = std::io::Write::write_all(&mut sock, &response);
            let _ = std::io::Write::flush(&mut sock);
        });
        let state = test_state(&dir, port, 8);
        *slot.lock().unwrap() = Some(std::sync::Arc::clone(&state));
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            None,
            "検索して".into(),
            Some(false),
            false,
        )
        .await
        .expect("send");
        assert!(result.cancelled, "send should stop when cancelled");
        let sources = state.db.list_llm_sources(&result.thread.id).unwrap();
        assert!(
            sources.is_empty(),
            "cancelled parallel reads must not persist later hits: {sources:?}"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn closing_phase_refuses_search_and_keeps_the_same_schema() {
        let memo = "あ".repeat(14_000);
        let secret = "SecretBudgetTermXYZ";
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            note_tool_call(
                "search-1",
                "search_index",
                &serde_json::json!({ "query": secret }).to_string(),
            ),
            note_tool_call(
                "write-1",
                "write_note",
                &serde_json::json!({ "memo": "書き直した本文" }).to_string(),
            ),
            content_stop("検索は止め、ノートだけ直しました。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-close-budget-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "このノートを短く書き直して".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            "書き直した本文"
        );
        let requests = seen.lock().unwrap();
        assert!(requests.len() >= 4, "{}", requests.len());
        let first: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
        let second: serde_json::Value = serde_json::from_str(&requests[1]).unwrap();
        assert_eq!(first.get("tools"), second.get("tools"));
        assert!(requests[1].contains("search_index"), "{}", requests[1]);
        assert!(requests[1].contains("write_note"), "{}", requests[1]);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        assert!(messages.iter().any(|message| {
            message.role == "tool" && message.content.contains(tools::BUDGET_RESEARCH_REFUSAL)
        }));
        assert!(messages.iter().all(|message| {
            !(message.role == "tool" && message.content.contains(secret))
        }));
        let lines = harness_metrics::read_log(&dir);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let line = &lines[0];
        assert_eq!(line["stop_reason"], "tool_budget");
        assert!(line["tool_budget_tokens"].as_u64().unwrap_or(0) > 0, "{line}");
        assert!(line["tool_used_tokens"].as_u64().unwrap_or(0) > 0, "{line}");
        assert!(line["rounds"].as_array().is_some_and(|rounds| rounds.len() >= 2), "{line}");
        let logged = std::fs::read_to_string(harness_metrics::log_path(&dir)).unwrap();
        assert!(!logged.contains(secret), "{logged}");
        assert!(!logged.contains("書き直した本文"), "{logged}");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn closing_phase_stops_after_three_extra_rounds() {
        let memo = "あ".repeat(14_000);
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            note_tool_call("list-1", "list_notes", "{}"),
            note_tool_call("list-2", "list_notes", "{}"),
            note_tool_call("list-3", "list_notes", "{}"),
            content_stop("ここまでの内容で答えます。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-close-rounds-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "ノートを確認して".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 5, "{}", requests.len());
        for index in 1..4 {
            let value: serde_json::Value = serde_json::from_str(&requests[index]).unwrap();
            assert!(
                value.get("tools").is_some(),
                "extra round {index} still sends tools"
            );
        }
        let last: serde_json::Value = serde_json::from_str(&requests[4]).unwrap();
        assert!(last.get("tools").is_none(), "the final call has no tools");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn multi_tool_call(calls: &[(&str, &str, &str)]) -> Vec<u8> {
        let tool_calls: Vec<serde_json::Value> = calls
            .iter()
            .enumerate()
            .map(|(index, (id, name, arguments))| {
                serde_json::json!({
                    "index": index,
                    "id": id,
                    "function": { "name": name, "arguments": arguments }
                })
            })
            .collect();
        sse_message(serde_json::json!({
            "choices": [{
                "delta": { "content": "", "tool_calls": tool_calls },
                "finish_reason": "tool_calls"
            }]
        }))
    }

    #[tokio::test]
    async fn closing_phase_refuses_capped_research_before_other_guards() {
        let memo = "あ".repeat(14_000);
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            multi_tool_call(&[
                (
                    "url-1",
                    "read_url",
                    r#"{"url":"https://example.invalid/a"}"#,
                ),
                (
                    "url-2",
                    "read_url",
                    r#"{"url":"https://example.invalid/b"}"#,
                ),
                (
                    "url-3",
                    "read_url",
                    r#"{"url":"https://example.invalid/c"}"#,
                ),
                ("law-1", "law_article", r#"{"articles":["民法 1"]}"#),
            ]),
            content_stop("調べ物は止めて答えます。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-close-guards-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "ノートを読んでから調べて".into(),
            Some(true),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let refused: Vec<_> = messages
            .iter()
            .filter(|message| {
                message.role == "tool"
                    && (message.tool_name == "read_url" || message.tool_name == "law_article")
            })
            .collect();
        assert_eq!(refused.len(), 4, "{refused:?}");
        for message in &refused {
            assert!(
                message.content.contains(tools::BUDGET_RESEARCH_REFUSAL),
                "{}",
                message.content
            );
            assert!(
                !message.content.contains("この結果は省略しました"),
                "{}",
                message.content
            );
            assert!(
                !message.content.contains("一度に読める URL"),
                "{}",
                message.content
            );
        }
        let lines = harness_metrics::read_log(&dir);
        let rounds = lines[0]["rounds"].as_array().expect("rounds");
        let closing = rounds
            .iter()
            .find(|round| {
                round["result_codes"]
                    .as_array()
                    .is_some_and(|codes| codes.iter().any(|code| code == "blocked_budget"))
            })
            .expect("blocked round");
        assert_eq!(
            closing["result_codes"],
            serde_json::json!(["blocked_budget", "blocked_budget", "blocked_budget", "blocked_budget"])
        );
        let _ = seen;
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_rounds_still_offer_tools_for_office_edits_and_phantom_retry() {
        assert!(next_round_offers_tools(
            true, false, false, 1, 8, false, 0, 10, 100
        ));
        assert!(
            next_round_offers_tools(true, false, false, 1, 8, true, 0, 100, 100),
            "the first closing round still has tools"
        );
        assert!(next_round_offers_tools(
            true, false, false, 2, 8, true, 1, 100, 100
        ));
        assert!(
            !next_round_offers_tools(true, false, false, 3, 8, true, 2, 100, 100),
            "after the third extra round the next call has no tools"
        );
        assert!(
            next_round_offers_tools(true, false, false, 1, 8, false, 0, 100, 100),
            "budget exhaustion alone does not remove tools while closing rounds remain"
        );
        let locked = phantom_retry_tools_on(false, 2, 8, true, false);
        assert!(!locked);
        assert_eq!(phantom_cite_hint(locked), PHANTOM_CITE_HINT_NO_TOOLS);
    }

    #[tokio::test]
    async fn phantom_retry_after_closing_phase_stays_without_tools() {
        let memo = "あ".repeat(14_000);
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            note_tool_call("list-1", "list_notes", "{}"),
            note_tool_call("list-2", "list_notes", "{}"),
            note_tool_call("list-3", "list_notes", "{}"),
            content_stop("根拠は [9] です。"),
            content_stop("出典がない前提で書き直しました。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-close-phantom-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "ノートを確認して".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let requests = seen.lock().unwrap();
        assert!(requests.len() >= 6, "{}", requests.len());
        let retry: serde_json::Value = serde_json::from_str(requests.last().unwrap()).unwrap();
        assert!(retry.get("tools").is_none(), "{}", requests.last().unwrap());
        assert!(
            requests
                .last()
                .unwrap()
                .contains(PHANTOM_CITE_HINT_NO_TOOLS),
            "{}",
            requests.last().unwrap()
        );
        assert!(
            !requests.last().unwrap().contains(PHANTOM_CITE_HINT),
            "{}",
            requests.last().unwrap()
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn closing_phase_runs_every_finishing_tool() {
        let memo = "あ".repeat(14_000);
        let dir = std::env::temp_dir().join(format!("argos-close-finish-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let note = {
            let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
            let note = db.create_note("長いノート").unwrap();
            db.update_note_memo(&note.id, &memo).unwrap();
            note
        };
        let write_args = serde_json::json!({
            "note_id": note.id,
            "memo": "閉じる段階の更新"
        })
        .to_string();
        let finishing = [
            ("list-notes", "list_notes", "{}"),
            ("read-note", "read_note", "{}"),
            (
                "create-note",
                "create_note",
                r#"{"title":"仕上げ","memo":"閉じる段階の作成"}"#,
            ),
            ("write-note", "write_note", write_args.as_str()),
            ("edit-office", "edit_office", r#"{"filename":"無い.docx"}"#),
            ("copy-office", "copy_indexed_office", "{}"),
            ("output-list", "output_file", r#"{"action":"list"}"#),
            (
                "create-docx",
                "create_docx",
                r#"{"filename":"仕上げ","blocks":[{"type":"paragraph","text":"本文"}]}"#,
            ),
            (
                "create-xlsx",
                "create_xlsx",
                r#"{"filename":"仕上げ表","sheets":[{"name":"表","rows":[["a"]]}]}"#,
            ),
            ("create-html", "create_html", "{}"),
            ("edit-html", "edit_html", "{}"),
            ("edit-scan", "edit_scan", "{}"),
            ("list-output", "list_output_files", "{}"),
            (
                "read-output",
                "read_output_file",
                r#"{"filename":"無い.html"}"#,
            ),
            ("show-output", "show_output_files", "{}"),
            (
                "delete-output",
                "delete_output_file",
                r#"{"filename":"無い.html"}"#,
            ),
            (
                "search-blocked",
                "search_index",
                r#"{"query":"閉じる検索"}"#,
            ),
        ];
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            multi_tool_call(&finishing),
            content_stop("仕上げの道具だけ使いました。"),
        ];
        let (port, _seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "ノートを仕上げて".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let tools: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "tool")
            .collect();
        for (_, name, _) in finishing {
            let found = tools.iter().any(|message| message.tool_name == name);
            assert!(found, "missing tool result for {name}: {tools:?}");
        }
        for message in &tools {
            if message.tool_name == "search_index" {
                assert!(
                    message.content.contains(tools::BUDGET_RESEARCH_REFUSAL),
                    "{}",
                    message.content
                );
            } else if message.tool_name != "read_note" || message.content.contains("閉じる") {
                assert!(
                    !message.content.contains(tools::BUDGET_RESEARCH_REFUSAL),
                    "{}: {}",
                    message.tool_name,
                    message.content
                );
            }
        }
        let write = tools
            .iter()
            .find(|message| message.tool_name == "write_note")
            .expect("write_note");
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            "閉じる段階の更新",
            "{}",
            write.content
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn closing_phase_still_compacts_large_html_and_fits_office_reads() {
        let memo = "あ".repeat(14_000);
        let filler = "漢".repeat(40_000);
        let html = format!(
            "<html><body><p>{filler}</p><script>{}{{\"ok\":true}}{}</script></body></html>",
            crate::llm::create_html::ARGOS_DATA_START,
            crate::llm::create_html::ARGOS_DATA_END
        );
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            multi_tool_call(&[
                (
                    "html-1",
                    "output_file",
                    r#"{"action":"read","filename":"大きい.html"}"#,
                ),
                (
                    "office-1",
                    "output_file",
                    r#"{"action":"read","filename":"長い.docx"}"#,
                ),
            ]),
            content_stop("大きいファイルは収まる形で読みました。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-close-fit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("output");
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("大きい.html"), &html).unwrap();
        crate::llm::create_office::write_docx(
            &dir,
            &serde_json::json!({
                "filename": "長い",
                "blocks": [{"type": "paragraph", "text": "い".repeat(11_000)}]
            }),
        )
        .unwrap();
        let (port, _seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "出力を読んで".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let html_read = messages
            .iter()
            .find(|message| message.role == "tool" && message.content.contains("大きい.html"))
            .expect("html read");
        assert!(
            !html_read.content.contains(&filler),
            "raw html must not be stored: {}",
            html_read.content.chars().count()
        );
        assert!(
            html_read.content.contains(crate::llm::output_files::HTML_DATA_NOTE)
                || html_read
                    .content
                    .contains(crate::llm::output_files::HTML_READ_REFUSAL)
                || html_read
                    .content
                    .contains(crate::llm::output_files::HTML_DATA_REFUSAL),
            "{}",
            html_read.content
        );
        let office_read = messages
            .iter()
            .find(|message| message.role == "tool" && message.content.contains("長い.docx"))
            .expect("office read");
        assert!(
            !office_read.content.contains(&"い".repeat(11_000)),
            "office read stayed raw: {}",
            office_read.content.chars().count()
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn save_confirmation_survives_the_round_that_spends_the_budget() {
        let memo = "あ".repeat(14_000);
        let script = vec![
            multi_tool_call(&[
                ("read-1", "read_note", "{}"),
                (
                    "docx-1",
                    "create_docx",
                    r#"{"filename":"報告","blocks":[{"type":"paragraph","text":"本文"}]}"#,
                ),
            ]),
            content_stop("報告を保存しました。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-save-confirm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("output")).unwrap();
        let (port, _seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "ノートを読んで報告を作って".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let saved = messages
            .iter()
            .find(|message| message.role == "tool" && message.tool_name == "create_docx")
            .expect("create_docx");
        assert!(
            !saved.content.contains("この結果は省略しました"),
            "{}",
            saved.content
        );
        assert!(saved.content.contains("報告"), "{}", saved.content);
        let names: Vec<_> = std::fs::read_dir(dir.join("output"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.iter().filter(|name| name.starts_with("報告")).count(), 1, "{names:?}");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn budget_spent_on_the_last_round_keeps_the_main_notice_behaviour() {
        let memo = "あ".repeat(14_000);
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            content_stop("ここまでの内容で答えます。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-budget-last-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, seen) = serve_script(script);
        let state = test_state(&dir, port, 1);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "ノートを読んで".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let notice = tools::tool_round_limit_short_notice(1);
        assert!(
            messages.iter().all(|message| !message.content.contains(&notice)),
            "{messages:?}"
        );
        let requests = seen.lock().unwrap();
        assert!(
            requests.iter().all(|request| !request.contains(&notice)),
            "{requests:?}"
        );
        let lines = harness_metrics::read_log(&dir);
        assert_eq!(lines[0]["stop_reason"], "tool_budget", "{}", lines[0]);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn closing_phase_allows_setting_changes_and_refuses_usage_reads() {
        let memo = "あ".repeat(14_000);
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            multi_tool_call(&[
                (
                    "set-1",
                    "update_setting",
                    r#"{"key":"llm_thinking","value":"off"}"#,
                ),
                ("usage-1", "read_usage", r#"{"topic":"office"}"#),
                ("look-1", "look_image", r#"{"path":"無い.png"}"#),
            ]),
            content_stop("設定だけ変えました。"),
        ];
        let dir = std::env::temp_dir().join(format!("argos-close-setting-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, _seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "設定を確認して".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let setting = messages
            .iter()
            .find(|message| message.role == "tool" && message.tool_name == "update_setting")
            .expect("update_setting");
        assert!(
            !setting.content.contains(tools::BUDGET_RESEARCH_REFUSAL),
            "{}",
            setting.content
        );
        for name in ["read_usage", "look_image"] {
            let refused = messages
                .iter()
                .find(|message| message.role == "tool" && message.tool_name == name)
                .expect(name);
            assert_eq!(
                refused.content,
                tools::BUDGET_RESEARCH_REFUSAL,
                "{}",
                refused.content
            );
        }
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn default_budget_round_does_not_spend_the_remaining_context() {
        let dir =
            std::env::temp_dir().join(format!("argos-budget-default-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("output")).unwrap();
        for index in 0..16 {
            crate::llm::create_office::write_docx(
                &dir,
                &serde_json::json!({
                    "filename": format!("読取{index}"),
                    "blocks": [{"type": "paragraph", "text": "い".repeat(4_000)}]
                }),
            )
            .unwrap();
        }
        let calls: Vec<(String, String, String)> = (0..16)
            .map(|index| {
                (
                    format!("read-{index}"),
                    "output_file".into(),
                    serde_json::json!({
                        "action": "read",
                        "filename": format!("読取{index}.docx")
                    })
                    .to_string(),
                )
            })
            .collect();
        let call_refs: Vec<(&str, &str, &str)> = calls
            .iter()
            .map(|(id, name, args)| (id.as_str(), name.as_str(), args.as_str()))
            .collect();
        let script = vec![
            multi_tool_call(&call_refs),
            content_stop("読めた範囲で答えます。"),
        ];
        let (port, _seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "出力を読んで".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let lines = harness_metrics::read_log(&dir);
        let budget = lines[0]["tool_budget_tokens"].as_u64().unwrap();
        let used = lines[0]["tool_used_tokens"].as_u64().unwrap();
        assert!(budget > 0, "{}", lines[0]);
        assert!(
            used <= budget.saturating_add(2_000),
            "tool results left the tool budget: used {used}, budget {budget}"
        );
        assert!(
            used < 60_000,
            "tool results used the remaining context: {used}"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn finishing_confirmations_are_not_truncated() {
        let memo = "あ".repeat(14_000);
        let script = vec![
            note_tool_call("read-1", "read_note", "{}"),
            multi_tool_call(&[
                (
                    "set-1",
                    "update_setting",
                    r#"{"key":"llm_thinking","value":"off"}"#,
                ),
                (
                    "docx-1",
                    "create_docx",
                    r#"{"filename":"確認","blocks":[{"type":"paragraph","text":"本文"}]}"#,
                ),
            ]),
            content_stop("保存しました。"),
        ];
        let dir =
            std::env::temp_dir().join(format!("argos-confirm-whole-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("output")).unwrap();
        let (port, _seen) = serve_script(script);
        let state = test_state(&dir, port, 8);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "設定して保存して".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        for name in ["update_setting", "create_docx"] {
            let message = messages
                .iter()
                .find(|message| message.role == "tool" && message.tool_name == name)
                .expect(name);
            assert!(
                !message.content.contains("省略")
                    && !message.content.contains("この結果は省略しました"),
                "{}",
                message.content
            );
        }
        let lines = harness_metrics::read_log(&dir);
        let rounds = lines[0]["rounds"].as_array().unwrap();
        let closing = rounds.last().unwrap();
        let codes = closing["result_codes"].as_array().unwrap();
        assert!(codes.iter().all(|code| code == "unclassified"), "{closing}");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn closing_phase_does_not_run_a_refused_subagent() {
        for (mode, task) in [("work", "ノートを作って"), ("research", "資料を調べて")] {
            closing_delegate_is_refused_before_the_child_runs(mode, task).await;
        }
    }

    async fn closing_delegate_is_refused_before_the_child_runs(mode: &str, task: &str) {
        let memo = "あ".repeat(14_000);
        let (child_port, child_seen) = serve_script(vec![
            tool_call_named(
                "cn",
                "create_note",
                serde_json::json!({"title":"子のノート","memo":"作ってはいけない"}),
            ),
            content_stop("子がノートを作りました。"),
        ]);
        let (parent_port, _) = serve_script(vec![
            note_tool_call("read-1", "read_note", "{}"),
            tool_call_named(
                "pd",
                "delegate_subagent",
                serde_json::json!({"mode": mode, "task": task}),
            ),
            content_stop("調べ物は止めました。"),
        ]);
        let dir =
            std::env::temp_dir().join(format!("argos-close-delegate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir, parent_port, 8);
        point_parent_and_child(&state, parent_port, child_port);
        {
            let mut settings = state.settings.write();
            settings.llm_max_context_tokens = 32_768;
            settings.llm_thinking = "off".into();
        }
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("長いノート").unwrap();
        state.db.update_note_memo(&note.id, &memo).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let before = state.db.note_count().unwrap();
        let app = tauri::test::mock_app();
        let result = llm_send_inner(
            app.handle(),
            &state,
            Some(thread.id.clone()),
            "ノートを読んで任せて".into(),
            Some(false),
            false,
        )
        .await
        .expect("llm_send");
        assert!(result.error.is_none(), "{:?}", result.error);
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let refused = messages
            .iter()
            .find(|message| message.role == "tool" && message.tool_name == "delegate_subagent")
            .expect("delegate");
        assert_eq!(
            refused.content,
            tools::BUDGET_RESEARCH_REFUSAL,
            "{}",
            refused.content
        );
        assert_eq!(
            child_seen.lock().unwrap().len(),
            0,
            "{mode}: {:?}",
            child_seen.lock().unwrap()
        );
        assert_eq!(state.db.note_count().unwrap(), before);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
