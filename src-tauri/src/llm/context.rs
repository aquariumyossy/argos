//! Assemble one LLM request. A source body is sent once; older ones become stubs.

use std::collections::{HashMap, HashSet};

use crate::db::{LlmMessageRow, LlmSourceRow};

pub const PER_SOURCE_CAP: usize = 40_000;

pub const CITATION_GUIDE: &str = "\n\n出典ブロックがあるときは、その本文だけを根拠にしてください。出典にない事実は推測だと明示し、根拠箇所には [n]（出典番号）を付けてください。";
pub const IMAGE_TRANSCRIPT_NOTE: &str = "（画像の書き起こし。原本の画素ではない）";

pub const REASONING_CARRY_CAP: usize = 4_000;
/// Without real usage from the server: an ASCII digit is 1 token, other ASCII
/// is 1/3, and any other character (Japanese) is 3/4. Kept in twelfths.
const UNITS_PER_TOKEN: usize = 12;
/// Every request is kept this far inside the context limit, because the estimate
/// can run low and the server rejects a request that does not fit.
pub const ESTIMATE_SAFETY_MARGIN: f64 = 1.1;
/// In-turn tool results may take this share of the context window.
/// The allowance is reserved up front so history plus a later tool round still fit.
pub const TOOL_RESULT_BUDGET_RATIO: f64 = 0.25;
/// Share of the context window reserved for the model's reply.
pub const REPLY_HEADROOM_RATIO: f64 = 0.10;
/// User turns, counting back from the latest, whose source bodies stay in full.
pub const RECENT_USER_TURNS: usize = 2;
/// Synthetic user turn that stands in for messages a stored summary already covers.
pub const SUMMARY_TURN_ID: &str = "argos:summary";
/// Stable user text so a leading assistant turn still alternates after `system`.
pub const LEADING_ASSISTANT_USER: &str = "（直前の結果を踏まえて続けます）";
/// The summary runs once a send reaches this share of the meter denominator.
pub const SUMMARY_TRIGGER_RATIO: f64 = 0.8;
/// Oldest exchanges removed together so the next sends keep the same prefix.
pub const TRIM_EXCHANGE_BATCH: usize = 4;
/// Past user turns whose tool results become stubs advance in batches so the
/// assembled prefix stays byte-stable across consecutive sends.
pub const TOOL_STUB_USER_BATCH: usize = 2;
/// Old tool output that is not itself a cited source.
pub const OLD_TOOL_STUB: &str = "既読 （ツール結果の本文は省略しました）";
/// A single tool result longer than this may be compressed once it is two or
/// more completed user turns old and still waiting for [`tool_stub_cutoff_index`].
/// A character count, not a token estimate. The trigger is turn age plus this
/// size. Context-usage ratio and remaining token budget are not consulted.
pub const EARLY_TOOL_COMPRESS_CHARS: usize = 3_200;
/// Head kept from a long non-source tool result. Shorter than the trigger so a
/// result just over the line still shrinks, and long enough that an office
/// outline or file read still shows its start.
pub const EARLY_OLD_TOOL_HEAD_CHARS: usize = 1_600;
/// Appended after the kept head of a compressed non-source tool result.
pub const EARLY_OLD_TOOL_OMITTED: &str = "…（前のターンのツール結果。長いので後半を省略）";

fn char_units(ch: char) -> usize {
    if ch.is_ascii_digit() {
        12
    } else if ch.is_ascii() {
        4
    } else {
        9
    }
}

pub fn estimate_tokens(text: &str) -> usize {
    text.chars()
        .map(char_units)
        .sum::<usize>()
        .div_ceil(UNITS_PER_TOKEN)
}

/// Length in characters of the longest prefix estimated at `max_tokens` or less.
fn chars_within(text: &str, max_tokens: usize) -> usize {
    let budget = max_tokens.saturating_mul(UNITS_PER_TOKEN);
    let mut used = 0usize;
    text.chars()
        .take_while(|ch| {
            used = used.saturating_add(char_units(*ch));
            used <= budget
        })
        .count()
}

/// Japanese characters estimated at exactly `tokens`.
#[cfg(test)]
pub fn tokens_to_chars(tokens: usize) -> usize {
    tokens * UNITS_PER_TOKEN / char_units('あ')
}

pub fn reply_headroom_tokens(limit_tokens: usize) -> usize {
    ((limit_tokens as f64) * REPLY_HEADROOM_RATIO).floor() as usize
}

pub fn tool_result_allowance_tokens(limit_tokens: usize) -> usize {
    ((limit_tokens as f64) * TOOL_RESULT_BUDGET_RATIO).floor() as usize
}

/// Denominator of the chat meter: the context limit minus the reply reserve and the
/// tool reserve. Not the raw limit. At 120_000 this is 78_000, so 80% is 62_400.
pub fn meter_denominator(limit_tokens: usize) -> usize {
    limit_tokens
        .saturating_sub(reply_headroom_tokens(limit_tokens))
        .saturating_sub(tool_result_allowance_tokens(limit_tokens))
}

/// True when `usage_tokens` reaches 80% of [`meter_denominator`], the same line the meter draws.
pub fn summary_trigger_reached(usage_tokens: usize, limit_tokens: usize) -> bool {
    let denom = meter_denominator(limit_tokens);
    denom > 0 && (usage_tokens as f64) / (denom as f64) >= SUMMARY_TRIGGER_RATIO
}

/// Tokens of the compact JSON tool schema sent beside the messages.
pub fn tool_schema_tokens(schema: &serde_json::Value) -> usize {
    estimate_tokens(&schema.to_string())
}

/// How many tokens the messages may use, and how many of those are the in-turn tool allowance.
/// Reply and tool reserves shrink when the system prompt and this question need the room.
/// `None` when the question and the schema cannot fit even with both reserves at zero.
pub struct ContextBudget {
    pub messages: usize,
    pub tool_allowance: usize,
}

pub fn context_budget(
    limit_tokens: usize,
    schema_tokens: usize,
    required_tokens: usize,
) -> Option<ContextBudget> {
    if required_tokens.saturating_add(schema_tokens) > limit_tokens {
        return None;
    }
    let spare = limit_tokens - schema_tokens - required_tokens;
    let want_reply = reply_headroom_tokens(limit_tokens);
    let want_tools = tool_result_allowance_tokens(limit_tokens);
    let want = want_reply.saturating_add(want_tools);
    let reserve = want.min(spare);
    let tool_allowance = if want == 0 {
        0
    } else {
        reserve.saturating_mul(want_tools) / want
    };
    let reply = reserve.saturating_sub(tool_allowance);
    Some(ContextBudget {
        messages: limit_tokens - schema_tokens - reply - tool_allowance,
        tool_allowance,
    })
}

/// Largest request, in estimated tokens, that is sent into this window.
pub fn request_ceiling(window_tokens: usize) -> usize {
    (window_tokens as f64 / ESTIMATE_SAFETY_MARGIN).floor() as usize
}

/// Message ceiling for the rounds after tool results arrive: the request ceiling
/// minus the schema and the reply reserve.
pub fn followup_ceiling(
    window_tokens: usize,
    schema_tokens: usize,
    required_tokens: usize,
) -> usize {
    let limit = request_ceiling(window_tokens);
    let required = required_tokens.min(limit.saturating_sub(schema_tokens));
    match context_budget(limit, schema_tokens, required) {
        Some(split) => split.messages.saturating_add(split.tool_allowance),
        None => 0,
    }
    .max(1)
}

/// Fixed line that replaces an older source body. Citation number, file name, and
/// location stay; the text does not depend on the body.
pub fn source_stub_line(row: &LlmSourceRow) -> String {
    let name = stub_file_name(row);
    let loc = stub_location(row);
    let base = match (row.cite_no > 0, loc.is_empty()) {
        (true, false) => format!("既読 [{}] {} ({})", row.cite_no, name, loc),
        (true, true) => format!("既読 [{}] {}", row.cite_no, name),
        (false, false) => format!("既読 {} ({})", name, loc),
        (false, true) => format!("既読 {}", name),
    };
    if row.origin == "attach" {
        let n = char_len(row.body.trim());
        if n > 0 {
            return format!(
                "{base} （全{n}文字。続きは read_unit の cite_no と articles、または start と end）"
            );
        }
    }
    base
}

/// Stub kept in a conversation summary. Citation number and file name only.
pub fn summary_stub_line(row: &LlmSourceRow) -> String {
    let name = stub_file_name(row);
    if row.cite_no > 0 {
        format!("既読 [{}] {name}", row.cite_no)
    } else {
        format!("既読 {name}")
    }
}

pub fn format_source_stubs(sources: &[LlmSourceRow]) -> String {
    if sources.is_empty() {
        return String::new();
    }
    let mut out = String::from("【出典】\n");
    for source in sources {
        out.push_str(&source_stub_line(source));
        out.push_str("\n\n");
    }
    out
}

fn stub_file_name(row: &LlmSourceRow) -> String {
    let path = crate::pathutil::simplify_windows_path(row.path.trim());
    if !path.is_empty() {
        if let Some(name) = path.rsplit(['\\', '/']).find(|part| !part.is_empty()) {
            return name.to_string();
        }
    }
    let title = row.title.trim();
    if title.is_empty() {
        "添付ファイル".into()
    } else if let Some((head, _)) = title.split_once('（') {
        let head = head.trim();
        if head.is_empty() {
            title.to_string()
        } else {
            head.to_string()
        }
    } else {
        title.to_string()
    }
}

fn stub_location(row: &LlmSourceRow) -> String {
    if let Some(page) = crate::llm::transcript::parse_pdf_page_no(&row.paragraph_id) {
        return format!("{page}ページ目");
    }
    if crate::llm::grain::is_file_grain(&row.grain) {
        return String::new();
    }
    row.paragraph_id.trim().to_string()
}

/// Role and delimiters cost a few tokens per message.
pub fn turn_tokens(turn: &ChatTurn) -> usize {
    let mut total = estimate_tokens(&turn.content);
    if let Some(calls) = &turn.tool_calls {
        if let Some(arr) = calls.as_array() {
            for call in arr {
                let name = call
                    .pointer("/function/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let args = call
                    .pointer("/function/arguments")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                total += estimate_tokens(name) + estimate_tokens(args);
            }
        } else {
            total += estimate_tokens(&calls.to_string());
        }
    }
    if let Some(reasoning) = turn.reasoning.as_deref() {
        total += estimate_tokens(reasoning);
    }
    total += image_token_cost(turn);
    total + 4
}

/// A rendered page is not in the text. A full-size page is about this many tokens.
pub const PAGE_IMAGE_TOKENS: usize = 1_000;

/// Tokens for one JPEG, from its byte size. A 96 KiB page is about [`PAGE_IMAGE_TOKENS`].
/// Near-blank pages still count as at least [`PAGE_IMAGE_TOKEN_FLOOR`], so a tiny JPEG
/// is not treated as free context.
pub const PAGE_IMAGE_TOKEN_FLOOR: usize = 256;

pub fn page_image_tokens(byte_len: usize) -> usize {
    byte_len.div_ceil(96).max(PAGE_IMAGE_TOKEN_FLOOR)
}

pub fn image_token_cost(turn: &ChatTurn) -> usize {
    turn.images
        .iter()
        .map(|image| page_image_tokens(image.bytes.len()))
        .sum()
}

/// Message tokens with page images counted as zero, so a later fit does not
/// shorten tool results only to make room for those images.
pub fn tokens_ignoring_images(turns: &[ChatTurn]) -> usize {
    turns
        .iter()
        .map(|turn| turn_tokens(turn).saturating_sub(image_token_cost(turn)))
        .sum()
}

/// Tokens left under `ceiling` for the results of `pending` tool calls.
/// Reasoning is not counted: [`fit_followup_request`] clears it before a result.
pub fn tool_room(turns: &[ChatTurn], ceiling: usize, pending: usize) -> usize {
    let reasoning: usize = turns
        .iter()
        .filter_map(|turn| turn.reasoning.as_deref())
        .map(estimate_tokens)
        .sum();
    let used = tokens_ignoring_images(turns).saturating_sub(reasoning);
    ceiling.saturating_sub(used.saturating_add(pending.saturating_mul(4)))
}

pub fn silent_end_notice(finish_reason: &str) -> String {
    let reason = finish_reason.trim();
    let reason = if reason.is_empty() { "不明" } else { reason };
    format!(
        "モデルが本文も操作も返さずに終わりました（終了理由: {reason}）。もう一度送るか、指示を分けてください。"
    )
}

/// Trim one tool result to the tokens still left in the quarter-window reserve.
pub fn fit_tool_text(content: String, budget_tokens: usize, used_tokens: usize) -> String {
    let left = budget_tokens.saturating_sub(used_tokens);
    if left == 0 {
        return "（文脈の上限に達したため、この結果は省略しました）".into();
    }
    if estimate_tokens(&content) <= left {
        return content;
    }
    let note_tokens = estimate_tokens(TOOL_RESULT_TRUNCATION_NOTE);
    truncate_to_tokens(&content, left.saturating_sub(note_tokens).max(1))
}

/// Before a later tool round, keep the request inside `ceiling`.
/// `ceiling` already leaves the reply reserve: the normal headroom, or the
/// smaller one a long question required. Carried reasoning is shortened first,
/// oldest first. Tool results then take what remains.
pub fn fit_followup_request(turns: &mut [ChatTurn], ceiling: usize) {
    let ceiling = ceiling.max(1);
    // Each pass shortens or clears the oldest reasoning, so this ends without a cap.
    while turn_list_tokens(turns) > ceiling {
        let Some(idx) = turns.iter().position(|turn| {
            turn.role == "assistant"
                && turn
                    .reasoning
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty())
        }) else {
            break;
        };
        let text = turns[idx].reasoning.take().unwrap_or_default();
        let next = char_len(&text) / 2;
        if next >= 40 {
            turns[idx].reasoning = Some(cap_chars(&text, next));
        }
    }
    if turn_list_tokens(turns) <= ceiling {
        return;
    }
    // Images are capped before they are attached. Do not cut tool results
    // merely because those images make the request larger.
    if tokens_ignoring_images(turns) <= ceiling {
        return;
    }
    let non_tool: usize = turns
        .iter()
        .filter(|turn| turn.role != "tool")
        .map(turn_tokens)
        .sum();
    let room = ceiling.saturating_sub(non_tool);
    // A read_note body is the whole note. A shortened prefix looks complete, and
    // write_note replaces the entire memo, so a cut body would erase the tail.
    // Drop whole notes until the rest can fit, then give the freed room to the
    // other tool results.
    let mut guard = 0;
    while read_notes_exceed_room(turns, room) && guard < 64 {
        guard += 1;
        let Some(idx) = next_read_note_to_omit(turns) else {
            break;
        };
        turns[idx].content = READ_NOTE_OMITTED.into();
    }
    let mut originals: Vec<(usize, String)> = turns
        .iter()
        .enumerate()
        .filter(|(_, turn)| turn.role == "tool" && !is_read_note_turn(turn))
        .map(|(index, turn)| (index, turn.content.clone()))
        .collect();
    let mut guard = 0;
    loop {
        let note_cost: usize = turns
            .iter()
            .filter(|turn| is_read_note_turn(turn))
            .map(turn_tokens)
            .sum();
        fit_other_tool_results(turns, room.saturating_sub(note_cost), &originals);
        if turn_list_tokens(turns) <= ceiling || guard >= 64 {
            break;
        }
        guard += 1;
        if let Some(idx) = next_read_note_to_omit(turns) {
            turns[idx].content = READ_NOTE_OMITTED.into();
            continue;
        }
        let Some(idx) = next_other_result_to_omit(turns) else {
            break;
        };
        turns[idx].content = TOOL_RESULT_OMITTED.into();
        if let Some(slot) = originals.iter_mut().find(|(index, _)| *index == idx) {
            slot.1 = TOOL_RESULT_OMITTED.into();
        }
    }
}

/// Fit non-note tool results into `budget`, leaving each later result its floor.
fn fit_other_tool_results(turns: &mut [ChatTurn], budget: usize, originals: &[(usize, String)]) {
    for (index, content) in originals {
        turns[*index].content = content.clone();
    }
    let indexes: Vec<usize> = originals.iter().map(|(index, _)| *index).collect();
    let mut others = budget;
    for (pos, &idx) in indexes.iter().enumerate() {
        let later_floor: usize = indexes[pos + 1..]
            .iter()
            .map(|&later| other_result_floor(&turns[later]))
            .sum();
        let avail = others.saturating_sub(later_floor);
        let cost = turn_tokens(&turns[idx]);
        // A cut HTML source still says to pass it to edit_html, which would save
        // the fragment as a finished file. Refuse the whole result instead.
        if crate::llm::output_files::is_html_read_payload(&turns[idx].content) && cost > avail {
            turns[idx].content =
                if crate::llm::output_files::is_html_data_payload(&turns[idx].content) {
                    crate::llm::output_files::HTML_DATA_REFUSAL.into()
                } else {
                    crate::llm::output_files::HTML_READ_REFUSAL.into()
                };
            others = others.saturating_sub(turn_tokens(&turns[idx]));
            continue;
        }
        if cost <= avail {
            others = others.saturating_sub(cost);
            continue;
        }
        let note_tokens = estimate_tokens(TOOL_RESULT_TRUNCATION_NOTE);
        let body_budget = avail.saturating_sub(4 + note_tokens + 1).max(1);
        let truncated = truncate_to_tokens(&turns[idx].content, body_budget);
        let truncated_cost = turn_tokens(&ChatTurn::text("tool", &truncated));
        let placeholder = turn_tokens(&ChatTurn::text("tool", TOOL_RESULT_OMITTED));
        // A prefix that fits beats the original. The omission text replaces that
        // prefix only when it is shorter and still inside the remaining room.
        if truncated_cost <= avail && truncated_cost < cost {
            turns[idx].content = truncated;
        } else if placeholder < truncated_cost && placeholder <= avail {
            turns[idx].content = TOOL_RESULT_OMITTED.into();
        } else if truncated_cost < cost {
            turns[idx].content = truncated;
        }
        others = others.saturating_sub(turn_tokens(&turns[idx]));
    }
}

fn read_notes_exceed_room(turns: &[ChatTurn], room: usize) -> bool {
    let notes: usize = turns
        .iter()
        .filter(|turn| is_read_note_turn(turn))
        .map(turn_tokens)
        .sum();
    let others: usize = turns
        .iter()
        .filter(|turn| turn.role == "tool" && !is_read_note_turn(turn))
        .map(other_result_floor)
        .sum();
    notes.saturating_add(others) > room
}

/// Largest note that is still longer than the omission text. Equal sizes keep the oldest.
fn next_read_note_to_omit(turns: &[ChatTurn]) -> Option<usize> {
    let placeholder = turn_tokens(&ChatTurn::text("tool", READ_NOTE_OMITTED));
    let mut best: Option<(usize, usize)> = None;
    for (index, turn) in turns.iter().enumerate() {
        if !is_read_note_turn(turn) {
            continue;
        }
        let cost = turn_tokens(turn);
        if cost <= placeholder {
            continue;
        }
        let take = match best {
            None => true,
            Some((best_cost, best_index)) => {
                cost > best_cost || (cost == best_cost && index < best_index)
            }
        };
        if take {
            best = Some((cost, index));
        }
    }
    best.map(|(_, index)| index)
}

fn other_result_floor(turn: &ChatTurn) -> usize {
    let cost = turn_tokens(turn);
    let minimal = turn_tokens(&ChatTurn::text(
        "tool",
        &truncate_to_tokens(&turn.content, 1),
    ));
    let placeholder = turn_tokens(&ChatTurn::text("tool", TOOL_RESULT_OMITTED));
    cost.min(minimal).min(placeholder)
}

fn next_other_result_to_omit(turns: &[ChatTurn]) -> Option<usize> {
    let placeholder = turn_tokens(&ChatTurn::text("tool", TOOL_RESULT_OMITTED));
    let mut best: Option<(usize, usize)> = None;
    for (index, turn) in turns.iter().enumerate() {
        if turn.role != "tool" || is_read_note_turn(turn) {
            continue;
        }
        let cost = turn_tokens(turn);
        if cost <= placeholder {
            continue;
        }
        let take = match best {
            None => true,
            Some((best_cost, best_index)) => {
                cost > best_cost || (cost == best_cost && index < best_index)
            }
        };
        if take {
            best = Some((cost, index));
        }
    }
    best.map(|(_, index)| index)
}

fn is_read_note_turn(turn: &ChatTurn) -> bool {
    turn.role == "tool" && turn.name.as_deref() == Some(crate::llm::tools::TOOL_READ_NOTE)
}

const READ_NOTE_OMITTED: &str = "（文脈の上限に達したため、ノート本文は省略しました。全文が見えていないので write_note はできません。ノートを別のノートに分けて短くしてください。）";

pub(crate) const TOOL_RESULT_OMITTED: &str = "（文脈の上限に達したため、この結果は省略しました）";

pub(crate) const TOOL_RESULT_TRUNCATION_NOTE: &str = "\n…（長いので省略しました）";

