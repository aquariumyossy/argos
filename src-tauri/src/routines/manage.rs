//! Create, edit, and describe routines for the UI and the chat tools.

use chrono::{Local, TimeZone};
use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;

use super::pending::{normalize_pending_mode, PENDING_ALWAYS};
use super::schedule::{
    format_hhmm, format_once_at, initial_next_run, normalize_weekdays, parse_hhmm, parse_once_at,
    Schedule,
};
use crate::db::{Db, RoutineRow, RoutineRunJoined};
use crate::notes_search::fold_note_text;

pub fn parse_schedule_value(value: &Value) -> Result<Schedule, String> {
    let kind = value
        .get("kind")
        .or_else(|| value.get("schedule_kind"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    match kind {
        "daily" => {
            let time = value
                .get("time")
                .and_then(|v| v.as_str())
                .unwrap_or("08:00");
            let (hour, minute) = parse_hhmm(time)?;
            Ok(Schedule::Daily { hour, minute })
        }
        "weekly" => {
            let time = value
                .get("time")
                .and_then(|v| v.as_str())
                .unwrap_or("08:00");
            let (hour, minute) = parse_hhmm(time)?;
            let weekdays = weekdays_from_value(value.get("weekdays"))?;
            if weekdays.is_empty() {
                return Err("毎週の予定には曜日を1つ以上指定してください。".into());
            }
            Ok(Schedule::Weekly {
                hour,
                minute,
                weekdays,
            })
        }
        "interval" => {
            let minutes = value
                .get("minutes")
                .or_else(|| value.get("interval_minutes"))
                .and_then(|v| v.as_u64())
                .or_else(|| {
                    value
                        .get("minutes")
                        .and_then(|v| v.as_i64())
                        .and_then(|n| u64::try_from(n).ok())
                })
                .unwrap_or(0);
            if minutes < 1 || minutes > 24 * 60 {
                return Err("間隔は 1 分から 1440 分までです。".into());
            }
            Ok(Schedule::Interval {
                minutes: minutes as u32,
            })
        }
        "once" => {
            let at = value
                .get("at")
                .or_else(|| value.get("once_at"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            Ok(Schedule::Once {
                at: parse_once_at(at)?,
            })
        }
        _ => Err("予定の種類は daily、weekly、interval、once のいずれかです。".into()),
    }
}

pub fn schedule_from_row(row: &RoutineRow) -> Result<Schedule, String> {
    let value: Value = serde_json::from_str(&row.schedule_json).unwrap_or(json!({}));
    let mut value = value;
    if value.get("kind").is_none() {
        if let Some(obj) = value.as_object_mut() {
            obj.insert("kind".into(), json!(row.schedule_kind));
        }
    }
    parse_schedule_value(&value)
}

pub fn schedule_to_json(schedule: &Schedule) -> String {
    match schedule {
        Schedule::Daily { hour, minute } => json!({
            "kind": "daily",
            "time": format_hhmm(*hour, *minute)
        })
        .to_string(),
        Schedule::Weekly {
            hour,
            minute,
            weekdays,
        } => json!({
            "kind": "weekly",
            "time": format_hhmm(*hour, *minute),
            "weekdays": weekdays
        })
        .to_string(),
        Schedule::Interval { minutes } => json!({
            "kind": "interval",
            "minutes": minutes
        })
        .to_string(),
        Schedule::Once { at } => json!({
            "kind": "once",
            "at": format_once_at(*at)
        })
        .to_string(),
    }
}

pub fn describe_schedule(schedule: &Schedule) -> String {
    match schedule {
        Schedule::Daily { hour, minute } => format!("毎日 {}", format_hhmm(*hour, *minute)),
        Schedule::Weekly {
            hour,
            minute,
            weekdays,
        } => {
            let names = weekdays
                .iter()
                .map(|d| weekday_ja(*d))
                .collect::<Vec<_>>()
                .join("・");
            format!("毎週{names} {}", format_hhmm(*hour, *minute))
        }
        Schedule::Interval { minutes } => format!("{minutes}分ごと"),
        Schedule::Once { at } => format!("一度だけ {}", format_once_at(*at).replace('T', " ")),
    }
}

fn weekday_ja(day: u32) -> &'static str {
    match day {
        1 => "月",
        2 => "火",
        3 => "水",
        4 => "木",
        5 => "金",
        6 => "土",
        7 => "日",
        _ => "?",
    }
}

fn weekdays_from_value(value: Option<&Value>) -> Result<Vec<u32>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if let Some(arr) = value.as_array() {
        let mut days = Vec::new();
        for item in arr {
            if let Some(n) = item.as_u64() {
                days.push(n as u32);
            } else if let Some(s) = item.as_str() {
                days.push(parse_weekday_token(s)?);
            }
        }
        return Ok(normalize_weekdays(&days));
    }
    if let Some(s) = value.as_str() {
        let mut days = Vec::new();
        for part in s.split(|c| c == ',' || c == '、' || c == ' ') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            days.push(parse_weekday_token(part)?);
        }
        return Ok(normalize_weekdays(&days));
    }
    Err("曜日は 1（月）から 7（日）で指定してください。".into())
}

fn parse_weekday_token(raw: &str) -> Result<u32, String> {
    match raw.trim() {
        "1" | "月" | "月曜" | "月曜日" | "Mon" | "mon" => Ok(1),
        "2" | "火" | "火曜" | "火曜日" | "Tue" | "tue" => Ok(2),
        "3" | "水" | "水曜" | "水曜日" | "Wed" | "wed" => Ok(3),
        "4" | "木" | "木曜" | "木曜日" | "Thu" | "thu" => Ok(4),
        "5" | "金" | "金曜" | "金曜日" | "Fri" | "fri" => Ok(5),
        "6" | "土" | "土曜" | "土曜日" | "Sat" | "sat" => Ok(6),
        "7" | "0" | "日" | "日曜" | "日曜日" | "Sun" | "sun" => Ok(7),
        _ => Err("曜日は 月〜日、または 1〜7 で指定してください。".into()),
    }
}

pub fn validate_name_prompt(name: &str, prompt: &str) -> Result<(String, String), String> {
    let name = name.trim();
    let prompt = prompt.trim();
    if name.is_empty() {
        return Err("名前を入れてください。".into());
    }
    if prompt.is_empty() {
        return Err("指示を入れてください。".into());
    }
    if name.chars().count() > 80 {
        return Err("名前は80字までです。".into());
    }
    Ok((name.to_string(), prompt.to_string()))
}

pub fn create_routine(
    db: &Db,
    name: &str,
    prompt: &str,
    schedule: &Schedule,
    path_prefix: &str,
    pending_mode: &str,
    enabled: bool,
    chat_thread_id: &str,
) -> Result<RoutineRow, String> {
    let (name, prompt) = validate_name_prompt(name, prompt)?;
    let now = Local::now();
    let ts = chrono::Utc::now().timestamp();
    let row = RoutineRow {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        prompt,
        enabled,
        schedule_kind: schedule.kind_name().into(),
        schedule_json: schedule_to_json(schedule),
        path_prefix: path_prefix.trim().to_string(),
        pending_mode: normalize_pending_mode(pending_mode).into(),
        next_run_at: if enabled {
            initial_next_run(schedule, now).timestamp()
        } else {
            0
        },
        last_run_at: 0,
        created_at: ts,
        updated_at: ts,
        chat_thread_id: chat_thread_id.trim().to_string(),
    };
    db.insert_routine(&row).map_err(|e| e.to_string())?;
    Ok(row)
}

pub fn apply_routine_update(
    db: &Db,
    id: &str,
    name: Option<&str>,
    prompt: Option<&str>,
    schedule: Option<&Schedule>,
    path_prefix: Option<&str>,
    pending_mode: Option<&str>,
    enabled: Option<bool>,
) -> Result<RoutineRow, String> {
    let mut row = db
        .get_routine(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "行動予定が見つかりません。".to_string())?;
    if let Some(name) = name {
        let (name, _) = validate_name_prompt(
            name,
            if row.prompt.is_empty() {
                "x"
            } else {
                &row.prompt
            },
        )?;
        row.name = name;
    }
    if let Some(prompt) = prompt {
        let (_, prompt) =
            validate_name_prompt(if row.name.is_empty() { "x" } else { &row.name }, prompt)?;
        row.prompt = prompt;
    }
    if let Some(schedule) = schedule {
        row.schedule_kind = schedule.kind_name().into();
        row.schedule_json = schedule_to_json(schedule);
    }
    if let Some(path_prefix) = path_prefix {
        row.path_prefix = path_prefix.trim().to_string();
    }
    if let Some(mode) = pending_mode {
        row.pending_mode = normalize_pending_mode(mode).into();
    }
    if let Some(enabled) = enabled {
        row.enabled = enabled;
    }
    let schedule = schedule_from_row(&row)?;
    let now = Local::now();
    if row.enabled {
        row.next_run_at = initial_next_run(&schedule, now).timestamp();
    } else {
        row.next_run_at = 0;
    }
    row.updated_at = chrono::Utc::now().timestamp();
    db.update_routine(&row).map_err(|e| e.to_string())?;
    Ok(row)
}

pub fn list_routines_text(db: &Db) -> String {
    let rows = match db.list_routines() {
        Ok(rows) => rows,
        Err(err) => return format!("行動予定を読めませんでした（{err}）。"),
    };
    if rows.is_empty() {
        return "行動予定はまだありません。".into();
    }
    let mut lines = vec![format!("行動予定 {}件", rows.len())];
    for row in rows {
        let schedule = schedule_from_row(&row)
            .map(|s| describe_schedule(&s))
            .unwrap_or_else(|_| row.schedule_kind.clone());
        let on = if row.enabled { "オン" } else { "オフ" };
        let mode = if row.pending_mode == PENDING_ALWAYS {
            "毎回確認待ち"
        } else {
            "変化があるときだけ確認待ち"
        };
        let scope = if row.path_prefix.trim().is_empty() {
            "範囲なし".to_string()
        } else {
            row.path_prefix.replace('\n', "、")
        };
        lines.push(format!(
            "- id={} 『{}』 {schedule} {on} {mode} 範囲:{scope}\n  指示: {}",
            row.id, row.name, row.prompt
        ));
    }
    lines.join("\n")
}

pub fn routine_tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "list_routines",
                "description": "行動予定の一覧を返す。作成・変更の前に呼ぶ。",
                "parameters": { "type": "object", "properties": {} }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "create_routine",
                "description": "行動予定を作る。kind は daily / weekly / interval / once。毎日は time=HH:MM。毎週は time と weekdays（1=月…7=日）。間隔は minutes。一度だけは at=YYYY-MM-DD HH:MM。「いまから」「何分後」は、最新のユーザーメッセージに付いた送信日時（ローカル）から計算する。pending_mode は always（毎回確認待ち）か on_findings（変化があるときだけ）。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "名前。例: 毎朝のメール確認" },
                        "prompt": { "type": "string", "description": "実行する指示" },
                        "kind": { "type": "string", "description": "daily / weekly / interval / once" },
                        "time": { "type": "string", "description": "HH:MM。毎日と毎週。" },
                        "weekdays": { "type": "array", "items": { "type": ["integer", "string"] }, "description": "毎週の曜日。1=月 … 7=日" },
                        "minutes": { "type": "integer", "description": "間隔の分数。30 や 60。" },
                        "at": { "type": "string", "description": "一度だけの日時 YYYY-MM-DD HH:MM" },
                        "path_prefix": { "type": "string", "description": "検索範囲のフォルダ。複数は改行区切り。省略時は横断。" },
                        "pending_mode": { "type": "string", "description": "always または on_findings" },
                        "enabled": { "type": "boolean", "description": "省略時はオン" }
                    },
                    "required": ["name", "prompt", "kind"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "update_routine",
                "description": "行動予定を変える。id は list_routines の値。変える項目だけ渡す。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "行動予定の id" },
                        "name": { "type": "string" },
                        "prompt": { "type": "string" },
                        "kind": { "type": "string" },
                        "time": { "type": "string" },
                        "weekdays": { "type": "array", "items": { "type": ["integer", "string"] } },
                        "minutes": { "type": "integer" },
                        "at": { "type": "string" },
                        "path_prefix": { "type": "string" },
                        "pending_mode": { "type": "string" },
                        "enabled": { "type": "boolean" }
                    },
                    "required": ["id"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "set_routine_enabled",
                "description": "行動予定をオンまたはオフにする。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "行動予定の id" },
                        "enabled": { "type": "boolean", "description": "true でオン" }
                    },
                    "required": ["id", "enabled"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "delete_routine",
                "description": "行動予定と実行履歴を消す。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "行動予定の id" }
                    },
                    "required": ["id"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "search_routine_runs",
                "description": "過去の行動予定の実行結果を探す・読む。読み取り専用。どの会話からでも使える。run_id を省略すると新しい順の一覧（routine_id、routine_name、query、limit）。run_id を渡すとその実行の本文。長い本文は offset から続きを読む。過去の行動予定の結果を聞かれたら使う。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "run_id": { "type": "string", "description": "実行の id。指定するとその本文を返す。" },
                        "routine_id": { "type": "string", "description": "行動予定の id。完全一致。" },
                        "routine_name": { "type": "string", "description": "行動予定の名前。部分一致。全角半角は区別しない。" },
                        "query": { "type": "string", "description": "空白区切りの語。名前・結果・エラーをすべて含む実行だけ。全角半角は区別しない。" },
                        "limit": { "type": "integer", "description": "一覧の件数。省略時は 10、最大 20。" },
                        "offset": { "type": "integer", "description": "全文読みの開始位置。文字単位で、省略時は 0。切れた続きは結果の次の offset を使う。" }
                    }
                }
            }
        }),
    ]
}

