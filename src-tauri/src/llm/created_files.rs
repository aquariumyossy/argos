//! Files Argos saved in one chat, and the tools that show or delete them.
//!
//! `show_output_files` chooses which of this send's files become cards.
//! `delete_output_file` moves a file to the Windows Recycle Bin. The allowlist
//! is only files this chat created. A path, a user's original file, a file from
//! another chat, and anything else is refused. Nothing is permanently deleted.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use crate::llm::create_html::{TOOL_CREATE_HTML, TOOL_EDIT_HTML};
use crate::llm::create_office::{
    bare_output_name_owned, output_file_path, strip_verbatim_prefix, SavedOfficeFile,
    OFFICE_MARKER, TOOL_CREATE_DOCX, TOOL_CREATE_XLSX,
};
use crate::llm::indexed_office::TOOL_COPY_INDEXED_OFFICE;

pub const TOOL_SHOW_OUTPUT: &str = "show_output_files";
pub const TOOL_DELETE_OUTPUT: &str = "delete_output_file";
pub const CARDS_MARKER: &str = "[[argos-cards]]";
pub const DELETED_MARKER: &str = "[[argos-deleted]]";
pub const LLM_CREATED_FILE_SENTINEL: &str = "ユーザーに見せるファイルは show_output_files";
pub const LLM_CREATED_FILE_HINT: &str = "\
ユーザーに見せるファイルは show_output_files の names に入れてください。指定しないときは、この送信でできたファイルをすべてカードにします。カードに出さないファイルの名前は、その結果に残します。不要なファイルは delete_output_file でごみ箱に移します。移せるのは、この会話で作ったファイルだけです。ユーザーの元のファイルや、別の会話のファイルは削除しません。削除したファイル名は回答に書いてください。";

/// `FOF_ALLOWUNDO`. A delete with this flag goes to the Recycle Bin.
const RECYCLE_ALLOW_UNDO: u16 = 0x0040;
const RECYCLE_NO_CONFIRM: u16 = 0x0010;
const RECYCLE_SILENT: u16 = 0x0004;
const RECYCLE_NO_ERROR_UI: u16 = 0x0400;

pub fn recycle_flags() -> u16 {
    RECYCLE_ALLOW_UNDO | RECYCLE_NO_CONFIRM | RECYCLE_SILENT | RECYCLE_NO_ERROR_UI
}

pub fn tool_schemas() -> Vec<Value> {
    vec![show_schema(), delete_schema()]
}

fn show_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": TOOL_SHOW_OUTPUT,
            "description": "この送信で保存したファイルのうち、ユーザーにカードで見せるファイル名を names に入れる。パスは渡さない。指定しない、または空のときは、この送信でできたファイルをすべてカードにする。カードに出さないファイルの名前は結果に残る。",
            "parameters": {
                "type": "object",
                "properties": {
                    "names": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "カードにするファイル名。パスは渡さない。"
                    }
                }
            }
        }
    })
}

fn delete_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": TOOL_DELETE_OUTPUT,
            "description": "この会話で作ったファイルをごみ箱に移す。永久には消さない。filename または names でファイル名を渡す。パス、ユーザーの元のファイル、別の会話のファイル、この会話で作っていないファイルは拒否する。削除したファイル名は結果と回答に書く。削除したファイルはカードに出さない。",
            "parameters": {
                "type": "object",
                "properties": {
                    "filename": { "type": "string", "description": "ごみ箱に移すファイル名。パスは渡さない。" },
                    "names": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "ごみ箱に移すファイル名。パスは渡さない。"
                    }
                }
            }
        }
    })
}

pub fn exec_show(args: &Value) -> String {
    show_result(&chosen_names(args), &[])
}

pub fn exec_delete(db: &crate::db::Db, data_dir: &Path, thread_id: &str, args: &Value) -> String {
    let requested = requested_names(args);
    if requested.is_empty() {
        return "削除するファイル名を指定してください。".into();
    }
    let mut deleted = Vec::new();
    let mut refused = Vec::new();
    for raw in requested {
        match delete_one(db, data_dir, thread_id, &raw) {
            Ok(name) => deleted.push(name),
            Err(message) => {
                refused.push(format!("削除していません（{}）: {message}", one_line(&raw)))
            }
        }
    }
    delete_result(&deleted, &refused)
}