fn truncate_to_tokens(text: &str, max_tokens: usize) -> String {
    let max_chars = chars_within(text, max_tokens);
    if char_len(text) <= max_chars {
        return text.to_string();
    }
    if text.contains("［再読］") {
        if let Some(out) = crate::llm::tools::refit_reread_text(text, max_chars) {
            return out;
        }
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str(TOOL_RESULT_TRUNCATION_NOTE);
    out
}

/// Shrink the oldest tool results once they take more than their share of the window.
pub fn cap_tool_results(turns: &mut [ChatTurn], limit_tokens: usize) {
    let budget = ((limit_tokens as f64) * TOOL_RESULT_BUDGET_RATIO).floor() as usize;
    let indexes: Vec<usize> = turns
        .iter()
        .enumerate()
        .filter(|(_, turn)| turn.role == "tool")
        .map(|(index, _)| index)
        .collect();
    let mut used: usize = indexes
        .iter()
        .map(|index| turn_tokens(&turns[*index]))
        .sum();
    if used <= budget {
        return;
    }
    for index in indexes {
        if used <= budget {
            break;
        }
        let before = turn_tokens(&turns[index]);
        if crate::llm::output_files::is_html_read_payload(&turns[index].content) {
            turns[index].content =
                if crate::llm::output_files::is_html_data_payload(&turns[index].content) {
                    crate::llm::output_files::HTML_DATA_REFUSAL.into()
                } else {
                    crate::llm::output_files::HTML_READ_REFUSAL.into()
                };
        } else {
            turns[index].content = truncate_to_tokens(&turns[index].content, 40);
        }
        let after = turn_tokens(&turns[index]);
        used = used.saturating_sub(before.saturating_sub(after));
    }
}

/// One image part on a user turn. Tool turns stay text; local servers reject
/// image parts there. These bytes are not stored in the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatImage {
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ChatTurn {
    pub role: String,
    pub content: String,
    pub name: Option<String>,
    pub tool_call_id: Option<String>,
    pub tool_calls: Option<serde_json::Value>,
    pub reasoning: Option<String>,
    pub images: Vec<ChatImage>,
}

impl ChatTurn {
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning: None,
            images: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConsumedSource {
    pub id: String,
    pub cite_no: i64,
}

#[derive(Debug, Clone, Default)]
pub struct AssembleStats {
    pub total_chars: usize,
    pub total_tokens: usize,
    pub source_chars: usize,
    pub dropped_sources: usize,
    pub truncated: bool,
    /// The latest question was left intact because cutting it was the only way to fit.
    pub question_exceeds: bool,
    pub consumed: Vec<ConsumedSource>,
}

/// The single line `format_sources` writes above a source body.
fn citation_header_line(seed: &LlmSourceRow, cite: i64, grouped_image: bool) -> String {
    let mut line = String::new();
    push_cite_prefix(&mut line, cite);
    if grouped_image {
        let title = crate::llm::transcript::file_label(&seed.path, &seed.title);
        line.push_str(&title);
        if !seed.path.trim().is_empty() && seed.path.trim() != title {
            line.push_str(" — ");
            line.push_str(seed.path.trim());
        }
        return line;
    }
    let title = if seed.title.trim().is_empty() {
        seed.path.as_str()
    } else {
        seed.title.as_str()
    };
    if seed.is_note() {
        line.push_str(title);
        line.push_str("（ノート）");
        if let Some(id) = seed.path.trim().strip_prefix("note:") {
            if !id.is_empty() {
                line.push_str(&format!(" note_id: {id}"));
            }
        }
        return line;
    }
    line.push_str(title);
    if !seed.path.trim().is_empty() && seed.path.trim() != title.trim() {
        line.push_str(" — ");
        line.push_str(seed.path.trim());
    }
    if seed.is_web() {
        line.push_str("（ウェブ）");
    } else if seed.is_remote() {
        line.push_str("（リモート）");
    }
    let pid = seed.paragraph_id.trim();
    if !pid.is_empty() && !crate::llm::grain::is_file_grain(&seed.grain) {
        line.push_str(&format!(" (paragraph_id: {pid})"));
    }
    line
}

pub(crate) fn source_header_lines(source: &LlmSourceRow) -> [String; 2] {
    [
        citation_header_line(source, source.cite_no, false),
        citation_header_line(source, source.cite_no, true),
    ]
}

/// Author lines for a docx the model may edit. Search hits stay unchanged.
fn docx_attachment_authors(seed: &LlmSourceRow) -> Option<String> {
    if !seed.origin.eq_ignore_ascii_case("attach") {
        return None;
    }
    let path = seed.path.trim();
    let ext = std::path::Path::new(path).extension()?.to_str()?;
    if !ext.eq_ignore_ascii_case("docx") {
        return None;
    }
    let authors = crate::office_edit::read_docx_authors(std::path::Path::new(path)).ok()?;
    Some(crate::office_edit::docx_author_lines(&authors))
}

fn push_cite_prefix(out: &mut String, n: i64) {
    if n > 0 {
        out.push_str(&format!("[{n}] "));
    }
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

pub(crate) fn cap_chars(s: &str, max: usize) -> String {
    if char_len(s) <= max {
        return s.to_string();
    }
    let take = max.saturating_sub(1);
    let mut out: String = s.chars().take(take).collect();
    out.push('…');
    out
}

/// Notice after a head-only attachment. `shown` is how many characters of `full`
/// were kept. `page_slice` is one OCR page, whose local offset is not the
/// multi-page transcript index.
/// Where a shortened page body sits in the full `## nページ目` transcript.
struct PageIndex {
    /// Characters before this page's body in the stored transcript.
    prefix: usize,
    /// Length of the stored transcript.
    total: usize,
}

pub(crate) fn attachment_cut_note(
    shown: usize,
    total: usize,
    next_start: usize,
    page: bool,
) -> String {
    if page {
        format!(
            "…（このページは先頭{shown}文字のみ。書き起こし全{total}文字。続きは start={next_start}、または条番号）"
        )
    } else {
        format!("…（先頭{shown}文字のみ。全{total}文字。続きは start={next_start}、または条番号）")
    }
}

fn cut_note_for(full: &str, shown: usize, page: Option<&PageIndex>) -> String {
    match page {
        Some(page) => attachment_cut_note(shown, page.total, page.prefix + shown + 1, true),
        None => attachment_cut_note(shown, char_len(full), shown + 1, false),
    }
}

/// Head of `full` that fits in `max_chars`. A cut excerpt ends with the re-read note.
/// The stored body is not modified. `page` gives stored-transcript coordinates.
pub(crate) fn attachment_excerpt(full: &str, max_chars: usize, page: Option<&PageIndex>) -> String {
    if max_chars == 0 {
        return cut_note_for(full, 0, page);
    }
    let total = char_len(full);
    if total <= max_chars {
        return full.to_string();
    }
    let mut shown = max_chars.saturating_sub(1);
    while shown > 0 {
        let note = cut_note_for(full, shown, page);
        if char_len(&note) + shown <= max_chars {
            let mut out: String = full.chars().take(shown).collect();
            out.push_str(&note);
            return out;
        }
        shown -= 1;
    }
    cut_note_for(full, 0, page)
}

fn page_index(pool: &[LlmSourceRow], id: &str) -> Option<PageIndex> {
    let row = pool.iter().find(|source| source.id == id)?;
    let page = crate::llm::transcript::parse_pdf_page_no(&row.paragraph_id)?;
    let mut siblings: Vec<&LlmSourceRow> = pool
        .iter()
        .filter(|source| {
            source.path == row.path
                && crate::llm::transcript::parse_pdf_page_no(&source.paragraph_id).is_some()
        })
        .collect();
    siblings.sort_by_key(|source| crate::llm::transcript::parse_pdf_page_no(&source.paragraph_id));
    // Same rule as `saved_visible_text`: every `pdf-page:` row counts, including a
    // blank or OCR-error page that is not injected. One real page has no heading.
    let multi = siblings.len() > 1;
    let transcript = crate::llm::transcript::transcript_body(&siblings, multi);
    let prefix = if multi {
        let needle = format!("## {page}ページ目\n\n");
        let byte = transcript.find(&needle)?;
        transcript[..byte].chars().count() + needle.chars().count()
    } else {
        0
    };
    Some(PageIndex {
        prefix,
        total: transcript.chars().count(),
    })
}

fn cite_no_of(s: &LlmSourceRow) -> i64 {
    s.cite_no
}

/// `[n]` in the assistant answer (prose, mermaid labels, code fences).
/// Markdown links `[1](url)` are not citations.
pub fn parse_cited_nos(text: &str) -> HashSet<i64> {
    let mut out = HashSet::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'[' {
            let start = i + 1;
            let mut j = start;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > start && j < b.len() && b[j] == b']' {
                if b.get(j + 1) != Some(&b'(') {
                    if let Ok(n) = std::str::from_utf8(&b[start..j])
                        .unwrap_or("")
                        .parse::<i64>()
                    {
                        if n > 0 {
                            out.insert(n);
                        }
                    }
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Keep only sources whose cite number appears as `[n]` in `answer`.
pub fn consumed_cited_in_answer(consumed: &[(String, i64)], answer: &str) -> Vec<(String, i64)> {
    let nos = parse_cited_nos(answer);
    consumed
        .iter()
        .filter(|(_, n)| nos.contains(n))
        .cloned()
        .collect()
}

/// `[n]` in `answer` matched against every source in the thread, including ones
/// cited on an earlier turn and not consumed again.
pub fn thread_sources_cited_in_answer(
    sources: &[LlmSourceRow],
    answer: &str,
) -> Vec<(String, i64)> {
    let nos = parse_cited_nos(answer);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for source in sources.iter().filter(|source| !source.is_candidate()) {
        if source.cite_no > 0 && nos.contains(&source.cite_no) && seen.insert(source.id.clone()) {
            out.push((source.id.clone(), source.cite_no));
        }
    }
    out
}

pub const FINAL_CITE_HINT: &str =
    "使った出典にだけ [n] を付けて答えてください。使っていない番号は本文に並べないでください。";
/// First sentence of the page-image user turn. It is not a question the user typed.
pub const PAGE_IMAGE_PREFIX: &str = "これは、いま保存したファイルのページ画像です。";

pub const STOP_TOOLS_HINT: &str =
    "ツールはこれ以上使わず、これまでに得た出典だけで答えてください。";
pub const PHANTOM_CITE_HINT: &str =
    "存在しない出典番号があります。実際にツールで裏を取るか、出典がないと明示して書き直してください。";
/// Same retry when tools are already off. Asking for a tool call here makes some models
/// emit `<tool_call>` text, which is stripped and leaves an empty reply.
pub const PHANTOM_CITE_HINT_NO_TOOLS: &str =
    "存在しない出典番号があります。ツールは使えません。出典がないと明示して書き直してください。";

/// True when the answer cites `[n]` that is not among this thread's sources.
pub fn answer_has_phantom_cites(answer: &str, sources: &[LlmSourceRow]) -> bool {
    let cited = parse_cited_nos(answer);
    if cited.is_empty() {
        return false;
    }
    let known: HashSet<i64> = sources
        .iter()
        .filter(|source| !source.is_candidate())
        .map(cite_no_of)
        .filter(|n| *n > 0)
        .collect();
    cited.iter().any(|n| !known.contains(n))
}

/// Rows from this turn's tool/attach consume list, in cite-number order.
pub fn sources_for_consumed(all: &[LlmSourceRow], consumed: &[(String, i64)]) -> Vec<LlmSourceRow> {
    let mut nos = HashMap::new();
    for (id, n) in consumed {
        nos.entry(id.clone()).or_insert(*n);
    }
    let mut rows: Vec<LlmSourceRow> = all
        .iter()
        .filter(|s| nos.contains_key(&s.id))
        .cloned()
        .collect();
    rows.sort_by_key(|s| {
        nos.get(&s.id)
            .copied()
            .filter(|n| *n > 0)
            .unwrap_or(s.cite_no)
    });
    rows
}

/// User turn that makes this-turn hits look like an attached 出典 block.
pub fn final_source_turn(sources: &[LlmSourceRow], stop_tools: bool) -> Option<ChatTurn> {
    compose_final_turn(sources, stop_tools, false)
}

/// `cite_hint` adds [`FINAL_CITE_HINT`] even when `sources` is empty, so a request
/// that already holds its source bodies still tells the model to cite them.
pub fn compose_final_turn(
    sources: &[LlmSourceRow],
    stop_tools: bool,
    cite_hint: bool,
) -> Option<ChatTurn> {
    let block = format_sources(sources);
    if block.is_empty() && !stop_tools && !cite_hint {
        return None;
    }
    let mut content = block;
    if !content.is_empty() || cite_hint {
        content.push_str(FINAL_CITE_HINT);
        content.push('\n');
    }
    if stop_tools {
        content.push_str(STOP_TOOLS_HINT);
    }
    if content.is_empty() {
        return None;
    }
    Some(ChatTurn::text("user", content))
}

pub fn format_sources(sources: &[LlmSourceRow]) -> String {
    format_sources_with_pool(sources, sources)
}

/// Like [`format_sources`], but `pool` is the pre-trim set used to detect omitted pages.
pub fn format_sources_with_pool(shown: &[LlmSourceRow], pool: &[LlmSourceRow]) -> String {
    if shown.is_empty() {
        return String::new();
    }
    let mut out = String::from("【出典】\n");
    for unit in crate::llm::transcript::walk_format_units(shown) {
        let seed = unit[0];
        if seed.is_image() && crate::llm::transcript::image_group_key(seed).is_some() {
            let n = crate::llm::transcript::group_cite_no(&unit);
            out.push_str(&citation_header_line(seed, n, true));
            out.push('\n');
            out.push_str(IMAGE_TRANSCRIPT_NOTE);
            out.push('\n');
            if let Some(note) = crate::llm::transcript::omission_note(&unit, pool) {
                out.push_str(&note);
                out.push('\n');
            }
            let multi = unit.len() > 1;
            out.push_str(&crate::llm::transcript::transcript_body(&unit, multi));
            out.push_str("\n\n");
            continue;
        }

        let n = cite_no_of(seed);
        out.push_str(&citation_header_line(seed, n, false));
        out.push('\n');
        if let Some(lines) = docx_attachment_authors(seed) {
            out.push_str(&lines);
            out.push('\n');
        }
        if seed.is_image() {
            out.push_str(IMAGE_TRANSCRIPT_NOTE);
            out.push('\n');
        }
        out.push_str(seed.body.trim());
        out.push_str("\n\n");
    }
    out
}

fn wrap_user(sources_block: &str, question: &str) -> String {
    if sources_block.is_empty() {
        return question.to_string();
    }
    format!("{sources_block}【質問】\n{question}")
}

fn turns_chars(turns: &[ChatTurn]) -> usize {
    turns
        .iter()
        .map(|t| char_len(&t.content) + char_len(&t.role) + 8)
        .sum()
}

fn select_sources(
    sources: &[LlmSourceRow],
    pool: &[LlmSourceRow],
    budget: usize,
    pending_ids: &HashSet<String>,
    ledger: &[LlmSourceRow],
    precise: bool,
) -> (Vec<LlmSourceRow>, usize, bool) {
    let original = sources.len();
    let mut rows: Vec<LlmSourceRow> = sources
        .iter()
        .map(|s| {
            let mut c = s.clone();
            if !crate::llm::grain::is_file_grain(&c.grain) {
                c.body = cap_chars(s.body.trim(), PER_SOURCE_CAP);
            } else {
                c.body = s.body.trim().to_string();
            }
            c
        })
        .collect();

    let over =
        |rows: &[LlmSourceRow]| estimate_tokens(&format_sources_with_pool(rows, pool)) > budget;
    let is_protected = |s: &LlmSourceRow| pending_ids.contains(&s.id) && s.origin == "attach";

    while over(&rows) {
        let droppable: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                !is_protected(s)
                    && s.origin != "attach"
                    && !crate::llm::grain::is_file_grain(&s.grain)
            })
            .map(|(i, _)| i)
            .collect();
        if droppable.is_empty() || (precise && droppable.len() == 1) {
            break;
        }
        let idx = droppable
            .into_iter()
            .min_by_key(|i| rows[*i].sort_order)
            .unwrap();
        rows.remove(idx);
    }

    while over(&rows) && !rows.is_empty() {
        let idx = rows
            .iter()
            .enumerate()
            .filter(|(_, s)| !is_protected(s))
            .max_by_key(|(_, s)| char_len(&s.body))
            .or_else(|| {
                rows.iter()
                    .enumerate()
                    .max_by_key(|(_, s)| char_len(&s.body))
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        let next = char_len(&rows[idx].body) / 2;
        let pending_attach = pending_ids.contains(&rows[idx].id) && rows[idx].origin == "attach";
        if precise || pending_attach {
            let before = rows[idx].body.clone();
            fit_pending_prefix(&mut rows, idx, pool, budget, ledger);
            let empty_stub = rows[idx].body.trim().is_empty()
                && rows[idx].origin != "attach"
                && !crate::llm::grain::is_file_grain(&rows[idx].grain);
            if empty_stub {
                rows.remove(idx);
                continue;
            }
            if rows[idx].body == before {
                break;
            }
        } else if next < 400 {
            rows.remove(idx);
        } else if rows[idx].origin == "attach" {
            let id = rows[idx].id.clone();
            let full = sources
                .iter()
                .find(|source| source.id == id)
                .map(|source| source.body.trim().to_string())
                .unwrap_or_else(|| rows[idx].body.clone());
            let page = page_index(ledger, &id);
            rows[idx].body = attachment_excerpt(&full, next, page.as_ref());
        } else {
            rows[idx].body = cap_chars(&rows[idx].body, next);
        }
    }

    drop_empty_image_pages(&mut rows);
    let dropped = original.saturating_sub(rows.len());
    let truncated = dropped > 0
        || rows.iter().any(|s| {
            sources
                .iter()
                .find(|o| o.id == s.id)
                .is_some_and(|o| char_len(o.body.trim()) > char_len(&s.body))
        });
    (rows, dropped, truncated)
}

/// Longest body prefix that keeps the rendered block inside `budget`.
/// An empty body leaves the citation header. The row itself stays.
fn fit_pending_prefix(
    rows: &mut [LlmSourceRow],
    idx: usize,
    pool: &[LlmSourceRow],
    budget: usize,
    ledger: &[LlmSourceRow],
) {
    let full = rows[idx].body.clone();
    let page = page_index(ledger, &rows[idx].id);
    let mut lo = 0usize;
    let mut hi = char_len(&full);
    let mut best = 0usize;
    loop {
        let mid = lo + (hi - lo) / 2;
        rows[idx].body = if mid == 0 {
            empty_attachment_body(&full, page.as_ref())
        } else {
            attachment_excerpt(&full, mid, page.as_ref())
        };
        let fits = estimate_tokens(&format_sources_with_pool(rows, pool)) <= budget;
        if fits {
            best = mid;
            if mid == hi {
                break;
            }
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
        if lo > hi {
            break;
        }
    }
    rows[idx].body = if best == 0 {
        empty_attachment_body(&full, page.as_ref())
    } else {
        attachment_excerpt(&full, best, page.as_ref())
    };
}

/// A text attachment cut to nothing still says how to read on. An empty scan
/// page stays empty so the group can omit it.
fn empty_attachment_body(full: &str, page: Option<&PageIndex>) -> String {
    if full.trim().is_empty() || page.is_some() {
        String::new()
    } else {
        cut_note_for(full, 0, None)
    }
}

/// Tokens to take from the tool reserve so a pending attachment still has a short excerpt.
/// Zero when the message budget already holds that excerpt.
pub fn pending_attachment_borrow(
    system: &str,
    question: &str,
    sources: &[LlmSourceRow],
    message_budget: usize,
) -> usize {
    let mut excerpt: Vec<LlmSourceRow> = sources
        .iter()
        .filter(|source| source.is_pending() && source.origin == "attach" && source.is_injectable())
        .cloned()
        .collect();
    if excerpt.is_empty() {
        return 0;
    }
    for row in &mut excerpt {
        row.body = cap_chars(row.body.trim(), 400);
    }
    prompt_tokens_with_sources(system, question, &excerpt).saturating_sub(message_budget)
}

fn prompt_tokens_with_sources(system: &str, question: &str, sources: &[LlmSourceRow]) -> usize {
    let mut sys = system.trim().to_string();
    if !sources.is_empty() && !sys.contains("[n]") {
        sys.push_str(CITATION_GUIDE);
    }
    let sys_tokens = if sys.is_empty() {
        0
    } else {
        turn_tokens(&ChatTurn::text("system", sys))
    };
    let user = wrap_user(&format_sources_with_pool(sources, sources), question);
    sys_tokens + turn_tokens(&ChatTurn::text("user", user))
}

#[derive(Clone)]
struct BuiltTurn {
    turn: ChatTurn,
    /// Sources rendered on this turn right now. Refit may drop or shorten them.
    sources: Vec<LlmSourceRow>,
    /// Sources attached before fitting, so a later trim can put them back.
    original_sources: Vec<LlmSourceRow>,
    /// User text without the 出典 block, so a later stub can be rendered again.
    question: String,
    message_id: String,
    /// Tool text before cite-dedupe. Restored when the user excerpt no longer has it.
    tool_backup: Option<String>,
    /// Stored conversation summary as its own turn. Not a real user turn.
    summary: bool,
    /// Mid-loop or unapplied steer. Replayed, but not its own completed user turn.
    steer: bool,
    /// This turn holds the injected summary block, either alone or merged into a user.
    carries_summary: bool,
}

/// Stand-in used only by the meter when the composer is empty.
/// One character, so the recent-turn window matches a real send.
pub const METER_PLACEHOLDER_QUESTION: &str = "。";

/// Question the meter pretends will be sent. An empty composer still counts as one new turn.
pub fn meter_question(draft: &str) -> &str {
    let text = draft.trim();
    if text.is_empty() {
        METER_PLACEHOLDER_QUESTION
    } else {
        text
    }
}

/// Tokens the next request spends, including the system prompt and the tool schema.
/// `assemble_turns` applies age stubs, cited-body dedupe, tool-call name and
/// arguments, and trimming at `message_budget`. An empty draft still appends
/// [`METER_PLACEHOLDER_QUESTION`], so the recent window matches a real send.
/// The system turn is the prompt that would be sent, including parts added for
/// this chat (citation guide, folder scope, and tool lines). Per-turn hints sit
/// on the latest user turn, not in the system prefix. Reply headroom and
/// the tool-result allowance are not included. Callers that have a stored
/// summary pass history already folded by `prepare_model_history`.
pub fn meter_usage_tokens(
    system: &str,
    sources: &[LlmSourceRow],
    history: &[LlmMessageRow],
    draft: &str,
    schema_tokens: usize,
    message_budget: usize,
) -> usize {
    meter_usage_tokens_with_suffix(
        system,
        sources,
        history,
        draft,
        schema_tokens,
        message_budget,
        "",
    )
}

/// Same count as [`meter_usage_tokens`], plus per-turn hints on the latest user turn.
pub fn meter_usage_tokens_with_suffix(
    system: &str,
    sources: &[LlmSourceRow],
    history: &[LlmMessageRow],
    draft: &str,
    schema_tokens: usize,
    message_budget: usize,
    user_suffix: &str,
) -> usize {
    let history = history_including_draft(history, draft);
    let (turns, _) = assemble_turns_with_suffix(
        system,
        sources,
        &history,
        message_budget.max(1),
        user_suffix,
    );
    meter_request_tokens(&turns, schema_tokens)
}

/// Join a user question and the per-turn hints that must not enter the system prefix.
pub fn with_turn_hints(question: &str, suffix: &str) -> String {
    let suffix = suffix.trim();
    if suffix.is_empty() {
        return question.to_string();
    }
    if question.is_empty() {
        return suffix.to_string();
    }
    if question.ends_with('\n') {
        format!("{question}{suffix}")
    } else {
        format!("{question}\n{suffix}")
    }
}

/// Assembled turns plus the tool schema. The system prompt is included.
pub(crate) fn meter_request_tokens(turns: &[ChatTurn], schema_tokens: usize) -> usize {
    turns.iter().map(turn_tokens).sum::<usize>() + schema_tokens
}

/// Replay and tool-schema tokens for a history that already contains the question.
/// The system prompt is left out. The summary gate uses this, so a longer
/// instruction does not by itself fold the thread. The chat meter is
/// [`meter_usage_tokens`], which counts that prompt.
pub fn sent_usage_tokens(
    system: &str,
    sources: &[LlmSourceRow],
    history: &[LlmMessageRow],
    schema_tokens: usize,
    message_budget: usize,
) -> usize {
    sent_usage_tokens_with_suffix(system, sources, history, schema_tokens, message_budget, "")
}

/// Same count as [`sent_usage_tokens`], plus per-turn hints on the latest user turn.
pub fn sent_usage_tokens_with_suffix(
    system: &str,
    sources: &[LlmSourceRow],
    history: &[LlmMessageRow],
    schema_tokens: usize,
    message_budget: usize,
    user_suffix: &str,
) -> usize {
    let (turns, _) =
        assemble_turns_with_suffix(system, sources, history, message_budget.max(1), user_suffix);
    let sent: usize = turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(turn_tokens)
        .sum();
    sent + schema_tokens
}

fn history_including_draft(history: &[LlmMessageRow], draft: &str) -> Vec<LlmMessageRow> {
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

/// Build the message list sent to the model.
/// Pending sources (empty `injected_user_message_id`) attach to the latest user turn.
/// Already-consumed sources attach only to the user message that first read them.
///
/// When the request is over budget, old exchanges are dropped before source bodies.
/// Sources outside the recent window are then sent as stubs. A body that is already
/// on a user turn is removed from earlier tool results.
///
/// A turn with [`SUMMARY_TURN_ID`] replaces the messages the summary covers. It is
/// not a user turn for the recent window, for dropping old exchanges, or for the
/// must-fit check. Sources that belonged to the covered messages are stub lines.
pub fn assemble_turns(
    system: &str,
    sources: &[LlmSourceRow],
    history: &[LlmMessageRow],
    max_tokens: usize,
) -> (Vec<ChatTurn>, AssembleStats) {
    assemble_turns_with_suffix(system, sources, history, max_tokens, "")
}

/// Same assembly as [`assemble_turns`], with this send's hints on the latest user message.
/// The suffix is part of that turn before trimming, so the budget, `question_exceeds`,
/// and `total_tokens` all count it. The latest user is the last replayed row whose
/// role is `user` and whose id is not [`SUMMARY_TURN_ID`].
pub fn assemble_turns_with_suffix(
    system: &str,
    sources: &[LlmSourceRow],
    history: &[LlmMessageRow],
    max_tokens: usize,
    user_suffix: &str,
) -> (Vec<ChatTurn>, AssembleStats) {
    let injectable: Vec<LlmSourceRow> = sources
        .iter()
        .filter(|s| s.is_injectable())
        .cloned()
        .collect();
    let pool = &injectable;
    let max_tokens = max_tokens.max(1);
    let pending_ids: HashSet<String> = pool
        .iter()
        .filter(|s| s.is_pending())
        .map(|s| s.id.clone())
        .collect();

    let mut sys = system.trim().to_string();
    if !pool.is_empty() && !sys.contains("[n]") {
        sys.push_str(CITATION_GUIDE);
    }

    let hist: Vec<&LlmMessageRow> = history.iter().filter(|m| message_is_replayed(m)).collect();

    let mut kept: Vec<LlmSourceRow> = pool
        .iter()
        .map(|s| {
            let mut c = s.clone();
            if !crate::llm::grain::is_file_grain(&c.grain) {
                c.body = cap_chars(s.body.trim(), PER_SOURCE_CAP);
            } else {
                c.body = s.body.trim().to_string();
            }
            c
        })
        .collect();
    crate::llm::transcript::assign_group_cites(&mut kept, pool);

    let latest_user_id = hist
        .iter()
        .rev()
        .find(|m| m.role == "user" && m.id != SUMMARY_TURN_ID)
        .map(|m| m.id.as_str());

    let mut built: Vec<BuiltTurn> = Vec::new();
    if !sys.is_empty() {
        built.push(BuiltTurn {
            turn: ChatTurn::text("system", sys),
            sources: Vec::new(),
            original_sources: Vec::new(),
            question: String::new(),
            message_id: String::new(),
            tool_backup: None,
            summary: false,
            steer: false,
            carries_summary: false,
        });
    }

    for m in &hist {
        let summary = m.id == SUMMARY_TURN_ID;
        let carries_summary = summary || m.carries_summary;
        let merged = carries_summary && !summary && m.role == "user";
        let (summary_block, user_text) = if merged {
            crate::llm::summary::split_merged_user(&m.content)
        } else {
            (String::new(), String::new())
        };
        let mut turn = history_turn(m);
        let mut question = if summary || m.role != "user" {
            String::new()
        } else if merged {
            user_text.clone()
        } else {
            m.content.clone()
        };
        // Stamp every real user turn from its stored send time so a later replay
        // of this message is byte-identical and the KV cache prefix still matches.
        if !summary && m.role == "user" {
            question = crate::llm::tools::with_user_send_stamp(&question, m.created_at);
        }
        let hint_latest_user = !summary
            && m.role == "user"
            && latest_user_id == Some(m.id.as_str())
            && !user_suffix.trim().is_empty();
        if hint_latest_user {
            question = with_turn_hints(&question, user_suffix);
        }
        let mut attached = if summary {
            covered_sources(&kept, &hist)
        } else if m.role == "user" {
            kept.iter()
                .filter(|s| {
                    if pending_ids.contains(&s.id) {
                        latest_user_id == Some(m.id.as_str())
                    } else {
                        s.injected_user_message_id == m.id
                    }
                })
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        if summary {
            // The stub line is what is sent. Drop the body so a later refit cannot put it back.
            for source in &mut attached {
                source.body.clear();
            }
            append_summary_stubs(&mut turn.content, &attached);
        } else if merged {
            let user_part = if attached.is_empty() {
                question.clone()
            } else {
                render_user_content(&question, &attached, pool, false)
            };
            turn.content = if user_part.trim().is_empty() {
                summary_block
            } else {
                format!("{summary_block}\n\n{user_part}")
            };
            let mut orphans = covered_sources(&kept, &hist);
            for source in &mut orphans {
                source.body.clear();
            }
            append_summary_stubs(&mut turn.content, &orphans);
            attached.extend(orphans);
        } else if !attached.is_empty() {
            turn.content = render_user_content(&question, &attached, pool, false);
        } else if m.role == "user" && !summary {
            // Keep the stamped question even when this turn has no sources or hints.
            turn.content = question.clone();
        }
        let tool_backup = if m.role == "tool" {
            Some(m.content.clone())
        } else {
            None
        };
        built.push(BuiltTurn {
            turn,
            original_sources: if summary {
                Vec::new()
            } else {
                attached.clone()
            },
            sources: attached,
            question,
            message_id: m.id.clone(),
            tool_backup,
            summary,
            steer: m.role == "user" && is_steer_kind(&m.kind),
            carries_summary,
        });
    }

    // Stub first so trim measures the text that will actually be sent. A tool entry
    // whose cite is already on a user turn loses its body. A recent tool read keeps
    // the body when the older owner was stubbed.
    apply_age_stubs(&mut built, pool);
    let full = full_sources_on_recent_turns(&built);
    dedupe_tool_bodies(&mut built, &full);
    // Large results from two or more completed turns ago, still waiting for the
    // batch stub cutoff, shrink now. Search/read uses the same 既読 stub the
    // cutoff will write later, so the prefix stays byte-stable.
    apply_early_large_tool_compression(&mut built, pool);

    let covered = covered_sources(&kept, &hist);
    let carried_summary = carried_summary(&built, &covered);
    let mut truncated = false;
    // Keep the last two user turns while they fit. If a recent source is what
    // overflows, shorten it before dropping the previous question and answer.
    trim_keeping(&mut built, max_tokens, RECENT_USER_TURNS, &mut truncated);
    if tokens_of(&built) > max_tokens
        && refit_sources(
            &mut built,
            pool,
            max_tokens,
            &pending_ids,
            sources,
            carried_summary.as_ref(),
        )
    {
        truncated = true;
    }
    if tokens_of(&built) > max_tokens
        && shrink_recent_sources(&mut built, pool, max_tokens, sources)
    {
        truncated = true;
    }
    if tokens_of(&built) > max_tokens {
        trim_keeping(&mut built, max_tokens, 1, &mut truncated);
    }
    if tokens_of(&built) > max_tokens
        && refit_sources(
            &mut built,
            pool,
            max_tokens,
            &pending_ids,
            sources,
            carried_summary.as_ref(),
        )
    {
        truncated = true;
    }
    if tokens_of(&built) > max_tokens {
        trim_keeping(&mut built, max_tokens, 1, &mut truncated);
    }
    if tokens_of(&built) > max_tokens && force_under_budget(&mut built, max_tokens) {
        truncated = true;
    }
    // The first refit can drop a pending attachment while an older exchange is
    // still protected. Put the original sources back into the room that trim freed.
    if refit_freed_budget(
        &mut built,
        pool,
        max_tokens,
        &pending_ids,
        sources,
        carried_summary.as_ref(),
    ) {
        truncated = true;
    }
    if restore_recent_rereads(&mut built, max_tokens) {
        truncated = true;
    }
    // Put the summary back on the first kept user, then merge every adjacent
    // user pair so the request alternates. If the disclaimer and 既読 lines
    // still do not fit, drop them from this request. Nothing here is saved.
    if normalize_summary_placement(&mut built, carried_summary.as_ref(), max_tokens) {
        truncated = true;
    }
    // Routine results are stored as assistant rows with no preceding user row.
    // Strict chat templates reject consecutive assistant turns and an assistant
    // right after system, so the outgoing request is normalized here. The stored
    // messages stay unchanged.
    normalize_role_alternation(&mut built);
    // Only the system prompt and the typed question (plus the 【質問】 wrapper) can
    // refuse the send. Attachments are truncated. Earlier turns are dropped only
    // after recent source bodies have been shortened.
    let question_exceeds = must_fit_tokens(&built) > max_tokens;
    append_office_outlines(&mut built, max_tokens);

    let shown_ids: HashSet<String> = built
        .iter()
        .flat_map(|row| row.sources.iter().map(|s| s.id.clone()))
        .collect();
    let dropped_sources = pool.len().saturating_sub(shown_ids.len());
    let mut consumed = Vec::new();
    let mut seen_consumed = HashSet::new();
    for source in built.iter().flat_map(|row| row.sources.iter()) {
        if pending_ids.contains(&source.id) && seen_consumed.insert(source.id.clone()) {
            consumed.push(ConsumedSource {
                id: source.id.clone(),
                cite_no: source.cite_no,
            });
        }
    }
    let summary_source_ids: HashSet<String> = built
        .iter()
        .filter(|row| row.summary)
        .flat_map(|row| row.sources.iter().map(|s| s.id.clone()))
        .collect();
    // Covered sources ride along on the merged user turn as empty-body stubs.
    let merged_stub_ids: HashSet<String> = built
        .iter()
        .filter(|row| row.carries_summary && !row.summary)
        .flat_map(|row| {
            row.sources
                .iter()
                .filter(|source| source.body.trim().is_empty())
                .map(|source| source.id.clone())
        })
        .collect();
    let shown: Vec<LlmSourceRow> = built
        .iter()
        .filter(|row| !row.summary)
        .flat_map(|row| row.sources.iter().cloned())
        .collect();
    let source_chars = char_len(&format_sources_with_pool(&shown, pool));
    let shortened = shown.iter().any(|s| {
        if summary_source_ids.contains(&s.id) || merged_stub_ids.contains(&s.id) {
            return false;
        }
        pool.iter()
            .find(|o| o.id == s.id)
            .is_some_and(|o| char_len(o.body.trim()) > char_len(&s.body))
    });

    let turns: Vec<ChatTurn> = built.into_iter().map(|b| b.turn).collect();
    let stats = AssembleStats {
        total_chars: turns_chars(&turns),
        total_tokens: turns.iter().map(turn_tokens).sum(),
        source_chars,
        dropped_sources,
        truncated: truncated || dropped_sources > 0 || shortened,
        question_exceeds,
        consumed,
    };
    (turns, stats)
}

/// Structure outlines for .docx / .xlsx files attached whole, once per file,
/// newest turn first. A quoted passage gets none, since the outline would show
/// text that was not attached. Added after fitting, so an outline never pushes out
/// document text and is left out when it does not fit. Nothing is saved to the
/// database.
fn append_office_outlines(built: &mut [BuiltTurn], max_tokens: usize) {
    let mut room = max_tokens.saturating_sub(tokens_of(built));
    let mut outlined: HashSet<String> = HashSet::new();
    for row in built.iter_mut().rev() {
        if row.summary || row.turn.role != "user" || row.question.is_empty() {
            continue;
        }
        let mut paths: Vec<String> = Vec::new();
        let blocks: String = row
            .sources
            .iter()
            .filter(|source| source.origin.eq_ignore_ascii_case("attach"))
            .filter(|source| crate::llm::grain::is_file_grain(&source.grain))
            .filter(|source| {
                let header = citation_header_line(source, source.cite_no, false);
                row.turn.content.lines().any(|line| line == header)
            })
            .filter(|source| {
                let key = source.path.trim().to_lowercase();
                let first = !outlined.contains(&key) && !paths.contains(&key);
                if first {
                    paths.push(key);
                }
                first
            })
            .filter_map(|source| {
                crate::office_edit::outline::attachment_outline(std::path::Path::new(
                    source.path.trim(),
                ))
            })
            .map(|outline| format!("{outline}\n"))
            .collect();
        let cost = estimate_tokens(&blocks);
        if blocks.is_empty() || cost > room {
            continue;
        }
        let question = format!("【質問】\n{}", row.question);
        if let Some(at) = row.turn.content.rfind(&question) {
            row.turn.content.insert_str(at, &blocks);
            room -= cost;
            outlined.extend(paths);
        }
    }
}

fn render_user_content(
    question: &str,
    sources: &[LlmSourceRow],
    pool: &[LlmSourceRow],
    stub: bool,
) -> String {
    if sources.is_empty() {
        return question.to_string();
    }
    let block = if stub {
        format_source_stubs(sources)
    } else {
        format_sources_with_pool(sources, pool)
    };
    wrap_user(&block, question)
}

/// Keep a summary block that was merged into this user turn when the user text is re-rendered.
fn assign_user_content(row: &mut BuiltTurn, user_part: String) {
    if !row.carries_summary {
        row.turn.content = user_part;
        return;
    }
    let block = crate::llm::summary::split_merged_user(&row.turn.content).0;
    row.turn.content = if user_part.trim().is_empty() {
        block
    } else {
        format!("{block}\n\n{}", user_part.trim())
    };
    let stubs: Vec<LlmSourceRow> = row
        .sources
        .iter()
        .filter(|source| source.body.trim().is_empty())
        .cloned()
        .collect();
    append_summary_stubs(&mut row.turn.content, &stubs);
}

fn tokens_of(built: &[BuiltTurn]) -> usize {
    built.iter().map(|row| turn_tokens(&row.turn)).sum()
}

/// Cap a trailing synthetic 出典 turn so the message list stays within `budget`.
/// Source text is shortened. The cite hint and the stop-tools hint stay whole.
pub fn fit_injected_turn(turns: &mut [ChatTurn], budget: usize) {
    if turns.is_empty() || budget == 0 {
        return;
    }
    let last = turns.len() - 1;
    if !is_synthetic_user_turn(&turns[last].content)
        || turns[last].content.trim().starts_with(PAGE_IMAGE_PREFIX)
    {
        return;
    }
    let mut guard = 0;
    while turn_list_tokens(turns) > budget && guard < 24 {
        guard += 1;
        let (body, hints) = split_injected_hints(&turns[last].content);
        let len = char_len(&body);
        let next = (len / 2).max(40);
        if next >= len {
            break;
        }
        turns[last].content = format!("{}{}", cap_chars(&body, next), hints);
    }
}

fn split_injected_hints(content: &str) -> (String, String) {
    if crate::llm::completeness::is_conclusion_prompt(content) {
        return (String::new(), content.to_string());
    }
    let mut cut = content.len();
    for hint in [FINAL_CITE_HINT, STOP_TOOLS_HINT] {
        if let Some(pos) = content.find(hint) {
            cut = cut.min(pos);
        }
    }
    if cut == content.len() {
        return (content.to_string(), String::new());
    }
    (content[..cut].to_string(), content[cut..].to_string())
}

fn turn_list_tokens(turns: &[ChatTurn]) -> usize {
    turns.iter().map(turn_tokens).sum()
}

/// Drop source bodies from tool turns when those cites are also placed on a user turn.
pub fn omit_source_bodies_from_tool_turns(turns: &mut [ChatTurn], sources: &[LlmSourceRow]) {
    let drop = cite_nos_of(sources);
    if drop.is_empty() {
        return;
    }
    for turn in turns.iter_mut() {
        if turn.role != "tool" || !tool_result_lists_sources(turn.name.as_deref()) {
            continue;
        }
        turn.content = drop_cited_bodies(&turn.content, &drop, sources);
    }
}

fn tool_result_lists_sources(name: Option<&str>) -> bool {
    matches!(
        name,
        Some(
            crate::llm::tools::TOOL_SEARCH
                | crate::llm::tools::TOOL_SEARCH_WEB
                | crate::llm::tools::TOOL_READ
                | crate::llm::tools::TOOL_READ_URL
        )
    )
}

/// Header line → cite, for rows this ledger can actually format.
fn exact_header_cites(ledger: &[LlmSourceRow]) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    for unit in crate::llm::transcript::walk_format_units(ledger) {
        let seed = unit[0];
        let grouped = seed.is_image() && crate::llm::transcript::image_group_key(seed).is_some();
        let cite = if grouped {
            crate::llm::transcript::group_cite_no(&unit)
        } else {
            cite_no_of(seed)
        };
        if cite > 0 {
            map.entry(citation_header_line(seed, cite, grouped))
                .or_insert(cite);
        }
    }
    for row in ledger {
        let cite = cite_no_of(row);
        if cite > 0 {
            map.entry(citation_header_line(row, cite, false))
                .or_insert(cite);
        }
    }
    map
}

/// `(cite, header line start, header line end)` for headers this tool call emitted.
/// A body line that merely starts with `[k] ` is not an entry.
fn emitted_header_spans(content: &str, ledger: &[LlmSourceRow]) -> Vec<(i64, usize, usize)> {
    let headers = exact_header_cites(ledger);
    if headers.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut offset = 0;
    for line in content.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let text = line.trim_end_matches(['\n', '\r']);
        if let Some(cite) = headers.get(text) {
            spans.push((*cite, start, offset));
        }
    }
    spans
}

/// Remove the body of each real entry whose cite is in `drop`. The header line stays.
fn drop_cited_bodies(content: &str, drop: &HashSet<i64>, ledger: &[LlmSourceRow]) -> String {
    let spans = emitted_header_spans(content, ledger);
    if spans.is_empty() || !spans.iter().any(|(cite, _, _)| drop.contains(cite)) {
        return content.to_string();
    }
    let mut out = String::new();
    let mut pos = 0;
    for (index, (cite, line_start, line_end)) in spans.iter().enumerate() {
        let entry_end = spans
            .get(index + 1)
            .map(|(_, next, _)| *next)
            .unwrap_or(content.len());
        if pos < *line_start {
            out.push_str(&content[pos..*line_start]);
        }
        out.push_str(&content[*line_start..*line_end]);
        if !drop.contains(cite) {
            out.push_str(&content[*line_end..entry_end]);
        }
        pos = entry_end;
    }
    if pos < content.len() {
        out.push_str(&content[pos..]);
    }
    out
}

fn cite_nos_of(sources: &[LlmSourceRow]) -> HashSet<i64> {
    sources
        .iter()
        .map(|source| source.cite_no)
        .filter(|cite| *cite > 0)
        .collect()
}

fn full_sources_on_recent_turns(built: &[BuiltTurn]) -> Vec<LlmSourceRow> {
    let recent = recent_user_ids(built);
    built
        .iter()
        .filter(|row| row.turn.role == "user" && recent.contains(&row.message_id))
        .flat_map(|row| row.sources.iter().cloned())
        .collect()
}

/// A source body on a user turn must not also sit in a tool result, even when the
/// tool copy was truncated. Matching is the cite number on the header line.
/// After fitting, a cite re-read that dedupe removed is put back when the user
/// excerpt no longer contains that text. A later trim keeps the claim honest.
fn restore_recent_rereads(built: &mut [BuiltTurn], max_tokens: usize) -> bool {
    let recent_from = first_recent_index(built);
    let mut restore_at: Vec<(usize, String)> = Vec::new();
    for (index, row) in built.iter().enumerate() {
        if index < recent_from || row.turn.role != "tool" {
            continue;
        }
        if row.turn.name.as_deref() != Some(crate::llm::tools::TOOL_READ) {
            continue;
        }
        let Some(backup) = row.tool_backup.clone() else {
            continue;
        };
        let sample = reread_body_sample(&backup);
        if sample.chars().count() < 8 {
            continue;
        }
        // Only this cite's rendered attachment counts. The new question, and
        // another source that happens to quote the same ending, do not.
        // A shared ただし書 can sit in an earlier article of this same excerpt,
        // so the last 24 characters are not enough: the ［再読］ range has to
        // fall past the characters this excerpt actually showed.
        let excerpt = excerpt_for_cite(built, &backup);
        if reread_extends_past_excerpt(&backup, &excerpt) {
            restore_at.push((index, backup));
            continue;
        }
        if excerpt.contains(&sample) || row.turn.content.contains(&sample) {
            continue;
        }
        restore_at.push((index, backup));
    }
    let mut restored = false;
    for (index, backup) in restore_at {
        built[index].turn.content = backup;
        restored = true;
    }
    if !restored {
        return false;
    }
    let mut guard = 0;
    while tokens_of(built) > max_tokens && guard < 8 {
        guard += 1;
        let Some(idx) = built
            .iter()
            .enumerate()
            .filter(|(_, row)| row.turn.role == "tool" && row.tool_backup.is_some())
            .max_by_key(|(_, row)| char_len(&row.turn.content))
            .map(|(index, _)| index)
        else {
            break;
        };
        let before = char_len(&built[idx].turn.content);
        if crate::llm::output_files::is_html_read_payload(&built[idx].turn.content) {
            built[idx].turn.content =
                if crate::llm::output_files::is_html_data_payload(&built[idx].turn.content) {
                    crate::llm::output_files::HTML_DATA_REFUSAL.into()
                } else {
                    crate::llm::output_files::HTML_READ_REFUSAL.into()
                };
        } else {
            let budget = tokens_of(built).saturating_sub(max_tokens).max(1);
            let keep = turn_tokens(&built[idx].turn).saturating_sub(budget).max(1);
            built[idx].turn.content = truncate_to_tokens(&built[idx].turn.content, keep);
        }
        if char_len(&built[idx].turn.content) >= before {
            break;
        }
    }
    true
}

fn excerpt_for_cite(built: &[BuiltTurn], backup: &str) -> String {
    let Some(cite) = first_cite_no(backup) else {
        return String::new();
    };
    let mut out = String::new();
    for row in built.iter().filter(|row| row.turn.role == "user") {
        let prompt = prompt_without_question(row);
        let ledger = if row.original_sources.is_empty() {
            &row.sources
        } else {
            &row.original_sources
        };
        let spans = emitted_header_spans(prompt, ledger);
        for (index, (found, _line_start, line_end)) in spans.iter().enumerate() {
            if *found != cite {
                continue;
            }
            let entry_end = spans
                .get(index + 1)
                .map(|(_, next, _)| *next)
                .unwrap_or(prompt.len());
            if *line_end <= entry_end && entry_end <= prompt.len() {
                out.push_str(&prompt[*line_end..entry_end]);
                out.push('\n');
            }
        }
    }
    out
}

fn prompt_without_question(row: &BuiltTurn) -> &str {
    let content = row.turn.content.as_str();
    if row.question.is_empty() {
        return content;
    }
    let suffix = format!("【質問】\n{}", row.question);
    content.strip_suffix(&suffix).unwrap_or(content)
}

fn first_cite_no(content: &str) -> Option<i64> {
    for line in content.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some((num, _)) = rest.split_once(']') else {
            continue;
        };
        if let Ok(n) = num.parse::<i64>() {
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

/// `［再読］` end index, when the header says `N文字目からM文字目`.
fn reread_claimed_ends(content: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    for line in content.lines() {
        if !line.contains("［再読］") {
            continue;
        }
        let Some((_, rest)) = line.split_once("文字目から") else {
            continue;
        };
        let Some(end_s) = rest.split("文字目").next() else {
            continue;
        };
        if let Ok(end) = end_s.trim().parse::<usize>() {
            ends.push(end);
        }
    }
    ends
}

/// Last stored character the attachment note says is on screen.
/// `続きは start=K` means characters through K-1 were shown, including a page heading.
fn excerpt_covers_through(excerpt: &str) -> Option<usize> {
    let line = excerpt
        .lines()
        .find(|line| line.contains("続きは start="))?;
    let digits: String = line
        .split("続きは start=")
        .nth(1)?
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let next: usize = digits.parse().ok()?;
    next.checked_sub(1)
}

fn reread_extends_past_excerpt(backup: &str, excerpt: &str) -> bool {
    let Some(covered) = excerpt_covers_through(excerpt) else {
        return false;
    };
    reread_claimed_ends(backup)
        .into_iter()
        .any(|end| end > covered)
}

fn reread_body_sample(content: &str) -> String {
    let body = if let Some(at) = content.find("［再読］") {
        let after = &content[at..];
        after
            .find('\n')
            .map(|nl| after[nl + 1..].trim())
            .unwrap_or("")
    } else {
        let mut seen = false;
        let mut buf = String::new();
        for line in content.lines() {
            if line.starts_with('[') {
                seen = true;
                continue;
            }
            if seen && line != "【出典】" {
                buf.push_str(line);
            }
        }
        return buf
            .chars()
            .filter(|c| !c.is_whitespace())
            .take(24)
            .collect();
    };
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let n = compact.chars().count();
    if n <= 24 {
        compact
    } else {
        compact.chars().skip(n - 24).collect()
    }
}

fn dedupe_tool_bodies(built: &mut [BuiltTurn], rendered: &[LlmSourceRow]) {
    let drop = cite_nos_of(rendered);
    if drop.is_empty() {
        return;
    }
    for row in built.iter_mut() {
        if row.turn.role != "tool" {
            continue;
        }
        if !tool_result_lists_sources(row.turn.name.as_deref()) {
            continue;
        }
        row.turn.content = drop_cited_bodies(&row.turn.content, &drop, rendered);
    }
}

fn is_steer_kind(kind: &str) -> bool {
    kind == crate::db::LLM_MESSAGE_STEER || kind == crate::db::LLM_MESSAGE_UNAPPLIED
}

fn is_real_user(row: &BuiltTurn) -> bool {
    row.turn.role == "user" && !row.summary && !row.steer
}

/// Sources whose user turn was replaced by the summary. Pending rows stay on the latest question.
fn covered_sources(kept: &[LlmSourceRow], hist: &[&LlmMessageRow]) -> Vec<LlmSourceRow> {
    let live: HashSet<&str> = hist
        .iter()
        .filter(|message| message.role == "user" && message.id != SUMMARY_TURN_ID)
        .map(|message| message.id.as_str())
        .collect();
    kept.iter()
        .filter(|source| {
            let id = source.injected_user_message_id.trim();
            !id.is_empty() && !live.contains(id)
        })
        .cloned()
        .collect()
}

fn sources_for_user_render(row: &BuiltTurn) -> Vec<LlmSourceRow> {
    row.sources
        .iter()
        .filter(|source| {
            let id = source.injected_user_message_id.trim();
            id.is_empty() || id == row.message_id
        })
        .cloned()
        .collect()
}

fn append_summary_stubs(content: &mut String, sources: &[LlmSourceRow]) {
    let lines: Vec<String> = sources.iter().map(summary_stub_line).collect();
    append_stub_lines(content, &lines);
}

/// A `既読` line inside the summary body is not the stub we keep. Only a line after
/// the disclaimer counts, so halving the body cannot drop the covered file.
fn stub_kept_after_disclaimer(content: &str, stub: &str) -> bool {
    let after = content
        .find(crate::llm::summary::SUMMARY_DISCLAIMER)
        .map(|pos| &content[pos + crate::llm::summary::SUMMARY_DISCLAIMER.len()..])
        .unwrap_or("");
    after.lines().any(|line| line.trim() == stub)
}

fn append_stub_lines(content: &mut String, stubs: &[String]) {
    let mut extra = Vec::new();
    for line in stubs {
        if stub_kept_after_disclaimer(content, line) || extra.iter().any(|have| have == line) {
            continue;
        }
        extra.push(line.clone());
    }
    if extra.is_empty() {
        return;
    }
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    if !content.ends_with("\n\n") {
        content.push('\n');
    }
    content.push_str(&extra.join("\n"));
}

/// Cite stubs for a tool result. Note bodies and other non-source tools are left out.
pub(crate) fn summary_stubs_for_tool(
    content: &str,
    sources: &[LlmSourceRow],
    tool_name: Option<&str>,
) -> Vec<String> {
    if let Some(name) = tool_name.map(str::trim).filter(|name| !name.is_empty()) {
        if name == crate::llm::tools::TOOL_LAW {
            return crate::statute::summary_lines(content);
        }
        if !tool_result_lists_sources(Some(name)) {
            return Vec::new();
        }
    }
    let sources: Vec<LlmSourceRow> = sources
        .iter()
        .filter(|source| !source.is_candidate())
        .cloned()
        .collect();
    let spans = emitted_header_spans(content, &sources);
    if spans.is_empty() {
        return Vec::new();
    }
    let mut ledger: HashMap<i64, &LlmSourceRow> = HashMap::new();
    for source in &sources {
        if source.cite_no > 0 {
            ledger.entry(source.cite_no).or_insert(source);
        }
    }
    let mut lines = Vec::new();
    let mut seen = HashSet::new();
    for (cite, _, _) in spans {
        if !seen.insert(cite) {
            continue;
        }
        if let Some(row) = ledger.get(&cite) {
            lines.push(summary_stub_line(row));
        }
    }
    lines
}

fn recent_user_ids(built: &[BuiltTurn]) -> HashSet<String> {
    let ids: Vec<&str> = built
        .iter()
        .filter(|row| is_real_user(row) && !row.message_id.is_empty())
        .map(|row| row.message_id.as_str())
        .collect();
    let start = ids.len().saturating_sub(RECENT_USER_TURNS);
    ids[start..].iter().map(|id| (*id).to_string()).collect()
}

fn first_recent_index(built: &[BuiltTurn]) -> usize {
    let users: Vec<usize> = built
        .iter()
        .enumerate()
        .filter(|(_, row)| is_real_user(row))
        .map(|(index, _)| index)
        .collect();
    if users.is_empty() {
        return built.len();
    }
    let start = users.len().saturating_sub(RECENT_USER_TURNS);
    users[start]
}

/// Tool-result stubbing lags user-turn growth in [`TOOL_STUB_USER_BATCH`] steps so
/// one new user turn does not rewrite the previous tool stub every send.
fn tool_stub_cutoff_index(built: &[BuiltTurn]) -> usize {
    let users: Vec<usize> = built
        .iter()
        .enumerate()
        .filter(|(_, row)| is_real_user(row))
        .map(|(index, _)| index)
        .collect();
    let excess = users.len().saturating_sub(RECENT_USER_TURNS);
    if excess == 0 {
        return first_recent_index(built);
    }
    let batched = (excess / TOOL_STUB_USER_BATCH) * TOOL_STUB_USER_BATCH;
    if batched == 0 {
        return 0;
    }
    let slot = batched.min(users.len() - RECENT_USER_TURNS);
    users[slot]
}

fn apply_age_stubs(built: &mut [BuiltTurn], pool: &[LlmSourceRow]) {
    let recent = recent_user_ids(built);
    let tool_cutoff = tool_stub_cutoff_index(built);
    for (index, row) in built.iter_mut().enumerate() {
        if row.summary {
            continue;
        }
        if row.turn.role == "user" && !recent.contains(&row.message_id) {
            // Covered sources belong to the summary, not this user's 出典 block.
            let own = sources_for_user_render(row);
            if !own.is_empty() {
                let rendered = render_user_content(&row.question, &own, pool, true);
                assign_user_content(row, rendered);
            }
        } else if row.turn.role == "tool" && index < tool_cutoff {
            row.turn.content = stub_old_tool(&row.turn.content, pool, row.turn.name.as_deref());
        }
    }
}

/// Index of the most recent completed prior user turn. Tools before this index
/// belong to turns two or more completed user turns ago. `None` when fewer than
/// three real user turns exist, so the current turn and the previous one stay
/// untouched.
fn early_compress_before_index(built: &[BuiltTurn]) -> Option<usize> {
    let users: Vec<usize> = built
        .iter()
        .enumerate()
        .filter(|(_, row)| is_real_user(row))
        .map(|(index, _)| index)
        .collect();
    if users.len() < 3 {
        return None;
    }
    Some(users[users.len() - 2])
}

fn is_raw_html_tool_payload(content: &str) -> bool {
    if crate::llm::output_files::is_html_read_payload(content) {
        return true;
    }
    let trimmed = content.trim_start();
    let head: String = trimmed
        .chars()
        .take(15)
        .collect::<String>()
        .to_ascii_lowercase();
    head.starts_with("<!doctype html") || head.starts_with("<html")
}

/// Head excerpt for a long non-source tool result. `None` when the result is
/// short, raw HTML, or the excerpt would not shrink it.
fn early_other_tool_excerpt(content: &str) -> Option<String> {
    if is_raw_html_tool_payload(content) {
        return None;
    }
    if char_len(content) <= EARLY_TOOL_COMPRESS_CHARS {
        return None;
    }
    let mut out: String = content.chars().take(EARLY_OLD_TOOL_HEAD_CHARS).collect();
    out.push_str(EARLY_OLD_TOOL_OMITTED);
    if char_len(&out) >= char_len(content) {
        return None;
    }
    Some(out)
}

fn is_read_note_name(tool_name: Option<&str>) -> bool {
    tool_name.map(str::trim) == Some(crate::llm::tools::TOOL_READ_NOTE)
}

/// Compress one still-full tool result that is old enough and large enough.
/// Search/read and notes reuse [`stub_old_tool`] so a later cutoff rewrite is a
/// no-op, even when the body contains raw HTML: those tools replace the whole
/// result with a stub. Other tools keep a head excerpt, and
/// [`early_other_tool_excerpt`] leaves raw HTML intact.
fn compress_early_tool(
    content: &str,
    sources: &[LlmSourceRow],
    tool_name: Option<&str>,
) -> Option<String> {
    if char_len(content) <= EARLY_TOOL_COMPRESS_CHARS {
        return None;
    }
    if tool_result_lists_sources(tool_name) || is_read_note_name(tool_name) {
        return Some(stub_old_tool(content, sources, tool_name));
    }
    early_other_tool_excerpt(content)
}

/// Shrink large tool results from completed turns older than the previous user
/// turn, when those results are still past [`tool_stub_cutoff_index`]. The
/// current in-flight turn and the most recent completed turn stay full text.
/// Stored history is not rewritten: only the assembled request changes.
fn apply_early_large_tool_compression(built: &mut [BuiltTurn], pool: &[LlmSourceRow]) {
    let Some(compress_before) = early_compress_before_index(built) else {
        return;
    };
    let tool_cutoff = tool_stub_cutoff_index(built);
    let current_from = built.iter().rposition(is_real_user).unwrap_or(built.len());
    for (index, row) in built.iter_mut().enumerate() {
        if row.summary || row.turn.role != "tool" {
            continue;
        }
        if index < tool_cutoff || index >= compress_before || index >= current_from {
            continue;
        }
        // Size is the text that would otherwise be sent. Search/read stubs are
        // built from the stored body so a later cutoff writes the same bytes.
        if char_len(&row.turn.content) <= EARLY_TOOL_COMPRESS_CHARS {
            continue;
        }
        let name = row.turn.name.clone();
        let source = if tool_result_lists_sources(name.as_deref()) {
            row.tool_backup
                .clone()
                .unwrap_or_else(|| row.turn.content.clone())
        } else {
            row.turn.content.clone()
        };
        if let Some(compressed) = compress_early_tool(&source, pool, name.as_deref()) {
            row.turn.content = compressed;
        }
    }
}

/// Replace an old search/read result with one stub line per cite that result
/// actually emitted and that is still in the ledger. Notes stay the omitted
/// stub. Other long non-HTML tools keep the same head excerpt early compression
/// already wrote, so the cutoff does not rewrite those bytes. Cites removed
/// from the ledger are left out.
fn stub_old_tool(content: &str, sources: &[LlmSourceRow], tool_name: Option<&str>) -> String {
    if !tool_result_lists_sources(tool_name) {
        if is_read_note_name(tool_name) || is_raw_html_tool_payload(content) {
            return OLD_TOOL_STUB.to_string();
        }
        if let Some(excerpt) = early_other_tool_excerpt(content) {
            return excerpt;
        }
        return OLD_TOOL_STUB.to_string();
    }
    let spans = emitted_header_spans(content, sources);
    if spans.is_empty() {
        return OLD_TOOL_STUB.to_string();
    }
    let mut ledger: HashMap<i64, &LlmSourceRow> = HashMap::new();
    for source in sources {
        if source.cite_no > 0 {
            ledger.entry(source.cite_no).or_insert(source);
        }
    }
    let mut lines = Vec::new();
    let mut seen = HashSet::new();
    for (cite, _, _) in spans {
        if !seen.insert(cite) {
            continue;
        }
        if let Some(row) = ledger.get(&cite) {
            lines.push(source_stub_line(row));
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    lines.join("\n")
}

/// After trim has freed room, render the original sources again and fit them.
/// Current-turn attachments are tried first inside [`select_sources`].
fn refit_freed_budget(
    built: &mut [BuiltTurn],
    pool: &[LlmSourceRow],
    max_tokens: usize,
    pending_ids: &HashSet<String>,
    ledger: &[LlmSourceRow],
    carried: Option<&CarriedSummary>,
) -> bool {
    let recent = recent_user_ids(built);
    let mut changed = false;
    for row in built.iter_mut() {
        if row.turn.role != "user"
            || !recent.contains(&row.message_id)
            || row.original_sources.is_empty()
        {
            continue;
        }
        let same = row.sources.len() == row.original_sources.len()
            && row
                .sources
                .iter()
                .zip(row.original_sources.iter())
                .all(|(shown, original)| shown.id == original.id && shown.body == original.body);
        if same {
            continue;
        }
        row.sources = row.original_sources.clone();
        let own = sources_for_user_render(row);
        let rendered = render_user_content(&row.question, &own, pool, false);
        assign_user_content(row, rendered);
        changed = true;
    }
    if !changed {
        return false;
    }
    let fitted = refit_sources(built, pool, max_tokens, pending_ids, ledger, carried);
    if tokens_of(built) > max_tokens {
        shrink_recent_sources(built, pool, max_tokens, ledger);
    }
    changed || fitted
}

/// Replace remaining recent source bodies with stubs so the previous question can stay.
/// The latest turn's unsent attachment is shortened instead of stubbed.
fn shrink_recent_sources(
    built: &mut [BuiltTurn],
    pool: &[LlmSourceRow],
    max_tokens: usize,
    ledger: &[LlmSourceRow],
) -> bool {
    if tokens_of(built) <= max_tokens {
        return false;
    }
    let recent = recent_user_ids(built);
    let latest = built
        .iter()
        .rev()
        .find(|row| is_real_user(row))
        .map(|row| row.message_id.clone());
    let mut changed = false;
    for row in built.iter_mut() {
        if row.turn.role != "user" || !recent.contains(&row.message_id) || row.sources.is_empty() {
            continue;
        }
        if latest.as_deref() == Some(row.message_id.as_str()) && has_unsent_attachment(row) {
            continue;
        }
        let own = sources_for_user_render(row);
        let next = render_user_content(&row.question, &own, pool, true);
        let current = if row.carries_summary {
            crate::llm::summary::split_merged_user(&row.turn.content).1
        } else {
            row.turn.content.clone()
        };
        if next != current {
            assign_user_content(row, next);
            changed = true;
        }
    }
    changed || shrink_unsent_attachment(built, pool, max_tokens, ledger)
}

fn has_unsent_attachment(row: &BuiltTurn) -> bool {
    row.sources
        .iter()
        .any(|source| source.is_pending() && source.origin == "attach")
}

fn shrink_unsent_attachment(
    built: &mut [BuiltTurn],
    pool: &[LlmSourceRow],
    max_tokens: usize,
    ledger: &[LlmSourceRow],
) -> bool {
    let mut changed = false;
    let mut guard = 0;
    while tokens_of(built) > max_tokens && guard < 24 {
        guard += 1;
        let Some(turn_idx) = built.iter().rposition(is_real_user) else {
            break;
        };
        if !has_unsent_attachment(&built[turn_idx]) {
            break;
        }
        let Some(src_idx) = built[turn_idx]
            .sources
            .iter()
            .enumerate()
            .filter(|(_, source)| {
                source.is_pending() && source.origin == "attach" && !source.body.is_empty()
            })
            .max_by_key(|(_, source)| char_len(&source.body))
            .map(|(index, _)| index)
        else {
            break;
        };
        let source_id = built[turn_idx].sources[src_idx].id.clone();
        // Halve what is on screen, but take the characters from the original text
        // so a previous re-read note is not cut in half.
        let full = built[turn_idx]
            .original_sources
            .iter()
            .find(|source| source.id == source_id)
            .map(|source| source.body.clone())
            .unwrap_or_else(|| built[turn_idx].sources[src_idx].body.clone());
        let len = char_len(&built[turn_idx].sources[src_idx].body);
        let next = len / 2;
        let page = page_index(ledger, &source_id);
        built[turn_idx].sources[src_idx].body = if next == 0 {
            empty_attachment_body(&full, page.as_ref())
        } else {
            attachment_excerpt(&full, next, page.as_ref())
        };
        drop_empty_image_pages(&mut built[turn_idx].sources);
        let question = built[turn_idx].question.clone();
        let sources = sources_for_user_render(&built[turn_idx]);
        let rendered = render_user_content(&question, &sources, pool, false);
        assign_user_content(&mut built[turn_idx], rendered);
        changed = true;
    }
    changed
}

/// An emptied scan page is not part of the send when another page of the same
/// file still has text. The group header stays on the page that remains.
fn drop_empty_image_pages(rows: &mut Vec<LlmSourceRow>) {
    let mut filled = HashSet::new();
    for row in rows.iter() {
        if row.body.trim().is_empty() {
            continue;
        }
        if let Some(key) = crate::llm::transcript::image_group_key(row) {
            filled.insert(key);
        }
    }
    if filled.is_empty() {
        return;
    }
    rows.retain(|row| {
        if !row.body.trim().is_empty() {
            return true;
        }
        match crate::llm::transcript::image_group_key(row) {
            Some(key) => !filled.contains(&key),
            None => true,
        }
    });
}

fn source_token_room(
    built: &[BuiltTurn],
    max_tokens: usize,
    carried: Option<&CarriedSummary>,
) -> usize {
    let recent = recent_user_ids(built);
    let mut base: usize = built
        .iter()
        .map(|row| {
            // Source bodies are fitted separately. Count the wrapper that render adds
            // around them, not the question text alone. A summary merged into this
            // turn is fixed text, so it has to come out of the same budget.
            if row.turn.role == "user"
                && !row.sources.is_empty()
                && recent.contains(&row.message_id)
            {
                let shell = wrap_user("【出典】\n", &row.question);
                turn_tokens(&ChatTurn::text("user", shell))
                    + if row.carries_summary {
                        summary_overhead_tokens(&row.turn.content)
                    } else {
                        0
                    }
            } else {
                turn_tokens(&row.turn)
            }
        })
        .sum();
    let summary_in_turns = built.iter().any(|row| row.carries_summary);
    if !summary_in_turns {
        if let Some(carried) = carried {
            // The host turn was dropped. Keep room for the disclaimer and 既読 lines
            // so the attachment does not take the space the summary needs.
            base += estimate_tokens(&minimum_summary_text(carried));
        }
    }
    // A few tokens of slack, so omission notes and rounding cannot stub the attachment.
    max_tokens.saturating_sub(base).saturating_sub(16)
}

fn summary_overhead_tokens(content: &str) -> usize {
    if !content.starts_with(crate::llm::summary::SUMMARY_PREFIX) {
        return 0;
    }
    let (block, rest) = crate::llm::summary::split_merged_user(content);
    let stubs: Vec<&str> = rest
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("既読 "))
        .collect();
    let extra = if stubs.is_empty() {
        format!("{block}\n\n")
    } else {
        format!("{block}\n\n{}\n\n", stubs.join("\n"))
    };
    estimate_tokens(&extra)
}

fn minimum_summary_text(carried: &CarriedSummary) -> String {
    let mut text = format!(
        "{}\n{}\n\n",
        crate::llm::summary::SUMMARY_PREFIX,
        crate::llm::summary::SUMMARY_DISCLAIMER
    );
    if !carried.stubs.is_empty() {
        text.push_str(&carried.stubs.join("\n"));
        text.push_str("\n\n");
    }
    text
}

/// Drop source bodies that still do not fit. Attachments are removed last, matching
/// the previous source priority, and only after old exchanges have already been dropped.
fn refit_sources(
    built: &mut [BuiltTurn],
    pool: &[LlmSourceRow],
    max_tokens: usize,
    pending_ids: &HashSet<String>,
    ledger: &[LlmSourceRow],
    carried: Option<&CarriedSummary>,
) -> bool {
    let recent = recent_user_ids(built);
    let current = full_sources_on_recent_turns(built);
    if current.is_empty() {
        return false;
    }
    let (kept, dropped, shortened) = select_sources(
        &current,
        pool,
        source_token_room(built, max_tokens, carried),
        pending_ids,
        ledger,
        carried.is_some(),
    );
    if dropped == 0 && !shortened {
        return false;
    }
    let kept_by_id: HashMap<String, LlmSourceRow> =
        kept.into_iter().map(|row| (row.id.clone(), row)).collect();
    for row in built.iter_mut() {
        if row.turn.role != "user" || !recent.contains(&row.message_id) || row.sources.is_empty() {
            continue;
        }
        row.sources = row
            .sources
            .iter()
            .filter_map(|source| kept_by_id.get(&source.id).cloned())
            .collect();
        let own = sources_for_user_render(row);
        let rendered = render_user_content(&row.question, &own, pool, false);
        assign_user_content(row, rendered);
    }
    true
}

fn force_under_budget(built: &mut [BuiltTurn], max_tokens: usize) -> bool {
    let mut changed = false;
    let mut guard = 0;
    while tokens_of(built) > max_tokens && guard < 24 {
        guard += 1;
        let latest = built.iter().rposition(is_real_user);
        let idx = built
            .iter()
            .enumerate()
            .filter(|(index, row)| {
                if row.turn.role == "system" || Some(*index) == latest {
                    return false;
                }
                let len = char_len(&row.turn.content);
                if row.summary {
                    let next = (len / 2).max(40);
                    let clipped =
                        crate::llm::summary::clip_injected_summary(&row.turn.content, next);
                    return char_len(&clipped) < len;
                }
                if crate::llm::output_files::is_html_read_payload(&row.turn.content) {
                    return true;
                }
                len > 40 && (len / 2).max(40) < len
            })
            .max_by_key(|(_, row)| char_len(&row.turn.content))
            .map(|(index, _)| index);
        let Some(idx) = idx else {
            break;
        };
        let len = char_len(&built[idx].turn.content);
        let next = (len / 2).max(40);
        if built[idx].summary {
            let clipped =
                crate::llm::summary::clip_injected_summary(&built[idx].turn.content, next);
            if char_len(&clipped) >= len {
                break;
            }
            built[idx].turn.content = clipped;
            changed = true;
            continue;
        }
        if crate::llm::output_files::is_html_read_payload(&built[idx].turn.content) {
            built[idx].turn.content =
                if crate::llm::output_files::is_html_data_payload(&built[idx].turn.content) {
                    crate::llm::output_files::HTML_DATA_REFUSAL.into()
                } else {
                    crate::llm::output_files::HTML_READ_REFUSAL.into()
                };
            changed = true;
            continue;
        }
        if next >= len {
            break;
        }
        built[idx].turn.content = cap_chars(&built[idx].turn.content, next);
        changed = true;
    }
    changed
}

/// A user turn added after the real question: a 出典 block, a cite hint, or the
/// one-shot instruction that asks for the conclusion in the answer body.
pub fn is_synthetic_user_turn(content: &str) -> bool {
    let text = content.trim();
    text == STOP_TOOLS_HINT
        || text == PHANTOM_CITE_HINT
        || text == PHANTOM_CITE_HINT_NO_TOOLS
        || crate::llm::completeness::is_conclusion_prompt(text)
        || text.starts_with(PAGE_IMAGE_PREFIX)
        || (text.contains("【出典】") && !text.contains("【質問】"))
}

/// Past turns keep tool calls and tool results, and drop the reasoning channel.
/// A tool message with an empty body is still a reply the server expects.
pub(crate) fn message_is_replayed(message: &LlmMessageRow) -> bool {
    if message.kind == crate::db::LLM_MESSAGE_NOTICE || message.kind == crate::db::LLM_MESSAGE_QUICK
    {
        return false;
    }
    match message.role.as_str() {
        "user" | "system" => !message.content.is_empty(),
        "assistant" => !message.content.is_empty() || !message.tool_calls.trim().is_empty(),
        "tool" => !message.content.is_empty() || !message.tool_call_id.trim().is_empty(),
        _ => false,
    }
}

/// Reasoning is stored for the chat pane. It is not sent again on a later turn.
fn history_turn(message: &LlmMessageRow) -> ChatTurn {
    let tool_calls = if message.tool_calls.trim().is_empty() {
        None
    } else {
        serde_json::from_str::<serde_json::Value>(&message.tool_calls).ok()
    };
    ChatTurn {
        role: message.role.clone(),
        content: message.content.clone(),
        name: if message.tool_name.trim().is_empty() {
            None
        } else {
            Some(message.tool_name.clone())
        },
        tool_call_id: if message.tool_call_id.trim().is_empty() {
            None
        } else {
            Some(message.tool_call_id.clone())
        },
        tool_calls,
        reasoning: None,
        images: Vec::new(),
    }
}

#[cfg(test)]
pub(crate) fn history_turn_for_test(message: &LlmMessageRow) -> ChatTurn {
    history_turn(message)
}

fn trim_keeping(
    built: &mut Vec<BuiltTurn>,
    max_tokens: usize,
    keep_users: usize,
    truncated: &mut bool,
) {
    while tokens_of(built) > max_tokens {
        let mut dropped = 0;
        for _ in 0..TRIM_EXCHANGE_BATCH {
            if !drop_oldest_exchange(built, keep_users) {
                break;
            }
            dropped += 1;
        }
        if dropped == 0 {
            break;
        }
        *truncated = true;
    }
}

fn oldest_protected_user(built: &[BuiltTurn], keep_users: usize) -> Option<usize> {
    let users: Vec<usize> = built
        .iter()
        .enumerate()
        .filter(|(_, row)| is_real_user(row))
        .map(|(index, _)| index)
        .collect();
    if users.is_empty() {
        return None;
    }
    let start = users.len().saturating_sub(keep_users.max(1));
    Some(users[start])
}

fn exchange_drop_start(built: &[BuiltTurn]) -> usize {
    let mut index = usize::from(built.first().is_some_and(|row| row.turn.role == "system"));
    while index < built.len() && built[index].summary {
        index += 1;
    }
    index
}

fn drop_oldest_exchange(built: &mut Vec<BuiltTurn>, keep_users: usize) -> bool {
    let start = exchange_drop_start(built);
    let Some(protected) = oldest_protected_user(built, keep_users) else {
        return false;
    };
    if start >= protected {
        return false;
    }
    let mut remove_until = start + 1;
    while remove_until < protected && !is_real_user(&built[remove_until]) {
        remove_until += 1;
    }
    if remove_until > protected {
        remove_until = protected;
    }
    if start >= remove_until {
        return false;
    }
    let mut removed = false;
    for index in (start..remove_until).rev() {
        if built[index].summary {
            continue;
        }
        built.remove(index);
        removed = true;
    }
    removed
}

struct CarriedSummary {
    block: String,
    stubs: Vec<String>,
}

fn carried_summary(built: &[BuiltTurn], covered: &[LlmSourceRow]) -> Option<CarriedSummary> {
    let row = built.iter().find(|row| row.carries_summary)?;
    let (block, _) = crate::llm::summary::split_merged_user(&row.turn.content);
    let mut stubs = Vec::new();
    for source in covered {
        let line = summary_stub_line(source);
        if !stubs.iter().any(|have| have == &line) {
            stubs.push(line);
        }
    }
    Some(CarriedSummary { block, stubs })
}

fn combine_user_text(left: &str, right: &str, left_summary: bool, right_summary: bool) -> String {
    let left = left.trim();
    let right = right.trim();
    if left.is_empty() {
        return right.to_string();
    }
    if right.is_empty() {
        return left.to_string();
    }
    if left_summary {
        let (block, user) = crate::llm::summary::split_merged_user(left);
        let rest = if user.is_empty() {
            right.to_string()
        } else {
            format!("{user}\n\n{right}")
        };
        return join_summary_and_user(&block, &rest);
    }
    if right_summary {
        let (block, user) = crate::llm::summary::split_merged_user(right);
        let rest = if user.is_empty() {
            left.to_string()
        } else {
            format!("{left}\n\n{user}")
        };
        return join_summary_and_user(&block, &rest);
    }
    format!("{left}\n\n{right}")
}

fn join_summary_and_user(block: &str, user: &str) -> String {
    let block = block.trim();
    let user = user.trim();
    if user.is_empty() {
        block.to_string()
    } else {
        format!("{block}\n\n{user}")
    }
}

fn user_text_beside_summary(row: &BuiltTurn) -> String {
    if !row.carries_summary {
        return row.turn.content.trim().to_string();
    }
    let content = row.turn.content.trim();
    let (_, user) = crate::llm::summary::split_merged_user(content);
    if content.contains(crate::llm::summary::SUMMARY_DISCLAIMER) {
        return user;
    }
    if !row.question.trim().is_empty() && row.sources.is_empty() {
        return row.question.clone();
    }
    user
}

/// After drops, the summary belongs on the first user that is still sent.
/// Every adjacent user pair is then merged, summary or not.
fn normalize_summary_placement(
    built: &mut Vec<BuiltTurn>,
    carried: Option<&CarriedSummary>,
    max_tokens: usize,
) -> bool {
    if let Some(carried) = carried {
        ensure_summary_on_first_user(built, &carried.block, &carried.stubs);
    }
    merge_adjacent_user_turns(built);
    let shrunk = shrink_carried_summary(built, max_tokens);
    if let Some(carried) = carried {
        restore_carried_stubs(built, &carried.stubs);
    }
    let stubs = carried.map(|item| item.stubs.as_slice()).unwrap_or(&[]);
    let dropped = drop_summary_if_over_budget(built, max_tokens, stubs);
    if dropped {
        merge_adjacent_user_turns(built);
    }
    shrunk || dropped
}

fn is_plain_assistant(row: &BuiltTurn) -> bool {
    row.turn.role == "assistant" && row.turn.tool_calls.is_none()
}

fn placeholder_user_turn() -> BuiltTurn {
    BuiltTurn {
        turn: ChatTurn::text("user", LEADING_ASSISTANT_USER),
        sources: Vec::new(),
        original_sources: Vec::new(),
        question: LEADING_ASSISTANT_USER.into(),
        message_id: String::new(),
        tool_backup: None,
        summary: false,
        steer: false,
        carries_summary: false,
    }
}

fn separate_adjacent_plain_assistant_turns(built: &mut Vec<BuiltTurn>) {
    let mut index = 0;
    while index + 1 < built.len() {
        if is_plain_assistant(&built[index]) && is_plain_assistant(&built[index + 1]) {
            built.insert(index + 1, placeholder_user_turn());
            index += 2;
            continue;
        }
        index += 1;
    }
}

fn ensure_user_before_leading_assistant(built: &mut Vec<BuiltTurn>) {
    let start = built
        .iter()
        .position(|row| row.turn.role != "system")
        .unwrap_or(built.len());
    if start >= built.len() || !is_plain_assistant(&built[start]) {
        return;
    }
    built.insert(start, placeholder_user_turn());
}

/// Keep outgoing roles alternating without rewriting stored chat rows.
fn normalize_role_alternation(built: &mut Vec<BuiltTurn>) {
    separate_adjacent_plain_assistant_turns(built);
    ensure_user_before_leading_assistant(built);
}

fn merge_adjacent_user_turns(built: &mut Vec<BuiltTurn>) {
    let mut index = 0;
    while index + 1 < built.len() {
        if built[index].turn.role != "user" || built[index + 1].turn.role != "user" {
            index += 1;
            continue;
        }
        let left_content = built[index].turn.content.clone();
        let left_sources = built[index].sources.clone();
        let left_original = built[index].original_sources.clone();
        let left_question = built[index].question.clone();
        let left_summary = built[index].carries_summary;
        let right_summary = built[index + 1].carries_summary;
        let right_content = built[index + 1].turn.content.clone();
        built[index + 1].turn.content =
            combine_user_text(&left_content, &right_content, left_summary, right_summary);
        built[index + 1].carries_summary = left_summary || right_summary;
        for source in left_sources {
            if !built[index + 1]
                .sources
                .iter()
                .any(|have| have.id == source.id)
            {
                built[index + 1].sources.push(source);
            }
        }
        for source in left_original {
            if !built[index + 1]
                .original_sources
                .iter()
                .any(|have| have.id == source.id)
            {
                built[index + 1].original_sources.push(source);
            }
        }
        if built[index + 1].question.trim().is_empty() && !left_question.trim().is_empty() {
            built[index + 1].question = left_question;
        }
        built.remove(index);
    }
}

fn ensure_summary_on_first_user(built: &mut [BuiltTurn], block: &str, stubs: &[String]) {
    let Some(index) = built.iter().position(|row| row.turn.role == "user") else {
        return;
    };
    let user = user_text_beside_summary(&built[index]);
    let mut next = join_summary_and_user(block, &user);
    append_stub_lines(&mut next, stubs);
    built[index].carries_summary = true;
    if built[index].turn.content != next {
        built[index].turn.content = next;
    }
}

fn restore_carried_stubs(built: &mut [BuiltTurn], stubs: &[String]) {
    if stubs.is_empty() {
        return;
    }
    let Some(row) = built.iter_mut().find(|row| row.carries_summary) else {
        return;
    };
    append_stub_lines(&mut row.turn.content, stubs);
}
/// The disclaimer and 既読 lines are the smallest summary this request can send.
/// When that still exceeds the message budget, omit them. The stored summary stays.
fn drop_summary_if_over_budget(
    built: &mut Vec<BuiltTurn>,
    max_tokens: usize,
    stubs: &[String],
) -> bool {
    if tokens_of(built) <= max_tokens {
        return false;
    }
    let mut changed = false;
    for row in built.iter_mut() {
        if !row.carries_summary {
            continue;
        }
        let next = strip_summary_and_stubs(&row.turn.content, stubs);
        if next != row.turn.content {
            row.turn.content = next;
            row.summary = false;
            row.carries_summary = false;
            changed = true;
        }
    }
    let before = built.len();
    built.retain(|row| !(row.turn.role == "user" && row.turn.content.trim().is_empty()));
    changed || built.len() != before
}

fn strip_summary_and_stubs(content: &str, stubs: &[String]) -> String {
    if !content.starts_with(crate::llm::summary::SUMMARY_PREFIX) {
        return content.to_string();
    }
    let Some(pos) = content.find(crate::llm::summary::SUMMARY_PREFIX) else {
        return content.to_string();
    };
    let after = &content[pos + crate::llm::summary::SUMMARY_PREFIX.len()..];
    let rest = if let Some(disclaimer_at) = after.find(crate::llm::summary::SUMMARY_DISCLAIMER) {
        let end = pos
            + crate::llm::summary::SUMMARY_PREFIX.len()
            + disclaimer_at
            + crate::llm::summary::SUMMARY_DISCLAIMER.len();
        format!(
            "{}{}",
            content[..pos].trim_end(),
            content[end..].trim_start_matches(['\n', '\r'])
        )
    } else {
        crate::llm::summary::split_merged_user(content).1
    };
    let kept: Vec<&str> = rest
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !stubs.iter().any(|stub| stub == trimmed)
        })
        .collect();
    kept.join("\n").trim().to_string()
}

/// Same halving as [`force_under_budget`] uses for a standalone summary turn.
/// The disclaimer stays, and the user's own text is not the part that is cut.
fn shrink_carried_summary(built: &mut [BuiltTurn], max_tokens: usize) -> bool {
    let mut changed = false;
    let mut guard = 0;
    while tokens_of(built) > max_tokens && guard < 24 {
        guard += 1;
        let Some(index) = built.iter().position(|row| row.carries_summary) else {
            break;
        };
        let (block, user) = crate::llm::summary::split_merged_user(&built[index].turn.content);
        let len = char_len(&block);
        let next = (len / 2).max(40);
        let clipped = crate::llm::summary::clip_injected_summary(&block, next);
        if char_len(&clipped) >= len {
            break;
        }
        built[index].turn.content = join_summary_and_user(&clipped, &user);
        changed = true;
    }
    changed
}

/// System prompt plus the typed question. The summary turn and source bodies are not part of this.
fn must_fit_tokens(built: &[BuiltTurn]) -> usize {
    let system = built
        .iter()
        .find(|row| row.turn.role == "system")
        .map(|row| turn_tokens(&row.turn))
        .unwrap_or(0);
    let Some(latest) = built.iter().rev().find(|row| is_real_user(row)) else {
        return system;
    };
    let text = if !latest.sources.is_empty() {
        format!("【質問】\n{}", latest.question)
    } else {
        latest.question.clone()
    };
    system + turn_tokens(&ChatTurn::text("user", text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_estimate_weighs_digits_ascii_and_japanese_separately() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens(&"7".repeat(120)), 120);
        assert_eq!(estimate_tokens(&"a".repeat(120)), 40);
        assert_eq!(estimate_tokens(&"{\"}".repeat(40)), 40);
        assert_eq!(estimate_tokens(&"法".repeat(120)), 90);
        assert_eq!(estimate_tokens("第1条abc"), 4);
        assert_eq!(chars_within("法法法法法", 3), 4);
        assert_eq!(chars_within("123456", 3), 3);
        assert_eq!(chars_within("abcdefghij", 3), 9);
    }

    #[test]
    fn a_trimmed_tool_result_with_its_note_stays_inside_the_room_left() {
        let out = fit_tool_text("あ".repeat(100), 30, 10);
        assert!(out.ends_with(TOOL_RESULT_TRUNCATION_NOTE), "{out}");
        assert_eq!(estimate_tokens(&out), 20);
    }

    #[test]
    fn a_whole_note_that_fits_the_tool_room_is_kept() {
        let ceiling = 10_000;
        let mut assistant = ChatTurn::text("assistant", "ノートを読みます。");
        assistant.reasoning = Some("考".repeat(REASONING_CARRY_CAP));
        let mut turns = vec![
            ChatTurn::text("user", "問".repeat(tokens_to_chars(9_000))),
            assistant,
        ];
        let room = tool_room(&turns, ceiling, 1);
        let mut note = ChatTurn::text("tool", "記".repeat(tokens_to_chars(room / 4 * 4)));
        note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        let body = note.content.clone();
        turns.push(note);
        fit_followup_request(&mut turns, ceiling);
        assert_eq!(turns[2].content, body);
        assert!(turn_list_tokens(&turns) <= ceiling);
    }

    #[test]
    fn requests_keep_an_explicit_margin_inside_the_window() {
        assert_eq!(request_ceiling(110_000), 99_999);
        assert_eq!(request_ceiling(32_768), 29_789);
        let limit = request_ceiling(32_768);
        let ceiling = followup_ceiling(32_768, 10_000, 500);
        assert_eq!(ceiling, limit - 10_000 - reply_headroom_tokens(limit));
        assert!(((ceiling + 10_000) as f64) * ESTIMATE_SAFETY_MARGIN < 32_768.0);
        assert_eq!(followup_ceiling(4_000, 10_000, 500), 1);
    }

    fn src(id: &str, origin: &str, sort: i64, body: &str) -> LlmSourceRow {
        LlmSourceRow {
            id: id.into(),
            thread_id: "t".into(),
            sort_order: sort,
            origin: origin.into(),
            path: format!("C:\\{id}"),
            title: id.into(),
            paragraph_id: id.into(),
            body: body.into(),
            query: String::new(),
            created_at: sort,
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

    fn src_file(id: &str, origin: &str, sort: i64, body: &str) -> LlmSourceRow {
        let mut s = src(id, origin, sort, body);
        s.grain = "file".into();
        s
    }

    /// Without the id in the block, `read_unit` cannot be called and a shortened tool hit
    /// becomes a dead end.
    #[test]
    fn paragraph_sources_expose_their_id() {
        let out = format_sources(&[src("u1", "tool", 0, "本文")]);
        assert!(
            out.contains("(paragraph_id: u1)"),
            "paragraph grain must be readable via read_unit: {out}"
        );
        // A whole file has no single paragraph to re-read.
        let file = format_sources(&[src_file("f1", "attach", 0, "本文")]);
        assert!(
            !file.contains("paragraph_id"),
            "file grain must not advertise a paragraph id: {file}"
        );
    }

    #[test]
    fn an_attached_docx_shows_its_author_to_the_model() {
        let dir = std::env::temp_dir().join(format!("argos-docx-author-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("契約書.docx");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("word/document.xml", opts).unwrap();
        std::io::Write::write_all(
            &mut zip,
            "<w:document><w:body><w:p><w:r><w:t>本文の原告</w:t></w:r></w:p></w:body></w:document>"
                .as_bytes(),
        )
        .unwrap();
        zip.start_file("docProps/core.xml", opts).unwrap();
        std::io::Write::write_all(
            &mut zip,
            "<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:creator>山田 太郎</dc:creator><cp:lastModifiedBy>佐藤</cp:lastModifiedBy></cp:coreProperties>"
                .as_bytes(),
        )
        .unwrap();
        zip.finish().unwrap();

        let mut attached = src_file("契約書.docx", "attach", 0, "本文の原告");
        attached.path = path.to_string_lossy().into_owned();
        attached.cite_no = 1;
        let shown = format_sources(&[attached.clone()]);
        assert!(shown.contains("作成者: 山田 太郎"), "{shown}");
        assert!(shown.contains("最終更新者: 佐藤"), "{shown}");
        assert!(shown.contains("本文の原告"), "{shown}");
        let header_at = shown.find("作成者:").unwrap();
        let body_at = shown.find("本文の原告").unwrap();
        assert!(header_at < body_at, "{shown}");

        let mut searched = attached;
        searched.origin = "tool".into();
        let hidden = format_sources(&[searched]);
        assert!(!hidden.contains("作成者:"), "{hidden}");
        assert!(hidden.contains("本文の原告"), "{hidden}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn web_sources_are_labeled_and_have_no_paragraph_id() {
        let mut w = src("w1", "tool", 0, "スニペット");
        w.kind = "web".into();
        w.path = "https://example.com/case".into();
        w.title = "裁判例".into();
        w.paragraph_id.clear();
        let out = format_sources(&[w]);
        assert!(out.contains("（ウェブ）"), "{out}");
        assert!(out.contains("https://example.com/case"), "{out}");
        assert!(!out.contains("paragraph_id"), "{out}");
    }

    #[test]
    fn remote_sources_are_labeled_and_keep_paragraph_id() {
        let mut row = src("u9", "tool", 0, "本文");
        row.kind = "remote".into();
        row.path = r"\\host\share\a.txt".into();
        row.title = "a.txt".into();
        row.paragraph_id = r"\\host\share\a.txt#1".into();
        let out = format_sources(&[row]);
        assert!(out.contains("（リモート）"), "{out}");
        assert!(out.contains("(paragraph_id: "), "{out}");
    }

    fn consumed(
        id: &str,
        origin: &str,
        sort: i64,
        body: &str,
        user_id: &str,
        cite: i64,
    ) -> LlmSourceRow {
        let mut s = src(id, origin, sort, body);
        s.injected_user_message_id = user_id.into();
        s.cited_assistant_message_id = "a1".into();
        s.cite_no = cite;
        s
    }

    fn msg(id: &str, role: &str, content: &str) -> LlmMessageRow {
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
    fn history_sends_the_corrected_reply_not_the_original() {
        let mut assistant = msg("a1", "assistant", "現在の契約です。");
        assistant.original_content = "现在の契約です。".into();
        assistant.script_fix =
            r#"{"fixes":[{"at":0,"from":"现","to":"現"}],"rewritten":false}"#.into();
        let history = vec![msg("u1", "user", "契約は？"), assistant];
        let (turns, _) = assemble_turns("役割", &[], &history, 100_000);
        let body = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(body.contains("現在の契約です。"), "{body}");
        assert!(!body.contains('现'), "{body}");
    }

    #[test]
    fn a_candidate_source_gets_no_summary_stub() {
        let mut candidate = src("unused", "tool", 0, "本文");
        candidate.cite_no = 1;
        candidate.cited_assistant_message_id = "a1".into();
        let mut used = src("used", "tool", 1, "本文");
        used.cite_no = 2;
        let content = format!(
            "{}\n本文\n\n{}\n本文\n",
            citation_header_line(&candidate, 1, false),
            citation_header_line(&used, 2, false)
        );
        let lines = summary_stubs_for_tool(
            &content,
            &[candidate, used.clone()],
            Some(crate::llm::tools::TOOL_SEARCH),
        );
        assert_eq!(lines, vec![summary_stub_line(&used)]);
    }

    #[test]
    fn law_article_text_is_in_the_meter_and_can_be_trimmed() {
        let body = "売買".repeat(4_000);
        let mut tool = msg("t1", "tool", &body);
        tool.tool_name = crate::llm::tools::TOOL_LAW.into();
        let history = vec![msg("u1", "user", "民法第555条は？"), tool];
        let tokens = meter_usage_tokens("役割", &[], &history, "", 100, 100_000);
        assert!(
            tokens > estimate_tokens(&body) / 2,
            "tool text must count toward the meter, got {tokens}"
        );
        let mut turns = vec![ChatTurn {
            role: "tool".into(),
            content: body.clone(),
            name: Some(crate::llm::tools::TOOL_LAW.into()),
            tool_call_id: Some("c".into()),
            tool_calls: None,
            reasoning: None,
            images: Vec::new(),
        }];
        cap_tool_results(&mut turns, 1_000);
        assert!(turns[0].content.chars().count() < body.chars().count());
        let lines = summary_stubs_for_tool(
            "確認済み: 民法 第555条\n\n本文です",
            &[],
            Some(crate::llm::tools::TOOL_LAW),
        );
        assert_eq!(lines, vec!["確認済み: 民法 第555条".to_string()]);
        assert!(lines.iter().all(|line| !line.contains("本文です")));
    }

    #[test]
    fn notices_stay_out_of_later_turns() {
        let mut short = msg(
            "n1",
            "assistant",
            "ツール往復が上限の 8 回に達したため、続きの操作はせず、ここまでの資料で答えています。",
        );
        short.kind = crate::db::LLM_MESSAGE_NOTICE.into();
        let mut long = msg(
            "n2",
            "assistant",
            "ツール往復が上限の 8 回に達したため、残りの操作はしていません。",
        );
        long.kind = crate::db::LLM_MESSAGE_NOTICE.into();
        let mut unset = msg("n3", "assistant", "上限未設定の案内");
        unset.kind = crate::db::LLM_MESSAGE_NOTICE.into();
        let history = vec![
            msg("u1", "user", "調べて"),
            msg("a1", "assistant", "途中の答え"),
            short,
            long,
            unset,
            msg("u2", "user", "続き"),
        ];
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        let roles: Vec<&str> = turns.iter().map(|turn| turn.role.as_str()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
        assert_eq!(turns[2].content, "途中の答え");
        assert!(turns[3].content.contains("続き"));
        let blob = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!blob.contains("ツール往復"));
        assert!(!blob.contains("上限未設定"));
        let (_, stats) = assemble_turns("役割", &[], &history, 80_000);
        let without = vec![
            msg("u1", "user", "調べて"),
            msg("a1", "assistant", "途中の答え"),
            msg("u2", "user", "続き"),
        ];
        let (_, plain) = assemble_turns("役割", &[], &without, 80_000);
        assert_eq!(stats.total_tokens, plain.total_tokens);
    }

    #[test]
    fn notice_wording_without_the_flag_stays_in_context() {
        let history = vec![
            msg("u1", "user", "調べて"),
            msg(
                "a1",
                "assistant",
                "ツール往復が上限の 8 回に達したため、残りの操作はしていません。",
            ),
            msg("u2", "user", "続き"),
        ];
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        assert!(turns.iter().any(|turn| turn.content.contains("ツール往復")));
    }

    #[test]
    fn later_turns_replay_tool_results_without_reasoning() {
        let mut assistant = msg("a1", "assistant", "");
        assistant.reasoning = "これは思考です".into();
        assistant.tool_calls = r#"[{"id":"c1","type":"function","function":{"name":"search_index","arguments":"{\"query\":\"民法\"}"}}]"#.into();
        let mut tool = msg("t1", "tool", "検索結果の本文");
        tool.tool_call_id = "c1".into();
        tool.tool_name = "search_index".into();
        let history = vec![
            msg("u1", "user", "調べて"),
            assistant,
            tool,
            msg("u2", "user", "続き"),
        ];
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        let replayed = turns.iter().find(|t| t.role == "assistant").unwrap();
        assert!(replayed.reasoning.is_none());
        assert!(replayed.tool_calls.is_some());
        let tool_turn = turns.iter().find(|t| t.role == "tool").unwrap();
        assert_eq!(tool_turn.content, "検索結果の本文");
        assert_eq!(tool_turn.tool_call_id.as_deref(), Some("c1"));
        assert!(turns.iter().any(|t| t.content.contains("続き")));
    }

    #[test]
    fn recent_window_gives_way_when_a_tool_result_does_not_fit() {
        let mut tool = msg("t1", "tool", &"あ".repeat(20_000));
        tool.tool_call_id = "c1".into();
        let history = vec![msg("u1", "user", "調べて"), tool, msg("u2", "user", "続き")];
        let (turns, stats) = assemble_turns("役割", &[], &history, 1_000);
        assert!(!stats.question_exceeds);
        assert!(turns.iter().any(|t| t.content == "続き"));
        assert!(turns.iter().all(|t| t.content != "調べて"));
        assert!(!turns
            .iter()
            .any(|t| t.content.contains(&"あ".repeat(20_000))));
    }

    #[test]
    fn silent_end_notice_includes_the_finish_reason() {
        let notice = silent_end_notice("length");
        assert!(notice.contains("length"));
        assert!(silent_end_notice("  ").contains("不明"));
    }

    #[test]
    fn consumed_stays_on_originating_user() {
        let sources = vec![consumed("a", "attach", 0, "民法第1条", "u1", 1)];
        let history = vec![
            msg("u1", "user", "要約して"),
            msg("a1", "assistant", "要約です"),
            msg("u2", "user", "短く"),
        ];
        let (turns, stats) = assemble_turns("役割", &sources, &history, 80_000);
        assert!(turns[0].role == "system");
        assert!(turns[1].content.contains("【出典】"));
        assert!(turns[1].content.contains("[1]"));
        assert!(turns[1].content.contains("要約して"));
        assert!(!turns[3].content.contains("【出典】"));
        assert!(turns[3].content.contains("短く"));
        assert_eq!(stats.dropped_sources, 0);
        assert!(stats.consumed.is_empty());
    }

    #[test]
    fn pending_attaches_to_latest_user() {
        let mut pending = src("b", "attach", 1, "追送本文");
        pending.cite_no = 1;
        let sources = vec![pending];
        let history = vec![
            msg("u1", "user", "要約して"),
            msg("a1", "assistant", "要約です"),
            msg("u2", "user", "これも見て"),
        ];
        let (turns, stats) = assemble_turns("役割", &sources, &history, 80_000);
        assert!(!turns[1].content.contains("【出典】"));
        assert!(turns[3].content.contains("【出典】"));
        assert!(turns[3].content.contains("追送本文"));
        assert!(turns[3].content.contains("[1]"));
        assert_eq!(stats.consumed.len(), 1);
        assert_eq!(stats.consumed[0].cite_no, 1);
    }

    #[test]
    fn followup_pending_continues_cite_no() {
        let mut pending = src("b", "attach", 1, "追加");
        pending.cite_no = 2;
        let sources = vec![consumed("a", "attach", 0, "最初", "u1", 1), pending];
        let history = vec![
            msg("u1", "user", "要約して"),
            msg("a1", "assistant", "要約です"),
            msg("u2", "user", "これも"),
        ];
        let (turns, stats) = assemble_turns("役割", &sources, &history, 80_000);
        let first_user = turns.iter().find(|t| t.role == "user").unwrap();
        let second_user = turns.iter().rev().find(|t| t.role == "user").unwrap();
        assert!(first_user.content.contains("[1]"));
        assert!(second_user.content.contains("[2]"));
        assert!(!second_user.content.contains("最初"));
        assert_eq!(stats.consumed[0].cite_no, 2);
    }

    #[test]
    fn drops_old_search_before_attach() {
        let long = "あ".repeat(5000);
        let sources = vec![
            src("keep", "attach", 0, "添付本文"),
            src("old", "search", 1, &long),
            src("new", "search", 2, "新しいヒット"),
        ];
        let history = vec![msg("u1", "user", "Q")];
        let (turns, stats) = assemble_turns("", &sources, &history, 2_000);
        let blob = turns
            .iter()
            .find(|t| t.role == "user")
            .map(|t| t.content.as_str())
            .unwrap_or("");
        assert!(blob.contains("添付本文"), "{blob}");
        assert_eq!(stats.dropped_sources, 1);
        assert!(!blob.contains(&long));
    }

    #[test]
    fn keeps_file_grain_search_before_unit_search() {
        let long = "あ".repeat(5000);
        let sources = vec![
            src_file("full", "search", 0, "契約書全文"),
            src("old", "search", 1, &long),
        ];
        let history = vec![msg("u1", "user", "Q")];
        let (turns, stats) = assemble_turns("", &sources, &history, 2_000);
        let blob = turns
            .iter()
            .find(|t| t.role == "user")
            .map(|t| t.content.as_str())
            .unwrap_or("");
        assert!(blob.contains("契約書全文"), "{blob}");
        assert_eq!(stats.dropped_sources, 1);
        assert!(!blob.contains(&long));
    }

    #[test]
    fn no_sources_is_plain_history() {
        let history = vec![msg("u1", "user", "hello")];
        let (turns, _) = assemble_turns("sys", &[], &history, 8_000);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].content, "hello");
        assert!(!turns[1].content.contains("【出典】"));
    }

    #[test]
    fn citation_guide_when_sources() {
        let sources = vec![src("a", "attach", 0, "本文")];
        let history = vec![msg("u1", "user", "Q")];
        let (turns, _) = assemble_turns("役割", &sources, &history, 80_000);
        assert!(turns[0].role == "system");
        assert!(turns[0].content.contains("[n]"));
        assert!(turns[1].content.contains("【出典】"));
    }

    #[test]
    fn parse_cited_nos_from_prose() {
        let nos = parse_cited_nos("契約は成立している [2]。解除は [5] による。");
        assert_eq!(nos, HashSet::from([2, 5]));
    }

    #[test]
    fn parse_cited_nos_in_mermaid_label() {
        let nos = parse_cited_nos(
            "```mermaid\nflowchart LR\n  Kg[\"請求原因：契約成立 [2]\"]\n  K1[\"抗弁 [13]\"]\n```",
        );
        assert!(nos.contains(&2), "{nos:?}");
        assert!(nos.contains(&13), "{nos:?}");
    }

    #[test]
    fn parse_cited_nos_skips_markdown_links() {
        let nos = parse_cited_nos("see [1](https://example.com) and cite [2].");
        assert_eq!(nos, HashSet::from([2]));
    }

    #[test]
    fn parse_cited_nos_ignores_fullwidth_brackets() {
        let nos = parse_cited_nos("全角［3］と半角[4]");
        assert_eq!(nos, HashSet::from([4]));
    }

    #[test]
    fn consumed_cited_keeps_only_numbers_in_answer() {
        let consumed = vec![
            ("tool-a".into(), 1),
            ("tool-b".into(), 2),
            ("attach-c".into(), 3),
        ];
        let kept = consumed_cited_in_answer(&consumed, "根拠は [2] です。");
        assert_eq!(kept, vec![("tool-b".to_string(), 2)]);
    }

    #[test]
    fn consumed_cited_empty_when_answer_has_no_brackets() {
        let consumed = vec![("tool-a".into(), 1), ("attach-b".into(), 2)];
        let kept = consumed_cited_in_answer(&consumed, "検索しましたが該当なし。");
        assert!(kept.is_empty());
    }

    #[test]
    fn phantom_cites_when_answer_uses_unknown_number() {
        let mut s = src("a", "attach", 0, "本文");
        s.cite_no = 1;
        assert!(answer_has_phantom_cites("根拠は [3] です。", &[s]));
    }

    #[test]
    fn phantom_cites_false_when_number_exists() {
        let mut s = src("a", "attach", 0, "本文");
        s.cite_no = 1;
        assert!(!answer_has_phantom_cites("根拠は [1] です。", &[s]));
    }

    #[test]
    fn phantom_cites_skips_markdown_links() {
        let mut s = src("a", "attach", 0, "本文");
        s.cite_no = 2;
        assert!(!answer_has_phantom_cites(
            "see [1](https://example.com) and cite [2].",
            &[s]
        ));
    }

    #[test]
    fn phantom_cites_false_when_no_brackets() {
        assert!(!answer_has_phantom_cites("検索しました。", &[]));
    }

    #[test]
    fn sources_for_consumed_keeps_cite_order() {
        let mut a = src("a", "tool", 0, "A");
        a.cite_no = 3;
        let mut b = src("b", "tool", 1, "B");
        b.cite_no = 1;
        let kept = sources_for_consumed(&[a, b], &[("b".into(), 1), ("a".into(), 3)]);
        assert_eq!(
            kept.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["b", "a"]
        );
    }

    #[test]
    fn final_source_turn_is_user_role_with_cite_hint() {
        let mut s = src("hit", "tool", 0, "民法第936条");
        s.cite_no = 2;
        s.title = "民法.md".into();
        let turn = final_source_turn(&[s], false).expect("block");
        assert_eq!(turn.role, "user");
        assert!(turn.content.contains("【出典】"), "{}", turn.content);
        assert!(turn.content.contains("[2]"), "{}", turn.content);
        assert!(turn.content.contains("民法第936条"), "{}", turn.content);
        assert!(turn.content.contains("[n]"), "{}", turn.content);
        assert!(
            !turn.content.contains("ツールはこれ以上"),
            "{}",
            turn.content
        );
    }

    #[test]
    fn final_source_turn_stop_tools_without_hits() {
        let turn = final_source_turn(&[], true).expect("stop");
        assert_eq!(turn.role, "user");
        assert!(turn.content.contains("ツールはこれ以上"));
        assert!(!turn.content.contains("【出典】"));
    }

    #[test]
    fn pending_ocr_is_not_injected() {
        let mut pending = src("img", "attach", 0, "");
        pending.kind = "image".into();
        pending.ocr_status = "pending".into();
        pending.grain = "file".into();
        let history = vec![msg("u1", "user", "要約して")];
        let (turns, stats) = assemble_turns("役割", &[pending], &history, 80_000);
        let user = turns.iter().find(|t| t.role == "user").unwrap();
        assert!(!user.content.contains("【出典】"), "{}", user.content);
        assert_eq!(stats.consumed.len(), 0);
    }

    #[test]
    fn image_transcript_note_in_block() {
        let mut img = src("img", "attach", 0, "契約書の写真");
        img.kind = "image".into();
        img.grain = "file".into();
        let out = format_sources(&[img]);
        assert!(out.contains(IMAGE_TRANSCRIPT_NOTE), "{out}");
        assert!(out.contains("契約書の写真"), "{out}");
    }

    fn img_page(id: &str, page: u32, body: &str) -> LlmSourceRow {
        let mut s = src(id, "attach", page as i64, body);
        s.path = r"C:\docs\契約.pdf".into();
        s.title = format!("契約.pdf（{page}ページ目）");
        s.paragraph_id = format!("pdf-page:{page}");
        s.kind = "image".into();
        s.grain = "file".into();
        s
    }

    #[test]
    fn format_sources_merges_scan_pdf_pages() {
        let mut a = img_page("p1", 1, "一枚目");
        a.cite_no = 2;
        let mut b = img_page("p2", 2, "二枚目");
        b.cite_no = 3;
        let mut c = img_page("p3", 3, "三枚目");
        c.cite_no = 4;
        let out = format_sources(&[a, b, c]);
        assert_eq!(out.matches("[2]").count(), 1, "{out}");
        assert!(!out.contains("[3]"), "{out}");
        assert!(out.contains("契約.pdf"), "{out}");
        assert!(!out.contains("（1ページ目）"), "{out}");
        assert!(out.contains("## 1ページ目"), "{out}");
        assert!(out.contains("## 2ページ目"), "{out}");
        assert!(out.contains("一枚目"), "{out}");
        assert!(!out.contains("paragraph_id"), "{out}");
        assert_eq!(out.matches(IMAGE_TRANSCRIPT_NOTE).count(), 1, "{out}");
    }

    #[test]
    fn format_sources_skips_pending_page_body() {
        let a = img_page("p1", 1, "一枚目");
        let mut pending = img_page("p2", 2, "");
        pending.ocr_status = "pending".into();
        let out = format_sources(&[a, pending]);
        assert!(out.contains("一枚目"), "{out}");
        assert!(out.contains("## 1ページ目"), "{out}");
        assert!(!out.contains("## 2ページ目"), "{out}");
    }

    #[test]
    fn format_sources_omits_dropped_pages() {
        let pages = vec![
            img_page("p1", 1, "一枚目"),
            img_page("p2", 2, "二枚目"),
            img_page("p3", 3, "三枚目"),
        ];
        let shown = vec![pages[0].clone(), pages[1].clone()];
        let out = format_sources_with_pool(&shown, &pages);
        assert!(out.contains("（3ページ以降は文字数のため省略）"), "{out}");
        assert!(!out.contains("三枚目"), "{out}");
    }

    #[test]
    fn format_sources_single_image_has_no_page_heading() {
        let mut photo = src("pic", "attach", 0, "写真");
        photo.kind = "image".into();
        photo.grain = "file".into();
        photo.path = r"C:\img\写真.jpg".into();
        photo.title = "写真.jpg".into();
        photo.paragraph_id.clear();
        let out = format_sources(&[photo]);
        assert!(!out.contains("ページ目"), "{out}");
        assert!(out.contains("写真"), "{out}");
    }

    #[test]
    fn format_sources_does_not_merge_text_hit_with_image() {
        let mut img = img_page("p1", 1, "書き起こし");
        img.cite_no = 1;
        let mut hit = src("hit", "tool", 1, "検索ヒット");
        hit.path = r"C:\docs\契約.pdf".into();
        hit.title = "契約.pdf".into();
        hit.cite_no = 5;
        let out = format_sources(&[img, hit]);
        assert!(out.contains("[1]"), "{out}");
        assert!(out.contains("[5]"), "{out}");
        assert!(out.contains("検索ヒット"), "{out}");
        assert!(out.contains("書き起こし"), "{out}");
        assert_eq!(out.matches("【出典】").count(), 1);
        assert!(out.contains("paragraph_id: hit"), "{out}");
    }

    #[test]
    fn assemble_consumes_all_pages_same_cite() {
        let pages = vec![
            img_page("p1", 1, "一枚目"),
            img_page("p2", 2, "二枚目"),
            img_page("p3", 3, "三枚目"),
        ]
        .into_iter()
        .map(|mut page| {
            page.cite_no = 1;
            page
        })
        .collect::<Vec<_>>();
        let history = vec![msg("u1", "user", "要約して")];
        let (turns, stats) = assemble_turns("役割", &pages, &history, 80_000);
        assert_eq!(stats.consumed.len(), 3);
        assert!(stats.consumed.iter().all(|c| c.cite_no == 1));
        let user = turns.iter().find(|t| t.role == "user").unwrap();
        assert_eq!(user.content.matches("[1]").count(), 1, "{}", user.content);
        assert!(user.content.contains("## 1ページ目"), "{}", user.content);
        assert!(user.content.contains("三枚目"), "{}", user.content);
    }

    #[test]
    fn assemble_inherits_sibling_cite_no() {
        let mut first = img_page("p1", 1, "一枚目");
        first.cite_no = 7;
        first.injected_user_message_id = "u1".into();
        let second = img_page("p2", 2, "二枚目");
        let history = vec![
            msg("u1", "user", "要約して"),
            msg("a1", "assistant", "要約です"),
            msg("u2", "user", "続き"),
        ];
        let (_, stats) = assemble_turns("役割", &[first, second], &history, 80_000);
        assert_eq!(stats.consumed.len(), 1);
        assert_eq!(stats.consumed[0].id, "p2");
        assert_eq!(stats.consumed[0].cite_no, 7);
    }

    fn exchange(n: u32, user_body: &str) -> Vec<LlmMessageRow> {
        vec![
            msg(&format!("u{n}"), "user", user_body),
            msg(&format!("a{n}"), "assistant", "答"),
        ]
    }

    #[test]
    fn drops_old_turns_in_a_batch_before_the_latest_source_body() {
        let body = "出".repeat(400);
        let mut attach = src("keep", "attach", 0, &body);
        attach.cite_no = 9;
        attach.path = r"C:\docs\添付.txt".into();
        attach.title = "添付.txt".into();
        attach.paragraph_id.clear();
        let mut history = Vec::new();
        for n in 1..8 {
            history.extend(exchange(n, &"あ".repeat(80)));
        }
        history.push(msg("u8", "user", "今回の質問"));
        let (turns, stats) = assemble_turns("役割", &[attach], &history, 480);
        let users: Vec<&str> = turns
            .iter()
            .filter(|turn| turn.role == "user")
            .map(|turn| turn.content.as_str())
            .collect();
        assert!(stats.truncated, "turns={users:?}");
        assert!(
            users.len() <= 4,
            "a batch of old exchanges should leave: {users:?}"
        );
        assert!(users.iter().any(|text| text.contains("今回の質問")));
        assert!(
            users.iter().any(|text| text.contains(&body)),
            "the latest attachment stays while old turns go: {users:?}"
        );
        assert!(users.len() >= 2, "the last two user turns stay: {users:?}");
        let filler = users
            .iter()
            .filter(|text| text.contains(&"あ".repeat(80)))
            .count();
        assert!(
            filler <= 1,
            "only a protected recent turn may still carry the filler: {users:?}"
        );
    }

    #[test]
    fn trim_batch_keeps_the_same_prefix_on_the_next_send() {
        let mut history = Vec::new();
        for n in 1..8 {
            history.extend(exchange(n, &"あ".repeat(80)));
        }
        history.push(msg("u8", "user", &"あ".repeat(80)));
        let budget = 300;
        let (first, _) = assemble_turns("役割", &[], &history, budget);
        history.push(msg("u9", "user", "追加"));
        let (second, _) = assemble_turns("役割", &[], &history, budget);
        assert!(
            second.len() >= first.len().saturating_sub(1),
            "the next send must not drop another batch: first {} second {}",
            first.len(),
            second.len()
        );
        // The new user sits directly after the previous user, so those two turns become one.
        let merged_at = first.len() - 1;
        for (index, turn) in first.iter().take(merged_at).enumerate() {
            assert_eq!(second[index].role, turn.role);
            assert_eq!(second[index].content, turn.content);
        }
        let tail = second.last().unwrap();
        assert_eq!(tail.role, "user");
        assert!(tail.content.contains(&"あ".repeat(80)), "{}", tail.content);
        assert!(tail.content.contains("追加"), "{}", tail.content);
    }

    #[test]
    fn search_hit_body_is_sent_once() {
        let body = "民法第1条の本文です。重複してはいけません。";
        let mut hit = consumed("a", "tool", 0, body, "u1", 12);
        hit.path = r"C:\law\民法.txt".into();
        hit.title = "民法.txt".into();
        hit.paragraph_id = r"C:\law\民法.txt#1".into();
        let tool_body = format_sources(&[hit.clone()]);
        let mut assistant = msg("a1", "assistant", "");
        assistant.tool_calls = r#"[{"id":"c1","type":"function","function":{"name":"search_index","arguments":"{}"}}]"#.into();
        let mut tool = msg("t1", "tool", &tool_body);
        tool.tool_call_id = "c1".into();
        tool.tool_name = "search_index".into();
        let history = vec![
            msg("u1", "user", "調べて"),
            assistant,
            tool,
            msg("u2", "user", "続き"),
        ];
        let (turns, _) = assemble_turns("役割", &[hit], &history, 80_000);
        let blob = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(blob.matches(body).count(), 1, "{blob}");
        assert!(blob.contains("[12]"), "{blob}");
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(user.content.contains(body), "{}", user.content);
    }

    #[test]
    fn old_sources_become_deterministic_stubs_without_new_cite_numbers() {
        let body = "これは古い本文でスタブに置き換わる";
        let mut hit = consumed("a", "tool", 0, body, "u1", 12);
        hit.path = r"C:\law\民法.txt".into();
        hit.title = "民法.txt".into();
        hit.paragraph_id = r"C:\law\民法.txt#4".into();
        let history = vec![
            msg("u1", "user", "最初"),
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続きの答え"),
            msg("u3", "user", "最新"),
        ];
        let (turns, stats) = assemble_turns("役割", &[hit.clone()], &history, 80_000);
        assert_eq!(stats.dropped_sources, 0);
        let first = turns.iter().find(|turn| turn.role == "user").unwrap();
        let stub = source_stub_line(&hit);
        assert_eq!(stub, "既読 [12] 民法.txt (C:\\law\\民法.txt#4)");
        assert!(first.content.contains(&stub), "{}", first.content);
        assert!(!first.content.contains(body), "{}", first.content);
        assert!(turns.iter().any(|turn| turn.content.contains("最新")));
        let (again, _) = assemble_turns("役割", &[hit], &history, 80_000);
        assert_eq!(again[1].content, first.content);
    }

    #[test]
    fn old_tool_result_outside_the_recent_window_is_a_fixed_stub() {
        let body = "検索メモ".repeat(80);
        let mut tool = msg("t1", "tool", &body);
        tool.tool_call_id = "c1".into();
        let history = vec![
            msg("u1", "user", "最初"),
            tool,
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "三つ目"),
            msg("a3", "assistant", "了解"),
            msg("u4", "user", "最新"),
        ];
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        let old = turns.iter().find(|turn| turn.role == "tool").unwrap();
        assert_eq!(old.content, OLD_TOOL_STUB);
        assert!(turns.iter().any(|turn| turn.content == "最新"));
    }

    #[test]
    fn tool_stub_cutoff_waits_for_a_full_batch() {
        let system = BuiltTurn {
            turn: ChatTurn::text("system", "役割"),
            sources: Vec::new(),
            original_sources: Vec::new(),
            question: String::new(),
            message_id: String::new(),
            tool_backup: None,
            summary: false,
            steer: false,
            carries_summary: false,
        };
        let mut built = vec![system.clone()];
        for id in ["u1", "u2", "u3"] {
            built.push(built_user(id, id, false));
            built.push(BuiltTurn {
                turn: ChatTurn::text("assistant", "ok"),
                sources: Vec::new(),
                original_sources: Vec::new(),
                question: String::new(),
                message_id: format!("a-{id}"),
                tool_backup: None,
                summary: false,
                steer: false,
                carries_summary: false,
            });
        }
        assert_eq!(
            tool_stub_cutoff_index(&built),
            0,
            "one excess user should not advance the tool stub line yet"
        );
        assert!(
            tool_stub_cutoff_index(&built) < first_recent_index(&built),
            "deferred cutoff stubs no tools before the recent window"
        );
        built.push(built_user("u4", "u4", false));
        assert_eq!(
            tool_stub_cutoff_index(&built),
            first_recent_index(&built),
            "a full batch restores the usual cutoff"
        );
    }

    #[test]
    fn pdf_page_stub_uses_the_page_and_keeps_the_cite_number() {
        let mut page = src("p3", "attach", 3, "三枚目の本文");
        page.path = r"C:\docs\契約.pdf".into();
        page.title = "契約.pdf（3ページ目）".into();
        page.paragraph_id = "pdf-page:3".into();
        page.kind = "image".into();
        page.grain = "file".into();
        page.cite_no = 12;
        page.injected_user_message_id = "u1".into();
        assert_eq!(
            source_stub_line(&page),
            "既読 [12] 契約.pdf (3ページ目) （全6文字。続きは read_unit の cite_no と articles、または start と end）"
        );
    }

    #[test]
    fn assembly_budget_reserves_reply_tools_and_schema() {
        let limit = 260_000;
        let schema = 2_000;
        let reply = reply_headroom_tokens(limit);
        let tools = tool_result_allowance_tokens(limit);
        let budget = limit - reply - tools - schema;
        assert_eq!(reply, 26_000);
        assert_eq!(tools, 65_000);
        assert_eq!(budget, limit - reply - tools - schema);
        assert!(budget + reply + tools + schema <= limit);
        let small = 1_000usize
            .saturating_sub(reply_headroom_tokens(1_000))
            .saturating_sub(tool_result_allowance_tokens(1_000))
            .saturating_sub(5_000)
            .max(1);
        assert_eq!(small, 1);
        let source = src("a", "attach", 0, "本文");
        let history = vec![msg("u1", "user", "質問")];
        let (turns, stats) = assemble_turns("役割", &[source], &history, budget);
        assert!(!stats.truncated);
        assert!(turns.iter().any(|turn| turn.content.contains("本文")));
    }

    #[test]
    fn large_old_file_is_stubbed_before_trim_so_fitting_turns_stay() {
        let body = "あ".repeat(40_000);
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 12;
        file.injected_user_message_id = "u1".into();
        file.path = r"C:\docs\big.txt".into();
        file.title = "big.txt".into();
        file.paragraph_id.clear();
        let mut history = vec![msg("u1", "user", "最初"), msg("a1", "assistant", "答え")];
        for n in 2..8 {
            history.push(msg(&format!("u{n}"), "user", &format!("質問{n}")));
            history.push(msg(&format!("a{n}"), "assistant", "答"));
        }
        history.push(msg("u8", "user", "質問8"));
        let (turns, stats) = assemble_turns("役割", &[file], &history, 32_000);
        let users: Vec<&str> = turns
            .iter()
            .filter(|turn| turn.role == "user")
            .map(|turn| turn.content.as_str())
            .collect();
        assert!(
            users.iter().any(|text| text.contains("質問2")),
            "stubbed file must not push out turns that fit: {users:?}"
        );
        assert!(users.iter().any(|text| text.contains("質問7")));
        assert!(users
            .iter()
            .any(|text| *text == "質問8" || text.contains("質問8")));
        assert!(users.iter().any(|text| text.contains("既読 [12]")));
        assert!(!users.iter().any(|text| text.contains(&body)));
        assert!(stats.total_tokens < 32_000, "{}", stats.total_tokens);
        assert!(!stats.question_exceeds);
    }

    #[test]
    fn tiny_budget_keeps_the_recent_window_and_the_stub() {
        let mut hit = consumed("a", "tool", 0, &"本文".repeat(500), "u1", 12);
        hit.path = r"C:\law\民法.txt".into();
        hit.title = "民法.txt".into();
        hit.paragraph_id = r"C:\law\民法.txt#1".into();
        let mut history = Vec::new();
        for n in 1..8 {
            history.push(msg(&format!("u{n}"), "user", &format!("質問{n}")));
            history.push(msg(&format!("a{n}"), "assistant", "答"));
        }
        history.push(msg("u8", "user", "質問8"));
        let (turns, _) = assemble_turns("役割", &[hit], &history, 195);
        let users: Vec<&str> = turns
            .iter()
            .filter(|turn| turn.role == "user")
            .map(|turn| turn.content.as_str())
            .collect();
        assert!(users.len() >= 2, "the last two user turns stay: {users:?}");
        assert!(users.iter().any(|text| text.contains("質問8")));
        assert!(users.iter().any(|text| text.contains("質問7")));
        let blob = users.join("\n");
        assert!(blob.contains("既読 [12]"), "{blob}");
    }

    #[test]
    fn recent_read_keeps_the_body_when_the_older_owner_is_stubbed() {
        let body = "再読した段落の本文です。消えてはいけません。";
        let mut hit = consumed("a", "tool", 0, body, "u1", 4);
        hit.path = r"C:\law\民法.txt".into();
        hit.title = "民法.txt".into();
        hit.paragraph_id = r"C:\law\民法.txt#9".into();
        let tool_body = format_sources(&[hit.clone()]);
        let mut assistant = msg("a2", "assistant", "");
        assistant.tool_calls =
            r#"[{"id":"c2","type":"function","function":{"name":"read_unit","arguments":"{}"}}]"#
                .into();
        let mut tool = msg("t2", "tool", &tool_body);
        tool.tool_call_id = "c2".into();
        tool.tool_name = "read_unit".into();
        let history = vec![
            msg("u1", "user", "最初"),
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "読み直して"),
            assistant,
            tool,
            msg("u3", "user", "最新"),
        ];
        let (turns, _) = assemble_turns("役割", &[hit], &history, 80_000);
        let blob = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(blob.matches(body).count(), 1, "{blob}");
        let tool_turn = turns.iter().find(|turn| turn.role == "tool").unwrap();
        assert!(tool_turn.content.contains(body), "{}", tool_turn.content);
        let first = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(!first.content.contains(body), "{}", first.content);
        assert!(first.content.contains("既読 [4]"), "{}", first.content);
    }

    #[test]
    fn huge_pending_attachment_is_truncated_and_still_sent() {
        let body = "添".repeat(20_000);
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 5;
        file.path = r"C:\docs\添付.txt".into();
        file.title = "添付.txt".into();
        file.paragraph_id.clear();
        let (turns, stats) = assemble_turns("役割", &[file], &[msg("u1", "user", "見て")], 2_000);
        assert!(!stats.question_exceeds);
        assert!(stats.truncated);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(user.content.contains("見て"), "{}", user.content);
        assert!(user.content.contains("【質問】"), "{}", user.content);
        assert!(
            !user.content.contains(&body),
            "the attachment is cut to fit"
        );
        assert!(
            user.content.contains("[5]") || user.content.contains("添"),
            "a header or a body prefix stays whenever the question fits: {}",
            user.content.chars().take(240).collect::<String>()
        );
        assert!(!user.content.contains("既読 [5]"), "{}", user.content);
        assert!(
            user.content
                .contains("文字のみ。全20000文字。続きは start="),
            "a cut attachment must name the cut and the total"
        );
        assert!(user.content.contains("または条番号"), "{}", user.content);
    }

    #[test]
    fn attachment_that_fits_is_not_marked_for_reread() {
        let body = "第1条（目的）\n短い契約。";
        let mut file = src_file("f", "attach", 0, body);
        file.cite_no = 1;
        file.path = r"C:\docs\a.txt".into();
        file.title = "a.txt".into();
        file.paragraph_id.clear();
        let (turns, stats) = assemble_turns("役割", &[file], &[msg("u1", "user", "見て")], 8_000);
        assert!(!stats.truncated);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(user.content.contains(body), "{}", user.content);
        assert!(!user.content.contains("文字のみ"), "{}", user.content);
    }

    /// A two-paragraph .docx whose outline shows `P2: （空）`.
    fn outline_docx() -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("argos-ctx-outline-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("契約.docx");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        std::io::Write::write_all(
            &mut zip,
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>BODY</w:t></w:r></w:p><w:p/></w:body></w:document>"#,
        )
        .unwrap();
        zip.finish().unwrap();
        (dir, path)
    }

    fn attached(
        mut source: LlmSourceRow,
        cite_no: i64,
        path: &std::path::Path,
        user_id: &str,
    ) -> LlmSourceRow {
        source.cite_no = cite_no;
        source.path = path.to_string_lossy().into_owned();
        source.title = "契約.docx".into();
        source.paragraph_id.clear();
        source.injected_user_message_id = user_id.into();
        source
    }

    #[test]
    fn a_quoted_passage_does_not_carry_the_whole_outline() {
        let (dir, path) = outline_docx();
        let quote = attached(src("q", "attach", 0, "引用した段落"), 1, &path, "");
        let history = [msg("u1", "user", "直して")];
        let (turns, _) = assemble_turns("役割", &[quote], &history, 8_000);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(user.content.contains("引用した段落"), "{}", user.content);
        assert!(!user.content.contains("P2: （空）"), "{}", user.content);
        assert!(!user.content.contains("BODY"), "{}", user.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_attached_twice_is_outlined_once() {
        let (dir, path) = outline_docx();
        let history = [
            msg("u1", "user", "見て"),
            msg("a1", "assistant", "確認しました"),
            msg("u2", "user", "直して"),
        ];
        for (first_turn, second_turn) in [("", ""), ("u1", "")] {
            let sources = [
                attached(src_file("a", "attach", 0, "抽出A"), 1, &path, first_turn),
                attached(src_file("b", "attach", 1, "抽出B"), 2, &path, second_turn),
            ];
            let (turns, _) = assemble_turns("役割", &sources, &history, 8_000);
            let outlines: Vec<usize> = turns
                .iter()
                .map(|turn| turn.content.matches("P2: （空）").count())
                .collect();
            assert_eq!(outlines.iter().sum::<usize>(), 1, "{outlines:?}");
            assert_eq!(outlines.last(), Some(&1), "{outlines:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn office_attachments_carry_a_structure_outline_that_is_not_stored() {
        let (dir, path) = outline_docx();

        let mut file = src_file("f", "attach", 0, "抽出した本文");
        file.cite_no = 1;
        file.path = path.to_string_lossy().into_owned();
        file.title = "契約.docx".into();
        file.paragraph_id.clear();
        let history = [msg("u1", "user", "直して")];
        let (turns, stats) = assemble_turns("役割", std::slice::from_ref(&file), &history, 8_000);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        let outline = user.content.find("P2: （空）").expect(&user.content);
        let question = user.content.rfind("【質問】").unwrap();
        assert!(outline < question, "{}", user.content);
        assert!(user.content.contains("抽出した本文"), "{}", user.content);
        assert_eq!(history[0].content, "直して");
        assert_eq!(file.body, "抽出した本文");
        assert_eq!(
            stats.total_tokens,
            turns.iter().map(turn_tokens).sum::<usize>()
        );

        let tight = stats.total_tokens - 20;
        let (turns, _) = assemble_turns("役割", &[file], &history, tight);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(!user.content.contains("P2: （空）"), "{}", user.content);
        assert!(user.content.contains("抽出した本文"), "{}", user.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn followup_keeps_a_reread_that_the_stubbed_attachment_no_longer_shows() {
        let later = "第8条だけの固有文言です。後続でも残す。";
        let mut body = String::from("第1条（目的）\n");
        body.push_str(&"甲".repeat(8_000));
        body.push_str("\n\n第8条（解除）\n");
        body.push_str(later);
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 1;
        file.path = r"C:\docs\契約.txt".into();
        file.title = "契約.txt".into();
        file.paragraph_id.clear();
        file.injected_user_message_id = "u1".into();
        let tool_body = format!(
            "【出典】\n[1] 契約.txt — C:\\docs\\契約.txt\n［再読］第8条。100文字目から120文字目。全20文字\n{later}\n"
        );
        let mut assistant = msg("a1", "assistant", "第8条を確認します [1]");
        assistant.tool_calls =
            r#"[{"id":"c1","type":"function","function":{"name":"read_unit","arguments":"{}"}}]"#
                .into();
        let mut tool = msg("t1", "tool", &tool_body);
        tool.tool_call_id = "c1".into();
        tool.tool_name = "read_unit".into();
        let history = vec![
            msg("u1", "user", "契約を見て"),
            assistant,
            tool,
            msg("u2", "user", "第8条は何ですか"),
        ];
        let original = file.body.clone();
        let (turns, _) = assemble_turns("役割", &[file.clone()], &history, 1_200);
        assert_eq!(
            file.body, original,
            "assembling must not rewrite the stored body"
        );
        let blob = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            blob.contains(later),
            "the article re-read stays when the attachment excerpt lost it: {blob}"
        );
        assert!(
            blob.contains("articles") || blob.contains("start="),
            "the stub or the cut still says how to re-read: {blob}"
        );
        assert!(!blob.contains(&"甲".repeat(8_000)));
    }

    #[test]
    fn followup_keeps_article_one_tail_when_its_opening_is_still_in_the_excerpt() {
        let opening = "VISIBLE_OPENING_TEXT_123456";
        let tail = "UNIQUE_TAIL_PAST_THE_CUT_99";
        let eighth = "ARTICLE_EIGHT_PAST_THE_CUT";
        assert!(opening.chars().count() >= 24);
        assert!(tail.chars().count() >= 24);
        let mut body = format!("第1条（目的）\n{opening}\n");
        body.push_str(&"甲".repeat(6_000));
        body.push_str(&format!("\n{tail}\n\n第8条（後）\n{eighth}\n"));
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 1;
        file.path = r"C:\docs\契約.txt".into();
        file.title = "契約.txt".into();
        file.paragraph_id.clear();
        file.injected_user_message_id = "u1".into();
        let tool_for = |marker: &str, label: &str| {
            let mut assistant = msg("a1", "assistant", "確認します [1]");
            assistant.tool_calls = r#"[{"id":"c1","type":"function","function":{"name":"read_unit","arguments":"{}"}}]"#.into();
            let mut tool = msg(
                "t1",
                "tool",
                &format!(
                    "【出典】\n[1] 契約.txt — C:\\docs\\契約.txt\n［再読］{label}。1文字目から80文字目。全80文字\n{opening}\n{marker}\n"
                ),
            );
            tool.tool_call_id = "c1".into();
            tool.tool_name = "read_unit".into();
            (assistant, tool)
        };
        let mut saw = false;
        for budget in [900usize, 1_000, 1_100, 1_200, 1_400] {
            let (assistant, tool) = tool_for(eighth, "第8条");
            let history = vec![
                msg("u1", "user", "契約を見て"),
                assistant,
                tool,
                msg("u2", "user", "続きは"),
            ];
            let (turns, _) = assemble_turns("役割", &[file.clone()], &history, budget);
            let user = turns
                .iter()
                .find(|turn| turn.content.contains("契約を見て"))
                .unwrap();
            let blob = turns
                .iter()
                .map(|turn| turn.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if !user.content.contains(opening)
                || user.content.contains(tail)
                || user.content.contains(eighth)
            {
                continue;
            }
            if !blob.contains(eighth) {
                continue;
            }
            saw = true;
            let (assistant, tool) = tool_for(tail, "第1条");
            let history = vec![
                msg("u1", "user", "契約を見て"),
                assistant,
                tool,
                msg("u2", "user", "続きは"),
            ];
            let (turns, _) = assemble_turns("役割", &[file.clone()], &history, budget);
            let blob = turns
                .iter()
                .map(|turn| turn.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                blob.contains(tail),
                "budget {budget} kept 第8条 but dropped the tail of 第1条: {blob}"
            );
        }
        assert!(saw, "no budget both showed the opening and restored 第8条");
    }

    #[test]
    fn quoting_the_ending_does_not_drop_that_cites_reread() {
        let ending = "ただし、乙の故意又は重大な過失による場合はこの限りでない。";
        let article = format!("{}{ending}", "償".repeat(560));
        let body = format!(
            "第1条（目的）\n{}\n\n第8条（賠償）\n{article}\n",
            "前".repeat(4_000)
        );
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 1;
        file.path = r"C:\docs\契約.txt".into();
        file.title = "契約.txt".into();
        file.paragraph_id.clear();
        file.injected_user_message_id = "u1".into();
        let tool_body = format!(
            "【出典】\n[1] 契約.txt — C:\\docs\\契約.txt\n［再読］第8条。1文字目から{}文字目。全{}文字\n{article}\n",
            article.chars().count(),
            article.chars().count()
        );
        let mut assistant = msg("a1", "assistant", "第8条です [1]");
        assistant.tool_calls =
            r#"[{"id":"c1","type":"function","function":{"name":"read_unit","arguments":"{}"}}]"#
                .into();
        let mut tool = msg("t1", "tool", &tool_body);
        tool.tool_call_id = "c1".into();
        tool.tool_name = "read_unit".into();
        let quoted = format!("「{ending}」とはどういう意味ですか");
        let sample: String = {
            let compact: String = article.chars().filter(|c| !c.is_whitespace()).collect();
            let n = compact.chars().count();
            compact.chars().skip(n.saturating_sub(24)).collect()
        };
        let mut saw = false;
        for budget in (1_500usize..3_600).step_by(200) {
            let history = vec![
                msg("u1", "user", "契約を見て"),
                assistant.clone(),
                tool.clone(),
                msg("u2", "user", &quoted),
            ];
            let (turns, _) = assemble_turns("役割", &[file.clone()], &history, budget);
            let Some(user) = turns
                .iter()
                .find(|turn| turn.content.contains("契約を見て"))
            else {
                continue;
            };
            let source_part = user.content.split("【質問】").next().unwrap_or("");
            if source_part.contains(&sample) {
                continue;
            }
            saw = true;
            let tool_turn = turns.iter().find(|turn| turn.role == "tool");
            assert!(
                tool_turn.is_some_and(|turn| {
                    turn.content.contains("［再読］")
                        && (turn.content.contains(&sample) || turn.content.contains("続きは"))
                }),
                "budget {budget} dropped the re-read because the question quoted its ending: {}",
                tool_turn.map(|turn| turn.content.as_str()).unwrap_or("")
            );
        }
        assert!(
            saw,
            "every budget still showed the ending inside the attachment"
        );

        let mut other = src_file("other", "attach", 1, &format!("別の契約です。{ending}"));
        other.cite_no = 1;
        other.path = r"C:\docs\other.txt".into();
        other.title = "other.txt".into();
        other.paragraph_id.clear();
        other.injected_user_message_id = "u1".into();
        let mut mine = src_file("mine", "attach", 2, "この添付にはただし書がない。");
        mine.cite_no = 2;
        mine.path = r"C:\docs\mine.txt".into();
        mine.title = "mine.txt".into();
        mine.paragraph_id.clear();
        mine.injected_user_message_id = "u1".into();
        let mine_tool = format!(
            "【出典】\n[2] mine.txt — C:\\docs\\mine.txt\n［再読］第8条。1文字目から{}文字目。全{}文字\n{article}\n",
            article.chars().count(),
            article.chars().count()
        );
        let mut assistant = msg("a1", "assistant", "比べます [2]");
        assistant.tool_calls =
            r#"[{"id":"c1","type":"function","function":{"name":"read_unit","arguments":"{}"}}]"#
                .into();
        let mut tool = msg("t1", "tool", &mine_tool);
        tool.tool_call_id = "c1".into();
        tool.tool_name = "read_unit".into();
        let mut saw_other = false;
        for budget in (1_200usize..3_400).step_by(400) {
            let history = vec![
                msg("u1", "user", "二つを見て"),
                assistant.clone(),
                tool.clone(),
                msg("u2", "user", "違いは何ですか"),
            ];
            let (turns, _) =
                assemble_turns("役割", &[other.clone(), mine.clone()], &history, budget);
            let Some(user) = turns
                .iter()
                .find(|turn| turn.content.contains("二つを見て"))
            else {
                continue;
            };
            if !user.content.contains("[1]") || !user.content.contains(&sample) {
                continue;
            }
            let mine_part = user
                .content
                .split("【質問】")
                .next()
                .unwrap_or("")
                .split("[2]")
                .nth(1)
                .unwrap_or("");
            if mine_part.contains(&sample) {
                continue;
            }
            saw_other = true;
            let tool_turn = turns.iter().find(|turn| turn.role == "tool");
            assert!(
                tool_turn.is_some_and(|turn| {
                    turn.content.contains("［再読］")
                        && (turn.content.contains(&sample) || turn.content.contains("続きは"))
                }),
                "budget {budget} let the other cite's excerpt drop this re-read: {}",
                tool_turn.map(|turn| turn.content.as_str()).unwrap_or("")
            );
        }
        assert!(
            saw_other,
            "no budget showed the other cite's copy of the ending"
        );
    }

    #[test]
    fn shared_proviso_in_an_earlier_article_does_not_drop_the_later_reread() {
        let proviso = "ただし、甲の事前の書面による承諾を得た場合は、この限りでない。";
        let early = "再委託はできない。";
        let late = "譲渡はできない固有。";
        let head = format!("第2条（再委託）\n{early}\n{proviso}\n\n");
        let gap = "甲".repeat(20_000);
        let article = format!("第18条（権利義務の譲渡禁止）\n{late}\n{proviso}\n");
        let body = format!("{head}{gap}{article}");
        let start = head.chars().count() + gap.chars().count() + 1;
        let end = start + article.trim_end().chars().count() - 1;
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 1;
        file.path = r"C:\docs\契約.txt".into();
        file.title = "契約.txt".into();
        file.paragraph_id.clear();
        file.injected_user_message_id = "u1".into();
        let tool_body = format!(
            "【出典】\n[1] 契約.txt — C:\\docs\\契約.txt\n［再読］第18条。{start}文字目から{end}文字目。全{}文字\n{}\n",
            article.trim_end().chars().count(),
            article.trim_end()
        );
        let mut assistant = msg("a1", "assistant", "第18条です [1]");
        assistant.tool_calls =
            r#"[{"id":"c1","type":"function","function":{"name":"read_unit","arguments":"{}"}}]"#
                .into();
        let mut tool = msg("t1", "tool", &tool_body);
        tool.tool_call_id = "c1".into();
        tool.tool_name = "read_unit".into();
        let sample: String = {
            let compact: String = proviso.chars().filter(|c| !c.is_whitespace()).collect();
            let n = compact.chars().count();
            compact.chars().skip(n.saturating_sub(24)).collect()
        };
        let mut saw = false;
        for budget in (1_000usize..9_200).step_by(400) {
            let history = vec![
                msg("u1", "user", "契約を見て"),
                assistant.clone(),
                tool.clone(),
                msg("u2", "user", "その承諾は口頭でもよいですか"),
            ];
            let (turns, _) = assemble_turns("役割", &[file.clone()], &history, budget);
            let Some(user) = turns
                .iter()
                .find(|turn| turn.content.contains("契約を見て"))
            else {
                continue;
            };
            let source_part = user.content.split("【質問】").next().unwrap_or("");
            if !source_part.contains(&sample) || source_part.contains(late) {
                continue;
            }
            saw = true;
            let tool_turn = turns.iter().find(|turn| turn.role == "tool");
            assert!(
                tool_turn.is_some_and(|turn| {
                    turn.content.contains(late) || turn.content.contains("続きは")
                }),
                "budget {budget} dropped 第18条 because 第2条 ends with the same proviso: {}",
                tool_turn.map(|turn| turn.content.as_str()).unwrap_or("")
            );
        }
        assert!(saw, "no budget showed 第2条 and hid 第18条");
    }

    #[test]
    fn second_attachment_cut_to_empty_still_says_how_to_continue() {
        let mut first = src_file("a", "attach", 0, &"甲".repeat(3_000));
        first.cite_no = 1;
        first.path = r"C:\docs\a.txt".into();
        first.title = "a.txt".into();
        first.paragraph_id.clear();
        let marker = "乙の固有マーカー";
        let mut second_body = "乙".repeat(3_000);
        second_body.push_str(marker);
        let mut second = src_file("b", "attach", 1, &second_body);
        second.cite_no = 2;
        second.path = r"C:\docs\b.txt".into();
        second.title = "b.txt".into();
        second.paragraph_id.clear();
        let mut saw = false;
        for budget in [280usize, 320, 360, 420, 480, 560] {
            let (turns, _) = assemble_turns(
                "役割",
                &[first.clone(), second.clone()],
                &[msg("u1", "user", "見て")],
                budget,
            );
            let user = turns.iter().find(|turn| turn.role == "user").unwrap();
            if !user.content.contains("[2]") || user.content.contains(marker) {
                continue;
            }
            saw = true;
            assert!(
                user.content.contains("続きは start=") || user.content.contains("文字のみ"),
                "budget {budget} emptied [2] without a re-read notice: {}",
                user.content
            );
        }
        assert!(
            saw,
            "no budget left the second attachment without its marker"
        );
    }

    #[test]
    fn near_budget_attachment_is_truncated_not_stubbed() {
        let body = "あ".repeat(1_471);
        let mut file = src_file("f", "attach", 0, &body);
        file.cite_no = 1;
        file.path = r"C:\docs\a.txt".into();
        file.title = "a.txt".into();
        file.paragraph_id.clear();
        let (turns, stats) = assemble_turns("役割", &[file], &[msg("u1", "user", "見て")], 1_000);
        assert!(!stats.question_exceeds);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(user.content.contains("見て"), "{}", user.content);
        assert!(user.content.contains("[1]"), "{}", user.content);
        assert!(
            !user.content.contains("既読 [1]"),
            "a near-budget attachment stays truncated, not a stub: {}",
            user.content
        );
        assert!(stats.consumed.iter().any(|source| source.id == "f"));
    }

    #[test]
    fn attachment_near_the_16k_window_is_not_stubbed() {
        let split = context_budget(16_384, 2_105, 200).expect("short question fits");
        for n in [12_931usize, 12_934] {
            let body = "文".repeat(n);
            let mut file = src_file("f", "attach", 0, &body);
            file.cite_no = 1;
            file.path = r"C:\docs\scan.pdf".into();
            file.title = "scan.pdf".into();
            file.paragraph_id.clear();
            let (turns, stats) = assemble_turns(
                "役割",
                &[file],
                &[msg("u1", "user", "見て")],
                split.messages,
            );
            assert!(!stats.question_exceeds, "{n}");
            let user = turns.iter().find(|turn| turn.role == "user").unwrap();
            assert!(
                !user.content.contains("既読 [1]"),
                "{n} chars became a stub: {}",
                user.content.chars().take(160).collect::<String>()
            );
            assert!(user.content.contains("[1]"), "{n}");
            assert!(user.content.contains("文"), "{n}");
        }
    }

    #[test]
    fn question_that_fills_the_budget_keeps_an_attachment_prefix() {
        let system = crate::db::DEFAULT_LLM_SYSTEM_PROMPT;
        let question = "あ".repeat(12_600);
        let body = "添".repeat(3_000);
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 1;
        file.path = r"C:\docs\memo.txt".into();
        file.title = "memo.txt".into();
        file.paragraph_id.clear();
        let question_turn = format!("【質問】\n{question}");
        let required = turn_tokens(&ChatTurn::text("system", system))
            + turn_tokens(&ChatTurn::text("user", question_turn));
        let split = context_budget(16_384, 2_105, required).expect("the question fits");
        let borrow = pending_attachment_borrow(
            system,
            &question,
            std::slice::from_ref(&file),
            split.messages,
        );
        let budget = split.messages + borrow.min(split.tool_allowance);
        let (turns, stats) =
            assemble_turns(system, &[file], &[msg("u1", "user", &question)], budget);
        assert!(!stats.question_exceeds);
        assert!(stats.consumed.iter().any(|source| source.id == "big"));
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(
            user.content.contains("[1]"),
            "{}",
            user.content.chars().take(240).collect::<String>()
        );
        assert!(!user.content.contains("既読 [1]"), "{}", user.content);
        assert!(
            user.content.contains("添") || user.content.contains("memo.txt"),
            "header or a body prefix stays: {}",
            user.content.chars().take(240).collect::<String>()
        );
    }

    #[test]
    fn previous_protected_turn_is_dropped_instead_of_refusing() {
        let mut history = vec![
            msg("u1", "user", &"あ".repeat(8_000)),
            msg("a1", "assistant", "答え"),
        ];
        history.push(msg("u2", "user", "今回の質問"));
        let (turns, stats) = assemble_turns("役割", &[], &history, 400);
        assert!(!stats.question_exceeds);
        assert!(turns.iter().any(|turn| turn.content == "今回の質問"));
        assert!(turns
            .iter()
            .all(|turn| !turn.content.contains(&"あ".repeat(8_000))));
    }

    #[test]
    fn reserves_shrink_so_a_fitting_question_is_not_halved() {
        let limit = 4_096;
        let schema = 2_105;
        let system = "あ".repeat(1_000);
        let question = "短い質問です";
        let required = estimate_tokens(&system) + 4 + estimate_tokens(question) + 4;
        let split = context_budget(limit, schema, required).expect("question fits");
        assert!(split.messages >= required);
        assert!(split.messages + schema <= limit);
        let (turns, stats) =
            assemble_turns(&system, &[], &[msg("u1", "user", question)], split.messages);
        assert!(!stats.question_exceeds);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert_eq!(user.content, question);
    }

    #[test]
    fn question_that_cannot_fit_is_not_silently_halved() {
        let question = "あ".repeat(20_000);
        let (turns, stats) = assemble_turns("役割", &[], &[msg("u1", "user", &question)], 500);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(stats.question_exceeds);
        assert_eq!(user.content, question);
    }

    #[test]
    fn paste_that_fits_beside_the_schema_keeps_its_full_text() {
        let limit = 131_072;
        let schema = 2_105;
        let question = "あ".repeat(tokens_to_chars(125_000));
        let system = "役割";
        let required = estimate_tokens(system) + 4 + estimate_tokens(&question) + 4;
        assert!(required + schema <= limit);
        let split = context_budget(limit, schema, required).expect("fits");
        let (turns, stats) =
            assemble_turns(system, &[], &[msg("u1", "user", &question)], split.messages);
        assert!(!stats.question_exceeds);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert_eq!(user.content, question);
        assert!(split.tool_allowance < tool_result_allowance_tokens(limit));
    }

    #[test]
    fn old_tool_result_lists_only_cites_still_in_the_ledger() {
        let keep = "甲の本文です。台帳に残る。";
        let drop_b = "乙の本文です。台帳から消えた。";
        let drop_c = "丙の本文です。台帳から消えた。";
        let drop_d = "丁の本文です。台帳から消えた。";
        let mut kept = src("a", "tool", 1, keep);
        kept.cite_no = 1;
        kept.path = r"C:\law\甲.txt".into();
        kept.title = "甲.txt".into();
        kept.paragraph_id = r"C:\law\甲.txt#1".into();
        kept.injected_user_message_id = "u1".into();
        let gone = |id: &str, cite: i64, body: &str| {
            let mut row = src(id, "tool", cite, body);
            row.cite_no = cite;
            row.path = format!(r"C:\law\{id}.txt");
            row.title = format!("{id}.txt");
            row.paragraph_id = format!(r"C:\law\{id}.txt#1");
            row
        };
        let tool_body = format_sources(&[
            kept.clone(),
            gone("b", 2, drop_b),
            gone("c", 3, drop_c),
            gone("d", 4, drop_d),
        ]);
        let mut tool = msg("t1", "tool", &tool_body);
        tool.tool_call_id = "c1".into();
        tool.tool_name = "search_index".into();
        let history = vec![
            msg("u1", "user", "最初"),
            tool,
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "三つ目"),
            msg("a3", "assistant", "了解"),
            msg("u4", "user", "最新"),
        ];
        let (turns, _) = assemble_turns("役割", &[kept], &history, 80_000);
        let old = turns.iter().find(|turn| turn.role == "tool").unwrap();
        assert!(old.content.contains("既読 [1]"), "{}", old.content);
        assert!(!old.content.contains("[2]"), "{}", old.content);
        assert!(!old.content.contains(keep), "{}", old.content);
        for body in [drop_b, drop_c, drop_d] {
            assert!(!old.content.contains(body), "{}", old.content);
        }
        let blob = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for body in [drop_b, drop_c, drop_d] {
            assert!(!blob.contains(body), "{blob}");
        }
    }

    #[test]
    fn truncated_reread_body_is_not_sent_again_from_the_tool_result() {
        let marker = "再読本文ユニーク";
        let body = format!("{marker}{}", "条".repeat(60_000));
        let mut hit = consumed("a", "tool", 0, &body, "u2", 3);
        hit.path = r"C:\law\民法.txt".into();
        hit.title = "民法.txt".into();
        hit.paragraph_id = r"C:\law\民法.txt#3".into();
        let stored = fit_tool_text(format_sources(std::slice::from_ref(&hit)), 8_000, 0);
        assert!(
            estimate_tokens(&stored) > 1_000,
            "{}",
            estimate_tokens(&stored)
        );
        assert!(stored.contains(marker));
        assert!(!stored.contains(&body));
        let mut assistant = msg("a2", "assistant", "");
        assistant.tool_calls =
            r#"[{"id":"c2","type":"function","function":{"name":"read_unit","arguments":"{}"}}]"#
                .into();
        let mut tool = msg("t2", "tool", &stored);
        tool.tool_call_id = "c2".into();
        tool.tool_name = "read_unit".into();
        let history = vec![
            msg("u1", "user", "最初"),
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "読み直して"),
            assistant,
            tool,
            msg("u3", "user", "根拠は"),
        ];
        let (turns, _) = assemble_turns("役割", &[hit], &history, 80_000);
        let blob = turns
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(blob.matches(marker).count(), 1, "one copy of the re-read");
        let tool_turn = turns.iter().find(|turn| turn.role == "tool").unwrap();
        assert!(
            !tool_turn.content.contains(marker),
            "the truncated tool copy must not stay: {}",
            tool_turn.content.chars().take(200).collect::<String>()
        );
        assert!(turns.iter().any(|turn| {
            turn.role == "user"
                && turn.content.contains("読み直して")
                && turn.content.contains(marker)
        }));
    }

    #[test]
    fn followup_after_a_large_attachment_keeps_the_previous_exchange() {
        let body = format!("第5条 {}", "条".repeat(20_000));
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 5;
        file.path = r"C:\docs\契約.txt".into();
        file.title = "契約.txt".into();
        file.paragraph_id.clear();
        file.injected_user_message_id = "u1".into();
        let history = vec![
            msg("u1", "user", "この条文を見て"),
            msg("a1", "assistant", "第5条は契約の解釈です"),
            msg("u2", "user", "第5条をもう少し詳しく"),
        ];
        for limit in [16_384usize, 32_768, 131_072] {
            let split = context_budget(limit, 2_105, 200).expect("question fits");
            let (turns, stats) = assemble_turns("役割", &[file.clone()], &history, split.messages);
            assert!(!stats.question_exceeds, "{limit}");
            assert!(
                turns
                    .iter()
                    .any(|turn| turn.content.contains("この条文を見て")),
                "{limit}"
            );
            assert!(
                turns
                    .iter()
                    .any(|turn| turn.content.contains("第5条は契約の解釈です")),
                "{limit}"
            );
            assert!(
                turns
                    .iter()
                    .any(|turn| turn.content.contains("第5条をもう少し詳しく")),
                "{limit}"
            );
            if limit == 16_384 {
                assert!(
                    turns.iter().all(|turn| !turn.content.contains(&body)),
                    "the attachment is shortened so the previous turn can stay"
                );
            }
        }
    }

    #[test]
    fn body_lines_that_look_like_cites_are_not_headers() {
        let tail = "後文ユニークは残してはいけない";
        let mut kept = src("a", "tool", 1, &format!("前文\n[4] 注記\n{tail}"));
        kept.cite_no = 1;
        kept.path = r"C:\law\甲.txt".into();
        kept.title = "甲.txt".into();
        kept.paragraph_id = r"C:\law\甲.txt#1".into();
        kept.injected_user_message_id = "u2".into();
        let mut other = src("d", "tool", 4, "別の出典です");
        other.cite_no = 4;
        other.path = r"C:\law\丁.txt".into();
        other.title = "丁.txt".into();
        other.paragraph_id = r"C:\law\丁.txt#1".into();
        other.injected_user_message_id = "u1".into();
        let tool_body = format_sources(std::slice::from_ref(&kept));
        assert!(tool_body.contains("[4] 注記"), "{tool_body}");
        let mut tool = msg("t2", "tool", &tool_body);
        tool.tool_call_id = "c2".into();
        tool.tool_name = "search_index".into();
        let history = vec![
            msg("u1", "user", "最初"),
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "読んで"),
            tool,
            msg("u3", "user", "続き"),
            msg("a3", "assistant", "了解"),
            msg("u4", "user", "最新"),
        ];
        let (turns, _) = assemble_turns("役割", &[kept, other.clone()], &history, 80_000);
        let tool_turn = turns.iter().find(|turn| turn.role == "tool").unwrap();
        assert!(
            !tool_turn.content.contains(tail),
            "the fake header must not keep the rest of the entry: {}",
            tool_turn.content
        );
        assert!(
            !tool_turn.content.contains("既読 [4]"),
            "{}",
            tool_turn.content
        );
        let old = {
            let mut aged = msg("t0", "tool", &tool_body);
            aged.tool_call_id = "c0".into();
            aged.tool_name = "search_index".into();
            let history = vec![
                msg("u1", "user", "最初"),
                aged,
                msg("a1", "assistant", "答え"),
                msg("u2", "user", "途中"),
                msg("a2", "assistant", "続き"),
                msg("u3", "user", "三つ目"),
                msg("a3", "assistant", "了解"),
                msg("u4", "user", "最新"),
            ];
            let (turns, _) = assemble_turns("役割", &[other.clone()], &history, 80_000);
            turns.into_iter().find(|turn| turn.role == "tool").unwrap()
        };
        assert!(!old.content.contains("既読 [4]"), "{}", old.content);
        assert!(!old.content.contains(tail), "{}", old.content);
    }

    #[test]
    fn read_note_is_not_split_on_citation_lines() {
        let mut hit = src("a", "tool", 1, "検索本文");
        hit.cite_no = 1;
        hit.path = r"C:\law\甲.txt".into();
        hit.title = "甲.txt".into();
        hit.paragraph_id = r"C:\law\甲.txt#1".into();
        hit.injected_user_message_id = "u2".into();
        let header = format_sources(std::slice::from_ref(&hit));
        let header_line = header
            .lines()
            .find(|line| line.starts_with("[1] "))
            .unwrap()
            .to_string();
        let note = format!("ノート\n{header_line}\nノート本文が残る");
        let mut tool = msg("t2", "tool", &note);
        tool.tool_call_id = "c2".into();
        tool.tool_name = "read_note".into();
        let history = vec![
            msg("u1", "user", "最初"),
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "読んで"),
            tool,
            msg("u3", "user", "続き"),
        ];
        let (turns, _) = assemble_turns("役割", &[hit.clone()], &history, 80_000);
        let tool_turn = turns.iter().find(|turn| turn.role == "tool").unwrap();
        assert!(
            tool_turn.content.contains("ノート本文が残る"),
            "{}",
            tool_turn.content
        );
    }

    #[test]
    fn pending_attachment_comes_back_after_the_previous_exchange_is_dropped() {
        let split = context_budget(16_384, 2_105, 200).expect("question fits");
        let question = "問".repeat(2_000);
        let mut tool = msg("t1", "tool", &"読".repeat(5_990));
        tool.tool_call_id = "c1".into();
        tool.tool_name = "read_unit".into();
        let answer = "答".repeat(6_000);
        let body = "添".repeat(20_000);
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 3;
        file.path = r"C:\docs\添付.txt".into();
        file.title = "添付.txt".into();
        file.paragraph_id.clear();
        let history = vec![
            msg("u1", "user", &question),
            tool,
            msg("a1", "assistant", &answer),
            msg("u2", "user", "短い質問"),
        ];
        let (turns, stats) = assemble_turns("役割", &[file], &history, split.messages);
        assert!(!stats.question_exceeds);
        assert!(
            stats.consumed.iter().any(|source| source.id == "big"),
            "consumed={:?}",
            stats.consumed
        );
        assert!(stats.truncated);
        let user = turns.iter().rev().find(|turn| turn.role == "user").unwrap();
        assert!(user.content.contains("短い質問"), "{}", user.content);
        assert!(user.content.contains("添"), "{}", user.content);
        assert!(!user.content.contains(&body), "the attachment is truncated");
        assert!(stats.total_tokens > 1_000, "{}", stats.total_tokens);
    }

    #[test]
    fn scanned_pdf_omits_empty_pages_without_counting_them() {
        let split = context_budget(16_384, 2_105, 80).expect("short question fits");
        let mut pages = Vec::new();
        for n in 1..=10 {
            let mut page = img_page(&format!("p{n}"), n, &"頁".repeat(1_500));
            page.cite_no = 1;
            pages.push(page);
        }
        let (turns, stats) = assemble_turns(
            "役割",
            &pages,
            &[msg("u1", "user", "要約して")],
            split.messages,
        );
        assert!(!stats.question_exceeds);
        assert!(
            stats.consumed.len() < pages.len(),
            "unsent pages stay pending, consumed={}",
            stats.consumed.len()
        );
        assert!(!stats.consumed.is_empty());
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(user.content.contains("頁"), "{}", user.content);
        assert!(user.content.contains("契約.pdf"), "{}", user.content);
        let kept: Vec<u32> = stats
            .consumed
            .iter()
            .filter_map(|source| source.id.strip_prefix('p')?.parse().ok())
            .collect();
        let last = *kept.iter().max().unwrap();
        assert!(
            user.content
                .contains(&format!("（{}ページ以降は文字数のため省略）", last + 1)),
            "kept {kept:?}: {}",
            user.content
        );
        for page in 1..=10 {
            let heading = format!("## {page}ページ目");
            if kept.contains(&page) {
                assert!(user.content.contains(&heading), "{heading} missing");
            } else {
                assert!(
                    !user.content.contains(&heading),
                    "{heading} was emptied but kept"
                );
            }
        }
    }

    #[test]
    fn question_text_that_says_question_is_not_refused_when_it_fits() {
        let question = format!("前文【質問】{}", "あ".repeat(1_500));
        let budget = turn_tokens(&ChatTurn::text("system", "役割"))
            + turn_tokens(&ChatTurn::text("user", &question));
        let wrapped = format!("【質問】\n{question}");
        assert!(
            turn_tokens(&ChatTurn::text("system", "役割"))
                + turn_tokens(&ChatTurn::text("user", wrapped))
                > budget
        );
        let (turns, stats) = assemble_turns("役割", &[], &[msg("u1", "user", &question)], budget);
        assert!(!stats.question_exceeds);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert_eq!(user.content, question);
    }

    #[test]
    fn followup_shortens_carried_reasoning_before_the_tool_result() {
        let limit = 16_384;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let tool_body = "読".repeat(6_000);
        let reasoning = "考".repeat(4_000);
        let user = "問".repeat(tokens_to_chars(7_000));
        let mut assistant = ChatTurn::text("assistant", "検索します");
        assistant.reasoning = Some(reasoning);
        assistant.tool_calls = Some(serde_json::json!([{
            "id": "c1",
            "type": "function",
            "function": { "name": "read_unit", "arguments": "{}" }
        }]));
        let mut tool = ChatTurn::text("tool", tool_body.clone());
        tool.tool_call_id = Some("c1".into());
        tool.name = Some("read_unit".into());
        let mut turns = vec![
            ChatTurn::text("system", "役割"),
            ChatTurn::text("user", user),
            assistant,
            tool,
        ];
        let before = turn_list_tokens(&turns);
        assert!(
            before + schema + reply > limit,
            "fixture must overshoot: {before} ceiling {ceiling}"
        );
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        let carried = turns[2].reasoning.as_deref().unwrap_or("");
        assert!(char_len(carried) < 4_000, "{}", char_len(carried));
        assert_eq!(turns[3].content, tool_body);
    }

    #[test]
    fn read_note_followup_is_replaced_whole_not_prefix_cut() {
        let limit = 16_384;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let search_body = "索".repeat(8_000);
        let note_body = format!("見出し\n{}", "記".repeat(30_000));
        let mut search = ChatTurn::text("tool", search_body.clone());
        search.name = Some("search_index".into());
        let mut note = ChatTurn::text("tool", note_body);
        note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        let mut turns = vec![
            ChatTurn::text("system", "役割"),
            ChatTurn::text("user", "読んでから書いて"),
            search,
            note,
        ];
        assert!(turn_list_tokens(&turns) > ceiling);
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        assert_eq!(
            turns[2].content, search_body,
            "a search that fits beside the note placeholder keeps its text"
        );
        assert_eq!(turns[3].content, READ_NOTE_OMITTED);
        assert!(!turns[3].content.contains("見出し"));
        assert!(!turns[3].content.contains("…（長いので省略しました）"));
    }

    #[test]
    fn only_the_largest_read_note_is_replaced() {
        let limit = 16_384;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let small_a = format!("甲見出し\n{}", "甲".repeat(2_000));
        let small_b = format!("乙見出し\n{}", "乙".repeat(2_000));
        let large = format!("丙見出し\n{}", "丙".repeat(20_000));
        let mut notes = [
            ChatTurn::text("tool", small_a.clone()),
            ChatTurn::text("tool", small_b.clone()),
            ChatTurn::text("tool", large),
        ];
        for note in &mut notes {
            note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        }
        let mut turns = vec![
            ChatTurn::text("system", "役割"),
            ChatTurn::text("user", "三つ読んで"),
            notes[0].clone(),
            notes[1].clone(),
            notes[2].clone(),
        ];
        assert!(turn_list_tokens(&turns) > ceiling);
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        assert_eq!(turns[2].content, small_a);
        assert_eq!(turns[3].content, small_b);
        assert_eq!(turns[4].content, READ_NOTE_OMITTED);
        assert!(!turns[4].content.contains("丙見出し"));
    }

    #[test]
    fn oversized_read_note_keeps_the_search_result() {
        let limit = 16_384;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let search_body = "索".repeat(2_004);
        let note_body = "記".repeat(30_000);
        let mut search = ChatTurn::text("tool", search_body.clone());
        search.name = Some("search_index".into());
        let mut note = ChatTurn::text("tool", note_body);
        note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        let mut turns = vec![
            ChatTurn::text("system", "役割"),
            ChatTurn::text("user", "検索してから読んで"),
            search,
            note,
        ];
        let note_alone = turn_tokens(&turns[0]) + turn_tokens(&turns[1]) + turn_tokens(&turns[3]);
        assert!(note_alone > ceiling, "the note alone must exceed the room");
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        assert_eq!(turns[2].content, search_body);
        assert_eq!(turns[3].content, READ_NOTE_OMITTED);
        assert!(!turns[3].content.contains('記'));
    }

    #[test]
    fn slightly_over_tool_result_keeps_a_body_prefix() {
        let limit = 260_000;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let tool_body = "読".repeat(tokens_to_chars(25_001));
        let tool_cost = turn_tokens(&ChatTurn::text("tool", &tool_body));
        let system = ChatTurn::text("system", "役割");
        let user_tokens = ceiling + 77 - tool_cost - turn_tokens(&system);
        let user = ChatTurn::text("user", "問".repeat(tokens_to_chars(user_tokens)));
        let mut tool = ChatTurn::text("tool", tool_body);
        tool.name = Some("read_unit".into());
        let mut turns = vec![system, user, tool];
        let before = turn_list_tokens(&turns);
        let over = before as isize - ceiling as isize;
        assert!(
            (1..200).contains(&over),
            "fixture should be slightly over the room: before {before} ceiling {ceiling} over {over}"
        );
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        let kept = &turns[2].content;
        assert!(
            kept.starts_with(&"読".repeat(1_000)),
            "a slightly long result keeps its prefix: {}",
            kept.chars().take(40).collect::<String>()
        );
        assert!(!kept.starts_with("（文脈の上限に達したため"), "{kept}");
    }

    #[test]
    fn fitting_note_and_following_small_result_stay_intact() {
        let limit = 260_000;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let search_body = "索".repeat(tokens_to_chars(20_000));
        let note_body = "記".repeat(tokens_to_chars(30_000));
        let saved = "保存しました";
        let mut search = ChatTurn::text("tool", search_body.clone());
        search.name = Some("search_index".into());
        let mut note = ChatTurn::text("tool", note_body.clone());
        note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        let mut write = ChatTurn::text("tool", saved);
        write.name = Some(crate::llm::tools::TOOL_WRITE_NOTE.into());
        let search_cost = turn_tokens(&search);
        let note_cost = turn_tokens(&note);
        let system = ChatTurn::text("system", "役割");
        // The search fills the non-note budget exactly, so a later confirmation
        // has no leftover unless its floor was reserved up front.
        let room = note_cost + search_cost;
        let non_tool = ceiling - room;
        let user = ChatTurn::text(
            "user",
            "問".repeat(tokens_to_chars(non_tool - turn_tokens(&system) - 4)),
        );
        assert_eq!(turn_tokens(&system) + turn_tokens(&user), non_tool);
        let mut turns = vec![system, user, search, note, write];
        assert!(turn_list_tokens(&turns) > ceiling);
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        assert_eq!(turns[3].content, note_body);
        assert_eq!(turns[4].content, saved);
        assert!(
            turns[2].content.starts_with(&"索".repeat(1_000)),
            "{}",
            turns[2].content.chars().take(40).collect::<String>()
        );
        assert_ne!(turns[2].content, TOOL_RESULT_OMITTED);
    }

    #[test]
    fn slightly_over_result_keeps_prefix_beside_an_empty_search() {
        let limit = 260_000;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let tool_body = "読".repeat(tokens_to_chars(25_001));
        let tool_cost = turn_tokens(&ChatTurn::text("tool", &tool_body));
        let system = ChatTurn::text("system", "役割");
        let user_tokens = ceiling + 77 - tool_cost - turn_tokens(&system);
        let user = ChatTurn::text("user", "問".repeat(tokens_to_chars(user_tokens)));
        let mut tool = ChatTurn::text("tool", tool_body);
        tool.name = Some("read_unit".into());
        let mut empty = ChatTurn::text("tool", "");
        empty.name = Some("search_index".into());
        let mut turns = vec![system, user, tool, empty];
        let before = turn_list_tokens(&turns);
        let over = before as isize - ceiling as isize;
        assert!(
            (1..200).contains(&over),
            "fixture should be slightly over the room: before {before} ceiling {ceiling} over {over}"
        );
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        let kept = &turns[2].content;
        assert!(
            kept.starts_with(&"読".repeat(1_000)),
            "a slightly long result keeps its prefix: {}",
            kept.chars().take(40).collect::<String>()
        );
        assert!(!kept.starts_with("（文脈の上限に達したため"), "{kept}");
        assert_eq!(turns[3].content, "");
    }

    #[test]
    fn two_large_searches_keep_the_fitting_note() {
        let limit = 260_000;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let room = 60_000;
        let search_a_body = "索".repeat(tokens_to_chars(39_000));
        let search_b_body = "検".repeat(tokens_to_chars(26_000));
        let note_body = "記".repeat(tokens_to_chars(7_503));
        let unit_body = "件";
        let mut search_a = ChatTurn::text("tool", search_a_body.clone());
        search_a.name = Some("search_index".into());
        let mut search_b = ChatTurn::text("tool", search_b_body.clone());
        search_b.name = Some("search_index".into());
        let mut unit = ChatTurn::text("tool", unit_body);
        unit.name = Some("read_unit".into());
        let mut note = ChatTurn::text("tool", note_body.clone());
        note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        assert_eq!(turn_tokens(&note), 7_507);
        let system = ChatTurn::text("system", "役割");
        let non_tool = ceiling - room;
        let user = ChatTurn::text(
            "user",
            "問".repeat(tokens_to_chars(non_tool - turn_tokens(&system) - 4)),
        );
        assert_eq!(turn_tokens(&system) + turn_tokens(&user), non_tool);
        let mut turns = vec![system, user, search_a, search_b, unit, note];
        assert!(turn_list_tokens(&turns) > ceiling);
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        assert_eq!(turns[5].content, note_body);
        assert_eq!(turns[2].content, search_a_body);
        assert_eq!(turns[4].content, unit_body);
        assert!(
            turns[3].content.starts_with(&"検".repeat(1_000)),
            "{}",
            turns[3].content.chars().take(40).collect::<String>()
        );
        assert_ne!(turns[3].content, TOOL_RESULT_OMITTED);
    }

    #[test]
    fn carried_reasoning_is_cleared_before_a_fitting_read_note() {
        let limit = 260_000;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        assert_eq!(ceiling, 231_895);
        let note_body = "記".repeat(tokens_to_chars(29_996));
        let mut note = ChatTurn::text("tool", note_body.clone());
        note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        assert_eq!(turn_tokens(&note), 30_000);
        let mut turns = vec![ChatTurn::text("system", "役割")];
        for i in 0..7 {
            let mut assistant = ChatTurn::text("assistant", "検索");
            assistant.reasoning = Some("考".repeat(REASONING_CARRY_CAP));
            turns.push(assistant);
            if i < 6 {
                let mut small = ChatTurn::text("tool", "了");
                small.name = Some("search_index".into());
                turns.push(small);
            }
        }
        turns.push(note);
        let reasoning_at: Vec<usize> = turns
            .iter()
            .map(|turn| turn.reasoning.as_deref().map(estimate_tokens).unwrap_or(0))
            .filter(|tokens| *tokens > 0)
            .collect();
        assert_eq!(reasoning_at, vec![3_000; 7]);
        let fixed = turn_list_tokens(&turns);
        let user_tokens = ceiling + 17_500 - fixed;
        let user = ChatTurn::text("user", "問".repeat(tokens_to_chars(user_tokens - 4)));
        assert_eq!(turn_tokens(&user), user_tokens);
        turns.insert(1, user);
        let before = turn_list_tokens(&turns);
        assert_eq!(before, ceiling + 17_500);
        assert!(before - 21_000 <= ceiling);
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        let kept = turns
            .iter()
            .find(|turn| turn.name.as_deref() == Some(crate::llm::tools::TOOL_READ_NOTE))
            .unwrap();
        assert_eq!(kept.content, note_body);
        let reasoning_left: usize = turns
            .iter()
            .map(|turn| turn.reasoning.as_deref().map(estimate_tokens).unwrap_or(0))
            .sum();
        assert!(
            reasoning_left < 5_157,
            "reasoning still holding the note out: {reasoning_left}"
        );
    }

    #[test]
    fn result_shorter_than_the_placeholder_is_still_prefix_cut() {
        let limit = 16_384;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        assert_eq!(ceiling, 12_641);
        let body = "あ".repeat(tokens_to_chars(16));
        let mut first = ChatTurn::text("tool", body.clone());
        first.name = Some("search_index".into());
        let mut second = ChatTurn::text("tool", body.clone());
        second.name = Some("search_index".into());
        assert_eq!(turn_tokens(&first), 20);
        let system = ChatTurn::text("system", "役割");
        let room = 35;
        let user = ChatTurn::text(
            "user",
            "問".repeat(tokens_to_chars(ceiling - room - turn_tokens(&system) - 4)),
        );
        assert_eq!(ceiling - turn_tokens(&system) - turn_tokens(&user), room);
        let mut turns = vec![system, user, first, second];
        assert_eq!(turn_list_tokens(&turns) - ceiling, 5);
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        assert_eq!(turns[2].content, body);
        assert!(turns[3].content.starts_with('あ'));
        assert!(turns[3].content.contains("…（長いので省略しました）"));
        assert_ne!(turns[3].content, TOOL_RESULT_OMITTED);
        assert_eq!(turn_tokens(&turns[3]), 15);
    }

    #[test]
    fn shorter_prefix_is_kept_when_the_placeholder_does_not_fit() {
        let limit = 16_384;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let body = "読".repeat(tokens_to_chars(125));
        let mut first = ChatTurn::text("tool", body.clone());
        first.name = Some("read_unit".into());
        let mut second = ChatTurn::text("tool", body);
        second.name = Some("read_unit".into());
        assert_eq!(turn_tokens(&first), 129);
        let system = ChatTurn::text("system", "役割");
        let room = 30;
        let user = ChatTurn::text(
            "user",
            "問".repeat(tokens_to_chars(ceiling - room - turn_tokens(&system) - 4)),
        );
        assert_eq!(ceiling - turn_tokens(&system) - turn_tokens(&user), room);
        let mut turns = vec![system, user, first, second];
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        assert_eq!(turn_tokens(&turns[2]), 15);
        assert_eq!(turn_tokens(&turns[3]), 15);
        assert!(turns[2].content.starts_with('読'));
        assert!(turns[3].content.starts_with('読'));
        assert_ne!(turns[2].content, TOOL_RESULT_OMITTED);
        assert_ne!(turns[3].content, TOOL_RESULT_OMITTED);
        assert!(turns[2].content.contains("…（長いので省略しました）"));
        assert!(turns[3].content.contains("…（長いので省略しました）"));
    }

    #[test]
    fn shrunk_reply_reserve_keeps_results_that_fit_the_tool_allowance() {
        let limit = 16_384;
        let schema = 2_105;
        let split = context_budget(limit, schema, 12_700).expect("question fits");
        assert_eq!(split.messages, 12_700);
        assert_eq!(split.tool_allowance, 1_127);
        let inject_budget = split.messages + split.tool_allowance;
        assert_eq!(inject_budget, 13_827);
        let note_body = "記".repeat(tokens_to_chars(996));
        let search_body = "索".repeat(tokens_to_chars(96));
        let mut note = ChatTurn::text("tool", note_body.clone());
        note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        let mut search = ChatTurn::text("tool", search_body.clone());
        search.name = Some("search_index".into());
        assert_eq!(turn_tokens(&note), 1_000);
        assert_eq!(turn_tokens(&search), 100);
        let system = ChatTurn::text("system", "役割");
        let user = ChatTurn::text(
            "user",
            "問".repeat(tokens_to_chars(12_700 - turn_tokens(&system) - 4)),
        );
        let assistant = ChatTurn::text("assistant", "助".repeat(tokens_to_chars(15)));
        assert_eq!(turn_tokens(&system) + turn_tokens(&user), 12_700);
        assert_eq!(turn_tokens(&assistant), 19);
        let mut turns = vec![system, user, assistant, search, note];
        assert_eq!(turn_list_tokens(&turns), 13_819);
        assert!(turn_list_tokens(&turns) > limit - schema - reply_headroom_tokens(limit));
        fit_followup_request(&mut turns, inject_budget);
        assert!(turn_list_tokens(&turns) <= inject_budget);
        assert_eq!(turns[3].content, search_body);
        assert_eq!(turns[4].content, note_body);
    }

    #[test]
    fn shrunk_reply_reserve_keeps_a_large_note_at_260k() {
        let limit = 260_000;
        let schema = 2_105;
        let split = context_budget(limit, schema, 200_000).expect("question fits");
        assert_eq!(split.messages, 200_000);
        assert_eq!(split.tool_allowance, 41_353);
        let inject_budget = split.messages + split.tool_allowance;
        assert_eq!(inject_budget, 241_353);
        assert_eq!(
            limit - schema - split.messages - split.tool_allowance,
            16_542
        );
        let note_body = "記".repeat(tokens_to_chars(34_996));
        let mut note = ChatTurn::text("tool", note_body.clone());
        note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        assert_eq!(turn_tokens(&note), 35_000);
        let system = ChatTurn::text("system", "役割");
        let user = ChatTurn::text(
            "user",
            "問".repeat(tokens_to_chars(200_000 - turn_tokens(&system) - 4)),
        );
        let assistant = ChatTurn::text("assistant", "助".repeat(tokens_to_chars(15)));
        assert_eq!(turn_tokens(&system) + turn_tokens(&user), 200_000);
        assert_eq!(turn_tokens(&assistant), 19);
        let mut turns = vec![system, user, assistant, note];
        assert_eq!(turn_list_tokens(&turns), 235_019);
        assert!(turn_list_tokens(&turns) > limit - schema - reply_headroom_tokens(limit));
        fit_followup_request(&mut turns, inject_budget);
        assert!(turn_list_tokens(&turns) <= inject_budget);
        assert_eq!(turns[3].content, note_body);
    }

    #[test]
    fn truncation_floor_keeps_a_note_beside_two_searches() {
        let limit = 260_000;
        let schema = 2_105;
        let reply = reply_headroom_tokens(limit);
        let ceiling = limit - schema - reply;
        let room = 30_033;
        let search_body = "索".repeat(tokens_to_chars(1_000));
        let note_body = "記".repeat(tokens_to_chars(29_996));
        let mut first = ChatTurn::text("tool", search_body.clone());
        first.name = Some("search_index".into());
        let mut second = ChatTurn::text("tool", search_body);
        second.name = Some("search_index".into());
        let mut note = ChatTurn::text("tool", note_body.clone());
        note.name = Some(crate::llm::tools::TOOL_READ_NOTE.into());
        assert_eq!(turn_tokens(&first), 1_004);
        assert_eq!(turn_tokens(&note), 30_000);
        let system = ChatTurn::text("system", "役割");
        let non_tool = ceiling - room;
        let user = ChatTurn::text(
            "user",
            "問".repeat(tokens_to_chars(non_tool - turn_tokens(&system) - 4)),
        );
        assert_eq!(turn_tokens(&system) + turn_tokens(&user), non_tool);
        let mut turns = vec![system, user, first, second, note];
        assert!(turn_list_tokens(&turns) > ceiling);
        fit_followup_request(&mut turns, ceiling);
        let after = turn_list_tokens(&turns);
        assert!(after + schema + reply <= limit, "{after}");
        assert_eq!(turns[4].content, note_body);
        assert_eq!(turn_tokens(&turns[2]), 16);
        assert_eq!(turn_tokens(&turns[3]), 15);
        assert!(turns[2].content.starts_with('索'));
        assert!(turns[3].content.starts_with('索'));
        assert!(turns[2].content.contains("…（長いので省略しました）"));
        assert!(turns[3].content.contains("…（長いので省略しました）"));
        assert_ne!(turns[2].content, TOOL_RESULT_OMITTED);
        assert_ne!(turns[3].content, TOOL_RESULT_OMITTED);
    }

    fn conversation_tokens(turns: &[ChatTurn]) -> usize {
        turns
            .iter()
            .filter(|turn| turn.role != "system")
            .map(turn_tokens)
            .sum()
    }

    fn system_turn_tokens(turns: &[ChatTurn]) -> usize {
        turns
            .iter()
            .filter(|turn| turn.role == "system")
            .map(turn_tokens)
            .sum()
    }

    /// Meter numerator: replayed turns, the system prompt, and the tool schema.
    fn meter_tokens(turns: &[ChatTurn], schema: usize) -> usize {
        conversation_tokens(turns) + system_turn_tokens(turns) + schema
    }

    /// The pre-fix meter: every message, the full tool-call JSON, and every source
    /// body, with no age stub and no cite dedupe.
    fn naive_meter_tokens(
        messages: &[LlmMessageRow],
        sources: &[LlmSourceRow],
        schema: usize,
    ) -> usize {
        let mut total = schema;
        for message in messages {
            if message.kind == crate::db::LLM_MESSAGE_NOTICE {
                continue;
            }
            total += estimate_tokens(&message.content) + estimate_tokens(&message.tool_calls) + 4;
        }
        for source in sources {
            total += estimate_tokens(&source.body) + estimate_tokens(&source.title);
        }
        total
    }

    #[test]
    fn meter_counts_the_system_prompt_assemble_would_send() {
        let schema = 100;
        let budget = 80_000;
        let draft = "質問です";
        let short = "役割";
        let long =
            format!("{short}\n図は mermaid フェンス（言語タグ mermaid）で1本出してください。");
        let short_used = meter_usage_tokens(short, &[], &[], draft, schema, budget);
        let long_used = meter_usage_tokens(&long, &[], &[], draft, schema, budget);
        let short_history = history_with_question(&[], draft);
        let (short_turns, _) = assemble_turns(short, &[], &short_history, budget);
        let (long_turns, _) = assemble_turns(&long, &[], &short_history, budget);
        let short_system = system_turn_tokens(&short_turns);
        let long_system = system_turn_tokens(&long_turns);
        assert!(short_system > 0);
        assert!(long_system > short_system);
        assert_eq!(long_used - short_used, long_system - short_system);
        assert_eq!(short_turns[0].content, short);
        assert_eq!(short_used, meter_tokens(&short_turns, schema));

        let gate = sent_usage_tokens(short, &[], &short_history, schema, budget);
        let gate_long = sent_usage_tokens(&long, &[], &short_history, schema, budget);
        assert_eq!(
            gate, gate_long,
            "the summary gate ignores the instruction text"
        );
        assert_eq!(short_used, gate + short_system);

        let bare = meter_usage_tokens("", &[], &[], draft, schema, budget);
        let (bare_turns, _) = assemble_turns("", &[], &short_history, budget);
        assert!(bare_turns.iter().all(|turn| turn.role != "system"));
        assert_eq!(
            bare,
            sent_usage_tokens("", &[], &short_history, schema, budget)
        );

        let mut file = src_file("f1", "attach", 0, "条項本文");
        file.path = r"C:\docs\契約.txt".into();
        file.title = "契約.txt".into();
        let sources = [file];
        let with_sources = meter_usage_tokens(short, &sources, &[], draft, schema, budget);
        let (turns, _) = assemble_turns(short, &sources, &short_history, budget);
        let system = turns.iter().find(|turn| turn.role == "system").unwrap();
        assert!(system.content.starts_with(short));
        assert!(
            system.content.contains(CITATION_GUIDE.trim()),
            "sources append the citation guide onto the sent prompt"
        );
        assert!(!short.contains("[n]"));
        assert_eq!(with_sources, meter_tokens(&turns, schema));
        assert!(system_turn_tokens(&turns) > short_system);

        let already = "根拠箇所には [n] を付けてください。";
        let (guided, _) = assemble_turns(already, &sources, &short_history, budget);
        let guided_system = guided.iter().find(|turn| turn.role == "system").unwrap();
        assert_eq!(guided_system.content, already);
        assert!(!guided_system.content.contains(CITATION_GUIDE.trim()));
        assert_eq!(
            meter_usage_tokens(already, &sources, &[], draft, schema, budget),
            meter_tokens(&guided, schema)
        );
    }

    #[test]
    fn meter_matches_assembled_size_for_an_aged_attachment() {
        let body = "あ".repeat(100_000);
        let mut file = src_file("f1", "attach", 0, &body);
        file.title.clear();
        file.path = r"C:\docs\契約.txt".into();
        file.injected_user_message_id = "u1".into();
        file.cite_no = 1;
        let history = vec![
            msg("u1", "user", "見て"),
            msg("a1", "assistant", "はい"),
            msg("u2", "user", "次へ"),
            msg("a2", "assistant", "了解"),
            msg("u3", "user", "その"),
            msg("a3", "assistant", "承知"),
            msg("u4", "user", "最後"),
        ];
        let schema = 2_410;
        let budget = 200_000;
        let system = "役割";
        let sources = [file];
        let used = meter_usage_tokens(system, &sources, &history, "", schema, budget);
        let (turns, _) = assemble_turns(
            system,
            &sources,
            &history_with_question(&history, ""),
            budget,
        );
        let assembled = meter_tokens(&turns, schema);
        let naive = naive_meter_tokens(&history, &sources, schema);
        assert_eq!(naive, 77_452, "the old meter counted the full attachment");
        assert!(system_turn_tokens(&turns) > 0);
        assert_eq!(used, assembled);
        assert!(
            turns
                .iter()
                .filter(|turn| turn.role != "system")
                .all(|turn| !turn.content.contains(&body)),
            "an attachment three questions ago is a stub"
        );
        assert!(used < 62_400, "warning stays off: {used} / 78,000");
        assert!(naive > 62_400, "the old number warned: {naive}");
    }

    #[test]
    fn meter_matches_assembled_size_for_a_search_with_duplicated_bodies() {
        let body = "あ".repeat(36_000);
        let mut hit_a = consumed("a", "tool", 0, &body, "u1", 1);
        hit_a.title = "甲.txt".into();
        hit_a.path = r"C:\law\甲.txt".into();
        hit_a.paragraph_id = "a".into();
        let mut hit_b = consumed("b", "tool", 1, &body, "u1", 2);
        hit_b.title = "乙.txt".into();
        hit_b.path = r"C:\law\乙.txt".into();
        hit_b.paragraph_id = "b".into();
        let sources = vec![hit_a.clone(), hit_b.clone()];
        let calls = r#"[{"id":"c1","type":"function","function":{"name":"search_index","arguments":"{\"query\":\"民法\"}"}}]"#;
        let mut assistant = msg("a1", "assistant", "");
        assistant.tool_calls = calls.into();
        let mut tool = msg("t1", "tool", &format_sources(&sources));
        tool.tool_call_id = "c1".into();
        tool.tool_name = "search_index".into();
        let history = vec![
            msg("u1", "user", "調べて"),
            assistant,
            tool,
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "三つ目"),
        ];
        let schema = 2_410;
        let budget = 200_000;
        let system = "役割";
        let before =
            conversation_tokens(&assemble_turns(system, &sources, &history, budget).0) + schema;
        let used = meter_usage_tokens(system, &sources, &history, "", schema, budget);
        let (turns, _) = assemble_turns(
            system,
            &sources,
            &history_with_question(&history, ""),
            budget,
        );
        let assembled = meter_tokens(&turns, schema);
        let naive = naive_meter_tokens(&history, &sources, schema);
        let blob = turns
            .iter()
            .filter(|turn| turn.role != "system")
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            blob.matches(body.as_str()).count(),
            0,
            "the next send stubs the old hits"
        );
        let assistant_turn = turns.iter().find(|turn| turn.role == "assistant").unwrap();
        assert!(turn_tokens(assistant_turn) < estimate_tokens(calls) + 4);
        assert_eq!(before, 2_497);
        assert_eq!(used, 2_578);
        assert_eq!(naive, 110_529);
        assert_eq!(used, assembled);
        assert!(used < 62_400, "warning stays off: {used} / 78,000");
    }

    #[test]
    fn meter_matches_assembled_size_for_a_fresh_thread() {
        let schema = 2_410;
        let budget = 200_000;
        let system = "役割";
        let empty = meter_usage_tokens(system, &[], &[], "  ", schema, budget);
        let (turns, _) = assemble_turns(system, &[], &history_with_question(&[], ""), budget);
        assert_eq!(empty, meter_tokens(&turns, schema));
        assert_eq!(system_turn_tokens(&turns), 6);
        assert_eq!(empty, 2_443);

        let draft = " 質問です ";
        let used = meter_usage_tokens(system, &[], &[], draft, schema, budget);
        let history = history_with_question(&[], draft);
        let (turns, _) = assemble_turns(system, &[], &history, budget);
        assert_eq!(used, meter_tokens(&turns, schema));
        assert_eq!(used, 2_445);
    }

    fn history_with_question(history: &[LlmMessageRow], draft: &str) -> Vec<LlmMessageRow> {
        let mut history = history.to_vec();
        let mut draft_row = msg("meter-draft", "user", meter_question(draft));
        draft_row.created_at = chrono::Utc::now().timestamp();
        history.push(draft_row);
        history
    }

    fn empty_draft_matches_next_send(
        system: &str,
        sources: &[LlmSourceRow],
        history: &[LlmMessageRow],
        schema: usize,
        budget: usize,
    ) -> (usize, usize) {
        let before =
            conversation_tokens(&assemble_turns(system, sources, history, budget).0) + schema;
        let used = meter_usage_tokens(system, sources, history, "", schema, budget);
        let next = history_with_question(history, "");
        let assembled = meter_tokens(&assemble_turns(system, sources, &next, budget).0, schema);
        assert_eq!(used, assembled);
        (before, used)
    }

    #[test]
    fn empty_draft_matches_the_next_send_for_a_cancelled_attachment() {
        let body = "あ".repeat(100_000);
        let mut file = src_file("f1", "attach", 0, &body);
        file.title.clear();
        file.path = r"C:\docs\契約.txt".into();
        file.injected_user_message_id = "u1".into();
        file.cite_no = 1;
        let history = vec![
            msg("u1", "user", "見て"),
            msg("a1", "assistant", "はい"),
            msg("u2", "user", "次へ"),
        ];
        let (before, used) = empty_draft_matches_next_send(
            "役割",
            std::slice::from_ref(&file),
            &history,
            2_410,
            200_000,
        );
        let next = history_with_question(&history, "");
        let (turns, _) = assemble_turns("役割", std::slice::from_ref(&file), &next, 200_000);
        assert!(turns
            .iter()
            .filter(|turn| turn.role != "system")
            .all(|turn| !turn.content.contains(&body)));
        assert_eq!(before, 77_443);
        assert_eq!(used, 2_555);
        assert!(
            before > 62_400,
            "empty meter without the extra turn warned: {before}"
        );
        assert!(used < 62_400, "the next send does not warn: {used}");
    }

    #[test]
    fn empty_draft_matches_the_next_send_for_read_unit() {
        let body = "あ".repeat(40_000);
        let mut hit = consumed("p", "tool", 0, &body, "u1", 3);
        hit.title = "条文.txt".into();
        hit.path = r"C:\law\条文.txt".into();
        hit.paragraph_id = "p".into();
        let mut tool = msg("t1", "tool", &format_sources(std::slice::from_ref(&hit)));
        tool.tool_call_id = "c1".into();
        tool.tool_name = "read_unit".into();
        let mut assistant = msg("a1", "assistant", "");
        assistant.tool_calls =
            r#"[{"id":"c1","type":"function","function":{"name":"read_unit","arguments":"{\"cite_no\":3}"}}]"#
                .into();
        let history = vec![
            msg("u1", "user", "読んで"),
            assistant,
            tool,
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "次へ"),
        ];
        let (before, used) = empty_draft_matches_next_send(
            "役割",
            std::slice::from_ref(&hit),
            &history,
            2_410,
            200_000,
        );
        let next = history_with_question(&history, "");
        let (turns, _) = assemble_turns("役割", std::slice::from_ref(&hit), &next, 200_000);
        assert!(turns.iter().all(|turn| !turn.content.contains(&body)));
        assert_eq!(before, 2_480);
        assert_eq!(used, 2_561);
    }

    #[test]
    fn empty_draft_matches_the_next_send_for_read_note() {
        let note = "め".repeat(12_000);
        let mut tool = msg("t1", "tool", &note);
        tool.tool_call_id = "c1".into();
        tool.tool_name = "read_note".into();
        let mut assistant = msg("a1", "assistant", "");
        assistant.tool_calls =
            r#"[{"id":"c1","type":"function","function":{"name":"read_note","arguments":"{}"}}]"#
                .into();
        let history = vec![
            msg("u1", "user", "ノート"),
            assistant,
            tool,
            msg("a1", "assistant", "答え"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "次へ"),
        ];
        let (before, used) = empty_draft_matches_next_send("役割", &[], &history, 2_410, 200_000);
        let next = history_with_question(&history, "");
        let (turns, _) = assemble_turns("役割", &[], &next, 200_000);
        assert!(turns.iter().all(|turn| !turn.content.contains(&note)));
        assert!(turns
            .iter()
            .any(|turn| turn.content.contains(OLD_TOOL_STUB)));
        assert_eq!(before, 2_468);
        assert_eq!(used, 2_497);
    }

    #[test]
    fn empty_draft_counts_a_pending_attachment_on_a_new_thread() {
        let small = "あ".repeat(20_000);
        let large = "あ".repeat(100_000);
        for body in [small, large] {
            let mut file = src_file("f1", "attach", 0, &body);
            file.title.clear();
            file.path = r"C:\docs\契約.txt".into();
            let sources = [file];
            let (before, used) =
                empty_draft_matches_next_send("役割", &sources, &[], 2_410, 200_000);
            let next = history_with_question(&[], "");
            let (turns, _) = assemble_turns("役割", &sources, &next, 200_000);
            assert!(
                turns.iter().any(|turn| turn.content.contains(&body)),
                "the unsent attachment is part of the next request"
            );
            assert_eq!(before, 2_410);
            let chars = body.chars().count();
            let expected = if chars == 20_000 { 17_508 } else { 77_508 };
            assert_eq!(used, expected, "{chars} chars");
        }
    }

    fn built_user(id: &str, content: &str, summary: bool) -> BuiltTurn {
        BuiltTurn {
            turn: ChatTurn::text("user", content),
            sources: Vec::new(),
            original_sources: Vec::new(),
            question: if summary {
                String::new()
            } else {
                content.into()
            },
            message_id: id.into(),
            tool_backup: None,
            summary,
            steer: false,
            carries_summary: summary,
        }
    }

    #[test]
    fn summary_trigger_is_eighty_percent_of_the_meter_denominator() {
        let limit = 120_000;
        assert_eq!(reply_headroom_tokens(limit), 12_000);
        assert_eq!(tool_result_allowance_tokens(limit), 30_000);
        assert_eq!(meter_denominator(limit), 78_000);
        assert!(summary_trigger_reached(62_400, limit));
        assert!(!summary_trigger_reached(62_399, limit));
        let raw_eighty = ((limit as f64) * SUMMARY_TRIGGER_RATIO) as usize;
        assert_eq!(raw_eighty, 96_000);
        assert!(70_000 < raw_eighty);
        assert!(summary_trigger_reached(70_000, limit));
    }

    #[test]
    fn summary_turn_is_excluded_from_recent_ids_drop_and_must_fit() {
        let summary = built_user(SUMMARY_TURN_ID, &"要".repeat(4_000), true);
        let older = built_user("u1", "消える", false);
        let latest = built_user("u2", "残る", false);
        let system = BuiltTurn {
            turn: ChatTurn::text("system", "役割"),
            sources: Vec::new(),
            original_sources: Vec::new(),
            question: String::new(),
            message_id: String::new(),
            tool_backup: None,
            summary: false,
            steer: false,
            carries_summary: false,
        };
        let mut built = vec![system.clone(), summary.clone(), older, latest.clone()];
        let ids = recent_user_ids(&built);
        assert!(ids.contains("u1"));
        assert!(ids.contains("u2"));
        assert!(!ids.contains(SUMMARY_TURN_ID));
        let only = recent_user_ids(&[summary.clone(), latest.clone()]);
        assert!(only.contains("u2"));
        assert!(!only.contains(SUMMARY_TURN_ID));
        assert_eq!(only.len(), 1);

        assert!(drop_oldest_exchange(&mut built, 1));
        assert!(built.iter().any(|row| row.summary));
        assert!(built.iter().any(|row| row.message_id == "u2"));
        assert!(built.iter().all(|row| row.message_id != "u1"));

        let huge = built_user(SUMMARY_TURN_ID, &"要".repeat(20_000), true);
        let question = built_user("u9", "質問", false);
        let fit = must_fit_tokens(&[system, question, huge]);
        assert!(fit < 100, "{fit}");
        assert!(estimate_tokens(&"要".repeat(20_000)) > fit);
    }

    #[test]
    fn fit_injected_turn_does_not_cut_a_page_image_turn() {
        let body = format!("{PAGE_IMAGE_PREFIX}{}", "あ".repeat(500));
        let mut turns = vec![ChatTurn::text("user", body.clone())];
        fit_injected_turn(&mut turns, 10);
        assert_eq!(turns[0].content, body);
    }

    #[test]
    fn turn_hints_stay_inside_the_assembly_budget() {
        let body = "添".repeat(20_000);
        let mut file = src_file("big", "attach", 0, &body);
        file.cite_no = 5;
        file.path = r"C:\docs\添付.txt".into();
        file.title = "添付.txt".into();
        file.paragraph_id.clear();
        let suffix = format!("図のヒント{}", "あ".repeat(400));
        let history = [msg("u1", "user", "見て")];
        let budget = 2_000;
        let (plain, _) = assemble_turns("役割", std::slice::from_ref(&file), &history, budget);
        let (turns, stats) = assemble_turns_with_suffix(
            "役割",
            std::slice::from_ref(&file),
            &history,
            budget,
            &suffix,
        );
        let tokens: usize = turns.iter().map(turn_tokens).sum();
        assert!(
            tokens <= budget,
            "suffix must be counted before packing: {tokens} > {budget}"
        );
        assert_eq!(stats.total_tokens, tokens);
        assert_eq!(
            stats.total_chars,
            turns
                .iter()
                .map(|turn| turn.content.chars().count() + turn.role.chars().count() + 8)
                .sum::<usize>()
        );
        assert!(!stats.question_exceeds);
        assert!(stats.truncated);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(user.content.contains("見て"), "{}", user.content);
        assert!(user.content.contains(&suffix), "{}", user.content);
        assert!(
            !user.content.contains(&body),
            "the attachment is cut so the hinted question still fits"
        );
        let plain_user = plain.iter().find(|turn| turn.role == "user").unwrap();
        assert!(
            plain_user.content.matches('添').count() >= user.content.matches('添').count(),
            "counting the suffix leaves no more room for the attachment body"
        );

        let long_suffix = "図".repeat(8_000);
        let (_, overflow) = assemble_turns_with_suffix(
            "役割",
            &[],
            &[msg("u1", "user", "見て")],
            200,
            &long_suffix,
        );
        assert!(
            overflow.question_exceeds,
            "a suffix that cannot fit marks the question as too large"
        );
        let (_, fits) = assemble_turns("役割", &[], &[msg("u1", "user", "見て")], 200);
        assert!(!fits.question_exceeds);
    }

    #[test]
    fn turn_hints_attach_to_the_latest_user_id_even_when_the_text_says_source() {
        let history = vec![
            msg("u1", "user", "前の質問"),
            msg("a1", "assistant", "前の答え"),
            msg("u2", "user", "【出典】について教えて"),
        ];
        let suffix = "対象ノートは「準備書面」。";
        let (turns, _) = assemble_turns_with_suffix("役割", &[], &history, 80_000, suffix);
        let users: Vec<_> = turns.iter().filter(|turn| turn.role == "user").collect();
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].content, "前の質問");
        assert!(
            users[1].content.contains("【出典】について教えて"),
            "{}",
            users[1].content
        );
        assert!(users[1].content.contains(suffix), "{}", users[1].content);
        assert!(!users[0].content.contains(suffix));

        let (first, _) = assemble_turns_with_suffix(
            "役割",
            &[],
            &[msg("u1", "user", "【出典】の意味は")],
            80_000,
            suffix,
        );
        let only = first.iter().find(|turn| turn.role == "user").unwrap();
        assert!(
            only.content.contains("【出典】の意味は"),
            "{}",
            only.content
        );
        assert!(only.content.contains(suffix), "{}", only.content);
    }

    fn roles_alternate(turns: &[ChatTurn]) -> bool {
        let mut prev = "";
        for turn in turns {
            if turn.role == "system" {
                if !prev.is_empty() {
                    return false;
                }
                prev = "system";
                continue;
            }
            if turn.role == "tool" {
                prev = "tool";
                continue;
            }
            if prev == "assistant" && turn.role == "assistant" {
                return false;
            }
            if prev == "user" && turn.role == "user" {
                return false;
            }
            if (prev.is_empty() || prev == "system") && turn.role == "assistant" {
                return false;
            }
            prev = turn.role.as_str();
        }
        true
    }

    #[test]
    fn consecutive_assistant_turns_are_separated_only_in_the_outgoing_request() {
        let history = vec![
            msg("u1", "user", "毎朝まとめて"),
            msg("a1", "assistant", "予定を作りました。"),
            msg(
                "a2",
                "assistant",
                "【行動予定: 毎朝の確認】（2026-12-22 16:38）\n新着が1件あります。",
            ),
            msg("u2", "user", "詳しく教えて"),
        ];
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        let roles: Vec<&str> = turns.iter().map(|turn| turn.role.as_str()).collect();
        assert_eq!(
            roles,
            ["system", "user", "assistant", "user", "assistant", "user"]
        );
        assert!(roles_alternate(&turns), "{roles:?}");
        assert_eq!(turns[2].content, "予定を作りました。");
        assert_eq!(turns[3].content, LEADING_ASSISTANT_USER);
        assert!(
            turns[4].content.contains("新着が1件あります。"),
            "{}",
            turns[4].content
        );
        assert_eq!(history[1].content, "予定を作りました。");
        assert!(history[2].content.contains("新着が1件あります。"));
    }

    #[test]
    fn leading_assistant_after_system_gets_a_stable_user_turn() {
        let history = vec![
            msg(
                "a1",
                "assistant",
                "【行動予定: 毎朝の確認】（2026-12-22 16:38）\n確認しました。",
            ),
            msg("u1", "user", "続きを教えて"),
        ];
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        let roles: Vec<&str> = turns.iter().map(|turn| turn.role.as_str()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
        assert!(roles_alternate(&turns), "{roles:?}");
        assert_eq!(turns[1].content, LEADING_ASSISTANT_USER);
        assert!(
            turns[2].content.contains("確認しました。"),
            "{}",
            turns[2].content
        );
        assert!(
            turns[3].content.contains("続きを教えて"),
            "{}",
            turns[3].content
        );

        let (again, _) = assemble_turns("役割", &[], &history, 80_000);
        assert_eq!(again[1].content, turns[1].content);
        assert_eq!(again[2].content, turns[2].content);
    }

    fn tool_row(id: &str, name: &str, call_id: &str, content: &str) -> LlmMessageRow {
        let mut tool = msg(id, "tool", content);
        tool.tool_name = name.into();
        tool.tool_call_id = call_id.into();
        tool
    }

    fn assistant_call(id: &str, call_id: &str, name: &str) -> LlmMessageRow {
        let mut assistant = msg(id, "assistant", "");
        assistant.tool_calls = format!(
            r#"[{{"id":"{call_id}","type":"function","function":{{"name":"{name}","arguments":"{{}}"}}}}]"#
        );
        assistant
    }

    fn tool_content<'a>(turns: &'a [ChatTurn], call_id: &str) -> &'a str {
        turns
            .iter()
            .find(|turn| turn.role == "tool" && turn.tool_call_id.as_deref() == Some(call_id))
            .map(|turn| turn.content.as_str())
            .unwrap_or("")
    }

    #[test]
    fn current_turn_and_one_turn_ago_keep_large_tool_outputs() {
        let large = "現".repeat(EARLY_TOOL_COMPRESS_CHARS + 80);
        let prior = "前".repeat(EARLY_TOOL_COMPRESS_CHARS + 80);
        let history = vec![
            msg("u1", "user", "先の質問"),
            assistant_call("a1", "c1", "edit_office"),
            tool_row("t1", "edit_office", "c1", &prior),
            msg("a1b", "assistant", "直しました"),
            msg("u2", "user", "今の質問"),
            assistant_call("a2", "c2", "edit_office"),
            tool_row("t2", "edit_office", "c2", &large),
        ];
        let stored: Vec<String> = history.iter().map(|row| row.content.clone()).collect();
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        assert_eq!(tool_content(&turns, "c1"), prior);
        assert_eq!(tool_content(&turns, "c2"), large);
        assert_eq!(
            history
                .iter()
                .map(|row| row.content.clone())
                .collect::<Vec<_>>(),
            stored,
            "assembly must not rewrite stored messages"
        );
        let current = turns
            .iter()
            .find(|turn| turn.tool_call_id.as_deref() == Some("c2"))
            .unwrap();
        assert_eq!(current.role, "tool");
        assert_eq!(current.tool_call_id.as_deref(), Some("c2"));
    }

    #[test]
    fn two_turns_ago_compresses_only_outputs_over_the_char_threshold() {
        let over = "超".repeat(EARLY_TOOL_COMPRESS_CHARS + 1);
        let exact = "境".repeat(EARLY_TOOL_COMPRESS_CHARS);
        let history = vec![
            msg("u1", "user", "最初"),
            assistant_call("a1", "c-over", "edit_office"),
            tool_row("t-over", "edit_office", "c-over", &over),
            assistant_call("a1b", "c-exact", "output_file"),
            tool_row("t-exact", "output_file", "c-exact", &exact),
            msg("a1c", "assistant", "確認しました"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "最新"),
        ];
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        let compressed = tool_content(&turns, "c-over");
        assert!(
            compressed.starts_with(&"超".repeat(EARLY_OLD_TOOL_HEAD_CHARS)),
            "{compressed}"
        );
        assert!(compressed.ends_with(EARLY_OLD_TOOL_OMITTED), "{compressed}");
        assert!(!compressed.contains(&over), "{compressed}");
        assert_eq!(tool_content(&turns, "c-exact"), exact);
        assert_eq!(
            turns
                .iter()
                .find(|turn| turn.tool_call_id.as_deref() == Some("c-over"))
                .unwrap()
                .role,
            "tool"
        );
    }

    #[test]
    fn batch_waiting_turn_compresses_a_large_tool_and_keeps_the_previous_turn() {
        let old = "古".repeat(EARLY_TOOL_COMPRESS_CHARS + 40);
        let waiting = "待".repeat(EARLY_TOOL_COMPRESS_CHARS + 40);
        let recent = "近".repeat(EARLY_TOOL_COMPRESS_CHARS + 40);
        let history = vec![
            msg("u1", "user", "一"),
            assistant_call("a1", "c1", "edit_office"),
            tool_row("t1", "edit_office", "c1", &old),
            msg("a1b", "assistant", "済"),
            msg("u2", "user", "二"),
            msg("a2", "assistant", "二答"),
            msg("u3", "user", "三"),
            assistant_call("a3", "c3", "edit_office"),
            tool_row("t3", "edit_office", "c3", &waiting),
            msg("a3b", "assistant", "三答"),
            msg("u4", "user", "四"),
            assistant_call("a4", "c4", "edit_office"),
            tool_row("t4", "edit_office", "c4", &recent),
            msg("a4b", "assistant", "四答"),
            msg("u5", "user", "五"),
        ];
        let (turns, _) = assemble_turns("役割", &[], &history, 200_000);
        assert!(
            !tool_content(&turns, "c1").contains(&old),
            "the batch cutoff already stubs the oldest turn: {}",
            tool_content(&turns, "c1")
        );
        let waiting_sent = tool_content(&turns, "c3");
        assert!(
            waiting_sent.ends_with(EARLY_OLD_TOOL_OMITTED),
            "{waiting_sent}"
        );
        assert!(!waiting_sent.contains(&waiting), "{waiting_sent}");
        assert_eq!(tool_content(&turns, "c4"), recent);
    }

    #[test]
    fn early_search_stub_matches_the_later_cutoff_bytes() {
        let body = "検索本文".repeat(900);
        let mut hit = consumed("a", "tool", 0, &body, "u1", 12);
        hit.path = r"C:\law\民法.txt".into();
        hit.title = "民法.txt".into();
        hit.paragraph_id = r"C:\law\民法.txt#4".into();
        let tool_body = format_sources(std::slice::from_ref(&hit));
        assert!(tool_body.chars().count() > EARLY_TOOL_COMPRESS_CHARS);
        let history_three = vec![
            msg("u1", "user", "調べて"),
            assistant_call("a1", "c1", "search_index"),
            tool_row("t1", "search_index", "c1", &tool_body),
            msg("a1b", "assistant", "答え [12]"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "三つ目"),
        ];
        let (early, _) = assemble_turns("役割", std::slice::from_ref(&hit), &history_three, 80_000);
        let early_tool = tool_content(&early, "c1").to_string();
        let expected = stub_old_tool(&tool_body, std::slice::from_ref(&hit), Some("search_index"));
        assert_eq!(early_tool, expected);
        assert!(early_tool.contains("既読 [12]"), "{early_tool}");
        assert!(!early_tool.contains(&body), "{early_tool}");
        assert_eq!(
            early
                .iter()
                .find(|turn| turn.tool_call_id.as_deref() == Some("c1"))
                .unwrap()
                .tool_call_id
                .as_deref(),
            Some("c1")
        );

        let mut history_four = history_three.clone();
        history_four.push(msg("a3", "assistant", "了解"));
        history_four.push(msg("u4", "user", "四つ目"));
        let (later, _) = assemble_turns("役割", std::slice::from_ref(&hit), &history_four, 80_000);
        assert_eq!(
            tool_content(&later, "c1"),
            early_tool,
            "cutoff must not rewrite an early 既読 stub"
        );
        assert_eq!(history_three[2].content, tool_body);
    }

    #[test]
    fn early_other_tool_excerpt_stays_when_the_cutoff_advances() {
        let body = format!("見出し\n{}", "構".repeat(EARLY_TOOL_COMPRESS_CHARS + 50));
        let history_three = vec![
            msg("u1", "user", "直して"),
            assistant_call("a1", "c1", "edit_office"),
            tool_row("t1", "edit_office", "c1", &body),
            msg("a1b", "assistant", "直しました"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "三つ目"),
        ];
        let (early, _) = assemble_turns("役割", &[], &history_three, 80_000);
        let early_tool = tool_content(&early, "c1").to_string();
        assert!(early_tool.ends_with(EARLY_OLD_TOOL_OMITTED), "{early_tool}");
        assert!(early_tool.starts_with("見出し\n"), "{early_tool}");

        let mut history_four = history_three.clone();
        history_four.push(msg("a3", "assistant", "了解"));
        history_four.push(msg("u4", "user", "四つ目"));
        let (later, _) = assemble_turns("役割", &[], &history_four, 80_000);
        assert_eq!(
            tool_content(&later, "c1"),
            early_tool,
            "cutoff must keep the early excerpt bytes"
        );
        assert_eq!(history_three[2].content, body);
    }

    #[test]
    fn early_read_note_uses_the_omitted_stub_and_stays_put() {
        let note = "め".repeat(EARLY_TOOL_COMPRESS_CHARS + 20);
        let history_three = vec![
            msg("u1", "user", "ノート"),
            assistant_call("a1", "c1", "read_note"),
            tool_row("t1", "read_note", "c1", &note),
            msg("a1b", "assistant", "読みました"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "三つ目"),
        ];
        let (early, _) = assemble_turns("役割", &[], &history_three, 80_000);
        assert_eq!(tool_content(&early, "c1"), OLD_TOOL_STUB);
        assert!(!tool_content(&early, "c1").contains('め'));

        let mut history_four = history_three.clone();
        history_four.push(msg("a3", "assistant", "了解"));
        history_four.push(msg("u4", "user", "四つ目"));
        let (later, _) = assemble_turns("役割", &[], &history_four, 80_000);
        assert_eq!(tool_content(&later, "c1"), OLD_TOOL_STUB);
        assert_eq!(history_three[2].content, note);
    }

    #[test]
    fn early_compression_keeps_japanese_char_boundaries_and_skips_raw_html() {
        let japanese = "漢字あいうえお".repeat(600);
        assert!(japanese.chars().count() > EARLY_TOOL_COMPRESS_CHARS);
        let html = format!(
            "{}\n<!DOCTYPE html><html><body>{}</body></html>",
            crate::llm::output_files::HTML_SOURCE_NOTE,
            "頁".repeat(EARLY_TOOL_COMPRESS_CHARS)
        );
        let raw_html = format!(
            "<html><body>{}</body></html>",
            "素".repeat(EARLY_TOOL_COMPRESS_CHARS)
        );
        let history = vec![
            msg("u1", "user", "最初"),
            assistant_call("a1", "c-jp", "edit_office"),
            tool_row("t-jp", "edit_office", "c-jp", &japanese),
            assistant_call("a1b", "c-html", "output_file"),
            tool_row("t-html", "output_file", "c-html", &html),
            assistant_call("a1c", "c-raw", "output_file"),
            tool_row("t-raw", "output_file", "c-raw", &raw_html),
            msg("a1d", "assistant", "確認"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "最新"),
        ];
        let stored: Vec<String> = history.iter().map(|row| row.content.clone()).collect();
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        let excerpt = tool_content(&turns, "c-jp");
        let head: String = japanese.chars().take(EARLY_OLD_TOOL_HEAD_CHARS).collect();
        assert_eq!(excerpt, format!("{head}{EARLY_OLD_TOOL_OMITTED}"));
        assert!(excerpt.is_char_boundary(head.len()));
        assert_eq!(tool_content(&turns, "c-html"), html);
        assert_eq!(tool_content(&turns, "c-raw"), raw_html);
        assert_eq!(
            history
                .iter()
                .map(|row| row.content.clone())
                .collect::<Vec<_>>(),
            stored
        );
    }

    #[test]
    fn early_html_search_and_note_stubs_match_the_later_cutoff_bytes() {
        let html_note = crate::llm::output_files::HTML_SOURCE_NOTE;
        let note_with_marker = format!(
            "{html_note}\n{}",
            "記".repeat(EARLY_TOOL_COMPRESS_CHARS + 40)
        );
        let note_raw_html = format!(
            "<html><body>{}</body></html>",
            "素".repeat(EARLY_TOOL_COMPRESS_CHARS)
        );
        assert!(note_with_marker.chars().count() > EARLY_TOOL_COMPRESS_CHARS);
        assert!(note_raw_html.chars().count() > EARLY_TOOL_COMPRESS_CHARS);

        let search_body = format!(
            "{html_note}\n{}",
            "索".repeat(EARLY_TOOL_COMPRESS_CHARS + 40)
        );
        let mut hit = consumed("html-hit", "tool", 0, &search_body, "u1", 7);
        hit.path = r"C:\docs\頁.html".into();
        hit.title = "頁.html".into();
        hit.paragraph_id = r"C:\docs\頁.html#1".into();
        let search_tool = format_sources(std::slice::from_ref(&hit));
        assert!(search_tool.contains(html_note), "{search_tool}");
        assert!(search_tool.chars().count() > EARLY_TOOL_COMPRESS_CHARS);

        let other_html = format!(
            "{html_note}\n<!DOCTYPE html><html><body>{}</body></html>",
            "頁".repeat(EARLY_TOOL_COMPRESS_CHARS)
        );

        let history_three = vec![
            msg("u1", "user", "最初"),
            assistant_call("a1", "c-note", "read_note"),
            tool_row("t-note", "read_note", "c-note", &note_with_marker),
            assistant_call("a1b", "c-raw-note", "read_note"),
            tool_row("t-raw-note", "read_note", "c-raw-note", &note_raw_html),
            assistant_call("a1c", "c-search", "search_index"),
            tool_row("t-search", "search_index", "c-search", &search_tool),
            assistant_call("a1d", "c-other", "output_file"),
            tool_row("t-other", "output_file", "c-other", &other_html),
            msg("a1e", "assistant", "確認 [7]"),
            msg("u2", "user", "途中"),
            msg("a2", "assistant", "続き"),
            msg("u3", "user", "三つ目"),
        ];
        let (early, _) = assemble_turns("役割", std::slice::from_ref(&hit), &history_three, 80_000);
        assert_eq!(tool_content(&early, "c-note"), OLD_TOOL_STUB);
        assert_eq!(tool_content(&early, "c-raw-note"), OLD_TOOL_STUB);
        let early_search = tool_content(&early, "c-search").to_string();
        let expected_search = stub_old_tool(
            &search_tool,
            std::slice::from_ref(&hit),
            Some("search_index"),
        );
        assert_eq!(early_search, expected_search);
        assert!(early_search.contains("既読 [7]"), "{early_search}");
        assert!(!early_search.contains(&search_body), "{early_search}");
        assert_eq!(
            tool_content(&early, "c-other"),
            other_html,
            "raw HTML from a non-source tool stays full on turn 3"
        );

        let mut history_four = history_three.clone();
        history_four.push(msg("a3", "assistant", "了解"));
        history_four.push(msg("u4", "user", "四つ目"));
        let (later, _) = assemble_turns("役割", std::slice::from_ref(&hit), &history_four, 80_000);
        assert_eq!(
            tool_content(&later, "c-note"),
            OLD_TOOL_STUB,
            "cutoff must not rewrite an early read_note HTML stub"
        );
        assert_eq!(
            tool_content(&later, "c-raw-note"),
            OLD_TOOL_STUB,
            "cutoff must not rewrite an early raw-HTML read_note stub"
        );
        assert_eq!(
            tool_content(&later, "c-search"),
            early_search,
            "cutoff must not rewrite an early search HTML stub"
        );
        assert_eq!(history_three[2].content, note_with_marker);
        assert_eq!(history_three[4].content, note_raw_html);
        assert_eq!(history_three[6].content, search_tool);
        assert_eq!(history_three[8].content, other_html);
    }

    #[test]
    fn early_compression_ignores_a_tight_budget_for_the_previous_turn() {
        let recent = "近".repeat(EARLY_TOOL_COMPRESS_CHARS + 10);
        let history = vec![
            msg("u1", "user", "先"),
            assistant_call("a1", "c1", "edit_office"),
            tool_row("t1", "edit_office", "c1", &recent),
            msg("a1b", "assistant", "済"),
            msg("u2", "user", "今"),
        ];
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        assert_eq!(
            tool_content(&turns, "c1"),
            recent,
            "one completed turn ago stays full even when the result is large"
        );
    }

    fn steer_row(id: &str, kind: &str, content: &str) -> LlmMessageRow {
        let mut row = msg(id, "user", content);
        row.kind = kind.into();
        row
    }

    fn history_with_steer(kind: &str, note: &str, office: &str) -> Vec<LlmMessageRow> {
        vec![
            msg("u1", "user", "最初"),
            assistant_call("a1", "c-note", "read_note"),
            tool_row("t-note", "read_note", "c-note", note),
            assistant_call("a1b", "c-office", "edit_office"),
            tool_row("t-office", "edit_office", "c-office", office),
            steer_row("s1", kind, "結論を先に書いて"),
            msg("a1c", "assistant", "反映しました"),
            msg("u2", "user", "次の質問"),
        ]
    }

    fn assert_previous_turn_tools_stay_full(kind: &str) {
        let note = "記".repeat(EARLY_TOOL_COMPRESS_CHARS + 30);
        let office = "構".repeat(EARLY_TOOL_COMPRESS_CHARS + 30);
        let history = history_with_steer(kind, &note, &office);
        let (turns, _) = assemble_turns("役割", &[], &history, 80_000);
        assert_eq!(
            tool_content(&turns, "c-note"),
            note,
            "a steer must not make the previous completed turn two turns ago"
        );
        assert_eq!(tool_content(&turns, "c-office"), office);
        assert!(
            turns
                .iter()
                .any(|turn| turn.role == "user" && turn.content.contains("結論を先に書いて")),
            "the steer text is still replayed"
        );
        assert_eq!(history[5].content, "結論を先に書いて");
        assert_eq!(history[2].content, note);
        assert_eq!(history[4].content, office);
    }

    #[test]
    fn applied_steer_does_not_compress_the_previous_turn_tools() {
        assert_previous_turn_tools_stay_full(crate::db::LLM_MESSAGE_STEER);
    }

    #[test]
    fn unapplied_steer_does_not_compress_the_previous_turn_tools() {
        assert_previous_turn_tools_stay_full(crate::db::LLM_MESSAGE_UNAPPLIED);
    }

    #[test]
    fn tools_two_real_turns_ago_still_compress_after_a_steer_and_stay_stable() {
        let note = "記".repeat(EARLY_TOOL_COMPRESS_CHARS + 30);
        let office = "構".repeat(EARLY_TOOL_COMPRESS_CHARS + 30);
        let mut history = history_with_steer(crate::db::LLM_MESSAGE_STEER, &note, &office);
        history.push(msg("a2", "assistant", "答え"));
        history.push(msg("u3", "user", "三つ目"));
        let (early, _) = assemble_turns("役割", &[], &history, 80_000);
        assert_eq!(tool_content(&early, "c-note"), OLD_TOOL_STUB);
        let early_office = tool_content(&early, "c-office").to_string();
        assert!(
            early_office.ends_with(EARLY_OLD_TOOL_OMITTED),
            "{early_office}"
        );
        assert!(!early_office.contains(&office), "{early_office}");

        history.push(msg("a3", "assistant", "了解"));
        history.push(msg("u4", "user", "四つ目"));
        let (later, _) = assemble_turns("役割", &[], &history, 80_000);
        assert_eq!(
            tool_content(&later, "c-note"),
            OLD_TOOL_STUB,
            "cutoff must not rewrite the early note stub"
        );
        assert_eq!(
            tool_content(&later, "c-office"),
            early_office,
            "cutoff must keep the early office excerpt bytes"
        );
    }
}