pub fn chat_routine_tool_mutates(name: &str) -> bool {
    matches!(
        name,
        "create_routine" | "update_routine" | "set_routine_enabled" | "delete_routine"
    )
}

/// After a chat tool changes routines, drop a deleted id from the in-memory queue.
pub fn sync_chat_routine_tool(
    state: &crate::state::AppState,
    name: &str,
    args: &Value,
    result: &str,
) {
    if name == "delete_routine" && result.contains("消しました") {
        if let Some(id) = args.get("id").and_then(|v| v.as_str()) {
            state.routines.queue.lock().remove(id);
        }
    }
}

pub fn execute_routine_tool(db: &Db, thread_id: &str, name: &str, args: &Value) -> Option<String> {
    match name {
        "list_routines" => Some(list_routines_text(db)),
        "create_routine" => Some(tool_create(db, thread_id, args)),
        "update_routine" => Some(tool_update(db, args)),
        "set_routine_enabled" => Some(tool_set_enabled(db, args)),
        "delete_routine" => Some(tool_delete(db, args)),
        "search_routine_runs" => Some(tool_search_runs(db, args)),
        _ => None,
    }
}

const RUN_LIST_DEFAULT: usize = 10;
const RUN_LIST_MAX: usize = 20;
const RUN_SNIPPET_CHARS: usize = 160;
/// Same budget as `read_unit`, so one huge result cannot fill the context.
const RUN_RESULT_CAP: usize = 6_000;
const RUN_TRUNCATED_MARK: &str = " […]";
const MISSING_ROUTINE_NAME: &str = "（削除済みの行動予定）";