/// The bare output name this tool just saved, if it saved one.
pub fn created_output_name(
    tool: &str,
    saved: Option<&SavedOfficeFile>,
    content: &str,
) -> Option<String> {
    let from_saved = match tool {
        TOOL_CREATE_DOCX | TOOL_CREATE_XLSX | TOOL_CREATE_HTML | TOOL_COPY_INDEXED_OFFICE => {
            saved.and_then(|file| bare_output_name_owned(&file.name).ok())
        }
        _ => None,
    };
    if from_saved.is_some() {
        return from_saved;
    }
    if tool == "edit_office" || tool == TOOL_EDIT_HTML {
        return marker_output_name(content);
    }
    None
}

pub fn card_names_in(content: &str) -> Vec<String> {
    for line in content.lines() {
        let Some(rest) = line.trim().strip_prefix(CARDS_MARKER) else {
            continue;
        };
        return split_marker_names(rest);
    }
    Vec::new()
}

pub fn deleted_names_in(content: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in content.lines() {
        let Some(rest) = line.trim().strip_prefix(DELETED_MARKER) else {
            continue;
        };
        for name in split_marker_names(rest) {
            if !names.iter().any(|have| same_name(have, name.as_str())) {
                names.push(name);
            }
        }
    }
    names
}

pub fn show_result(chosen: &[String], unshown: &[String]) -> String {
    if chosen.is_empty() {
        return "見せるファイルの指定がなかったので、この送信でできたファイルはすべてカードにします。"
            .into();
    }
    let mut text = format!(
        "ユーザーに見せるファイル: {}\n{CARDS_MARKER}\t{}",
        chosen.join("、"),
        chosen.join("\t")
    );
    if unshown.is_empty() {
        text.push_str("\nカードに出していないファイルはありません。");
    } else {
        text.push_str(&format!(
            "\nカードに出していないファイル: {}",
            unshown.join("、")
        ));
    }
    text
}

pub fn unshown_names(chosen: &[String], created: &[String], deleted: &[String]) -> Vec<String> {
    created
        .iter()
        .filter(|name| {
            !chosen.iter().any(|picked| same_name(picked, name))
                && !deleted.iter().any(|gone| same_name(gone, name))
        })
        .cloned()
        .collect()
}

pub fn delete_result(deleted: &[String], refused: &[String]) -> String {
    let mut lines = Vec::new();
    if !deleted.is_empty() {
        lines.push(format!(
            "削除しました。ごみ箱に移しました: {}",
            deleted.join("、")
        ));
        for name in deleted {
            lines.push(format!("{DELETED_MARKER}\t{name}"));
        }
    }
    lines.extend(refused.iter().cloned());
    if lines.is_empty() {
        return "削除するファイル名を指定してください。".into();
    }
    lines.join("\n")
}

/// The reply names every deleted file. Names already written are left as they are.
pub fn reply_naming_deletes(reply: &str, names: &[String]) -> String {
    if names.is_empty() {
        return reply.to_string();
    }
    let missing: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|name| !name.is_empty() && !reply.contains(name))
        .collect();
    if missing.is_empty() {
        return reply.to_string();
    }
    let line = format!("削除したファイル: {}", missing.join("、"));
    if reply.trim().is_empty() {
        line
    } else {
        format!("{}\n{line}", reply.trim_end())
    }
}

fn delete_one(
    db: &crate::db::Db,
    data_dir: &Path,
    thread_id: &str,
    raw: &str,
) -> Result<String, String> {
    let name = bare_output_name_owned(raw)?;
    let allowed = db
        .thread_created_file(thread_id, &name)
        .map_err(|_| "削除の記録を読めませんでした。".to_string())?;
    if !allowed {
        return Err("この会話で作ったファイルではありません。".into());
    }
    let path = output_file_path(data_dir, &name)?;
    let meta = std::fs::metadata(&path).map_err(|_| "ファイルが見つかりません。".to_string())?;
    if !meta.is_file() {
        return Err("ファイルが見つかりません。".into());
    }
    recycle_path(&path)?;
    db.untrack_created_file(thread_id, &name)
        .map_err(|_| "削除の記録を更新できませんでした。".to_string())?;
    Ok(name)
}

fn chosen_names(args: &Value) -> Vec<String> {
    requested_names(args)
        .into_iter()
        .filter_map(|name| bare_output_name_owned(&name).ok())
        .fold(Vec::new(), |mut out, name| {
            if !out.iter().any(|have| same_name(have, name.as_str())) {
                out.push(name);
            }
            out
        })
}

