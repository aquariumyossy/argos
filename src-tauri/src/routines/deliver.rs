//! Post a finished 行動予定 result into a visible chat thread.

use chrono::{DateTime, Local};

use super::pending::should_mark_pending;
use crate::db::{Db, RoutineRow};

pub fn should_post_routine_result(mode: &str, result: &str, failed: bool) -> bool {
    should_mark_pending(mode, result, failed)
}

pub fn format_routine_chat_message(name: &str, body: &str, when: DateTime<Local>) -> String {
    let stamp = when.format("%Y-%m-%d %H:%M");
    let header = format!("【行動予定: {name}】（{stamp}）");
    let body = body.trim();
    if body.is_empty() {
        header
    } else {
        format!("{header}\n{body}")
    }
}

fn visible_chat_thread_exists(db: &Db, thread_id: &str) -> bool {
    if thread_id.trim().is_empty() {
        return false;
    }
    match db.get_llm_thread(thread_id) {
        Ok(Some(_)) => db.llm_thread_origin(thread_id).unwrap_or_default() != "routine",
        _ => false,
    }
}

/// Use the saved chat thread, or create a normal visible one and remember it.
pub fn ensure_routine_chat_thread(db: &Db, routine: &RoutineRow) -> Result<String, String> {
    let saved = routine.chat_thread_id.trim();
    if visible_chat_thread_exists(db, saved) {
        return Ok(saved.to_string());
    }
    let thread = db
        .create_llm_thread(&format!("行動予定: {}", routine.name), true)
        .map_err(|e| e.to_string())?;
    db.set_routine_chat_thread_id(&routine.id, &thread.id)
        .map_err(|e| e.to_string())?;
    Ok(thread.id)
}

/// Append the result as a new assistant message. Earlier messages stay unchanged.
pub fn deliver_routine_result_to_chat(
    db: &Db,
    routine: &RoutineRow,
    body: &str,
) -> Result<String, String> {
    let thread_id = ensure_routine_chat_thread(db, routine)?;
    let content = format_routine_chat_message(&routine.name, body, Local::now());
    db.insert_llm_message_full(
        &thread_id,
        "assistant",
        &content,
        "",
        "",
        "",
        "",
        crate::db::LLM_MESSAGE_ROUTINE,
    )
    .map_err(|e| e.to_string())?;
    db.bring_llm_thread_to_front(&thread_id)
        .map_err(|e| e.to_string())?;
    Ok(thread_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routines::manage::create_routine;
    use crate::routines::pending::{PENDING_ALWAYS, PENDING_ON_FINDINGS, QUIET_SENTINEL};
    use crate::routines::schedule::Schedule;

    fn temp_db() -> (std::path::PathBuf, Db) {
        let dir =
            std::env::temp_dir().join(format!("argos-routine-deliver-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("argos.db")).unwrap();
        (dir, db)
    }

    fn sample(db: &Db, chat_thread_id: &str) -> RoutineRow {
        let mut row = create_routine(
            db,
            "毎朝の確認",
            "新着をまとめて",
            &Schedule::Daily { hour: 8, minute: 0 },
            "",
            PENDING_ALWAYS,
            true,
            chat_thread_id,
        )
        .unwrap();
        row.chat_thread_id = chat_thread_id.to_string();
        row
    }

    #[test]
    fn quiet_findings_runs_are_not_posted() {
        assert!(!should_post_routine_result(
            PENDING_ON_FINDINGS,
            QUIET_SENTINEL,
            false
        ));
        assert!(should_post_routine_result(
            PENDING_ON_FINDINGS,
            "未読が1件あります。",
            false
        ));
        assert!(should_post_routine_result(
            PENDING_ALWAYS,
            QUIET_SENTINEL,
            false
        ));
        assert!(should_post_routine_result(PENDING_ALWAYS, "", true));
    }

    #[test]
    fn chat_created_routine_appends_to_the_originating_thread() {
        let (dir, db) = temp_db();
        let chat = db.create_llm_thread("相談", true).unwrap();
        db.insert_llm_message(&chat.id, "user", "毎朝まとめて")
            .unwrap();
        db.insert_llm_message(&chat.id, "assistant", "予定を作りました。")
            .unwrap();
        let before = db.list_llm_messages(&chat.id).unwrap();
        let routine = sample(&db, &chat.id);
        let thread_id =
            deliver_routine_result_to_chat(&db, &routine, "新着が1件あります。").unwrap();
        assert_eq!(thread_id, chat.id);
        let after = db.list_llm_messages(&chat.id).unwrap();
        assert_eq!(after.len(), before.len() + 1);
        assert_eq!(after[0].content, before[0].content);
        assert_eq!(after[1].content, before[1].content);
        let posted = after.last().unwrap();
        assert_eq!(posted.role, "assistant");
        assert_eq!(posted.kind, crate::db::LLM_MESSAGE_ROUTINE);
        let before_cites = db.llm_cite_counter(&chat.id).unwrap();
        deliver_routine_result_to_chat(&db, &routine, "根拠は [1] です。").unwrap();
        assert_eq!(db.llm_cite_counter(&chat.id).unwrap(), before_cites);
        assert!(
            posted.content.starts_with("【行動予定: 毎朝の確認】（"),
            "{}",
            posted.content
        );
        assert!(
            posted.content.contains("新着が1件あります。"),
            "{}",
            posted.content
        );
        let listed = db.list_llm_threads().unwrap();
        assert_eq!(listed[0].id, chat.id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_or_window_created_thread_is_created_once_and_reused() {
        let (dir, db) = temp_db();
        let routine = sample(&db, "");
        let first = deliver_routine_result_to_chat(&db, &routine, "1回目").unwrap();
        let saved = db.get_routine(&routine.id).unwrap().unwrap();
        assert_eq!(saved.chat_thread_id, first);
        let thread = db.get_llm_thread(&first).unwrap().unwrap();
        assert_eq!(thread.title, "行動予定: 毎朝の確認");
        assert_eq!(db.llm_thread_origin(&first).unwrap(), "");
        assert_eq!(db.list_llm_threads().unwrap().len(), 1);

        let second = deliver_routine_result_to_chat(&db, &saved, "2回目").unwrap();
        assert_eq!(second, first);
        let messages = db.list_llm_messages(&first).unwrap();
        assert_eq!(messages.len(), 2);
        assert!(messages[1].content.contains("2回目"));

        db.delete_llm_thread(&first).unwrap();
        let recreated = deliver_routine_result_to_chat(&db, &saved, "作り直し").unwrap();
        assert_ne!(recreated, first);
        assert_eq!(
            db.get_routine(&routine.id).unwrap().unwrap().chat_thread_id,
            recreated
        );
        assert_eq!(db.list_llm_threads().unwrap()[0].id, recreated);
        let hidden = db.create_routine_thread("行動予定: 実行", "").unwrap();
        assert_eq!(db.list_llm_threads().unwrap().len(), 1);
        assert_eq!(db.llm_thread_origin(&hidden.id).unwrap(), "routine");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