fn json_usize(value: Option<&Value>) -> Option<usize> {
    let value = value?;
    if let Some(n) = value.as_u64() {
        return usize::try_from(n).ok();
    }
    if let Some(n) = value.as_i64() {
        return usize::try_from(n).ok();
    }
    if let Some(n) = value.as_f64() {
        if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= usize::MAX as f64 {
            return Some(n as usize);
        }
        return None;
    }
    value
        .as_str()
        .and_then(|text| text.trim().parse::<usize>().ok())
}

fn run_list_limit(args: &Value) -> usize {
    match json_usize(args.get("limit")) {
        Some(0) | None => RUN_LIST_DEFAULT,
        Some(n) => n.min(RUN_LIST_MAX),
    }
}

fn arg_trimmed<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("").trim()
}

fn display_routine_name(name: &str) -> &str {
    if name.trim().is_empty() {
        MISSING_ROUTINE_NAME
    } else {
        name
    }
}

fn format_run_time(ts: i64) -> String {
    if ts <= 0 {
        return "—".into();
    }
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| ts.to_string())
}

fn query_terms(query: &str) -> Vec<String> {
    fold_note_text(query)
        .split_whitespace()
        .filter(|term| !term.is_empty())
        .map(str::to_string)
        .collect()
}

fn folded_contains(haystack: &str, needle_folded: &str) -> bool {
    !needle_folded.is_empty() && fold_note_text(haystack).contains(needle_folded)
}