fn requested_names(args: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(list) = args.get("names").and_then(|value| value.as_array()) {
        for item in list {
            if let Some(text) = item.as_str() {
                push_unique(&mut out, text);
            }
        }
    }
    if let Some(text) = args
        .get("filename")
        .and_then(|value| value.as_str())
        .or_else(|| args.get("name").and_then(|value| value.as_str()))
    {
        push_unique(&mut out, text);
    }
    out
}

fn push_unique(out: &mut Vec<String>, raw: &str) {
    let name = raw.trim();
    if name.is_empty() || out.iter().any(|have| same_name(have, name)) {
        return;
    }
    out.push(name.to_string());
}

fn split_marker_names(rest: &str) -> Vec<String> {
    rest.trim_start_matches(['\t', ' '])
        .split('\t')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .filter_map(|name| bare_output_name_owned(name).ok())
        .fold(Vec::new(), |mut out, name| {
            if !out.iter().any(|have| same_name(have, name.as_str())) {
                out.push(name);
            }
            out
        })
}

fn marker_output_name(content: &str) -> Option<String> {
    for line in content.lines() {
        let Some(rest) = line.trim().strip_prefix(OFFICE_MARKER) else {
            continue;
        };
        let rest = rest.trim_start_matches(['\t', ' ']);
        let mut parts = rest.split('\t');
        let _kind = parts.next().unwrap_or("").trim();
        let name = parts.next().unwrap_or("").trim();
        if let Ok(name) = bare_output_name_owned(name) {
            return Some(name);
        }
    }
    None
}

fn same_name(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], " ")
        .chars()
        .take(180)
        .collect()
}

fn recycle_path(path: &Path) -> Result<(), String> {
    {
        let mut slot = recycle_slot().lock().unwrap_or_else(|err| err.into_inner());
        if let Some(test) = slot.as_mut() {
            test.calls.push(path.to_path_buf());
            return test.result.clone();
        }
    }
    native_recycle(path)
}

struct RecycleSlot {
    result: Result<(), String>,
    calls: Vec<PathBuf>,
}

fn recycle_slot() -> &'static Mutex<Option<RecycleSlot>> {
    static SLOT: OnceLock<Mutex<Option<RecycleSlot>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
fn recycle_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

#[cfg(test)]
fn set_test_recycle(result: Result<(), String>) {
    *recycle_slot().lock().unwrap_or_else(|err| err.into_inner()) = Some(RecycleSlot {
        result,
        calls: Vec::new(),
    });
}

#[cfg(test)]
fn clear_test_recycle() {
    *recycle_slot().lock().unwrap_or_else(|err| err.into_inner()) = None;
}

#[cfg(test)]
fn test_recycle_calls() -> Vec<PathBuf> {
    recycle_slot()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .as_ref()
        .map(|slot| slot.calls.clone())
        .unwrap_or_default()
}

