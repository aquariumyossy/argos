//! Create, edit, and describe routines for the UI and the chat tools.

use chrono::Local;
use serde_json::{json, Value};

use super::pending::{normalize_pending_mode, PENDING_ALWAYS};
use super::schedule::{
    format_hhmm, format_once_at, initial_next_run, normalize_weekdays, parse_hhmm, parse_once_at,
    Schedule,
};
use crate::db::{Db, RoutineRow};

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
        _ => None,
    }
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
}