fn run_matches_query(row: &RoutineRunJoined, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let name = fold_note_text(&row.routine_name);
    let result = fold_note_text(&row.run.result);
    let error = fold_note_text(&row.run.error);
    terms
        .iter()
        .all(|term| name.contains(term) || result.contains(term) || error.contains(term))
}

fn squash_ws(text: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                space = true;
            }
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(ch);
    }
    out
}

fn excerpt_chars(text: &str, max: usize) -> String {
    let squashed = squash_ws(text);
    let count = squashed.chars().count();
    if count <= max {
        return squashed;
    }
    let mut out: String = squashed.chars().take(max).collect();
    out.push('…');
    out
}

fn nfkc_lower(text: &str) -> String {
    text.nfkc().flat_map(|c| c.to_lowercase()).collect()
}

/// Whole-string NFKC can compose adjacent characters (`ﾃ` + `ﾞ` → `デ`).
/// Each folded character maps back to the original character span that produced it.
fn folded_char_map(text: &str) -> (String, Vec<usize>, Vec<usize>) {
    let chars: Vec<char> = text.chars().collect();
    let mut folded = String::new();
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let mut j = i + 1;
        let mut piece = nfkc_lower(&chars[i..j].iter().collect::<String>());
        while j < chars.len() {
            let extended = nfkc_lower(&chars[i..j + 1].iter().collect::<String>());
            if extended.starts_with(&piece) {
                break;
            }
            j += 1;
            piece = extended;
        }
        for _ in piece.chars() {
            starts.push(i);
            ends.push(j);
        }
        folded.push_str(&piece);
        i = j;
    }
    (folded, starts, ends)
}

fn folded_span(text: &str, needle_folded: &str) -> Option<(usize, usize)> {
    if needle_folded.is_empty() {
        return None;
    }
    let (folded, starts, ends) = folded_char_map(text);
    let byte = folded.find(needle_folded)?;
    let start_chars = folded[..byte].chars().count();
    let needle_chars = needle_folded.chars().count();
    let end_chars = start_chars + needle_chars;
    if end_chars == 0 || end_chars > starts.len() {
        return None;
    }
    Some((starts[start_chars], ends[end_chars - 1]))
}

fn snippet_around(text: &str, terms: &[String]) -> Option<String> {
    if text.trim().is_empty() {
        return None;
    }
    for term in terms {
        let Some((orig_start, orig_end)) = folded_span(text, term) else {
            continue;
        };
        let chars: Vec<char> = text.chars().collect();
        let radius = RUN_SNIPPET_CHARS / 2;
        let from = orig_start.saturating_sub(radius);
        let to = orig_end.saturating_add(radius).min(chars.len());
        let mut body = squash_ws(&chars[from..to].iter().collect::<String>());
        if from > 0 && !body.is_empty() {
            body.insert(0, '…');
        }
        if to < chars.len() && !body.is_empty() {
            body.push('…');
        }
        if !body.is_empty() {
            return Some(body);
        }
    }
    None
}

fn run_snippet(row: &RoutineRunJoined, terms: &[String]) -> String {
    let body = if !row.run.result.trim().is_empty() {
        row.run.result.as_str()
    } else {
        row.run.error.as_str()
    };
    if let Some(snippet) = snippet_around(body, terms) {
        return snippet;
    }
    if body.trim().is_empty() {
        return "（本文なし）".into();
    }
    excerpt_chars(body, RUN_SNIPPET_CHARS)
}

fn run_read_offset(args: &Value) -> usize {
    json_usize(args.get("offset")).unwrap_or(0)
}

fn slice_run_text(text: &str, offset: usize) -> (String, usize, usize, bool) {
    let chars: Vec<char> = text.chars().collect();
    let total = chars.len();
    let start = offset.min(total);
    let end = start.saturating_add(RUN_RESULT_CAP).min(total);
    let body: String = chars[start..end].iter().collect();
    (body, start, end, end < total)
}

fn tool_search_runs(db: &Db, args: &Value) -> String {
    let run_id = arg_trimmed(args, "run_id");
    if !run_id.is_empty() {
        return read_routine_run(db, run_id, run_read_offset(args));
    }
    list_routine_runs_for_tool(db, args)
}

