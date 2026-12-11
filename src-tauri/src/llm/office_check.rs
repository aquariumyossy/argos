//! After `create_docx`, `create_xlsx`, or `edit_office` saves a file, look at
//! page images and fix formatting with `edit_office`.
//!
//! Vision is the same signal as OCR and `look_image`: the current model can
//! take an `image_url` part unless this turn already got
//! [`crate::llm::http_error::VISION_UNSUPPORTED_ERROR`], or this check's own
//! image request returns that error. There is no separate model-name list.
//!
//! Caps, so a small local context still has a chance:
//! - 2 pages, print order, longest edge 512 px
//! - 96 KiB per JPEG, 160 KiB across the images that are sent
//! - the user's request text is 2,000 characters
//! - at most 2 fix rounds, 3 `edit_office` calls in a round, 8 model calls per file
//! - a fix call asks for at most 1,200 tokens; a report-only call, 400
//!
//! If the image set still does not fit, one retry sends the first page only.
//! A further context error skips the check.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::llm::create_office::{self, SavedOfficeFile};
use crate::llm::http_error::{self, VISION_UNSUPPORTED_ERROR};
use crate::llm::office_raster::{self, RasterCaps, RENDER_UNAVAILABLE};
use crate::llm::{self, tools, VisionImage};
use crate::state::AppState;

pub const MAX_FIX_ROUNDS: u32 = 2;
pub const MAX_CHECK_PAGES: usize = 2;
pub const MAX_EDGE_PX: u32 = 512;
pub const MAX_JPEG_BYTES: u64 = 96 * 1024;
pub const MAX_TOTAL_JPEG_BYTES: usize = 160 * 1024;
pub const MAX_REQUEST_CHARS: usize = 2_000;
pub const MAX_NOTE_CHARS: usize = 180;
pub const MAX_EDITS_PER_ROUND: usize = 3;
pub const MAX_EDIT_ARG_CHARS: usize = 20_000;
pub const MAX_MODEL_CALLS_PER_FILE: u32 = 8;
pub const FIX_MAX_TOKENS: u32 = 1_200;
pub const REPORT_MAX_TOKENS: u32 = 400;

pub const STATUS_REVIEW: &str = "出力の書式を確認しています…";
pub const STATUS_FIX: &str = "出力の書式を直しています…";

