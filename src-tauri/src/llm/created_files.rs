//! Files Argos saved in one chat, and the tools that show or delete them.
//!
//! `show_output_files` chooses which of this send's files become cards.
//! `delete_output_file` permanently deletes a file this chat created inside
//! Argos's folder. A path, a user's original file, a file from another chat,
//! and anything else is refused.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::llm::create_html::{TOOL_CREATE_HTML, TOOL_EDIT_HTML};
use crate::llm::create_office::{
    bare_output_name_owned, SavedOfficeFile, OFFICE_MARKER, TOOL_CREATE_DOCX, TOOL_CREATE_XLSX,
};
use crate::llm::indexed_office::TOOL_COPY_INDEXED_OFFICE;

pub const TOOL_SHOW_OUTPUT: &str = "show_output_files";
pub const TOOL_DELETE_OUTPUT: &str = "delete_output_file";
pub const CARDS_MARKER: &str = "[[argos-cards]]";
pub const DELETED_MARKER: &str = "[[argos-deleted]]";
pub const LLM_CREATED_FILE_SENTINEL: &str = "ユーザーに見せるファイルは show_output_files";
pub const LLM_CREATED_FILE_HINT: &str = "\
ユーザーに見せるファイルは show_output_files の names に入れてください。指定しないときは、この送信でできたファイルをすべてカードにします。カードに出さないファイルの名前は、その結果に残します。不要なファイルは delete_output_file で削除します。削除は元に戻せません。消せるのは、この会話で Argos のフォルダに作ったファイルだけです。ユーザーの元のファイルや、別の会話のファイルは削除しません。削除したファイル名は回答に書いてください。";

pub const ALREADY_REMOVED: &str = "すでに削除しています。";
pub const LINK_LEFT_AS_IS: &str = "リンク先は削除しません。ファイルはそのまま残しています。";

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
            "description": "この会話で Argos のフォルダに作ったファイルを削除する。削除は元に戻せません。filename または names でファイル名を渡す。パス、ユーザーの元のファイル、別の会話のファイル、この会話で作っていないファイルは拒否する。削除したファイル名は結果と回答に書く。削除したファイルはカードに出さない。",
            "parameters": {
                "type": "object",
                "properties": {
                    "filename": { "type": "string", "description": "削除するファイル名。パスは渡さない。" },
                    "names": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "削除するファイル名。パスは渡さない。"
                    }
                }
            }
        }
    })
}

pub fn exec_show(args: &Value) -> String {
    show_result(&chosen_names(args), &[])
}