fn list_routine_runs_for_tool(db: &Db, args: &Value) -> String {
    let rows = match db.list_routine_runs_joined() {
        Ok(rows) => rows,
        Err(err) => return format!("実行履歴を読めませんでした（{err}）。"),
    };
    if rows.is_empty() {
        return "実行履歴はまだありません。".into();
    }
    let routine_id = arg_trimmed(args, "routine_id");
    let routine_name = fold_note_text(arg_trimmed(args, "routine_name"));
    let terms = query_terms(arg_trimmed(args, "query"));
    let limit = run_list_limit(args);
    let mut matched = Vec::new();
    let mut total = 0usize;
    for row in rows {
        if !routine_id.is_empty() && row.run.routine_id != routine_id {
            continue;
        }
        if !routine_name.is_empty() && !folded_contains(&row.routine_name, &routine_name) {
            continue;
        }
        if !run_matches_query(&row, &terms) {
            continue;
        }
        total += 1;
        if matched.len() < limit {
            matched.push(row);
        }
    }
    if matched.is_empty() {
        return "一致する実行履歴はありません。".into();
    }
    let header = if total > matched.len() {
        format!(
            "行動予定の実行履歴 {total}件中 {}件表示（新しい順）",
            matched.len()
        )
    } else {
        format!("行動予定の実行履歴 {}件（新しい順）", matched.len())
    };
    let mut lines = vec![header];
    for row in matched {
        let snippet = run_snippet(&row, &terms);
        lines.push(format!(
            "- run_id={} routine_id={} 『{}』 started_at={} finished_at={} status={}\n  抜粋: {}",
            row.run.id,
            row.run.routine_id,
            display_routine_name(&row.routine_name),
            format_run_time(row.run.started_at),
            format_run_time(row.run.finished_at),
            row.run.status,
            snippet
        ));
    }
    lines.join("\n")
}

fn read_routine_run(db: &Db, run_id: &str, offset: usize) -> String {
    let row = match db.get_routine_run_joined(run_id) {
        Ok(Some(row)) => row,
        Ok(None) => return "実行結果が見つかりません。".into(),
        Err(err) => return format!("実行履歴を読めませんでした（{err}）。"),
    };
    let total = row.run.result.chars().count();
    let (result, start, end, truncated) = slice_run_text(&row.run.result, offset);
    let mut lines = vec![
        format!("run_id: {}", row.run.id),
        format!("routine_id: {}", row.run.routine_id),
        format!("routine_name: {}", display_routine_name(&row.routine_name)),
        format!(
            "started_at: {} ({})",
            format_run_time(row.run.started_at),
            row.run.started_at
        ),
        format!(
            "finished_at: {} ({})",
            format_run_time(row.run.finished_at),
            row.run.finished_at
        ),
        format!("status: {}", row.run.status),
        format!(
            "error: {}",
            if row.run.error.trim().is_empty() {
                "（なし）"
            } else {
                row.run.error.as_str()
            }
        ),
    ];
    if total > 0 && offset >= total {
        lines.push(format!(
            "result: offset が本文の長さを超えています。全 {total} 文字。"
        ));
        return lines.join("\n");
    }
    if truncated {
        lines.push(format!(
            "result: {}文字目から{}文字目。全{}文字。残り {} 文字。続きは offset={}{}",
            start + 1,
            end,
            total,
            total - end,
            end,
            RUN_TRUNCATED_MARK
        ));
    } else if start > 0 {
        lines.push(format!(
            "result: {}文字目から{}文字目。全{}文字。",
            start + 1,
            end,
            total
        ));
    } else {
        lines.push("result:".into());
    }
    if result.trim().is_empty() {
        lines.push("（本文なし）".into());
    } else {
        lines.push(result);
    }
    lines.join("\n")
}

fn originating_chat_thread_id(db: &Db, thread_id: &str) -> String {
    let thread_id = thread_id.trim();
    if thread_id.is_empty() {
        return String::new();
    }
    match db.get_llm_thread(thread_id) {
        Ok(Some(_)) if db.llm_thread_origin(thread_id).unwrap_or_default() != "routine" => {
            thread_id.to_string()
        }
        _ => String::new(),
    }
}

fn tool_create(db: &Db, thread_id: &str, args: &Value) -> String {
    let name = args.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let prompt = args.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
    let schedule = match parse_schedule_value(args) {
        Ok(schedule) => schedule,
        Err(err) => return err,
    };
    let path_prefix = args
        .get("path_prefix")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let pending_mode = args
        .get("pending_mode")
        .and_then(|v| v.as_str())
        .unwrap_or(PENDING_ALWAYS);
    let enabled = args
        .get("enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    match create_routine(
        db,
        name,
        prompt,
        &schedule,
        path_prefix,
        pending_mode,
        enabled,
        &originating_chat_thread_id(db, thread_id),
    ) {
        Ok(row) => format!(
            "行動予定『{}』を作りました。id={}。{}",
            row.name,
            row.id,
            describe_schedule(&schedule)
        ),
        Err(err) => err,
    }
}

fn tool_update(db: &Db, args: &Value) -> String {
    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
    if id.is_empty() {
        return "id が空です。".into();
    }
    let schedule = if args.get("kind").is_some()
        || args.get("time").is_some()
        || args.get("weekdays").is_some()
        || args.get("minutes").is_some()
        || args.get("at").is_some()
    {
        let current = match db.get_routine(id) {
            Ok(Some(row)) => row,
            Ok(None) => return "行動予定が見つかりません。".into(),
            Err(err) => return err.to_string(),
        };
        let mut merged = serde_json::from_str::<Value>(&current.schedule_json).unwrap_or(json!({}));
        if merged.get("kind").is_none() {
            merged["kind"] = json!(current.schedule_kind);
        }
        if let Some(obj) = args.as_object() {
            for key in ["kind", "time", "weekdays", "minutes", "at"] {
                if let Some(value) = obj.get(key) {
                    merged[key] = value.clone();
                }
            }
        }
        match parse_schedule_value(&merged) {
            Ok(schedule) => Some(schedule),
            Err(err) => return err,
        }
    } else {
        None
    };
    match apply_routine_update(
        db,
        id,
        args.get("name").and_then(|v| v.as_str()),
        args.get("prompt").and_then(|v| v.as_str()),
        schedule.as_ref(),
        args.get("path_prefix").and_then(|v| v.as_str()),
        args.get("pending_mode").and_then(|v| v.as_str()),
        args.get("enabled").and_then(|v| v.as_bool()),
    ) {
        Ok(row) => format!("行動予定『{}』を更新しました。id={}。", row.name, row.id),
        Err(err) => err,
    }
}

