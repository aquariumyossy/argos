//! SQLite rows for 行動予定 and their run history.

use serde::{Deserialize, Serialize};

use super::Db;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRow {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub enabled: bool,
    pub schedule_kind: String,
    pub schedule_json: String,
    pub path_prefix: String,
    pub pending_mode: String,
    pub next_run_at: i64,
    pub last_run_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub chat_thread_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRunRow {
    pub id: String,
    pub routine_id: String,
    pub started_at: i64,
    pub finished_at: i64,
    pub status: String,
    pub result: String,
    pub error: String,
    pub pending: bool,
    pub read_at: i64,
    pub trigger: String,
}

const ROUTINE_COLS: &str = "id, name, prompt, enabled, schedule_kind, schedule_json, path_prefix, pending_mode, next_run_at, last_run_at, created_at, updated_at, COALESCE(chat_thread_id, '')";
const RUN_COLS: &str =
    "id, routine_id, started_at, finished_at, status, result, error, pending, read_at, trigger";
const RUN_JOIN_COLS: &str = "r.id, r.routine_id, r.started_at, r.finished_at, r.status, r.result, r.error, r.pending, r.read_at, r.trigger, COALESCE(n.name, '')";

/// One run plus the routine name. The name is empty when the routine row is gone.
#[derive(Debug, Clone)]
pub struct RoutineRunJoined {
    pub run: RoutineRunRow,
    pub routine_name: String,
}

fn map_routine(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoutineRow> {
    Ok(RoutineRow {
        id: row.get(0)?,
        name: row.get(1)?,
        prompt: row.get(2)?,
        enabled: row.get::<_, i64>(3)? != 0,
        schedule_kind: row.get(4)?,
        schedule_json: row.get(5)?,
        path_prefix: row.get(6)?,
        pending_mode: row.get(7)?,
        next_run_at: row.get(8)?,
        last_run_at: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        chat_thread_id: row.get(12)?,
    })
}

fn map_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoutineRunRow> {
    Ok(RoutineRunRow {
        id: row.get(0)?,
        routine_id: row.get(1)?,
        started_at: row.get(2)?,
        finished_at: row.get(3)?,
        status: row.get(4)?,
        result: row.get(5)?,
        error: row.get(6)?,
        pending: row.get::<_, i64>(7)? != 0,
        read_at: row.get(8)?,
        trigger: row.get(9)?,
    })
}

fn map_run_joined(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoutineRunJoined> {
    Ok(RoutineRunJoined {
        run: map_run(row)?,
        routine_name: row.get(10)?,
    })
}

impl Db {
    pub fn list_routines(&self) -> Result<Vec<RoutineRow>, rusqlite::Error> {
        let conn = self.conn.lock();
        let sql = format!("SELECT {ROUTINE_COLS} FROM routines ORDER BY created_at ASC, name ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_routine)?;
        Ok(rows.flatten().collect())
    }

    pub fn get_routine(&self, id: &str) -> Result<Option<RoutineRow>, rusqlite::Error> {
        let conn = self.conn.lock();
        let sql = format!("SELECT {ROUTINE_COLS} FROM routines WHERE id=?1");
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query_map([id], map_routine)?;
        Ok(rows.next().transpose()?)
    }

    pub fn insert_routine(&self, row: &RoutineRow) -> Result<(), rusqlite::Error> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO routines(id, name, prompt, enabled, schedule_kind, schedule_json, path_prefix, pending_mode, next_run_at, last_run_at, created_at, updated_at, chat_thread_id)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            rusqlite::params![
                row.id,
                row.name,
                row.prompt,
                if row.enabled { 1 } else { 0 },
                row.schedule_kind,
                row.schedule_json,
                row.path_prefix,
                row.pending_mode,
                row.next_run_at,
                row.last_run_at,
                row.created_at,
                row.updated_at,
                row.chat_thread_id
            ],
        )?;
        Ok(())
    }

    pub fn update_routine(&self, row: &RoutineRow) -> Result<usize, rusqlite::Error> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE routines SET name=?1, prompt=?2, enabled=?3, schedule_kind=?4, schedule_json=?5, path_prefix=?6, pending_mode=?7, next_run_at=?8, last_run_at=?9, updated_at=?10 WHERE id=?11",
            rusqlite::params![
                row.name,
                row.prompt,
                if row.enabled { 1 } else { 0 },
                row.schedule_kind,
                row.schedule_json,
                row.path_prefix,
                row.pending_mode,
                row.next_run_at,
                row.last_run_at,
                row.updated_at,
                row.id
            ],
        )
    }

    pub fn delete_routine(&self, id: &str) -> Result<bool, rusqlite::Error> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM routine_runs WHERE routine_id=?1", [id])?;
        let n = conn.execute("DELETE FROM routines WHERE id=?1", [id])?;
        Ok(n > 0)
    }

    pub fn list_routine_runs(
        &self,
        routine_id: &str,
    ) -> Result<Vec<RoutineRunRow>, rusqlite::Error> {
        let conn = self.conn.lock();
        let sql = format!(
            "SELECT {RUN_COLS} FROM routine_runs WHERE routine_id=?1 ORDER BY started_at DESC, rowid DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([routine_id], map_run)?;
        Ok(rows.flatten().collect())
    }

    pub fn get_routine_run(&self, id: &str) -> Result<Option<RoutineRunRow>, rusqlite::Error> {
        let conn = self.conn.lock();
        let sql = format!("SELECT {RUN_COLS} FROM routine_runs WHERE id=?1");
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query_map([id], map_run)?;
        Ok(rows.next().transpose()?)
    }

    /// Newest first. Includes runs whose routine row is missing.
    pub fn list_routine_runs_joined(&self) -> Result<Vec<RoutineRunJoined>, rusqlite::Error> {
        let conn = self.conn.lock();
        let sql = format!(
            "SELECT {RUN_JOIN_COLS} FROM routine_runs r LEFT JOIN routines n ON n.id = r.routine_id ORDER BY r.started_at DESC, r.rowid DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_run_joined)?;
        Ok(rows.flatten().collect())
    }

    pub fn get_routine_run_joined(
        &self,
        id: &str,
    ) -> Result<Option<RoutineRunJoined>, rusqlite::Error> {
        let conn = self.conn.lock();
        let sql = format!(
            "SELECT {RUN_JOIN_COLS} FROM routine_runs r LEFT JOIN routines n ON n.id = r.routine_id WHERE r.id=?1"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query_map([id], map_run_joined)?;
        Ok(rows.next().transpose()?)
    }

    /// Test helper: insert a run whose routine row is already gone.
    #[cfg(test)]
    pub fn insert_orphan_routine_run(&self, row: &RoutineRunRow) -> Result<(), rusqlite::Error> {
        let conn = self.conn.lock();
        conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
        let inserted = conn.execute(
            "INSERT INTO routine_runs(id, routine_id, started_at, finished_at, status, result, error, pending, read_at, trigger)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                row.id,
                row.routine_id,
                row.started_at,
                row.finished_at,
                row.status,
                row.result,
                row.error,
                if row.pending { 1 } else { 0 },
                row.read_at,
                row.trigger
            ],
        );
        let restored = conn.execute_batch("PRAGMA foreign_keys=ON;");
        inserted?;
        restored?;
        Ok(())
    }

    pub fn insert_routine_run(&self, row: &RoutineRunRow) -> Result<(), rusqlite::Error> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO routine_runs(id, routine_id, started_at, finished_at, status, result, error, pending, read_at, trigger)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                row.id,
                row.routine_id,
                row.started_at,
                row.finished_at,
                row.status,
                row.result,
                row.error,
                if row.pending { 1 } else { 0 },
                row.read_at,
                row.trigger
            ],
        )?;
        Ok(())
    }

    pub fn finish_routine_run(
        &self,
        id: &str,
        status: &str,
        result: &str,
        error: &str,
        pending: bool,
    ) -> Result<usize, rusqlite::Error> {
        let conn = self.conn.lock();
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "UPDATE routine_runs SET finished_at=?1, status=?2, result=?3, error=?4, pending=?5 WHERE id=?6",
            rusqlite::params![
                now,
                status,
                result,
                error,
                if pending { 1 } else { 0 },
                id
            ],
        )
    }

    /// Opening a result marks it read. Returns the updated row.
    pub fn mark_routine_run_read(
        &self,
        id: &str,
    ) -> Result<Option<RoutineRunRow>, rusqlite::Error> {
        {
            let conn = self.conn.lock();
            let now = chrono::Utc::now().timestamp();
            conn.execute(
                "UPDATE routine_runs SET pending=0, read_at=?1 WHERE id=?2",
                rusqlite::params![now, id],
            )?;
        }
        self.get_routine_run(id)
    }

    pub fn pending_routine_count(&self) -> Result<u32, rusqlite::Error> {
        let conn = self.conn.lock();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM routine_runs WHERE pending=1",
            [],
            |row| row.get(0),
        )?;
        Ok(u32::try_from(n.max(0)).unwrap_or(u32::MAX))
    }

    pub fn due_routines(&self, now_ts: i64) -> Result<Vec<RoutineRow>, rusqlite::Error> {
        let conn = self.conn.lock();
        let sql = format!(
            "SELECT {ROUTINE_COLS} FROM routines WHERE enabled=1 AND next_run_at>0 AND next_run_at<=?1 ORDER BY next_run_at ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([now_ts], map_routine)?;
        Ok(rows.flatten().collect())
    }

    pub fn create_routine_thread(
        &self,
        title: &str,
        path_prefix: &str,
    ) -> Result<super::LlmThreadRow, rusqlite::Error> {
        let conn = self.conn.lock();
        let id = uuid::Uuid::new_v4().to_string();
        let now = chrono::Utc::now().timestamp();
        let sort_order = Self::next_llm_thread_sort_order(&conn)?;
        conn.execute(
            "INSERT INTO llm_threads(id, title, search_enabled, path_prefix, note_id, sort_order, created_at, updated_at, origin)
             VALUES(?1, ?2, 1, ?3, '', ?4, ?5, ?5, 'routine')",
            rusqlite::params![id, title, path_prefix, sort_order, now],
        )?;
        Ok(super::LlmThreadRow {
            id,
            title: title.to_string(),
            search_enabled: true,
            path_prefix: path_prefix.to_string(),
            note_id: String::new(),
            sort_order,
            created_at: now,
            updated_at: now,
            summary: String::new(),
            summary_through_id: String::new(),
        })
    }

    pub fn set_routine_chat_thread_id(
        &self,
        routine_id: &str,
        thread_id: &str,
    ) -> Result<usize, rusqlite::Error> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE routines SET chat_thread_id=?1 WHERE id=?2",
            rusqlite::params![thread_id, routine_id],
        )
    }

    pub fn llm_thread_origin(&self, id: &str) -> Result<String, rusqlite::Error> {
        let conn = self.conn.lock();
        let origin: String = conn
            .query_row(
                "SELECT COALESCE(origin, '') FROM llm_threads WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .unwrap_or_default();
        Ok(origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> (std::path::PathBuf, Db) {
        let dir = std::env::temp_dir().join(format!("argos-routines-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("argos.db")).unwrap();
        (dir, db)
    }

    fn sample(id: &str) -> RoutineRow {
        RoutineRow {
            id: id.into(),
            name: "毎朝のメール確認".into(),
            prompt: "新着メールをまとめて".into(),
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

    #[test]
    fn routines_and_pending_survive_reopen() {
        let (dir, db) = temp_db();
        db.insert_routine(&sample("r1")).unwrap();
        db.insert_routine_run(&RoutineRunRow {
            id: "run1".into(),
            routine_id: "r1".into(),
            started_at: 10,
            finished_at: 11,
            status: "ok".into(),
            result: "新着1件".into(),
            error: String::new(),
            pending: true,
            read_at: 0,
            trigger: "schedule".into(),
        })
        .unwrap();
        assert_eq!(db.pending_routine_count().unwrap(), 1);
        drop(db);
        let db = Db::open(&dir.join("argos.db")).unwrap();
        assert_eq!(db.list_routines().unwrap().len(), 1);
        assert_eq!(db.pending_routine_count().unwrap(), 1);
        let read = db.mark_routine_run_read("run1").unwrap().unwrap();
        assert!(!read.pending);
        assert!(read.read_at > 0);
        assert_eq!(db.pending_routine_count().unwrap(), 0);
        assert!(db.delete_routine("r1").unwrap());
        assert!(db.list_routine_runs("r1").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn due_query_skips_disabled_and_future() {
        let (dir, db) = temp_db();
        let mut due = sample("due");
        due.next_run_at = 50;
        db.insert_routine(&due).unwrap();
        let mut later = sample("later");
        later.next_run_at = 500;
        db.insert_routine(&later).unwrap();
        let mut off = sample("off");
        off.enabled = false;
        off.next_run_at = 10;
        db.insert_routine(&off).unwrap();
        let found = db.due_routines(100).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "due");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn routine_threads_stay_out_of_the_chat_list() {
        let (dir, db) = temp_db();
        let chat = db.create_llm_thread("会話", true).unwrap();
        let hidden = db.create_routine_thread("行動予定", "").unwrap();
        let listed = db.list_llm_threads().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, chat.id);
        assert_eq!(db.llm_thread_origin(&hidden.id).unwrap(), "routine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chat_thread_id_migrates_on_existing_routines_table() {
        let dir =
            std::env::temp_dir().join(format!("argos-routines-migrate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("argos.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE routines (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL DEFAULT '',
                  prompt TEXT NOT NULL DEFAULT '',
                  enabled INTEGER NOT NULL DEFAULT 1,
                  schedule_kind TEXT NOT NULL DEFAULT 'daily',
                  schedule_json TEXT NOT NULL DEFAULT '{}',
                  path_prefix TEXT NOT NULL DEFAULT '',
                  pending_mode TEXT NOT NULL DEFAULT 'always',
                  next_run_at INTEGER NOT NULL DEFAULT 0,
                  last_run_at INTEGER NOT NULL DEFAULT 0,
                  created_at INTEGER NOT NULL,
                  updated_at INTEGER NOT NULL
                );
                INSERT INTO routines(
                  id, name, prompt, enabled, schedule_kind, schedule_json, path_prefix,
                  pending_mode, next_run_at, last_run_at, created_at, updated_at
                ) VALUES (
                  'old', '既存', '確認して', 1, 'daily', '{"kind":"daily","time":"08:00"}', '',
                  'always', 100, 0, 1, 1
                );
                "#,
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let row = db.get_routine("old").unwrap().unwrap();
        assert_eq!(row.name, "既存");
        assert_eq!(row.chat_thread_id, "");
        db.set_routine_chat_thread_id("old", "thread-1").unwrap();
        assert_eq!(
            db.get_routine("old").unwrap().unwrap().chat_thread_id,
            "thread-1"
        );
        let mut updated = db.get_routine("old").unwrap().unwrap();
        updated.name = "更新後".into();
        db.update_routine(&updated).unwrap();
        assert_eq!(
            db.get_routine("old").unwrap().unwrap().chat_thread_id,
            "thread-1"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
