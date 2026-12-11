//! After `create_docx`, `create_xlsx`, or `edit_office` saves a file, look at
//! page images and fix formatting with `edit_office`.
//!
//! Vision is the same signal as OCR and `look_image`: the current model can
//! take an `image_url` part unless this turn already got
//! [`crate::llm::http_error::VISION_UNSUPPORTED_ERROR`], or this check's own
//! image request returns that error. There is no separate model-name list.
//!
//! Caps, so a small local context still has a chance:
//! - 2 pages, print order. Page 1 long edge 768 px, later pages 512 px
//! - 96 KiB per JPEG, 160 KiB across the images that are sent
//! - the user's request text is 2,000 characters
//! - at most 2 fix rounds, 3 `edit_office` calls in a round, 8 model calls per file
//! - a fix call asks for at most 1,200 tokens; a report-only call, 400
//! - those caps are clamped so the prompt plus `max_tokens` fits the context
//! - checker calls always disable thinking
//! - model-call time for one file stops after 90 seconds (that file is 未検証)
//! - a checker transport timeout skips later checks for the rest of the session
//!
//! If the image set still does not fit, one retry sends the first page only.
//! A further context error skips the check.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::llm::create_office::{self, SavedOfficeFile};
use crate::llm::http_error::{self, VISION_UNSUPPORTED_ERROR};
use crate::llm::office_raster::{self, RasterCaps, RENDER_UNAVAILABLE};
use crate::llm::{self, tools, VisionImage};
use crate::state::AppState;

pub const MAX_FIX_ROUNDS: u32 = 2;
pub const MAX_CHECK_PAGES: usize = 2;
pub const FIRST_EDGE_PX: u32 = 768;
pub const LATER_EDGE_PX: u32 = 512;
pub const MAX_JPEG_BYTES: u64 = 96 * 1024;
pub const MAX_TOTAL_JPEG_BYTES: usize = 160 * 1024;
pub const MAX_REQUEST_CHARS: usize = 2_000;
pub const MAX_NOTE_CHARS: usize = 180;
pub const MAX_EDITS_PER_ROUND: usize = 3;
pub const MAX_EDIT_ARG_CHARS: usize = 20_000;
pub const MAX_MODEL_CALLS_PER_FILE: u32 = 8;
pub const FIX_MAX_TOKENS: u32 = 1_200;
pub const REPORT_MAX_TOKENS: u32 = 400;
/// Accumulated checker model-call time for one file. Render and edits are not counted.
pub const CHECK_MODEL_WALL: Duration = Duration::from_secs(90);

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
    /// The reply had no verdict the checker could read.
    Unparsed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Match,
    Differ(String),
    Unclear,
    Unparsed,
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
        VerdictKind::Unclear | VerdictKind::Unparsed => AfterReview::Report,
        VerdictKind::Differ => {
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

pub fn review_max_tokens(allow_fix: bool) -> u32 {
    if allow_fix {
        FIX_MAX_TOKENS
    } else {
        REPORT_MAX_TOKENS
    }
}

/// The answer in `content` wins. Reasoning is used only when content is empty
/// or has no verdict, and then question lines and JSON drafts in a prose answer
/// are ignored.
pub fn verdict_from_parts(content: &str, reasoning: &str) -> Verdict {
    let from_content = parse_verdict(content);
    if !matches!(from_content, Verdict::Unparsed) {
        return from_content;
    }
    parse_reasoning(reasoning, content.trim().is_empty())
}

/// Text `confirm_observed` should read: the same source that supplied the verdict.
pub fn observed_text<'a>(content: &'a str, reasoning: &'a str) -> &'a str {
    if !matches!(parse_verdict(content), Verdict::Unparsed) {
        content
    } else {
        reasoning
    }
}

fn parse_reasoning(text: &str, allow_json: bool) -> Verdict {
    let prepared = prepare_verdict_text(text);
    let json = if allow_json {
        last_verdict_json(&prepared)
    } else {
        None
    };
    let line = last_line_verdict(&prepared, true);
    pick_verdict(json, line)
}

pub fn parse_verdict(text: &str) -> Verdict {
    let prepared = prepare_verdict_text(text);
    pick_verdict(
        last_verdict_json(&prepared),
        last_line_verdict(&prepared, false),
    )
}

fn pick_verdict(json: Option<(usize, Verdict)>, line: Option<(usize, Verdict)>) -> Verdict {
    match (json, line) {
        (Some((json_end, from_json)), Some((line_end, from_line))) => {
            if line_end >= json_end {
                from_line
            } else {
                from_json
            }
        }
        (Some((_, from_json)), None) => from_json,
        (None, Some((_, from_line))) => from_line,
        (None, None) => Verdict::Unparsed,
    }
}

/// Affirmative verdict lines. Negations and questions are not a match.
fn is_match_line(line: &str) -> bool {
    if mentions_negation_or_question(line) {
        return false;
    }
    let token = line.trim().trim_matches(|ch: char| {
        ch.is_ascii_punctuation() || matches!(ch, '。' | '、' | '！' | '？' | '…' | '・' | ' ')
    });
    if matches!(
        token,
        "一致" | "一致です" | "一致します" | "一致しています" | "一致しました"
    ) {
        return true;
    }
    let Some(rest) = line.trim().strip_prefix("一致") else {
        return false;
    };
    let rest = rest.trim_start();
    rest.starts_with(':') || rest.starts_with('：')
}

fn mentions_negation_or_question(line: &str) -> bool {
    line.contains("しない")
        || line.contains("しません")
        || line.contains("していない")
        || line.contains("していません")
        || line.contains("できない")
        || line.contains("確認")
        || line.contains('か')
        || line.contains('？')
        || line.contains('?')
}

pub fn clamp_review_tokens(requested: u32, context_tokens: u32, prompt: &str) -> u32 {
    let prompt_tokens = crate::llm::context::estimate_tokens(prompt) as u32;
    let room = context_tokens.saturating_sub(prompt_tokens);
    requested.min(room)
}

pub fn checker_budget_expired(elapsed: Duration) -> bool {
    elapsed >= CHECK_MODEL_WALL
}

/// Transport timeout only. An HTTP body that mentions "timeout" (such as 504) is not one.
pub fn is_checker_timeout(err: &str) -> bool {
    err == crate::llm::http_error::TIMEOUT_MESSAGE
}

/// A bare 一致 is kept only when the reply also states the page count we sent
/// and, when the first page's shape is known, its orientation.
pub fn confirm_observed(
    verdict: Verdict,
    text: &str,
    shown_pages: u32,
    landscape: Option<bool>,
) -> Verdict {
    if !matches!(verdict, Verdict::Match) {
        return verdict;
    }
    let pages_ok = stated_page_count(text) == Some(shown_pages);
    let orient_ok = match landscape {
        Some(is_landscape) => stated_landscape(text) == Some(is_landscape),
        None => true,
    };
    if pages_ok && orient_ok {
        verdict
    } else {
        Verdict::Unclear
    }
}

pub fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2usize;
    while index + 8 < bytes.len() {
        if bytes[index] != 0xFF {
            return None;
        }
        let marker = bytes[index + 1];
        if marker == 0xD8 || marker == 0xD9 {
            index += 2;
            continue;
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            index += 2;
            continue;
        }
        let len = u16::from_be_bytes([bytes[index + 2], bytes[index + 3]]) as usize;
        if len < 2 || index + 2 + len > bytes.len() {
            return None;
        }
        if matches!(marker, 0xC0 | 0xC1 | 0xC2) {
            let height = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]) as u32;
            let width = u16::from_be_bytes([bytes[index + 7], bytes[index + 8]]) as u32;
            if width == 0 || height == 0 {
                return None;
            }
            return Some((width, height));
        }
        index += 2 + len;
    }
    None
}