const MARKER: &str = "[[argos-office]]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficeTarget {
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub cancelled: bool,
    pub vision_unsupported: bool,
    pub user_notice: Option<String>,
    pub file_notice: Option<String>,
    pub tool_note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Cancelled,
    SkipNoVision,
    SkipNoRender,
    Review { allow_fix: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictKind {
    Match,
    Differ,
    Unclear,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Match,
    Differ(String),
    Unclear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterReview {
    Cancelled,
    Matched,
    Report,
    Fix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagePlan {
    Send(usize),
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCall {
    pub name: String,
    pub arguments: String,
}

pub fn gate(vision: bool, render_available: bool, cancelled: bool, fixes_done: u32) -> Gate {
    if cancelled {
        return Gate::Cancelled;
    }
    if !vision {
        return Gate::SkipNoVision;
    }
    if !render_available {
        return Gate::SkipNoRender;
    }
    Gate::Review {
        allow_fix: fixes_done < MAX_FIX_ROUNDS,
    }
}

pub fn reviews_pages(gate: Gate) -> bool {
    matches!(gate, Gate::Review { .. })
}

pub fn try_consume_fix_round(done: &mut u32) -> bool {
    if *done >= MAX_FIX_ROUNDS {
        return false;
    }
    *done += 1;
    true
}

pub fn after_review(
    cancelled: bool,
    fixes_done: u32,
    verdict: VerdictKind,
    fix_calls: usize,
) -> AfterReview {
    if cancelled {
        return AfterReview::Cancelled;
    }
    match verdict {
        VerdictKind::Match => AfterReview::Matched,
        VerdictKind::Differ | VerdictKind::Unclear => {
            if fix_calls > 0 && fixes_done < MAX_FIX_ROUNDS {
                AfterReview::Fix
            } else {
                AfterReview::Report
            }
        }
    }
}

pub fn pages_after_context_error(sent: usize) -> PagePlan {
    if sent > 1 {
        PagePlan::Send(1)
    } else {
        PagePlan::Skip
    }
}

pub fn allow_model_call(used: u32) -> bool {
    used < MAX_MODEL_CALLS_PER_FILE
}

/// How many leading page images to send. Always keeps one page when any exist.
pub fn select_page_count(jpeg_lens: &[usize], max_pages: usize, max_total: usize) -> usize {
    let mut count = jpeg_lens.len().min(max_pages);
    while count > 1 && jpeg_lens.iter().take(count).sum::<usize>() > max_total {
        count -= 1;
    }
    count
}

pub fn parse_verdict(text: &str) -> Verdict {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if line.starts_with("不一致") {
        let summary = line
            .trim_start_matches("不一致")
            .trim_start_matches([':', '：', ' ', '　'])
            .trim();
        return Verdict::Differ(summary.to_string());
    }
    if line.starts_with("一致") {
        return Verdict::Match;
    }
    if line.is_empty() {
        return Verdict::Unclear;
    }
    Verdict::Differ(line.to_string())
}

impl Verdict {
    pub fn kind(&self) -> VerdictKind {
        match self {
            Self::Match => VerdictKind::Match,
            Self::Differ(_) => VerdictKind::Differ,
            Self::Unclear => VerdictKind::Unclear,
        }
    }

    pub fn summary(&self) -> &str {
        match self {
            Self::Differ(text) => text,
            _ => "",
        }
    }
}

pub fn accepted_fix_calls(calls: &[ModelCall], allow_fix: bool) -> Vec<usize> {
    if !allow_fix {
        return Vec::new();
    }
    calls
        .iter()
        .enumerate()
        .filter(|(_, call)| call.name == tools::TOOL_EDIT_OFFICE)
        .take(MAX_EDITS_PER_ROUND)
        .map(|(index, _)| index)
        .collect()
}

/// Force the edit onto the file just rendered. Drop path, cite, author, and rename fields.
pub fn pin_edit_args(arguments: &str, filename: &str) -> String {
    if arguments.chars().count() > MAX_EDIT_ARG_CHARS {
        return json!({ "filename": filename }).to_string();
    }
    let mut value: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
    if !value.is_object() {
        value = json!({});
    }
    let Some(obj) = value.as_object_mut() else {
        return json!({ "filename": filename }).to_string();
    };
    obj.insert("filename".into(), json!(filename));
    for key in [
        "path",
        "file",
        "cite_no",
        "fresh",
        "tracked",
        "new_filename",
        "overwrite",
        "creator",
        "clear_creator",
        "last_modified_by",
        "clear_last_modified_by",
    ] {
        obj.remove(key);
    }
    value.to_string()
}

pub fn output_target(
    tool: &str,
    saved: Option<&SavedOfficeFile>,
    content: &str,
) -> Option<OfficeTarget> {
    match tool {
        "create_docx" | "create_xlsx" => saved.and_then(target_from_saved),
        "edit_office" => marker_file(content).map(|(kind, name)| OfficeTarget { kind, name }),
        _ => None,
    }
}

fn target_from_saved(file: &SavedOfficeFile) -> Option<OfficeTarget> {
    if file.kind != "docx" && file.kind != "xlsx" {
        return None;
    }
    if !is_bare_office_name(&file.name) {
        return None;
    }
    Some(OfficeTarget {
        kind: file.kind.clone(),
        name: file.name.clone(),
    })
}

pub fn marker_file(content: &str) -> Option<(String, String)> {
    for line in content.lines() {
        let Some(rest) = line.trim().strip_prefix(MARKER) else {
            continue;
        };
        let rest = rest.trim_start_matches(['\t', ' ']);
        let mut parts = rest.split('\t');
        let kind = parts.next().unwrap_or("").trim();
        let name = parts.next().unwrap_or("").trim();
        if (kind == "docx" || kind == "xlsx") && is_bare_office_name(name) {
            return Some((kind.to_string(), name.to_string()));
        }
    }
    None
}

fn is_bare_office_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('\0')
        || name.contains("..")
        || name.chars().any(|ch| ch.is_control())
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".docx") || lower.ends_with(".xlsx")
}

pub fn review_prompt(
    user_request: &str,
    filename: &str,
    kind_label: &str,
    shown_pages: u32,
    total_pages: u32,
    allow_fix: bool,
) -> String {
    let request = cap_chars(
        &one_line_keep_breaks(user_request, MAX_REQUEST_CHARS),
        MAX_REQUEST_CHARS,
    );
    let request = if request.trim().is_empty() {
        "（利用者の書式の依頼は空です。）".to_string()
    } else {
        request
    };
    let total = total_pages.max(shown_pages).max(1);
    let shown = shown_pages.max(1);
    let page_line = if shown < total {
        format!("先頭{shown}ページだけです。全{total}ページのうち、残りは送っていません。")
    } else {
        format!("全{shown}ページです。")
    };
    let fix_line = if allow_fix {
        format!(
            "違いがあるときだけ edit_office を1回呼び、このファイルの書式を直してください。filename は「{filename}」だけです。別のファイル、パス、作成者名は変えないでください。本文の意味は変えないでください。指定されていない書式は残してください。"
        )
    } else {
        "edit_office は呼ばないでください。残る違いを1行目に書いてください。".to_string()
    };
    format!(
        "利用者の書式の依頼:\n{request}\n\n\
これは、いま出力した{kind_label}「{filename}」のページ画像です。{page_line}\n\
画像に写っている範囲だけで、依頼と合っているか見てください。見る点は、用紙のサイズと向き、1ページに収める指定、フォントとサイズ、見出しと番号、表、罫線、塗り、数値や日付の表示形式、ページ番号です。\n\
画像に写っていないページや、画像から読めない指定は、分からないと書いてください。推測で一致にしないでください。\n\n\
返答の1行目は、次のどちらかにしてください。\n\
一致\n\
不一致: 違いを短く\n\n\
{fix_line}"
    )
}

pub fn user_note_no_vision(filename: &str) -> String {
    format!(
        "「{}」は、このモデルが画像を読めないため書式確認を省きました。",
        display_name(filename)
    )
}

pub fn user_note_no_render(filename: &str) -> String {
    format!(
        "「{}」は、ページ画像を作れないため書式確認を省きました。",
        display_name(filename)
    )
}

pub fn user_note_context(filename: &str) -> String {
    format!(
        "「{}」は、ページ画像がモデルのコンテキストに入らないため書式確認を省きました。",
        display_name(filename)
    )
}

pub fn user_note_failed(filename: &str) -> String {
    format!(
        "「{}」の書式確認を完了できませんでした。",
        display_name(filename)
    )
}

pub fn user_note_matched(filename: &str) -> String {
    format!(
        "「{}」を確認しました。利用者の書式の依頼と一致しています。",
        display_name(filename)
    )
}

pub fn user_note_differs(filename: &str, summary: &str, fixes: u32) -> String {
    let summary = cap_chars(&one_line(summary), 120);
    if summary.is_empty() {
        if fixes > 0 {
            format!(
                "「{}」を{fixes}回直しました。依頼と違う点が残っています。",
                display_name(filename)
            )
        } else {
            format!(
                "「{}」を確認しました。依頼と違う点が残っています。",
                display_name(filename)
            )
        }
    } else if fixes > 0 {
        format!(
            "「{}」を{fixes}回直しました。残る違い: {summary}",
            display_name(filename)
        )
    } else {
        format!(
            "「{}」を確認しました。依頼と違う点: {summary}",
            display_name(filename)
        )
    }
}

pub fn user_note_unclear(filename: &str) -> String {
    format!(
        "「{}」の画像を確認しましたが、依頼と一致するか判定できませんでした。",
        display_name(filename)
    )
}

pub fn user_note_fix_failed(filename: &str, error: &str) -> String {
    let error = safe_error_line(error);
    if error.is_empty() {
        format!(
            "「{}」を確認しました。直しは保存できませんでした。",
            display_name(filename)
        )
    } else {
        format!(
            "「{}」を確認しました。直しは保存できませんでした。{error}",
            display_name(filename)
        )
    }
}

pub async fn review_saved_office<F>(
    state: &Arc<AppState>,
    thread_id: &str,
    request_id: &str,
    user_request: &str,
    target: &OfficeTarget,
    cancel: Arc<AtomicBool>,
    vision: bool,
    on_status: F,
) -> CheckResult
where
    F: Fn(&str) + Send,
{
    let mut run = Run::new(target);
    if cancel.load(Ordering::SeqCst) {
        run.cancelled = true;
        return run.finish();
    }
    match gate(vision, office_raster::platform_can_render(), false, 0) {
        Gate::Cancelled => {
            run.cancelled = true;
            return run.finish();
        }
        Gate::SkipNoVision => {
            run.user_notice = Some(user_note_no_vision(&run.name));
            return run.finish();
        }
        Gate::SkipNoRender => {
            run.user_notice = Some(user_note_no_render(&run.name));
            return run.finish();
        }
        Gate::Review { .. } => {}
    }

    let schema = tools::edit_office_only_schema();
    let mut fixes_done = 0u32;
    let mut model_calls = 0u32;
    loop {
        if cancel.load(Ordering::SeqCst) {
            run.cancelled = true;
            return run.finish();
        }
        let Gate::Review { allow_fix } = gate(true, true, false, fixes_done) else {
            run.user_notice = Some(user_note_differs(&run.name, "", fixes_done));
            return run.finish();
        };
        on_status(STATUS_REVIEW);
        let rendered = match await_render(state, &run.name, &cancel).await {
            Wait::Cancelled => {
                run.cancelled = true;
                return run.finish();
            }
            Wait::Unavailable => {
                run.user_notice = Some(user_note_no_render(&run.name));
                return run.finish();
            }
            Wait::Ready(pages) => pages,
        };
        if cancel.load(Ordering::SeqCst) {
            run.cancelled = true;
            return run.finish();
        }
        let mut send_count = select_page_count(
            &rendered
                .jpegs
                .iter()
                .map(|jpeg| jpeg.len())
                .collect::<Vec<_>>(),
            MAX_CHECK_PAGES,
            MAX_TOTAL_JPEG_BYTES,
        );
        if send_count == 0 {
            run.user_notice = Some(user_note_no_render(&run.name));
            return run.finish();
        }
        let mut allow_fix = allow_fix && !schema.as_array().is_some_and(|items| items.is_empty());
        let mut dropped_tools = false;
        let reply = loop {
            if !allow_model_call(model_calls) {
                run.user_notice = Some(user_note_failed(&run.name));
                return run.finish();
            }
            if cancel.load(Ordering::SeqCst) {
                run.cancelled = true;
                return run.finish();
            }
            model_calls += 1;
            let prompt = review_prompt(
                user_request,
                &run.name,
                kind_label(&run.kind),
                send_count as u32,
                rendered.total_pages,
                allow_fix,
            );
            let images: Vec<VisionImage<'_>> = rendered
                .jpegs
                .iter()
                .take(send_count)
                .map(|jpeg| VisionImage {
                    mime: "image/jpeg",
                    bytes: jpeg.as_slice(),
                })
                .collect();
            let tools = if allow_fix { Some(&schema) } else { None };
            let settings = state.settings.read().clone();
            match llm::complete_vision(
                &settings,
                &prompt,
                &images,
                tools,
                if allow_fix {
                    FIX_MAX_TOKENS
                } else {
                    REPORT_MAX_TOKENS
                },
                cancel.clone(),
            )
            .await
            {
                Err(err) if llm::is_cancelled_error(&err) || cancel.load(Ordering::SeqCst) => {
                    run.cancelled = true;
                    return run.finish();
                }
                Err(err) if err == VISION_UNSUPPORTED_ERROR => {
                    run.vision_unsupported = true;
                    run.user_notice = Some(user_note_no_vision(&run.name));
                    return run.finish();
                }
                Err(err) if http_error::is_context_too_long_error(&err) => {
                    match pages_after_context_error(send_count) {
                        PagePlan::Send(next) => {
                            send_count = next;
                            continue;
                        }
                        PagePlan::Skip => {
                            run.user_notice = Some(user_note_context(&run.name));
                            return run.finish();
                        }
                    }
                }
                Err(err)
                    if http_error::is_tools_unsupported_error(&err)
                        && allow_fix
                        && !dropped_tools =>
                {
                    allow_fix = false;
                    dropped_tools = true;
                    continue;
                }
                Err(_) => {
                    run.user_notice = Some(user_note_failed(&run.name));
                    return run.finish();
                }
                Ok(reply) => break reply,
            }
        };
        if cancel.load(Ordering::SeqCst) {
            run.cancelled = true;
            return run.finish();
        }
        let verdict = parse_verdict(&reply.content);
        let calls: Vec<ModelCall> = reply
            .tool_calls
            .iter()
            .map(|call| ModelCall {
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            })
            .collect();
        let fix_indexes = accepted_fix_calls(&calls, allow_fix);
        match after_review(false, fixes_done, verdict.kind(), fix_indexes.len()) {
            AfterReview::Cancelled => {
                run.cancelled = true;
                return run.finish();
            }
            AfterReview::Matched => {
                run.user_notice = Some(user_note_matched(&run.name));
                return run.finish();
            }
            AfterReview::Report => {
                run.user_notice = Some(match verdict.kind() {
                    VerdictKind::Unclear => user_note_unclear(&run.name),
                    _ => user_note_differs(&run.name, verdict.summary(), fixes_done),
                });
                return run.finish();
            }
            AfterReview::Fix => {
                if !try_consume_fix_round(&mut fixes_done) {
                    run.user_notice =
                        Some(user_note_differs(&run.name, verdict.summary(), fixes_done));
                    return run.finish();
                }
                on_status(STATUS_FIX);
                let mut saved = false;
                let mut error_line = String::new();
                for index in fix_indexes {
                    if cancel.load(Ordering::SeqCst) {
                        run.cancelled = true;
                        return run.finish();
                    }
                    let arguments = pin_edit_args(&calls[index].arguments, &run.name);
                    let state_edit = Arc::clone(state);
                    let thread_edit = thread_id.to_string();
                    let request_edit = request_id.to_string();
                    let edited = tokio::task::spawn_blocking(move || {
                        tools::execute_tool(
                            &state_edit,
                            &thread_edit,
                            tools::TOOL_EDIT_OFFICE,
                            &arguments,
                            None,
                            false,
                            &request_edit,
                            &HashMap::new(),
                        )
                    })
                    .await;
                    if cancel.load(Ordering::SeqCst) {
                        if let Ok(exec) = &edited {
                            run.note_saved_edit(&exec.content);
                        }
                        run.cancelled = true;
                        return run.finish();
                    }
                    match edited {
                        Ok(exec) => {
                            if run.note_saved_edit(&exec.content) {
                                saved = true;
                            } else {
                                error_line = exec.content;
                            }
                        }
                        Err(_) => {
                            error_line = "直しは保存できませんでした。".into();
                        }
                    }
                }
                if !saved {
                    run.user_notice = Some(user_note_fix_failed(&run.name, &error_line));
                    return run.finish();
                }
            }
        }
    }
}

enum Wait {
    Cancelled,
    Unavailable,
    Ready(office_raster::RenderedPages),
}

async fn await_render(state: &AppState, filename: &str, cancel: &AtomicBool) -> Wait {
    let path = match create_office::output_file_path(&state.data_dir, filename) {
        Ok(path) => create_office::strip_verbatim_prefix(&path),
        Err(_) => return Wait::Unavailable,
    };
    let caps = RasterCaps {
        max_pages: MAX_CHECK_PAGES as u32,
        max_edge_px: MAX_EDGE_PX as f32,
        max_jpeg_bytes: MAX_JPEG_BYTES,
    };
    let task = tokio::task::spawn_blocking(move || office_raster::render_office_pages(&path, caps));
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Wait::Cancelled;
        }
        if task.is_finished() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    if cancel.load(Ordering::SeqCst) {
        return Wait::Cancelled;
    }
    match task.await {
        Ok(Ok(pages)) if !pages.jpegs.is_empty() => Wait::Ready(pages),
        _ => Wait::Unavailable,
    }
}

struct Run {
    original_name: String,
    kind: String,
    name: String,
    vision_unsupported: bool,
    cancelled: bool,
    user_notice: Option<String>,
}

impl Run {
    fn new(target: &OfficeTarget) -> Self {
        Self {
            original_name: target.name.clone(),
            kind: target.kind.clone(),
            name: target.name.clone(),
            vision_unsupported: false,
            cancelled: false,
            user_notice: None,
        }
    }

    fn note_saved_edit(&mut self, content: &str) -> bool {
        let Some((kind, name)) = marker_file(content) else {
            return false;
        };
        self.kind = kind;
        self.name = name;
        true
    }

    fn finish(self) -> CheckResult {
        let file_notice = if self.name != self.original_name && is_bare_office_name(&self.name) {
            Some(create_office::notice_body(&SavedOfficeFile {
                kind: self.kind,
                name: self.name,
                path: String::new(),
                notes: String::new(),
            }))
        } else {
            None
        };
        let user_notice = self.user_notice.filter(|note| !note.trim().is_empty());
        let tool_note = if self.cancelled {
            None
        } else {
            user_notice.clone()
        };
        CheckResult {
            cancelled: self.cancelled,
            vision_unsupported: self.vision_unsupported,
            user_notice: if self.cancelled { None } else { user_notice },
            file_notice,
            tool_note,
        }
    }
}

fn kind_label(kind: &str) -> &'static str {
    if kind == "docx" {
        "Word"
    } else {
        "Excel"
    }
}