fn tool_set_enabled(db: &Db, args: &Value) -> String {
    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
    let Some(enabled) = args.get("enabled").and_then(|v| v.as_bool()) else {
        return "enabled は true か false です。".into();
    };
    match apply_routine_update(db, id, None, None, None, None, None, Some(enabled)) {
        Ok(row) => format!(
            "行動予定『{}』を{}にしました。",
            row.name,
            if row.enabled { "オン" } else { "オフ" }
        ),
        Err(err) => err,
    }
}

fn tool_delete(db: &Db, args: &Value) -> String {
    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
    if id.is_empty() {
        return "id が空です。".into();
    }
    match db.delete_routine(id) {
        Ok(true) => format!("行動予定を消しました。id={id}。"),
        Ok(false) => "行動予定が見つかりません。".into(),
        Err(err) => err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> (std::path::PathBuf, Db) {
        let dir =
            std::env::temp_dir().join(format!("argos-routine-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("argos.db")).unwrap();
        (dir, db)
    }

    #[test]
    fn chat_tools_create_list_update_disable_and_delete() {
        let (dir, db) = temp_db();
        let chat = db.create_llm_thread("相談", true).unwrap();
        let created = execute_routine_tool(
            &db,
            &chat.id,
            "create_routine",
            &json!({
                "name": "毎朝のメール確認",
                "prompt": "新着メールをまとめて",
                "kind": "daily",
                "time": "08:00",
                "pending_mode": "on_findings"
            }),
        )
        .unwrap();
        assert!(created.contains("毎朝のメール確認"), "{created}");
        assert_eq!(db.list_routines().unwrap()[0].chat_thread_id, chat.id);
        let listed = execute_routine_tool(&db, &chat.id, "list_routines", &json!({})).unwrap();
        assert!(listed.contains("毎朝のメール確認"), "{listed}");
        let id = db.list_routines().unwrap()[0].id.clone();
        let updated = execute_routine_tool(
            &db,
            &chat.id,
            "update_routine",
            &json!({ "id": id, "time": "09:15", "kind": "daily" }),
        )
        .unwrap();
        assert!(updated.contains("更新"), "{updated}");
        let row = db.get_routine(&id).unwrap().unwrap();
        assert!(row.schedule_json.contains("09:15"), "{}", row.schedule_json);
        assert_eq!(row.chat_thread_id, chat.id);
        let off = execute_routine_tool(
            &db,
            &chat.id,
            "set_routine_enabled",
            &json!({ "id": id, "enabled": false }),
        )
        .unwrap();
        assert!(off.contains("オフ"), "{off}");
        assert!(!db.get_routine(&id).unwrap().unwrap().enabled);
        let deleted =
            execute_routine_tool(&db, &chat.id, "delete_routine", &json!({ "id": id })).unwrap();
        assert!(deleted.contains("消しました"), "{deleted}");
        assert!(db.list_routines().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chat_delete_removes_the_id_from_the_runtime_queue() {
        let dir = std::env::temp_dir().join(format!("argos-routine-sync-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = std::sync::Arc::new(Db::open(&dir.join("argos.db")).unwrap());
        let mut settings = crate::db::Settings::default();
        settings.search_mode = "local".into();
        settings.mail_enabled = false;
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
            crate::statute::StatuteService::open_offline(&dir).expect("statute"),
        );
        let chatwork = crate::chatwork::ChatworkHandle::new(db.clone(), mail_backend.clone(), &dir);
        let state = crate::state::AppState {
            db,
            settings: std::sync::Arc::new(parking_lot::RwLock::new(settings)),
            data_dir: dir.clone(),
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
        };
        let created = execute_routine_tool(
            &state.db,
            "",
            "create_routine",
            &json!({
                "name": "確認",
                "prompt": "まとめて",
                "kind": "daily",
                "time": "08:00"
            }),
        )
        .unwrap();
        assert!(created.contains("作りました"), "{created}");
        let id = state.db.list_routines().unwrap()[0].id.clone();
        assert_eq!(
            state.db.get_routine(&id).unwrap().unwrap().chat_thread_id,
            ""
        );
        state.routines.enqueue(&id);
        assert_eq!(state.routines.queue.lock().queued_len(), 1);
        let deleted =
            execute_routine_tool(&state.db, "", "delete_routine", &json!({ "id": id })).unwrap();
        sync_chat_routine_tool(&state, "delete_routine", &json!({ "id": id }), &deleted);
        assert_eq!(state.routines.queue.lock().queued_len(), 0);
        assert!(chat_routine_tool_mutates("create_routine"));
        assert!(chat_routine_tool_mutates("update_routine"));
        assert!(chat_routine_tool_mutates("set_routine_enabled"));
        assert!(chat_routine_tool_mutates("delete_routine"));
        assert!(!chat_routine_tool_mutates("list_routines"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn weekly_accepts_japanese_weekday_names() {
        let schedule = parse_schedule_value(&json!({
            "kind": "weekly",
            "time": "08:00",
            "weekdays": ["月", "金"]
        }))
        .unwrap();
        match schedule {
            Schedule::Weekly { weekdays, .. } => assert_eq!(weekdays, vec![1, 5]),
            other => panic!("{other:?}"),
        }
    }

    fn sample_routine(id: &str, name: &str) -> crate::db::RoutineRow {
        crate::db::RoutineRow {
            id: id.into(),
            name: name.into(),
            prompt: "確認して".into(),
            enabled: true,
            schedule_kind: "daily".into(),
            schedule_json: r#"{"kind":"daily","time":"08:00"}"#.into(),
            path_prefix: String::new(),
            pending_mode: "always".into(),
            next_run_at: 100,
            last_run_at: 0,
            created_at: 1,
            updated_at: 1,
            chat_thread_id: String::new(),
        }
    }

    fn sample_run(
        id: &str,
        routine_id: &str,
        started_at: i64,
        result: &str,
        error: &str,
        status: &str,
    ) -> crate::db::RoutineRunRow {
        crate::db::RoutineRunRow {
            id: id.into(),
            routine_id: routine_id.into(),
            started_at,
            finished_at: started_at + 5,
            status: status.into(),
            result: result.into(),
            error: error.into(),
            pending: false,
            read_at: 0,
            trigger: "schedule".into(),
        }
    }

    fn seed_runs(db: &Db) {
        db.insert_routine(&sample_routine("r-mail", "毎朝のメール確認"))
            .unwrap();
        db.insert_routine(&sample_routine("r-cal", "予定の確認"))
            .unwrap();
        db.insert_routine_run(&sample_run(
            "run-old",
            "r-mail",
            10,
            "古い結果です。",
            "",
            "ok",
        ))
        .unwrap();
        db.insert_routine_run(&sample_run(
            "run-mid",
            "r-cal",
            20,
            "予定はＡＢＣ商事です。",
            "",
            "ok",
        ))
        .unwrap();
        db.insert_routine_run(&sample_run(
            "run-new",
            "r-mail",
            30,
            "新着メールが2件あります。契約の確認が必要です。",
            "",
            "ok",
        ))
        .unwrap();
        db.insert_routine_run(&sample_run(
            "run-err",
            "r-mail",
            40,
            "",
            "接続に失敗しました: timeout",
            "error",
        ))
        .unwrap();
    }

    #[test]
    fn search_routine_runs_lists_newest_first_and_caps_limit() {
        let (dir, db) = temp_db();
        seed_runs(&db);
        for i in 0..25 {
            db.insert_routine_run(&sample_run(
                &format!("run-extra-{i}"),
                "r-cal",
                100 + i,
                &format!("追加結果 {i}"),
                "",
                "ok",
            ))
            .unwrap();
        }
        let listed = execute_routine_tool(&db, "", "search_routine_runs", &json!({})).unwrap();
        assert!(listed.contains("29件中 10件表示"), "{listed}");
        let first = listed.lines().nth(1).unwrap_or("");
        assert!(first.contains("run-extra-24"), "{listed}");
        assert!(!listed.contains("run-old"), "{listed}");

        let capped =
            execute_routine_tool(&db, "", "search_routine_runs", &json!({ "limit": 50 })).unwrap();
        assert!(capped.contains("29件中 20件表示"), "{capped}");
        assert!(!capped.contains("run-old"), "{capped}");

        let two =
            execute_routine_tool(&db, "", "search_routine_runs", &json!({ "limit": 2 })).unwrap();
        assert!(two.contains("2件"), "{two}");
        assert!(two.contains("run-extra-24"), "{two}");
        assert!(two.contains("run-extra-23"), "{two}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_routine_runs_filters_by_id_name_and_folded_query() {
        let (dir, db) = temp_db();
        seed_runs(&db);

        let by_id = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "routine_id": "r-cal" }),
        )
        .unwrap();
        assert!(by_id.contains("run-mid"), "{by_id}");
        assert!(!by_id.contains("run-new"), "{by_id}");

        let by_name = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "routine_name": "ﾒｰﾙ" }),
        )
        .unwrap();
        assert!(by_name.contains("毎朝のメール確認"), "{by_name}");
        assert!(!by_name.contains("run-mid"), "{by_name}");

        let ascii =
            execute_routine_tool(&db, "", "search_routine_runs", &json!({ "query": "abc" }))
                .unwrap();
        assert!(ascii.contains("run-mid"), "{ascii}");
        assert!(ascii.contains("ＡＢＣ"), "{ascii}");
        assert!(!ascii.contains("run-new"), "{ascii}");

        let multi = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "query": "新着　契約" }),
        )
        .unwrap();
        assert!(multi.contains("run-new"), "{multi}");
        assert!(!multi.contains("run-old"), "{multi}");
        assert!(!multi.contains("run-mid"), "{multi}");

        let miss = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "query": "存在しない語" }),
        )
        .unwrap();
        assert!(miss.contains("一致する実行履歴はありません"), "{miss}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_routine_runs_snippet_centers_on_halfwidth_dakuten() {
        let (dir, db) = temp_db();
        db.insert_routine(&sample_routine("r-cal", "予定の確認"))
            .unwrap();
        let body = format!("{}ﾃﾞｰﾀを確認{}", "あ".repeat(90), "い".repeat(90));
        db.insert_routine_run(&sample_run("run-kana", "r-cal", 20, &body, "", "ok"))
            .unwrap();
        let listed = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "query": "データ" }),
        )
        .unwrap();
        assert!(listed.contains("run-kana"), "{listed}");
        let snippet = listed
            .lines()
            .find(|line| line.contains("抜粋:"))
            .unwrap_or("");
        assert!(snippet.contains("ﾃﾞｰﾀ"), "{listed}");
        assert!(
            snippet.contains("抜粋: …"),
            "snippet should center on the dakuten match, not the start: {listed}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_routine_runs_reads_one_run_and_handles_errors_and_caps() {
        let (dir, db) = temp_db();
        seed_runs(&db);

        let found = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "run_id": "run-new" }),
        )
        .unwrap();
        assert!(found.contains("run_id: run-new"), "{found}");
        assert!(found.contains("routine_id: r-mail"), "{found}");
        assert!(found.contains("routine_name: 毎朝のメール確認"), "{found}");
        assert!(found.contains("status: ok"), "{found}");
        assert!(
            found.contains("新着メールが2件あります。契約の確認が必要です。"),
            "{found}"
        );

        let missing = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "run_id": "no-such" }),
        )
        .unwrap();
        assert!(missing.contains("実行結果が見つかりません"), "{missing}");

        let error_only = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "run_id": "run-err" }),
        )
        .unwrap();
        assert!(error_only.contains("status: error"), "{error_only}");
        assert!(
            error_only.contains("接続に失敗しました: timeout"),
            "{error_only}"
        );
        assert!(error_only.contains("（本文なし）"), "{error_only}");

        let huge = "あ".repeat(RUN_RESULT_CAP + 80);
        db.insert_routine_run(&sample_run("run-huge", "r-cal", 50, &huge, "", "ok"))
            .unwrap();
        let capped = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "run_id": "run-huge" }),
        )
        .unwrap();
        assert!(capped.contains("続きは offset="), "{capped}");
        assert!(capped.contains("残り 80 文字"), "{capped}");
        assert!(capped.contains(RUN_TRUNCATED_MARK), "{capped}");
        assert!(
            capped.matches('あ').count() <= RUN_RESULT_CAP + 5,
            "huge body should be capped"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_routine_runs_reads_past_the_cap_with_offset() {
        let (dir, db) = temp_db();
        seed_runs(&db);
        let huge = format!("{}{}", "あ".repeat(RUN_RESULT_CAP), "い".repeat(80));
        db.insert_routine_run(&sample_run("run-huge", "r-cal", 50, &huge, "", "ok"))
            .unwrap();

        let first = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "run_id": "run-huge" }),
        )
        .unwrap();
        assert!(
            first.contains(&format!("続きは offset={RUN_RESULT_CAP}")),
            "{first}"
        );
        assert!(!first.contains('い'), "{first}");

        let rest = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "run_id": "run-huge", "offset": RUN_RESULT_CAP }),
        )
        .unwrap();
        assert!(rest.contains(&"い".repeat(80)), "{rest}");
        assert!(!rest.contains("続きは offset="), "{rest}");
        assert!(
            rest.contains(&format!(
                "{}文字目から{}文字目",
                RUN_RESULT_CAP + 1,
                RUN_RESULT_CAP + 80
            )),
            "{rest}"
        );

        let total = RUN_RESULT_CAP + 80;
        let at_end = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "run_id": "run-huge", "offset": total }),
        )
        .unwrap();
        assert!(
            at_end.contains("offset が本文の長さを超えています"),
            "{at_end}"
        );
        assert!(!at_end.contains("（本文なし）"), "{at_end}");
        assert!(
            !at_end.contains(&format!("{}文字目から{}文字目", total + 1, total)),
            "{at_end}"
        );

        let float_offset = execute_routine_tool(
            &db,
            "",
            "search_routine_runs",
            &json!({ "run_id": "run-huge", "offset": 6000.0 }),
        )
        .unwrap();
        assert!(float_offset.contains(&"い".repeat(80)), "{float_offset}");
        assert!(
            float_offset.contains(&format!(
                "{}文字目から{}文字目",
                RUN_RESULT_CAP + 1,
                RUN_RESULT_CAP + 80
            )),
            "{float_offset}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_routine_runs_works_without_any_chat_thread() {
        let (dir, db) = temp_db();
        seed_runs(&db);
        assert!(db.list_llm_threads().unwrap().is_empty());
        db.insert_orphan_routine_run(&sample_run(
            "run-orphan",
            "gone-routine",
            60,
            "孤立した結果",
            "",
            "ok",
        ))
        .unwrap();

        let listed = execute_routine_tool(&db, "", "search_routine_runs", &json!({})).unwrap();
        assert!(listed.contains("run-orphan"), "{listed}");
        assert!(listed.contains(MISSING_ROUTINE_NAME), "{listed}");

        let read = execute_routine_tool(
            &db,
            "deleted-thread",
            "search_routine_runs",
            &json!({ "run_id": "run-orphan" }),
        )
        .unwrap();
        assert!(read.contains("孤立した結果"), "{read}");
        assert!(read.contains(MISSING_ROUTINE_NAME), "{read}");
        assert!(!chat_routine_tool_mutates("search_routine_runs"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