pub fn page_is_landscape(width: u32, height: u32) -> Option<bool> {
    if width == 0 || height == 0 {
        return None;
    }
    let width = width as f32;
    let height = height as f32;
    if width > height * 1.05 {
        Some(true)
    } else if height > width * 1.05 {
        Some(false)
    } else {
        None
    }
}

fn stated_page_count(text: &str) -> Option<u32> {
    labeled_page_count(&text.replace(['\n', '\r'], " "))
}

fn labeled_page_count(text: &str) -> Option<u32> {
    let mut last = None;
    for label in ["ページ数", "見えているページ", "page_count", "pages"] {
        let mut rest = text;
        while let Some(pos) = rest.find(label) {
            let after = &rest[pos + label.len()..];
            if let Some(value) = labeled_value(after) {
                if let Some(n) = leading_u32(value) {
                    last = Some(n);
                }
            }
            rest = &rest[pos + label.len()..];
        }
    }
    last
}

fn stated_landscape(text: &str) -> Option<bool> {
    labeled_orientation(&text.replace(['\n', '\r'], " "))
}

fn labeled_orientation(text: &str) -> Option<bool> {
    let mut last = None;
    for label in ["向き", "orientation"] {
        let mut rest = text;
        while let Some(pos) = rest.find(label) {
            let after = &rest[pos + label.len()..];
            if let Some(value) = labeled_value(after) {
                if let Some(flag) = orientation_word(value) {
                    last = Some(flag);
                }
            }
            rest = &rest[pos + label.len()..];
        }
    }
    last
}

/// A label counts only with `:` / `=` or a JSON `"key":` split.
/// Markdown emphasis and brackets between the word and the colon are ignored.
fn labeled_value(after: &str) -> Option<&str> {
    let after = skip_decor(after);
    let after = after
        .strip_prefix(':')
        .or_else(|| after.strip_prefix('：'))
        .or_else(|| after.strip_prefix('='))?;
    Some(skip_decor(after))
}

fn skip_decor(text: &str) -> &str {
    text.trim_start_matches(|ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                '*' | '_'
                    | '`'
                    | '"'
                    | '\''
                    | '「'
                    | '」'
                    | '“'
                    | '”'
                    | '【'
                    | '】'
                    | '『'
                    | '』'
                    | '（'
                    | '）'
                    | '('
                    | ')'
            )
    })
}

fn orientation_word(text: &str) -> Option<bool> {
    if text.starts_with('横') || text.starts_with("landscape") {
        Some(true)
    } else if text.starts_with('縦') || text.starts_with("portrait") {
        Some(false)
    } else {
        None
    }
}

fn leading_u32(text: &str) -> Option<u32> {
    let digits: String = text.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn prepare_verdict_text(text: &str) -> String {
    unwrap_fences(&strip_think_from_answer(text)).replace('`', "")
}

/// Drop closed think blocks and an unclosed `<think>` through the end of the text.
/// That tail is reasoning, not the answer.
fn strip_think_from_answer(text: &str) -> String {
    let open = "<think>";
    let close = "</think>";
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after = &rest[start + open.len()..];
        if let Some(end) = after.find(close) {
            rest = &after[end + close.len()..];
        } else {
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

fn unwrap_fences(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        if line.trim().starts_with("```") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn last_line_verdict(text: &str, reasoning: bool) -> Option<(usize, Verdict)> {
    let mut last = None;
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let end = offset + line.len();
        let decorated = strip_verdict_decor(line.trim());
        if !(reasoning && line_is_reasoning_noise(&decorated)) {
            if let Some(verdict) = classify_line(&decorated) {
                last = Some((end, verdict));
            }
        }
        offset = end;
    }
    last
}

fn line_is_reasoning_noise(line: &str) -> bool {
    if is_differ_verdict_line(line) {
        return false;
    }
    if line.contains("確認")
        || ends_as_question(line)
        || line.contains("しない")
        || line.contains("しません")
        || line.contains("していない")
        || line.contains("していません")
        || line.contains("できない")
    {
        return true;
    }
    let without_differ = line.replace("不一致", "");
    without_differ.contains("一致") && line.contains("不一致")
}

fn is_differ_verdict_line(line: &str) -> bool {
    let Some(pos) = line.find("不一致") else {
        return false;
    };
    let before = line[..pos].trim();
    !before.contains("一致") && before.chars().count() <= 8
}

fn ends_as_question(line: &str) -> bool {
    let line = line.trim().trim_end_matches(|ch: char| {
        matches!(
            ch,
            '。' | '、' | ' ' | '　' | '…' | '）' | ')' | '"' | '」' | '』'
        )
    });
    line.ends_with('か') || line.ends_with('？') || line.ends_with('?')
}

fn classify_line(line: &str) -> Option<Verdict> {
    if line.is_empty() || line.starts_with('{') {
        return None;
    }
    if let Some(summary) = differ_summary(line) {
        return Some(Verdict::Differ(summary));
    }
    if line.contains("判定できない") || line.contains("分からない") {
        return Some(Verdict::Unclear);
    }
    if is_match_line(line) {
        return Some(Verdict::Match);
    }
    None
}

fn last_verdict_json(text: &str) -> Option<(usize, Verdict)> {
    let bytes = text.as_bytes();
    let mut last = None;
    let mut i = 0usize;
    while i < text.len() {
        if bytes[i] == b'{' {
            if let Some(end) = json_object_end(text, i) {
                if let Ok(value) = serde_json::from_str::<Value>(&text[i..end]) {
                    if let Some(verdict) = verdict_from_json(&value) {
                        last = Some((end, verdict));
                    }
                }
                i = end.max(i + 1);
                continue;
            }
        }
        i += text[i..]
            .chars()
            .next()
            .map(|ch| ch.len_utf8())
            .unwrap_or(1);
    }
    last
}

fn json_object_end(text: &str, start: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    let mut i = start;
    while i < text.len() {
        let ch = text[i..].chars().next()?;
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
        } else if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(i + ch.len_utf8());
            }
        }
        i += ch.len_utf8();
    }
    None
}