fn display_name(name: &str) -> String {
    let name = name.trim();
    cap_chars(name, 60)
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn one_line_keep_breaks(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in text.chars().take(max_chars) {
        if ch == '\r' {
            continue;
        }
        if ch.is_control() && ch != '\n' && ch != '\t' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn cap_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn safe_error_line(text: &str) -> String {
    let line = one_line(text);
    if line.contains('\\') || line.contains("://") || line.contains(RENDER_UNAVAILABLE) {
        return String::new();
    }
    cap_chars(&line, 80)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_one_line(note: &str) {
        assert!(!note.contains('\n'), "{note}");
        assert!(!note.contains('\r'), "{note}");
        assert!(!note.contains("Yoshida"), "{note}");
        assert!(!note.contains("Shuhei"), "{note}");
        assert!(!note.contains("吉田"), "{note}");
        assert!(!note.contains(MARKER), "{note}");
    }

    #[test]
    fn at_most_two_fix_rounds() {
        let mut done = 0u32;
        assert!(matches!(
            gate(true, true, false, done),
            Gate::Review { allow_fix: true }
        ));
        assert_eq!(
            after_review(false, done, VerdictKind::Differ, 1),
            AfterReview::Fix
        );
        assert!(try_consume_fix_round(&mut done));
        assert_eq!(done, 1);
        assert!(matches!(
            gate(true, true, false, done),
            Gate::Review { allow_fix: true }
        ));
        assert_eq!(
            after_review(false, done, VerdictKind::Differ, 1),
            AfterReview::Fix
        );
        assert!(try_consume_fix_round(&mut done));
        assert_eq!(done, 2);
        assert!(matches!(
            gate(true, true, false, done),
            Gate::Review { allow_fix: false }
        ));
        assert!(!try_consume_fix_round(&mut done));
        assert_eq!(done, 2);
        assert_eq!(
            after_review(false, done, VerdictKind::Differ, 4),
            AfterReview::Report
        );
        assert!(!reviews_pages(Gate::SkipNoVision));
        assert!(reviews_pages(Gate::Review { allow_fix: false }));
        assert!(!allow_model_call(MAX_MODEL_CALLS_PER_FILE));
        assert!(allow_model_call(MAX_MODEL_CALLS_PER_FILE - 1));
    }

    #[test]
    fn skips_when_the_model_cannot_see_images() {
        assert_eq!(gate(false, true, false, 0), Gate::SkipNoVision);
        assert!(!reviews_pages(Gate::SkipNoVision));
        let note = user_note_no_vision("メモ.docx");
        assert_one_line(&note);
        assert!(note.contains("画像を読めない"), "{note}");
    }

    #[test]
    fn skips_when_rendering_is_unavailable() {
        assert_eq!(gate(true, false, false, 0), Gate::SkipNoRender);
        assert!(!reviews_pages(Gate::SkipNoRender));
        let note = user_note_no_render("表.xlsx");
        assert_one_line(&note);
        assert!(note.contains("ページ画像を作れない"), "{note}");
    }

    #[test]
    fn cancellation_stops_before_review_or_fix() {
        assert_eq!(gate(true, true, true, 0), Gate::Cancelled);
        assert_eq!(gate(false, false, true, 1), Gate::Cancelled);
        assert!(!reviews_pages(Gate::Cancelled));
        assert_eq!(
            after_review(true, 0, VerdictKind::Differ, 1),
            AfterReview::Cancelled
        );
        let done = 0u32;
        assert_eq!(
            after_review(true, done, VerdictKind::Differ, 1),
            AfterReview::Cancelled
        );
        assert_eq!(done, 0, "cancellation does not consume a fix round");
        let mut spent = MAX_FIX_ROUNDS;
        assert!(!try_consume_fix_round(&mut spent));
        assert_eq!(spent, MAX_FIX_ROUNDS);
    }

    #[test]
    fn a_match_does_not_fix_even_if_edit_calls_are_present() {
        assert_eq!(
            after_review(false, 0, VerdictKind::Match, 2),
            AfterReview::Matched
        );
        assert_eq!(
            after_review(false, 0, VerdictKind::Differ, 0),
            AfterReview::Report
        );
        assert_eq!(
            after_review(false, 0, VerdictKind::Unclear, 1),
            AfterReview::Fix
        );
        assert_eq!(
            after_review(false, 0, VerdictKind::Unclear, 0),
            AfterReview::Report
        );
    }

    #[test]
    fn context_overflow_drops_to_one_page_then_skips() {
        assert_eq!(pages_after_context_error(2), PagePlan::Send(1));
        assert_eq!(pages_after_context_error(1), PagePlan::Skip);
        assert_eq!(pages_after_context_error(0), PagePlan::Skip);
        let note = user_note_context("メモ.docx");
        assert_one_line(&note);
        assert!(note.contains("コンテキスト"), "{note}");
    }

    #[test]
    fn page_cap_keeps_the_byte_budget() {
        assert_eq!(select_page_count(&[40_000, 40_000, 40_000], 2, 160_000), 2);
        assert_eq!(select_page_count(&[100_000, 100_000], 2, 160_000), 1);
        assert_eq!(select_page_count(&[200_000], 2, 160_000), 1);
        assert_eq!(select_page_count(&[], 2, 160_000), 0);
        assert_eq!(MAX_CHECK_PAGES, 2);
        assert_eq!(MAX_EDGE_PX, 512);
        assert_eq!(MAX_JPEG_BYTES, 96 * 1024);
        assert_eq!(MAX_TOTAL_JPEG_BYTES, 160 * 1024);
    }

    #[test]
    fn verdict_lines() {
        assert_eq!(parse_verdict("一致\n用紙はA4です。"), Verdict::Match);
        assert_eq!(
            parse_verdict("不一致: 用紙が横です").summary(),
            "用紙が横です"
        );
        assert_eq!(
            parse_verdict("不一致：見出し番号が無い").summary(),
            "見出し番号が無い"
        );
        assert!(matches!(parse_verdict("   \n"), Verdict::Unclear));
        assert_eq!(parse_verdict("余白が広いです").summary(), "余白が広いです");
        assert_eq!(parse_verdict("一致しています").kind(), VerdictKind::Match);
    }

    #[test]
    fn pin_edit_args_stays_on_the_output_file() {
        let pinned = pin_edit_args(
            r#"{"filename":"other.docx","path":"C:\\secret\\a.docx","cite_no":3,"fresh":true,"creator":"山田","new_filename":"x.docx","page":{"paper":"A4"}}"#,
            "メモ.docx",
        );
        let value: Value = serde_json::from_str(&pinned).unwrap();
        assert_eq!(value["filename"], "メモ.docx");
        assert!(value.get("path").is_none(), "{pinned}");
        assert!(value.get("cite_no").is_none(), "{pinned}");
        assert!(value.get("fresh").is_none(), "{pinned}");
        assert!(value.get("creator").is_none(), "{pinned}");
        assert!(value.get("new_filename").is_none(), "{pinned}");
        assert_eq!(value["page"]["paper"], "A4");
        let calls = vec![
            ModelCall {
                name: "search_index".into(),
                arguments: "{}".into(),
            },
            ModelCall {
                name: "edit_office".into(),
                arguments: "{}".into(),
            },
            ModelCall {
                name: "edit_office".into(),
                arguments: "{}".into(),
            },
            ModelCall {
                name: "edit_office".into(),
                arguments: "{}".into(),
            },
            ModelCall {
                name: "edit_office".into(),
                arguments: "{}".into(),
            },
        ];
        assert_eq!(accepted_fix_calls(&calls, true), vec![1, 2, 3]);
        assert!(accepted_fix_calls(&calls, false).is_empty());
    }

    #[test]
    fn output_target_is_only_a_saved_docx_or_xlsx() {
        let saved = SavedOfficeFile {
            kind: "docx".into(),
            name: "メモ.docx".into(),
            path: r"C:\out\メモ.docx".into(),
            notes: String::new(),
        };
        assert_eq!(
            output_target("create_docx", Some(&saved), "").unwrap().name,
            "メモ.docx"
        );
        let html = SavedOfficeFile {
            kind: "html".into(),
            name: "a.html".into(),
            path: String::new(),
            notes: String::new(),
        };
        assert!(output_target("create_html", Some(&html), "").is_none());
        assert!(output_target("create_docx", None, "失敗").is_none());
        let edited =
            "出力ファイル: メモ_編集済み.docx\n[[argos-office]]\tdocx\tメモ_編集済み.docx\n";
        assert_eq!(
            output_target("edit_office", None, edited).unwrap().name,
            "メモ_編集済み.docx"
        );
        assert!(output_target(
            "edit_office",
            None,
            "指定した文字列は見つかりませんでした。"
        )
        .is_none());
        assert!(output_target(
            "edit_office",
            None,
            "[[argos-office]]\tdocx\t..\\secret.docx"
        )
        .is_none());
        let schema = tools::edit_office_only_schema();
        let names: Vec<&str> = schema
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| {
                tool.pointer("/function/name")
                    .and_then(|name| name.as_str())
            })
            .collect();
        assert_eq!(names, vec!["edit_office"]);
    }

    #[test]
    fn prompt_and_notes_call_the_user_利用者_and_stay_one_line() {
        let prompt = review_prompt("A4縦で1ページ", "メモ.docx", "Word", 1, 3, true);
        assert!(prompt.contains("利用者の書式の依頼"), "{prompt}");
        assert!(prompt.contains("メモ.docx"), "{prompt}");
        assert!(prompt.contains("先頭1ページ"), "{prompt}");
        assert!(prompt.contains("全3ページ"), "{prompt}");
        assert!(prompt.contains("edit_office"), "{prompt}");
        assert!(!prompt.contains("Yoshida"), "{prompt}");
        assert!(!prompt.contains("吉田"), "{prompt}");
        let report = review_prompt("A4", "メモ.docx", "Word", 1, 1, false);
        assert!(report.contains("edit_office は呼ばない"), "{report}");
        for note in [
            user_note_matched("メモ.docx"),
            user_note_differs("メモ.docx", "用紙が横", 2),
            user_note_differs("メモ.docx", "", 0),
            user_note_unclear("メモ.docx"),
            user_note_fix_failed("メモ.docx", r"C:\secret\a.docx を開けません"),
            user_note_failed("メモ.docx"),
        ] {
            assert_one_line(&note);
        }
        assert!(user_note_matched("メモ.docx").contains("利用者"));
        assert!(user_note_differs("メモ.docx", "用紙が横", 2).contains("残る違い"));
        assert!(!user_note_fix_failed("メモ.docx", r"C:\secret\a.docx").contains('\\'));
        let card = create_office::notice_body(&SavedOfficeFile {
            kind: "docx".into(),
            name: "メモ_編集済み.docx".into(),
            path: String::new(),
            notes: String::new(),
        });
        assert!(
            card.contains("[[argos-office]]\tdocx\tメモ_編集済み.docx"),
            "{card}"
        );
        assert!(!card.contains(":\\"), "{card}");
    }
}