#[cfg(windows)]
fn native_recycle(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{BOOL, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
        SHFILEOPSTRUCTW,
    };

    const _: () = assert!(FOF_ALLOWUNDO.0 == RECYCLE_ALLOW_UNDO as u32);
    const _: () = assert!(FOF_NOCONFIRMATION.0 == RECYCLE_NO_CONFIRM as u32);
    const _: () = assert!(FOF_SILENT.0 == RECYCLE_SILENT as u32);
    const _: () = assert!(FOF_NOERRORUI.0 == RECYCLE_NO_ERROR_UI as u32);

    let absolute =
        std::fs::canonicalize(path).map_err(|_| "ファイルが見つかりません。".to_string())?;
    let display = strip_verbatim_prefix(&absolute);
    let mut wide: Vec<u16> = display.as_os_str().encode_wide().collect();
    if wide.is_empty() {
        return Err("ファイルをごみ箱に移せませんでした。".into());
    }
    wide.push(0);
    wide.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND(std::ptr::null_mut()),
        wFunc: FO_DELETE,
        pFrom: PCWSTR::from_raw(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: recycle_flags(),
        fAnyOperationsAborted: BOOL(0),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 || op.fAnyOperationsAborted.as_bool() {
        return Err("ファイルをごみ箱に移せませんでした。".into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn native_recycle(_path: &Path) -> Result<(), String> {
    Err("ファイルをごみ箱に移せませんでした。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;

    struct Tmp(PathBuf);

    impl Tmp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("argos-created-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            clear_test_recycle();
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct Hold {
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    impl Hold {
        fn new() -> Self {
            let guard = recycle_test_lock();
            clear_test_recycle();
            Self { _guard: guard }
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            clear_test_recycle();
        }
    }

    fn setup() -> (Tmp, crate::db::Db, String, String, PathBuf) {
        let tmp = Tmp::new();
        let db = crate::db::Db::open(&tmp.0.join("argos.db")).unwrap();
        let thread = db.create_llm_thread("この会話", false).unwrap();
        let other = db.create_llm_thread("別の会話", false).unwrap();
        let dir = crate::llm::create_office::output_dir(&tmp.0);
        fs::create_dir_all(&dir).unwrap();
        (tmp, db, thread.id, other.id, dir)
    }

    #[test]
    fn delete_allows_only_files_this_chat_created_and_does_not_remove_them() {
        let _hold = Hold::new();
        set_test_recycle(Ok(()));
        let (tmp, db, thread, other, dir) = setup();
        fs::write(dir.join("契約.docx"), b"made-here").unwrap();
        fs::write(dir.join("利用者の原本.docx"), b"user-original").unwrap();
        fs::write(dir.join("別紙.docx"), b"other-chat").unwrap();
        fs::write(tmp.0.join("外.docx"), b"outside").unwrap();
        db.track_created_file(&thread, "契約.docx").unwrap();
        db.track_created_file(&other, "別紙.docx").unwrap();

        let outside = tmp.0.join("外.docx");
        let path_arg = outside.to_string_lossy().to_string();
        let mixed = exec_delete(
            &db,
            &tmp.0,
            &thread,
            &json!({
                "names": [
                    "契約.docx",
                    "利用者の原本.docx",
                    "別紙.docx",
                    path_arg,
                    r"..\output\契約.docx"
                ]
            }),
        );
        assert!(
            mixed.contains("削除しました。ごみ箱に移しました: 契約.docx"),
            "{mixed}"
        );
        assert!(mixed.contains("[[argos-deleted]]\t契約.docx"), "{mixed}");
        assert!(mixed.contains("利用者の原本.docx"), "{mixed}");
        assert!(mixed.contains("別紙.docx"), "{mixed}");
        assert!(
            mixed.contains("この会話で作ったファイルではありません"),
            "{mixed}"
        );
        assert!(
            mixed.contains("ファイル名だけを指定してください"),
            "{mixed}"
        );
        assert!(!mixed.contains("Yoshida"), "{mixed}");
        assert!(!mixed.contains("吉田"), "{mixed}");
        assert!(
            dir.join("契約.docx").is_file(),
            "recycle must not erase the file"
        );
        assert_eq!(fs::read(dir.join("契約.docx")).unwrap(), b"made-here");
        assert!(dir.join("利用者の原本.docx").is_file());
        assert!(dir.join("別紙.docx").is_file());
        assert!(outside.is_file());
        assert!(!db.thread_created_file(&thread, "契約.docx").unwrap());
        assert!(db.thread_created_file(&other, "別紙.docx").unwrap());
        let calls = test_recycle_calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(
            calls[0]
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("契約.docx")),
            "{calls:?}"
        );

        clear_test_recycle();
        set_test_recycle(Ok(()));
        let again = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "契約.docx"}));
        assert!(
            again.contains("この会話で作ったファイルではありません"),
            "{again}"
        );
        assert!(
            test_recycle_calls().is_empty(),
            "a refused name is not recycled"
        );
        assert!(dir.join("契約.docx").is_file());
    }

    #[test]
    fn a_failed_recycle_leaves_the_file_and_the_record() {
        let _hold = Hold::new();
        set_test_recycle(Err("ファイルをごみ箱に移せませんでした。".into()));
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        db.track_created_file(&thread, "下書き.docx").unwrap();
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("削除していません"), "{text}");
        assert!(text.contains("下書き.docx"), "{text}");
        assert!(!text.contains("削除しました"), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert!(db.thread_created_file(&thread, "下書き.docx").unwrap());
        assert_eq!(test_recycle_calls().len(), 1);
    }

    #[test]
    fn rename_keeps_the_allowlist_on_the_new_name_only() {
        let _hold = Hold::new();
        set_test_recycle(Ok(()));
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("メモ.docx"), b"body").unwrap();
        db.track_created_file(&thread, "メモ.docx").unwrap();
        let renamed = crate::llm::output_files::rename_for_tool(
            &db,
            &tmp.0,
            &json!({"filename": "メモ.docx", "new_filename": "メモ改.docx"}),
        );
        assert!(renamed.contains("リネームしました"), "{renamed}");
        assert!(dir.join("メモ改.docx").is_file());
        assert!(!dir.join("メモ.docx").exists());
        let old = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "メモ.docx"}));
        assert!(
            old.contains("この会話で作ったファイルではありません"),
            "{old}"
        );
        assert!(test_recycle_calls().is_empty());
        let next = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "メモ改.docx"}));
        assert!(next.contains("メモ改.docx"), "{next}");
        assert!(next.contains("ごみ箱に移しました"), "{next}");
        assert!(dir.join("メモ改.docx").is_file());
        assert_eq!(test_recycle_calls().len(), 1);
    }

    #[test]
    fn recycle_flags_keep_undo() {
        let flags = recycle_flags();
        assert_eq!(flags & RECYCLE_ALLOW_UNDO, RECYCLE_ALLOW_UNDO);
        assert_ne!(flags & RECYCLE_ALLOW_UNDO, 0);
    }

    #[test]
    fn show_and_reply_name_the_files_the_user_does_not_see_as_cards() {
        let shown = show_result(
            &["契約.docx".into()],
            &["下書き.docx".into(), "メモ.xlsx".into()],
        );
        assert!(
            shown.contains("ユーザーに見せるファイル: 契約.docx"),
            "{shown}"
        );
        assert!(shown.contains("[[argos-cards]]\t契約.docx"), "{shown}");
        assert!(
            shown.contains("カードに出していないファイル: 下書き.docx、メモ.xlsx"),
            "{shown}"
        );
        assert!(!shown.contains('\r'), "{shown}");
        assert_eq!(card_names_in(&shown), vec!["契約.docx".to_string()]);
        let fallback = exec_show(&json!({"names": []}));
        assert!(fallback.contains("すべてカードにします"), "{fallback}");
        assert!(card_names_in(&fallback).is_empty());
        let unshown = unshown_names(
            &["契約.docx".into()],
            &[
                "契約.docx".into(),
                "下書き.docx".into(),
                "消した.docx".into(),
            ],
            &["消した.docx".into()],
        );
        assert_eq!(unshown, vec!["下書き.docx".to_string()]);
        let reply =
            reply_naming_deletes("できました。", &["下書き.docx".into(), "メモ.xlsx".into()]);
        assert!(reply.contains("できました。"), "{reply}");
        assert!(
            reply.contains("削除したファイル: 下書き.docx、メモ.xlsx"),
            "{reply}"
        );
        let kept = reply_naming_deletes(
            "下書き.docx と メモ.xlsx を消しました。",
            &["下書き.docx".into(), "メモ.xlsx".into()],
        );
        assert_eq!(kept, "下書き.docx と メモ.xlsx を消しました。");
        let only = reply_naming_deletes("", &["下書き.docx".into()]);
        assert_eq!(only, "削除したファイル: 下書き.docx");
    }

    #[test]
    fn guidance_names_the_user_and_is_added_once() {
        let sys = super::super::system_for_request(&crate::db::Settings::default());
        assert_eq!(sys.matches(LLM_CREATED_FILE_SENTINEL).count(), 1, "{sys}");
        assert!(
            sys.contains("ユーザーに見せるファイルは show_output_files"),
            "{sys}"
        );
        assert!(sys.contains("delete_output_file"), "{sys}");
        assert!(!sys.contains("Yoshida"), "{sys}");
        assert!(!sys.contains("吉田"), "{sys}");
        let again = super::super::system_for_request(&crate::db::Settings {
            llm_system_prompt: sys,
            ..crate::db::Settings::default()
        });
        assert_eq!(again.matches(LLM_CREATED_FILE_SENTINEL).count(), 1);
        let schema = crate::llm::tools::tools_schema(false, false, false, false).to_string();
        assert!(schema.contains(TOOL_SHOW_OUTPUT), "{schema}");
        assert!(schema.contains(TOOL_DELETE_OUTPUT), "{schema}");
        assert!(schema.contains("ユーザーにカードで見せる"), "{schema}");
        assert!(schema.contains("ごみ箱に移す"), "{schema}");
        assert!(schema.contains("別の会話のファイル"), "{schema}");
        let edit = created_output_name(
            "edit_office",
            None,
            "[[argos-office]]\tdocx\t契約_編集済み.docx\n",
        );
        assert_eq!(edit.as_deref(), Some("契約_編集済み.docx"));
        assert!(created_output_name("edit_office", None, "見つかりません").is_none());
        assert!(created_output_name(
            "edit_office",
            None,
            "[[argos-office]]\tdocx\t..\\secret.docx\n"
        )
        .is_none());
    }
}