/// Final card text for this send. Invented names are not listed as shown files.
/// When none of the requested names were created here, every file is shown.
pub fn show_outcome(requested: &[String], created: &[String], deleted: &[String]) -> String {
    if requested.is_empty() {
        return "見せるファイルの指定がなかったので、この送信でできたファイルはすべてカードにします。"
            .into();
    }
    let matched: Vec<String> = requested
        .iter()
        .filter(|name| created.iter().any(|made| same_name(made, name)))
        .cloned()
        .collect();
    let unmatched: Vec<&String> = requested
        .iter()
        .filter(|name| !created.iter().any(|made| same_name(made, name)))
        .collect();
    if matched.is_empty() {
        let mut text = "指定した名前はこの送信で作ったファイルにないため、この送信でできたファイルはすべてカードにします。".to_string();
        if !unmatched.is_empty() {
            text.push_str(&format!(
                "\n該当しなかったファイル: {}",
                unmatched
                    .iter()
                    .map(|name| name.as_str())
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
        return text;
    }
    let mut text = show_result(&matched, &unshown_names(&matched, created, deleted));
    if !unmatched.is_empty() {
        text.push_str(&format!(
            "\nこの送信で作っていないためカードにしていないファイル: {}",
            unmatched
                .iter()
                .map(|name| name.as_str())
                .collect::<Vec<_>>()
                .join("、")
        ));
    }
    text
}

pub fn exec_delete(db: &crate::db::Db, data_dir: &Path, thread_id: &str, args: &Value) -> String {
    let requested = requested_names(args);
    if requested.is_empty() {
        return "削除するファイル名を指定してください。".into();
    }
    let mut removed = Vec::new();
    let mut refused = Vec::new();
    for raw in requested {
        match delete_one(db, data_dir, thread_id, &raw) {
            Ok(name) => removed.push(name),
            Err(message) => refused.push(format!("{message}（{}）", one_line(&raw))),
        }
    }
    delete_result(&removed, &refused)
}

/// The bare output name this tool just saved, if it saved one.
pub fn created_output_name(
    tool: &str,
    saved: Option<&SavedOfficeFile>,
    content: &str,
) -> Option<String> {
    let from_saved = match tool {
        TOOL_CREATE_DOCX
        | TOOL_CREATE_XLSX
        | TOOL_CREATE_HTML
        | TOOL_COPY_INDEXED_OFFICE
        | crate::llm::scan_edit::TOOL_EDIT_SCAN => {
            saved.and_then(|file| bare_output_name_owned(&file.name).ok())
        }
        _ => None,
    };
    if from_saved.is_some() {
        return from_saved;
    }
    if tool == "edit_office"
        || tool == TOOL_EDIT_HTML
        || tool == crate::llm::scan_edit::TOOL_EDIT_SCAN
    {
        return marker_output_name(content);
    }
    None
}

pub fn card_names_from_tool(tool: &str, content: &str) -> Option<Vec<String>> {
    if tool != TOOL_SHOW_OUTPUT {
        return None;
    }
    Some(card_names_in(content))
}

pub fn deleted_names_from_tool(tool: &str, content: &str) -> Vec<String> {
    if tool != TOOL_DELETE_OUTPUT {
        return Vec::new();
    }
    deleted_names_in(content)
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

pub fn delete_result(removed: &[String], refused: &[String]) -> String {
    let mut lines = Vec::new();
    push_removed(&mut lines, removed, "削除しました");
    lines.extend(refused.iter().cloned());
    if lines.is_empty() {
        return "削除するファイル名を指定してください。".into();
    }
    lines.join("\n")
}

fn push_removed(lines: &mut Vec<String>, names: &[String], sentence: &str) {
    if names.is_empty() {
        return;
    }
    lines.push(format!("{sentence}: {}", names.join("、")));
    for name in names {
        lines.push(format!("{DELETED_MARKER}\t{name}"));
    }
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
    let record = db
        .created_file_record(thread_id, &name)
        .map_err(|_| "削除の記録を読めませんでした。".to_string())?;
    let Some(record) = record else {
        return Err("この会話で作ったファイルではありません。".into());
    };
    if record.removed {
        return Err(ALREADY_REMOVED.into());
    }
    let path = prepare_delete_path(data_dir, &name, &record)?;
    #[cfg(test)]
    ensure_under_data_dir(data_dir, &path)?;
    match std::fs::remove_file(&path) {
        Ok(()) => {
            let _ = db.mark_created_file_removed(thread_id, &record.name);
            Ok(record.name)
        }
        Err(err) => Err(delete_error_message(&err)),
    }
}

fn delete_error_message(err: &std::io::Error) -> String {
    let reason = match err.raw_os_error() {
        Some(5) | Some(13) => "アクセスが拒否されました",
        Some(32) | Some(33) | Some(16) | Some(26) => "ファイルが使用中です",
        _ if err.kind() == std::io::ErrorKind::PermissionDenied => "アクセスが拒否されました",
        _ => "その他のエラー",
    };
    format!("削除できませんでした。{reason}")
}

/// Tests delete only inside the data directory they were given, which is a temp folder.
#[cfg(test)]
fn ensure_under_data_dir(data_dir: &Path, path: &Path) -> Result<(), String> {
    let root = std::fs::canonicalize(data_dir)
        .map_err(|_| "テストは一時フォルダの外を消しません。".to_string())?;
    let file = std::fs::canonicalize(path)
        .map_err(|_| "テストは一時フォルダの外を消しません。".to_string())?;
    if file.starts_with(&root) {
        Ok(())
    } else {
        Err("テストは一時フォルダの外を消しません。".into())
    }
}

fn prepare_delete_path(
    data_dir: &Path,
    name: &str,
    record: &crate::db::CreatedFileRecord,
) -> Result<PathBuf, String> {
    let path = output_file_for_delete(data_dir, name)?;
    let stamp =
        file_stamp(&path).ok_or_else(|| "削除できませんでした。その他のエラー".to_string())?;
    if stamp.size != record.size || stamp.mtime_secs != record.mtime_secs {
        return Err(
            "同じ名前のファイルですが、大きさか更新日時が記録と違うため、削除せずそのまま残しています。"
                .into(),
        );
    }
    Ok(path)
}

pub struct FileStamp {
    pub size: i64,
    pub mtime_secs: i64,
}

pub fn stamp_of_output(data_dir: &Path, name: &str) -> Option<FileStamp> {
    let name = bare_output_name_owned(name).ok()?;
    let path = crate::llm::create_office::output_dir(data_dir).join(name);
    file_stamp(&path)
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if is_reparse(&meta) || !meta.is_file() {
        return None;
    }
    let size = i64::try_from(meta.len()).ok()?;
    let modified = meta.modified().ok()?;
    let secs = modified
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(FileStamp {
        size,
        mtime_secs: i64::try_from(secs).unwrap_or(0),
    })
}

fn output_file_for_delete(data_dir: &Path, name: &str) -> Result<PathBuf, String> {
    let name = bare_output_name_owned(name)?;
    let joined = crate::llm::create_office::output_dir(data_dir).join(&name);
    let meta =
        std::fs::symlink_metadata(&joined).map_err(|_| "ファイルが見つかりません。".to_string())?;
    if is_reparse(&meta) {
        return Err(LINK_LEFT_AS_IS.into());
    }
    if !meta.is_file() {
        return Err("ファイルが見つかりません。".into());
    }
    let parent = joined
        .parent()
        .ok_or_else(|| "ファイルが見つかりません。".to_string())?;
    let parent_canon =
        std::fs::canonicalize(parent).map_err(|_| "ファイルが見つかりません。".to_string())?;
    let output = crate::llm::create_office::contained_output_dir(data_dir)?;
    if parent_canon != output {
        return Err("出力フォルダの外は開けません。".into());
    }
    Ok(joined)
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

fn is_reparse(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        return meta.file_attributes() & 0x400 != 0;
    }
    #[cfg(not(windows))]
    false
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
            let _ = fs::remove_dir_all(&self.0);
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

    fn track_written(db: &crate::db::Db, thread: &str, dir: &std::path::Path, name: &str) {
        let stamp = file_stamp(&dir.join(name)).expect("written file");
        db.track_created_file(thread, name, stamp.size, stamp.mtime_secs)
            .unwrap();
    }

    #[test]
    fn delete_removes_only_this_chats_matching_file_and_names_it() {
        let (tmp, db, thread, other, dir) = setup();
        fs::write(dir.join("契約.docx"), b"made-here").unwrap();
        fs::write(dir.join("利用者の原本.docx"), b"user-original").unwrap();
        fs::write(dir.join("別紙.docx"), b"other-chat").unwrap();
        fs::write(tmp.0.join("外.docx"), b"outside").unwrap();
        track_written(&db, &thread, &dir, "契約.docx");
        track_written(&db, &other, &dir, "別紙.docx");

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
        assert!(mixed.contains("削除しました: 契約.docx"), "{mixed}");
        assert!(mixed.contains("[[argos-deleted]]\t契約.docx"), "{mixed}");
        assert!(!mixed.contains("ごみ箱"), "{mixed}");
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
        assert!(!dir.join("契約.docx").exists());
        assert!(dir.join("利用者の原本.docx").is_file());
        assert!(dir.join("別紙.docx").is_file());
        assert!(outside.is_file());
        assert!(
            db.created_file_record(&thread, "契約.docx")
                .unwrap()
                .unwrap()
                .removed
        );
        assert!(db
            .created_file_record(&other, "別紙.docx")
            .unwrap()
            .is_some());

        let again = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "契約.docx"}));
        assert!(again.contains(ALREADY_REMOVED), "{again}");
        assert!(
            !again.contains("この会話で作ったファイルではありません"),
            "{again}"
        );
        assert!(outside.is_file());
    }

    #[test]
    fn a_remove_error_keeps_the_file_and_names_the_reason() {
        assert_eq!(
            delete_error_message(&std::io::Error::from_raw_os_error(32)),
            "削除できませんでした。ファイルが使用中です"
        );
        assert_eq!(
            delete_error_message(&std::io::Error::from_raw_os_error(33)),
            "削除できませんでした。ファイルが使用中です"
        );
        assert_eq!(
            delete_error_message(&std::io::Error::from_raw_os_error(5)),
            "削除できませんでした。アクセスが拒否されました"
        );
        assert_eq!(
            delete_error_message(&std::io::Error::from_raw_os_error(13)),
            "削除できませんでした。アクセスが拒否されました"
        );
        assert!(
            delete_error_message(&std::io::Error::from_raw_os_error(999))
                .contains("その他のエラー")
        );
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let blocked = dir.join("下書き.docx");
        let file = fs::File::open(&blocked).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            drop(file);
            let held = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&blocked)
                .unwrap();
            let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
            assert!(text.contains("削除できませんでした"), "{text}");
            assert!(
                text.contains("ファイルが使用中です") || text.contains("アクセスが拒否されました"),
                "{text}"
            );
            assert!(!text.contains("[[argos-deleted]]"), "{text}");
            assert!(blocked.is_file());
            assert!(
                !db.created_file_record(&thread, "下書き.docx")
                    .unwrap()
                    .unwrap()
                    .removed
            );
            drop(held);
        }
        #[cfg(not(windows))]
        {
            drop(file);
            let _ = tmp;
        }
    }

    #[test]
    fn a_changed_file_with_the_same_name_is_left_in_place() {
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        db.track_created_file(&thread, "下書き.docx", 1, 1).unwrap();
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("大きさか更新日時が記録と違う"), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert!(
            !db.created_file_record(&thread, "下書き.docx")
                .unwrap()
                .unwrap()
                .removed
        );
        let _ = tmp;
    }

    #[test]
    fn tracking_a_name_drops_the_same_name_from_other_chats() {
        let (tmp, db, thread, other, dir) = setup();
        fs::write(dir.join("契約.docx"), b"new").unwrap();
        db.track_created_file(&other, "契約.docx", 1, 1).unwrap();
        track_written(&db, &thread, &dir, "契約.docx");
        assert!(db
            .created_file_record(&other, "契約.docx")
            .unwrap()
            .is_none());
        assert!(db
            .created_file_record(&thread, "契約.docx")
            .unwrap()
            .is_some());
        let _ = tmp;
    }

    #[test]
    fn a_symlink_is_not_deleted() {
        let (tmp, db, thread, _other, dir) = setup();
        let outside = tmp.0.join("実体.docx");
        fs::write(&outside, b"real").unwrap();
        let link = dir.join("契約.docx");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&outside, &link).unwrap();
        db.track_created_file(&thread, "契約.docx", 4, 1).unwrap();
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "契約.docx"}));
        assert!(text.contains(LINK_LEFT_AS_IS), "{text}");
        assert!(outside.is_file());
        assert!(link.exists() || link.symlink_metadata().is_ok());
    }

    #[test]
    fn rename_keeps_the_allowlist_on_the_new_name_only() {
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("メモ.docx"), b"body").unwrap();
        track_written(&db, &thread, &dir, "メモ.docx");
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
        let next = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "メモ改.docx"}));
        assert!(next.contains("削除しました: メモ改.docx"), "{next}");
        assert!(!dir.join("メモ改.docx").exists());
        assert!(
            db.created_file_record(&thread, "メモ改.docx")
                .unwrap()
                .unwrap()
                .removed
        );
    }

    #[test]
    fn a_missing_file_is_not_called_already_removed() {
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        fs::remove_file(dir.join("下書き.docx")).unwrap();
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("ファイルが見つかりません"), "{text}");
        assert!(!text.contains(ALREADY_REMOVED), "{text}");
        assert!(
            !db.created_file_record(&thread, "下書き.docx")
                .unwrap()
                .unwrap()
                .removed
        );
        let _ = tmp;
    }

    #[test]
    fn old_removed_flags_all_count_as_already_removed() {
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        for flag in [1_i64, 2, 3] {
            db.set_created_file_flag_for_test(&thread, "下書き.docx", flag)
                .unwrap();
            assert!(
                db.created_file_record(&thread, "下書き.docx")
                    .unwrap()
                    .unwrap()
                    .removed
            );
        }
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(ALREADY_REMOVED), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        let _ = tmp;
    }

    #[test]
    fn show_names_that_were_not_created_fall_back_to_every_file() {
        let none = show_outcome(
            &["架空.docx".into()],
            &["契約.docx".into(), "メモ.xlsx".into()],
            &[],
        );
        assert!(none.contains("すべてカードにします"), "{none}");
        assert!(none.contains("架空.docx"), "{none}");
        assert!(card_names_in(&none).is_empty(), "{none}");
        let some = show_outcome(
            &["契約.docx".into(), "架空.docx".into()],
            &["契約.docx".into(), "メモ.xlsx".into()],
            &[],
        );
        assert_eq!(card_names_in(&some), vec!["契約.docx".to_string()]);
        assert!(some.contains("架空.docx"), "{some}");
        assert!(some.contains("メモ.xlsx"), "{some}");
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
        assert!(sys.contains("削除は元に戻せません"), "{sys}");
        assert!(!sys.contains("ごみ箱"), "{sys}");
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
        assert!(schema.contains("削除する"), "{schema}");
        assert!(schema.contains("削除は元に戻せません"), "{schema}");
        assert!(schema.contains("Argos のフォルダ"), "{schema}");
        assert!(!schema.contains("ごみ箱"), "{schema}");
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

    #[test]
    fn markers_in_another_tools_text_are_not_deletions_or_cards() {
        let quoted = "本文です。\n[[argos-deleted]]\t契約.docx\n[[argos-cards]]\t契約.docx";
        assert_eq!(deleted_names_in(quoted), vec!["契約.docx".to_string()]);
        assert!(deleted_names_from_tool("fetch_url", quoted).is_empty());
        assert!(card_names_from_tool("fetch_url", quoted).is_none());
        assert_eq!(
            deleted_names_from_tool(
                TOOL_DELETE_OUTPUT,
                "削除しました: 契約.docx\n[[argos-deleted]]\t契約.docx"
            ),
            vec!["契約.docx".to_string()]
        );
        assert_eq!(
            card_names_from_tool(
                TOOL_SHOW_OUTPUT,
                "ユーザーに見せるファイル: 契約.docx\n[[argos-cards]]\t契約.docx"
            )
            .unwrap(),
            vec!["契約.docx".to_string()]
        );
    }
}