fn verdict_from_json(value: &Value) -> Option<Verdict> {
    let obj = value.as_object()?;
    let raw = ["判定", "verdict", "結果", "result"]
        .iter()
        .find_map(|key| obj.get(*key))?;
    let text = match raw {
        Value::String(text) => text.trim().to_string(),
        Value::Bool(true) => "一致".to_string(),
        Value::Bool(false) => "不一致".to_string(),
        other => other.to_string(),
    };
    let lower = text.to_ascii_lowercase();
    if text.contains("不一致") || lower == "mismatch" || lower == "differ" || lower == "different"
    {
        return Some(Verdict::Differ(json_summary(obj)));
    }
    if text.contains("判定できない")
        || text.contains("分からない")
        || lower == "unclear"
        || lower == "unknown"
    {
        return Some(Verdict::Unclear);
    }
    if is_match_line(&text) || lower == "match" || lower == "matched" || lower == "ok" {
        return Some(Verdict::Match);
    }
    None
}

fn json_summary(obj: &serde_json::Map<String, Value>) -> String {
    for key in ["違い", "summary", "detail", "reason", "内容"] {
        if let Some(Value::String(text)) = obj.get(key) {
            let text = text.trim();
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    String::new()
}

fn differ_summary(line: &str) -> Option<String> {
    if !is_differ_verdict_line(line) {
        return None;
    }
    let pos = line.find("不一致")?;
    let rest = line[pos + "不一致".len()..]
        .trim_start()
        .trim_start_matches([':', '：', ' ', '　']);
    Some(rest.trim().to_string())
}

fn strip_verdict_decor(line: &str) -> String {
    let mut line = line.trim().replace(['*', '_', '`'], "");
    loop {
        let trimmed = line.trim().to_string();
        let next = strip_one_prefix(&trimmed);
        if next == trimmed {
            line = next;
            break;
        }
        line = next;
    }
    line = line
        .trim()
        .trim_matches(|ch: char| {
            matches!(
                ch,
                '「' | '」' | '『' | '』' | '【' | '】' | '"' | '“' | '”' | '\''
            )
        })
        .trim()
        .to_string();
    for label in ["判定", "結果", "結論", "答え", "評価"] {
        if let Some(rest) = line.strip_prefix(label) {
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：')) {
                return rest.trim().to_string();
            }
        }
    }
    line
}

fn strip_one_prefix(line: &str) -> String {
    let line = line.trim_start_matches(|ch: char| {
        matches!(ch, '#' | '*' | '_' | '-' | '>' | '・' | ' ' | '　')
    });
    if let Some(rest) = strip_enum_prefix(line) {
        return rest.to_string();
    }
    line.to_string()
}

fn strip_enum_prefix(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(|ch: char| ch.is_ascii_digit());
    if rest.len() == line.len() {
        return None;
    }
    let rest = rest.trim_start();
    if let Some(rest) = rest.strip_prefix("行目") {
        let rest = rest.trim_start();
        let rest = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：'))?;
        return Some(rest.trim_start());
    }
    let rest = rest
        .strip_prefix('.')
        .or_else(|| rest.strip_prefix(')'))
        .or_else(|| rest.strip_prefix('）'))?;
    Some(rest.trim_start())
}

impl Verdict {
    pub fn kind(&self) -> VerdictKind {
        match self {
            Self::Match => VerdictKind::Match,
            Self::Differ(_) => VerdictKind::Differ,
            Self::Unclear => VerdictKind::Unclear,
            Self::Unparsed => VerdictKind::Unparsed,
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

/// Formatting only, on the file just rendered. Text replacement and paragraph
/// or cell text are dropped so a check cannot rewrite the document.
pub fn pin_edit_args(arguments: &str, filename: &str) -> String {
    if arguments.chars().count() > MAX_EDIT_ARG_CHARS {
        return json!({ "filename": filename }).to_string();
    }
    let value: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
    let Some(obj) = value.as_object() else {
        return json!({ "filename": filename }).to_string();
    };
    let mut kept = serde_json::Map::new();
    kept.insert("filename".into(), json!(filename));
    for key in [
        "font",
        "east_asia_font",
        "size",
        "page",
        "page_number",
        "pageNumber",
    ] {
        if let Some(item) = obj.get(key) {
            if key == "page" {
                if let Some(page) = format_only_page(item) {
                    kept.insert(key.into(), page);
                }
            } else if key == "page_number" || key == "pageNumber" {
                if let Some(number) = format_only_page_number(item) {
                    kept.insert("page_number".into(), number);
                }
            } else {
                kept.insert(key.into(), item.clone());
            }
        }
    }
    if let Some(xlsx) = obj.get("xlsx").and_then(format_only_xlsx) {
        kept.insert("xlsx".into(), xlsx);
    }
    Value::Object(kept).to_string()
}

/// True when the pinned edit still changes formatting. Number formats and
/// merged cells are not formatting this check is allowed to apply.
pub fn pinned_has_change(arguments: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(arguments) else {
        return false;
    };
    value
        .as_object()
        .is_some_and(|obj| obj.keys().any(|key| key != "filename"))
}

fn format_only_page(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let mut kept = serde_json::Map::new();
    for key in [
        "paper",
        "orientation",
        "margin_mm",
        "margin_top_mm",
        "margin_bottom_mm",
        "margin_left_mm",
        "margin_right_mm",
        "chars_per_line",
        "lines_per_page",
    ] {
        if let Some(item) = obj.get(key) {
            kept.insert(key.into(), item.clone());
        }
    }
    if kept.is_empty() {
        None
    } else {
        Some(Value::Object(kept))
    }
}

fn format_only_page_number(value: &Value) -> Option<Value> {
    match value {
        Value::String(_) => Some(value.clone()),
        Value::Object(obj) => {
            let mut kept = serde_json::Map::new();
            for key in ["position", "format"] {
                if let Some(item) = obj.get(key) {
                    kept.insert(key.into(), item.clone());
                }
            }
            if kept.is_empty() {
                None
            } else {
                Some(Value::Object(kept))
            }
        }
        _ => None,
    }
}

fn format_only_xlsx(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let mut kept = serde_json::Map::new();
    for key in ["font", "size"] {
        if let Some(item) = obj.get(key) {
            kept.insert(key.into(), item.clone());
        }
    }
    if let Some(sheets) = obj.get("sheets").and_then(|item| item.as_array()) {
        let sheets: Vec<Value> = sheets.iter().filter_map(format_only_sheet).collect();
        if !sheets.is_empty() {
            kept.insert("sheets".into(), Value::Array(sheets));
        }
    }
    if kept.is_empty() {
        None
    } else {
        Some(Value::Object(kept))
    }
}

fn format_only_sheet(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let mut kept = serde_json::Map::new();
    for key in ["name", "columns", "heights", "freeze", "print"] {
        if let Some(item) = obj.get(key) {
            kept.insert(key.into(), item.clone());
        }
    }
    if let Some(cells) = obj.get("cells").and_then(|item| item.as_array()) {
        let cells: Vec<Value> = cells.iter().filter_map(format_only_cell).collect();
        if !cells.is_empty() {
            kept.insert("cells".into(), Value::Array(cells));
        }
    }
    if kept.is_empty() {
        None
    } else {
        Some(Value::Object(kept))
    }
}

fn format_only_cell(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let mut kept = serde_json::Map::new();
    for key in [
        "range", "ref", "bold", "fill", "border", "align", "valign", "wrap", "font", "size",
    ] {
        if let Some(item) = obj.get(key) {
            kept.insert(key.into(), item.clone());
        }
    }
    let has_style = [
        "bold", "fill", "border", "align", "valign", "wrap", "font", "size",
    ]
    .iter()
    .any(|key| kept.contains_key(*key));
    if !has_style {
        None
    } else {
        Some(Value::Object(kept))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckSession {
    pub vision: std::collections::BTreeSet<String>,
    pub word_down: bool,
    pub excel_down: bool,
    pub timed_out: bool,
    /// The checker model did not answer in time. Separate from an Office render timeout.
    pub checker_timed_out: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionBlock {
    None,
    Silent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFault {
    Vision,
    Word,
    Excel,
    Timeout,
    CheckerTimeout,
}

pub fn vision_session_key(base_url: &str, model: &str) -> String {
    format!(
        "{}|{}",
        crate::llm::normalize_base_url(base_url),
        model.trim()
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartPlan {
    /// The setting is off. Do not launch Office, send images, or write a note.
    Off,
    /// This session already learned the check cannot run. Stay quiet.
    Silent,
    Run,
}

pub fn start_plan(enabled: bool, block: SessionBlock) -> StartPlan {
    if !enabled {
        return StartPlan::Off;
    }
    if block == SessionBlock::Silent {
        return StartPlan::Silent;
    }
    StartPlan::Run
}

pub fn session_block(session: &CheckSession, kind: &str, vision_key: &str) -> SessionBlock {
    if session.timed_out || session.checker_timed_out || session.vision.contains(vision_key) {
        return SessionBlock::Silent;
    }
    if kind == "xlsx" && session.excel_down {
        return SessionBlock::Silent;
    }
    if kind != "xlsx" && session.word_down {
        return SessionBlock::Silent;
    }
    SessionBlock::None
}

/// `true` the first time this fault is recorded. Later calls stay quiet.
pub fn remember_fault(session: &mut CheckSession, fault: SessionFault, vision_key: &str) -> bool {
    match fault {
        SessionFault::Vision => session.vision.insert(vision_key.to_string()),
        SessionFault::Word => {
            if session.word_down {
                false
            } else {
                session.word_down = true;
                true
            }
        }
        SessionFault::Excel => {
            if session.excel_down {
                false
            } else {
                session.excel_down = true;
                true
            }
        }
        SessionFault::Timeout => {
            if session.timed_out {
                false
            } else {
                session.timed_out = true;
                true
            }
        }
        SessionFault::CheckerTimeout => {
            if session.checker_timed_out {
                false
            } else {
                session.checker_timed_out = true;
                true
            }
        }
    }
}

/// Neither Word nor Excel can render on this machine. The first call is noted.
pub fn remember_platform_down(session: &mut CheckSession) -> bool {
    let fresh = !session.word_down || !session.excel_down;
    session.word_down = true;
    session.excel_down = true;
    fresh
}

fn app_session() -> &'static std::sync::Mutex<CheckSession> {
    static SESSION: std::sync::OnceLock<std::sync::Mutex<CheckSession>> =
        std::sync::OnceLock::new();
    SESSION.get_or_init(|| std::sync::Mutex::new(CheckSession::default()))
}

fn with_session<T>(update: impl FnOnce(&mut CheckSession) -> T) -> T {
    let mut guard = app_session().lock().unwrap_or_else(|err| err.into_inner());
    update(&mut guard)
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
        "edit_office は呼ばないでください。残る違いは不一致の行に書いてください。".to_string()
    };
    format!(
        "利用者の書式の依頼:\n{request}\n\n\
これは、いま出力した{kind_label}「{filename}」のページ画像です。{page_line}\n\
画像に写っている範囲だけで見てください。見る点は、用紙の向き、1ページに収まっているか、見出しと本文の大きさの違い、表の罫線と塗り、はっきり読めるページ番号、数値や日付の表示の概要です。\n\
書体の名前や正確なポイント数は、この画像からは断定できません。読めないことは推測せず、判定できないと書いてください。推測で一致にしないでください。\n\
見えているページ数を「ページ数: N」、1ページ目の向きを「向き: 縦」または「向き: 横」と書いてください。この2つが画像と合わないときは一致と書かないでください。\n\n\
返答は短く、次の3行だけにしてください。\n\
一致\n\
ページ数: N\n\
向き: 縦\n\
違いがあるときは最初の行を「不一致: 違いを短く」にしてください。向きが横なら最後の行は「向き: 横」です。\n\n\
{fix_line}"
    )
}

pub fn user_note_timeout() -> &'static str {
    "Office の起動が時間内に終わらなかったため、この起動中は書式確認を省きます。"
}

pub fn user_note_checker_timeout() -> &'static str {
    "書式を確認するモデルが時間内に答えなかったため、この起動中は書式確認を省きます。"
}

pub fn user_note_unverified(filename: &str) -> String {
    format!(
        "「{}」は未検証です。確認用のモデル呼び出しが時間内に終わりませんでした。",
        display_name(filename)
    )
}

pub fn user_note_office_down(filename: &str, excel: bool) -> String {
    let app = if excel { "Excel" } else { "Word" };
    format!(
        "「{}」は、{app} を起動できないため書式確認を省きました。",
        display_name(filename)
    )
}

pub fn user_note_shared(filename: &str) -> String {
    format!(
        "「{}」は、Office が別の書類を開いているため書式確認を省きました。",
        display_name(filename)
    )
}

pub fn user_note_left_open(filename: &str) -> String {
    format!(
        "「{}」の確認中に Office へ別の書類が開かれたため、画面に残して終了しませんでした。",
        display_name(filename)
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

pub fn user_note_unparsed(filename: &str) -> String {
    format!(
        "「{}」の書式確認は、確認用モデルの返答を読み取れなかったため完了できませんでした。画像を読めなかった、という結果ではありません。",
        display_name(filename)
    )
}

fn remember_checker_timeout(run: &mut Run) {
    with_session(|session| {
        remember_fault(session, SessionFault::CheckerTimeout, "");
    });
    run.user_notice = Some(user_note_checker_timeout().to_string());
}

fn log_unparsed_reply(content: &str) {
    let clipped = cap_chars(&one_line(content), 120);
    eprintln!("argos: office self-check reply unparsed: {clipped}");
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
    _request_id: &str,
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
    let (enabled, vision_key) = {
        let settings = state.settings.read();
        (
            settings.office_self_check,
            vision_session_key(&settings.llm_base_url, &settings.llm_model),
        )
    };
    let block = if enabled {
        with_session(|session| session_block(session, &run.kind, &vision_key))
    } else {
        SessionBlock::None
    };
    if start_plan(enabled, block) != StartPlan::Run {
        return run.finish();
    }
    if !office_raster::platform_can_render() {
        let first = with_session(remember_platform_down);
        if first {
            run.user_notice = Some(user_note_no_render(&run.name));
        }
        return run.finish();
    }
    if !vision {
        let first =
            with_session(|session| remember_fault(session, SessionFault::Vision, &vision_key));
        if first {
            run.user_notice = Some(user_note_no_vision(&run.name));
            run.vision_unsupported = true;
        }
        return run.finish();
    }

    let schema = tools::edit_office_only_schema();
    let mut fixes_done = 0u32;
    let mut model_calls = 0u32;
    let mut model_spent = Duration::ZERO;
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
        let rendered = match await_render(state, &run.kind, &run.name, &cancel).await {
            Wait::Cancelled => {
                run.cancelled = true;
                return run.finish();
            }
            Wait::Ready(pages) => pages,
            Wait::Failed(fail) => {
                if let Some(note) = note_for_render_fail(&run.name, &run.kind, fail) {
                    run.user_notice = Some(note);
                }
                return run.finish();
            }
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
            if checker_budget_expired(model_spent) {
                run.user_notice = Some(user_note_unverified(&run.name));
                return run.finish();
            }
            let asked = review_max_tokens(allow_fix);
            let budget = clamp_review_tokens(asked, settings.llm_max_context_tokens, &prompt);
            if budget < 32 {
                run.user_notice = Some(user_note_context(&run.name));
                return run.finish();
            }
            let call_started = Instant::now();
            let call =
                llm::complete_vision(&settings, &prompt, &images, tools, budget, cancel.clone())
                    .await;
            model_spent += call_started.elapsed();
            match call {
                Err(err) if is_checker_timeout(&err) => {
                    remember_checker_timeout(&mut run);
                    return run.finish();
                }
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
        let landscape = rendered
            .jpegs
            .first()
            .and_then(|jpeg| jpeg_size(jpeg))
            .and_then(|(width, height)| page_is_landscape(width, height));
        let verdict = verdict_from_parts(&reply.content, &reply.reasoning);
        let observed = observed_text(&reply.content, &reply.reasoning);
        let verdict = confirm_observed(verdict, observed, send_count as u32, landscape);
        if matches!(verdict, Verdict::Unparsed) {
            log_unparsed_reply(&reply.content);
        }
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
                    VerdictKind::Unparsed => user_note_unparsed(&run.name),
                    VerdictKind::Unclear => user_note_unclear(&run.name),
                    _ => user_note_differs(&run.name, verdict.summary(), fixes_done),
                });
                return run.finish();
            }
            AfterReview::Fix => {
                let pinned: Vec<String> = fix_indexes
                    .iter()
                    .map(|index| pin_edit_args(&calls[*index].arguments, &run.name))
                    .collect();
                if !pinned.iter().any(|args| pinned_has_change(args)) {
                    run.user_notice =
                        Some(user_note_differs(&run.name, verdict.summary(), fixes_done));
                    return run.finish();
                }
                if !try_consume_fix_round(&mut fixes_done) {
                    run.user_notice =
                        Some(user_note_differs(&run.name, verdict.summary(), fixes_done));
                    return run.finish();
                }
                on_status(STATUS_FIX);
                let mut saved = false;
                let mut error_line = String::new();
                for arguments in pinned {
                    if !pinned_has_change(&arguments) {
                        continue;
                    }
                    if cancel.load(Ordering::SeqCst) {
                        run.cancelled = true;
                        return run.finish();
                    }
                    let state_edit = Arc::clone(state);
                    let thread_edit = thread_id.to_string();
                    let edited = tokio::task::spawn_blocking(move || {
                        let args = serde_json::from_str(&arguments).unwrap_or_else(|_| json!({}));
                        crate::office_edit::edit_checked_output(&state_edit, &thread_edit, &args)
                    })
                    .await;
                    if cancel.load(Ordering::SeqCst) {
                        if let Ok(report) = &edited {
                            run.note_saved_edit(report);
                        }
                        run.cancelled = true;
                        return run.finish();
                    }
                    match edited {
                        Ok(report) => {
                            if run.note_saved_edit(&report) {
                                saved = true;
                            } else {
                                error_line = report;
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
    Failed(office_raster::RenderFail),
    Ready(office_raster::RenderedPages),
}

fn note_for_render_fail(
    filename: &str,
    kind: &str,
    fail: office_raster::RenderFail,
) -> Option<String> {
    let excel = kind == "xlsx";
    let fault = match fail {
        office_raster::RenderFail::TimedOut => Some(SessionFault::Timeout),
        office_raster::RenderFail::WordDown => Some(SessionFault::Word),
        office_raster::RenderFail::ExcelDown => Some(SessionFault::Excel),
        office_raster::RenderFail::Shared => Some(if excel {
            SessionFault::Excel
        } else {
            SessionFault::Word
        }),
        office_raster::RenderFail::LeftOpen | office_raster::RenderFail::Unavailable => None,
    };
    let first = if let Some(fault) = fault {
        with_session(|session| remember_fault(session, fault, ""))
    } else {
        true
    };
    if !first {
        return None;
    }
    Some(match fail {
        office_raster::RenderFail::TimedOut => user_note_timeout().to_string(),
        office_raster::RenderFail::WordDown => user_note_office_down(filename, false),
        office_raster::RenderFail::ExcelDown => user_note_office_down(filename, true),
        office_raster::RenderFail::Shared => user_note_shared(filename),
        office_raster::RenderFail::LeftOpen => user_note_left_open(filename),
        office_raster::RenderFail::Unavailable => user_note_no_render(filename),
    })
}

async fn await_render(state: &AppState, kind: &str, filename: &str, cancel: &AtomicBool) -> Wait {
    let _ = kind;
    let path = match create_office::output_file_path(&state.data_dir, filename) {
        Ok(path) => create_office::strip_verbatim_prefix(&path),
        Err(_) => return Wait::Failed(office_raster::RenderFail::Unavailable),
    };
    let caps = RasterCaps {
        max_pages: MAX_CHECK_PAGES as u32,
        later_edge_px: LATER_EDGE_PX as f32,
        first_edge_px: FIRST_EDGE_PX as f32,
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
        Ok(Err(fail)) => Wait::Failed(fail),
        _ => Wait::Failed(office_raster::RenderFail::Unavailable),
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

    fn relate(&self, note: &str) -> String {
        if self.name == self.original_name {
            return note.to_string();
        }
        format!(
            "{note}「{}」はそのままです。直したファイルは「{}」です。",
            display_name(&self.original_name),
            display_name(&self.name)
        )
    }

    fn finish(self) -> CheckResult {
        let file_notice = if self.name != self.original_name && is_bare_office_name(&self.name) {
            Some(create_office::notice_body(&SavedOfficeFile {
                kind: self.kind.clone(),
                name: self.name.clone(),
                path: String::new(),
                notes: String::new(),
            }))
        } else {
            None
        };
        let user_notice = self
            .user_notice
            .as_deref()
            .map(str::trim)
            .filter(|note| !note.is_empty())
            .map(|note| self.relate(note));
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
            AfterReview::Report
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
        assert_eq!(FIRST_EDGE_PX, 768);
        assert_eq!(LATER_EDGE_PX, 512);
        assert!(FIRST_EDGE_PX > LATER_EDGE_PX);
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
        assert!(matches!(parse_verdict("   \n"), Verdict::Unparsed));
        assert_eq!(
            parse_verdict("余白が広いです").kind(),
            VerdictKind::Unparsed
        );
        assert_eq!(parse_verdict("一致しています").kind(), VerdictKind::Match);
        assert_eq!(
            parse_verdict("<think>下書き</think>\n```\n無視\n```\n判定: 一致").kind(),
            VerdictKind::Match
        );
        assert_eq!(
            parse_verdict("「はい、一致します」").kind(),
            VerdictKind::Unparsed
        );
        assert_eq!(parse_verdict("判定できない").kind(), VerdictKind::Unclear);
        let observed = "一致\nページ数: 2\n向き: 横";
        assert_eq!(
            confirm_observed(parse_verdict(observed), observed, 2, Some(true)).kind(),
            VerdictKind::Match
        );
        assert_eq!(
            confirm_observed(
                parse_verdict("一致\nページ数: 9\n向き: 横"),
                "一致\nページ数: 9\n向き: 横",
                2,
                Some(true)
            )
            .kind(),
            VerdictKind::Unclear
        );
        assert_eq!(
            confirm_observed(parse_verdict("一致"), "一致", 1, Some(false)).kind(),
            VerdictKind::Unclear
        );
        assert_eq!(review_max_tokens(true), FIX_MAX_TOKENS);
        assert_eq!(review_max_tokens(false), REPORT_MAX_TOKENS);
    }

    #[test]
    fn verdict_reads_thinking_fenced_json_and_reasoning_only() {
        let thought = "\
<think>余白と表を見ている。書体の名前は断定しない。</think>
```json
{\"判定\":\"不一致\",\"違い\":\"表がはみ出している\",\"ページ数\":1,\"向き\":\"縦\"}
```";
        assert_eq!(parse_verdict(thought).summary(), "表がはみ出している");
        let fenced = "\
説明です。
```json
{\"verdict\":\"match\",\"pages\":1,\"orientation\":\"portrait\"}
```";
        assert_eq!(parse_verdict(fenced).kind(), VerdictKind::Match);
        assert_eq!(
            confirm_observed(parse_verdict(fenced), fenced, 1, Some(false)).kind(),
            VerdictKind::Match
        );
        let reasoning =
            "<think>1ページで横。</think>\n{\"判定\":\"一致\",\"ページ数\":1,\"向き\":\"横\"}";
        let from_reason = verdict_from_parts("", reasoning);
        assert_eq!(
            confirm_observed(from_reason, reasoning, 1, Some(true)).kind(),
            VerdictKind::Match
        );
        let later = "\
{\"判定\":\"不一致\",\"違い\":\"下書き\"}
一致
ページ数: 1
向き: 縦";
        assert_eq!(parse_verdict(later).kind(), VerdictKind::Match);
        let note = user_note_unparsed("メモ.docx");
        assert_one_line(&note);
        assert!(note.contains("読み取れなかった"), "{note}");
        assert!(
            note.contains("画像を読めなかった、という結果ではありません"),
            "{note}"
        );
        assert!(!note.contains("このモデルが画像を読めない"), "{note}");
    }

    #[test]
    fn markdown_and_numbered_lines_and_differ_in_reasoning_parse() {
        let marked = "**一致**\n**ページ数**: 1\n**向き**: 縦";
        assert_eq!(
            confirm_observed(parse_verdict(marked), marked, 1, Some(false)).kind(),
            VerdictKind::Match
        );
        let numbered = "1行目: 一致\n2行目: ページ数: 1\n3行目: 向き: 縦";
        assert_eq!(
            confirm_observed(parse_verdict(numbered), numbered, 1, Some(false)).kind(),
            VerdictKind::Match
        );
        assert_eq!(parse_verdict("1. 一致").kind(), VerdictKind::Match);
        assert_eq!(
            parse_verdict("1) 不一致: 表がはみ出す").summary(),
            "表がはみ出す"
        );
        let prefixed = parse_verdict("1行目: 不一致: 余白");
        assert_eq!(prefixed.summary(), "余白");
        assert!(!prefixed.summary().contains("1行目"));
        assert_eq!(
            verdict_from_parts("", "いや、不一致: 表が分かれている").summary(),
            "表が分かれている"
        );
        assert_eq!(
            verdict_from_parts("", "判定: 不一致: 番号が無い").summary(),
            "番号が無い"
        );
    }

    #[test]
    fn match_rejects_negation_and_questions() {
        for line in [
            "一致しません",
            "一致していません",
            "一致しない",
            "一致は確認できない",
            "一致するか",
        ] {
            let text = format!("{line}\nページ数: 1\n向き: 縦");
            assert_ne!(
                confirm_observed(parse_verdict(&text), &text, 1, Some(false)).kind(),
                VerdictKind::Match,
                "{line}"
            );
        }
        for line in [
            "一致",
            "一致。",
            "一致です。",
            "一致します",
            "一致しています",
            "一致しました",
            "一致: 余白は依頼どおり",
        ] {
            assert_eq!(parse_verdict(line).kind(), VerdictKind::Match, "{line}");
        }
    }

    #[test]
    fn content_verdict_beats_reasoning_and_confirm_prefers_labels() {
        assert_eq!(
            verdict_from_parts(
                "不一致: 表がはみ出している",
                "{\"判定\":\"一致\",\"ページ数\":1,\"向き\":\"横\"}\n一致するか確認する",
            )
            .summary(),
            "表がはみ出している"
        );
        assert_eq!(
            observed_text("不一致: 表", "ページ数: 1\n向き: 横"),
            "不一致: 表"
        );
        let reasoning = "一致するか確認する\n一致または不一致\n一致\nページ数: 1\n向き: 縦";
        assert_eq!(
            verdict_from_parts("余白を見ました", reasoning).kind(),
            VerdictKind::Match
        );
        let loose = "一致\nページ数: 1\n横向きではなく縦";
        assert_ne!(
            confirm_observed(parse_verdict(loose), loose, 1, Some(true)).kind(),
            VerdictKind::Match
        );
        let labeled = "一致\nページ数: 1\n向き: 縦";
        assert_eq!(
            confirm_observed(parse_verdict(labeled), labeled, 1, Some(false)).kind(),
            VerdictKind::Match
        );
        let asked = "一致します\n1ページです\n縦向きです";
        assert_eq!(
            confirm_observed(parse_verdict(asked), asked, 1, Some(false)).kind(),
            VerdictKind::Unclear
        );
        let reasoning_differ = "一致するか確認する\n一致\n不一致: 表がはみ出している";
        assert_eq!(
            verdict_from_parts("", reasoning_differ).summary(),
            "表がはみ出している"
        );
        assert!(is_checker_timeout(crate::llm::http_error::TIMEOUT_MESSAGE));
        assert!(!is_checker_timeout(
            "LLM サーバがエラーを返しました（HTTP 504）。"
        ));
        assert!(!is_checker_timeout("Gateway Timeout"));
        assert!(!is_checker_timeout("接続できません"));
        let mut checker = CheckSession::default();
        assert!(remember_fault(
            &mut checker,
            SessionFault::CheckerTimeout,
            ""
        ));
        assert!(checker.checker_timed_out);
        assert!(!checker.timed_out);
        assert_eq!(session_block(&checker, "docx", "k"), SessionBlock::Silent);
        assert_eq!(user_note_checker_timeout().contains("モデル"), true);
        assert!(!user_note_checker_timeout().contains("Office の起動"));
        assert!(user_note_unverified("メモ.docx").contains("未検証"));
        assert!(!checker_budget_expired(Duration::from_secs(89)));
        assert!(checker_budget_expired(CHECK_MODEL_WALL));
        let prompt = "あ".repeat(1600);
        let clamped = clamp_review_tokens(4_096, 2_000, &prompt);
        assert!(clamped < 4_096, "{clamped}");
        assert!(clamped + crate::llm::context::estimate_tokens(&prompt) as u32 <= 2_000);
    }

    #[test]
    fn pin_edit_args_stays_on_the_output_file() {
        let pinned = pin_edit_args(
            r#"{"filename":"other.docx","path":"C:\\secret\\a.docx","cite_no":3,"fresh":true,"tracked":true,"creator":"山田","new_filename":"x.docx","replacements":[{"find":"甲","replace":"乙"}],"paragraphs":[{"match":"本文","text":"改ざん"}],"page":{"paper":"A4","note":"本文"},"xlsx":{"font":"游明朝","sheets":[{"name":"一覧","cells":[{"range":"A1","bold":true,"v":"金額","text":"金額"}]}]}}"#,
            "メモ.docx",
        );
        let value: Value = serde_json::from_str(&pinned).unwrap();
        assert_eq!(value["filename"], "メモ.docx");
        assert!(value.get("path").is_none(), "{pinned}");
        assert!(value.get("cite_no").is_none(), "{pinned}");
        assert!(value.get("fresh").is_none(), "{pinned}");
        assert!(value.get("tracked").is_none(), "{pinned}");
        assert!(value.get("creator").is_none(), "{pinned}");
        assert!(value.get("new_filename").is_none(), "{pinned}");
        assert!(value.get("replacements").is_none(), "{pinned}");
        assert!(value.get("paragraphs").is_none(), "{pinned}");
        assert_eq!(value["page"]["paper"], "A4");
        assert!(value["page"].get("note").is_none(), "{pinned}");
        assert_eq!(value["xlsx"]["font"], "游明朝");
        assert_eq!(value["xlsx"]["sheets"][0]["cells"][0]["bold"], true);
        assert!(
            value["xlsx"]["sheets"][0]["cells"][0].get("v").is_none(),
            "{pinned}"
        );
        assert!(
            value["xlsx"]["sheets"][0]["cells"][0].get("text").is_none(),
            "{pinned}"
        );
        let display = pin_edit_args(
            r#"{"page_number":{"position":"center","format":"dash"},"xlsx":{"sheets":[{"name":"一覧","merges":["A1:B1"],"cells":[{"range":"A1","format":"yen"},{"range":"C1","format":"date","bold":true}]}]}}"#,
            "表.xlsx",
        );
        let display: Value = serde_json::from_str(&display).unwrap();
        assert_eq!(display["page_number"]["format"], "dash");
        assert!(display["xlsx"]["sheets"][0].get("merges").is_none());
        assert_eq!(
            display["xlsx"]["sheets"][0]["cells"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(display["xlsx"]["sheets"][0]["cells"][0]
            .get("format")
            .is_none());
        assert_eq!(display["xlsx"]["sheets"][0]["cells"][0]["bold"], true);
        let numbers_only = pin_edit_args(
            r#"{"xlsx":{"sheets":[{"merges":["A1:B1"],"cells":[{"range":"A1","format":"yen"}]}]}}"#,
            "表.xlsx",
        );
        assert!(!pinned_has_change(&numbers_only), "{numbers_only}");
        assert!(pinned_has_change(&pinned));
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
        assert!(prompt.contains("ページ数"), "{prompt}");
        assert!(prompt.contains("書体の名前"), "{prompt}");
        assert!(!prompt.contains("Yoshida"), "{prompt}");
        assert!(!prompt.contains("吉田"), "{prompt}");
        let report = review_prompt("A4", "メモ.docx", "Word", 1, 1, false);
        assert!(report.contains("edit_office は呼ばない"), "{report}");
        for note in [
            user_note_matched("メモ.docx"),
            user_note_differs("メモ.docx", "用紙が横", 2),
            user_note_differs("メモ.docx", "", 0),
            user_note_unclear("メモ.docx"),
            user_note_unparsed("メモ.docx"),
            user_note_fix_failed("メモ.docx", r"C:\secret\a.docx を開けません"),
            user_note_failed("メモ.docx"),
            user_note_left_open("メモ.docx"),
            user_note_checker_timeout().to_string(),
            user_note_unverified("メモ.docx"),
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

    #[test]
    fn the_switch_off_does_no_work_and_every_save_still_triggers_when_on() {
        assert_eq!(start_plan(false, SessionBlock::None), StartPlan::Off);
        assert_eq!(start_plan(false, SessionBlock::Silent), StartPlan::Off);
        assert_eq!(start_plan(true, SessionBlock::Silent), StartPlan::Silent);
        assert_eq!(start_plan(true, SessionBlock::None), StartPlan::Run);
        let plain = SavedOfficeFile {
            kind: "docx".into(),
            name: "文書.docx".into(),
            path: String::new(),
            notes: String::new(),
        };
        assert!(output_target("create_docx", Some(&plain), "保存しました").is_some());
        let sheet = SavedOfficeFile {
            kind: "xlsx".into(),
            name: "表.xlsx".into(),
            path: String::new(),
            notes: String::new(),
        };
        assert!(output_target("create_xlsx", Some(&sheet), "").is_some());
        assert!(output_target("edit_office", None, "[[argos-office]]\txlsx\t表.xlsx").is_some());
    }

    #[test]
    fn negative_results_and_a_timeout_stay_quiet_for_the_session() {
        let mut session = CheckSession::default();
        let key = vision_session_key("http://127.0.0.1:11434", "vision");
        assert_eq!(session_block(&session, "docx", &key), SessionBlock::None);
        assert!(remember_fault(&mut session, SessionFault::Vision, &key));
        assert!(!remember_fault(&mut session, SessionFault::Vision, &key));
        assert_eq!(session_block(&session, "docx", &key), SessionBlock::Silent);
        assert_eq!(session_block(&session, "xlsx", &key), SessionBlock::Silent);
        let other = vision_session_key("http://127.0.0.1:11434", "text");
        assert_eq!(session_block(&session, "docx", &other), SessionBlock::None);

        let mut office = CheckSession::default();
        assert!(remember_fault(&mut office, SessionFault::Word, ""));
        assert_eq!(session_block(&office, "docx", &other), SessionBlock::Silent);
        assert_eq!(session_block(&office, "xlsx", &other), SessionBlock::None);
        assert!(remember_fault(&mut office, SessionFault::Excel, ""));
        assert!(!remember_fault(&mut office, SessionFault::Excel, ""));
        assert_eq!(session_block(&office, "xlsx", &other), SessionBlock::Silent);

        let mut timed = CheckSession::default();
        assert!(remember_fault(&mut timed, SessionFault::Timeout, ""));
        assert!(!remember_fault(&mut timed, SessionFault::Timeout, ""));
        assert_eq!(session_block(&timed, "docx", &other), SessionBlock::Silent);
        assert_eq!(session_block(&timed, "xlsx", &other), SessionBlock::Silent);
        assert_eq!(
            user_note_timeout(),
            "Office の起動が時間内に終わらなかったため、この起動中は書式確認を省きます。"
        );
        assert!(!user_note_timeout().contains('\n'));

        let mut platform = CheckSession::default();
        assert!(remember_platform_down(&mut platform));
        assert!(!remember_platform_down(&mut platform));
        assert_eq!(
            session_block(&platform, "docx", &other),
            SessionBlock::Silent
        );
    }
}
