//! Files Argos saved in one chat, and the tools that show or delete them.
//!
//! `show_output_files` chooses which of this send's files become cards.
//! `delete_output_file` moves a file to the Windows Recycle Bin when it can.
//! Otherwise it deletes the file permanently, with no confirmation dialog.
//! The allowlist is only files this chat created inside Argos's folder. A path,
//! a user's original file, a file from another chat, and anything else is refused.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};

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
ユーザーに見せるファイルは show_output_files の names に入れてください。指定しないときは、この送信でできたファイルをすべてカードにします。カードに出さないファイルの名前は、その結果に残します。不要なファイルは delete_output_file でごみ箱に移します。ごみ箱に入れられないときは、確認なしで完全に削除します。移せるのは、この会話で Argos のフォルダに作ったファイルだけです。ユーザーの元のファイルや、別の会話のファイルは削除しません。削除したファイル名は回答に書いてください。";

/// `FOF_ALLOWUNDO`. Preserve undo information if possible.
/// On Windows 8 and later, this alone may not move a delete into the Recycle Bin.
pub const FOF_ALLOWUNDO: u32 = 0x0040;
/// `FOFX_RECYCLEONDELETE`. Windows 8 and later: send a delete to the Recycle Bin
/// rather than permanently deleting it. The docs do not say the shell then
/// deletes the file when the bin cannot take it, so that case is retried once
/// without this flag.
pub const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;
/// `FOF_WANTNUKEWARNING`. Not used: it would ask before a permanent delete.
pub const FOF_WANTNUKEWARNING: u32 = 0x0000_4000;
pub const FOF_NOCONFIRMATION: u32 = 0x0010;
pub const FOF_SILENT: u32 = 0x0004;
pub const FOF_NOERRORUI: u32 = 0x0400;

pub const RECYCLE_LEFT_AS_IS: &str = "削除できませんでした。ファイルはそのまま残しています。";
pub const DELETE_KEPT: &str = "削除していません。ファイルはそのまま残しています。";
pub const PERMANENT_DELETE: &str = "完全に削除しました（ごみ箱には入りませんでした）";
pub const UNCONFIRMED_DELETE: &str = "削除しました（ごみ箱に入ったかは確認できませんでした）";
pub const ALREADY_RECYCLED: &str = "すでにごみ箱に移しています。";
pub const ALREADY_PERMANENT: &str = "すでに完全に削除しています。";
pub const ALREADY_UNCONFIRMED: &str =
    "すでに削除しています（ごみ箱に入ったかは確認できませんでした）。";
pub const LINK_LEFT_AS_IS: &str = "リンク先は削除しません。ファイルはそのまま残しています。";

/// First attempt: recycle on Windows 8 and later, with no dialogs.
pub const fn safe_recycle_flags() -> u32 {
    FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT
}

/// One retry when the recycle attempt leaves the file and the error is not
/// cancel, in-use, locked, or access denied. No undo and no recycle flag.
pub const fn permanent_delete_flags() -> u32 {
    FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT
}

/// A file that is still present was not deleted. Include the shell's reason when we have one.
pub fn not_deleted_message(aborted: bool, why: Option<&str>) -> String {
    if let Some(why) = why.map(str::trim).filter(|text| !text.is_empty()) {
        return format!("{DELETE_KEPT}（{why}）");
    }
    if aborted {
        DELETE_KEPT.to_string()
    } else {
        RECYCLE_LEFT_AS_IS.to_string()
    }
}

/// What PostDeleteItem reported, combined with whether the file is gone.
/// `FOF_NOERRORUI` marks the operation aborted on any error, so that flag
/// does not by itself mean the file was kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteReport {
    /// hrDelete succeeded and psiNewlyCreated was non-null.
    Recycled,
    /// hrDelete succeeded, the file is gone, and psiNewlyCreated was null.
    /// Microsoft documents that as a full delete.
    Permanent,
    /// The file is gone, but PostDeleteItem did not say what happened.
    RemovedUnconfirmed,
    /// The file is still in place.
    Kept,
}

/// The sink is the source of truth. "Moved to the Recycle Bin" is reported only
/// when PostDeleteItem saw a new item and a successful hrDelete.
/// A file that is already gone is classified from that sink even when the
/// operation was marked aborted.
pub fn deletion_report(
    saw_post: bool,
    hr_succeeded: bool,
    newly_created: bool,
    file_gone: bool,
) -> DeleteReport {
    if !file_gone {
        return DeleteReport::Kept;
    }
    if saw_post && hr_succeeded && newly_created {
        return DeleteReport::Recycled;
    }
    if saw_post && hr_succeeded {
        return DeleteReport::Permanent;
    }
    DeleteReport::RemovedUnconfirmed
}

/// `COPYENGINE_E_USER_CANCELLED`, `ERROR_CANCELLED`, and `E_ABORT`.
pub fn hresult_code_is_cancel(code: u32) -> bool {
    code == 0x8007_04C7 || code == 0x8000_4004 || code == 0x8027_0000
}

/// After the delete thread panics, look at the file before saying it was left in place.
pub fn facts_after_thread_panic(file_gone: bool) -> Result<DeleteFacts, &'static str> {
    if file_gone {
        Ok(DeleteFacts {
            aborted: false,
            saw_post: false,
            hr_succeeded: false,
            newly_created: false,
            failure: None,
            failure_code: None,
        })
    } else {
        Err(RECYCLE_LEFT_AS_IS)
    }
}

/// Win32 sharing and lock errors, including when they arrive as an HRESULT.
pub fn shell_failure_text(code: u32) -> String {
    match code & 0xFFFF {
        32 | 33 => "ファイルが使用中です".into(),
        5 => "アクセスが拒否されました".into(),
        _ => format!("エラー 0x{code:08X}"),
    }
}

/// Failure text from PerformOperations or PostDeleteItem. Cancel codes are not reasons.
/// `FOF_NOERRORUI` also sets the aborted flag for these errors, so the text is kept either way.
pub fn failure_from_codes(op_code: Option<u32>, post_code: u32, saw_failed_post: bool) -> Option<String> {
    if let Some(text) = op_code.and_then(non_cancel_failure) {
        return Some(text);
    }
    if saw_failed_post {
        return non_cancel_failure(post_code);
    }
    None
}

fn non_cancel_failure(code: u32) -> Option<String> {
    if code == 0 || hresult_code_is_cancel(code) {
        None
    } else {
        Some(shell_failure_text(code))
    }
}

/// The code to classify, preferring PerformOperations, then a failed PostDeleteItem.
pub fn operation_failure_code(op_code: Option<u32>, post_code: u32, saw_failed_post: bool) -> Option<u32> {
    if let Some(code) = op_code.filter(|code| *code != 0) {
        return Some(code);
    }
    if saw_failed_post && post_code != 0 {
        return Some(post_code);
    }
    None
}

const COPYENGINE_SHARING_SRC: u32 = 0x8027_0027;
const COPYENGINE_SHARING_DEST: u32 = 0x8027_0028;
const COPYENGINE_ACCESS_SRC: u32 = 0x8027_0021;
const COPYENGINE_ACCESS_DEST: u32 = 0x8027_0022;
const COPYENGINE_ACCESS_READONLY: u32 = 0x8027_003F;

/// Cancel, in-use, lock, and access-denied must not be followed by a permanent delete.
pub fn blocks_permanent_fallback(code: u32) -> bool {
    if code == 0 || hresult_code_is_cancel(code) {
        return true;
    }
    let low = code & 0xFFFF;
    // ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33).
    if matches!(low, 5 | 32 | 33) && (code == low || code & 0xFFFF_0000 == 0x8007_0000) {
        return true;
    }
    matches!(
        code,
        COPYENGINE_SHARING_SRC
            | COPYENGINE_SHARING_DEST
            | COPYENGINE_ACCESS_SRC
            | COPYENGINE_ACCESS_DEST
            | COPYENGINE_ACCESS_READONLY
    )
}

pub fn should_retry_as_permanent(code: Option<u32>) -> bool {
    code.is_some_and(|code| !blocks_permanent_fallback(code))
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
            "description": "この会話で Argos のフォルダに作ったファイルをごみ箱に移す。ごみ箱に入れられないときは確認なしで完全に削除する。filename または names でファイル名を渡す。パス、ユーザーの元のファイル、別の会話のファイル、この会話で作っていないファイルは拒否する。削除したファイル名は結果と回答に書く。削除したファイルはカードに出さない。",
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
    let mut recycled = Vec::new();
    let mut permanent = Vec::new();
    let mut unconfirmed = Vec::new();
    let mut refused = Vec::new();
    for raw in requested {
        match delete_one(db, data_dir, thread_id, &raw) {
            Ok(Gone::Recycled(name)) => recycled.push(name),
            Ok(Gone::Permanent(name)) => permanent.push(name),
            Ok(Gone::Unconfirmed(name)) => unconfirmed.push(name),
            Err(message) => {
                refused.push(format!("削除していません（{}）: {message}", one_line(&raw)))
            }
        }
    }
    delete_result(&recycled, &permanent, &unconfirmed, &refused)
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

pub fn delete_result(
    recycled: &[String],
    permanent: &[String],
    unconfirmed: &[String],
    refused: &[String],
) -> String {
    let mut lines = Vec::new();
    push_removed(
        &mut lines,
        recycled,
        "削除しました。ごみ箱に移しました",
    );
    push_removed(&mut lines, permanent, PERMANENT_DELETE);
    push_removed(&mut lines, unconfirmed, UNCONFIRMED_DELETE);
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
) -> Result<Gone, String> {
    let name = bare_output_name_owned(raw)?;
    let record = db
        .created_file_record(thread_id, &name)
        .map_err(|_| "削除の記録を読めませんでした。".to_string())?;
    let Some(record) = record else {
        return Err("この会話で作ったファイルではありません。".into());
    };
    if record.permanent {
        return Err(ALREADY_PERMANENT.into());
    }
    if record.unconfirmed {
        return Err(ALREADY_UNCONFIRMED.into());
    }
    if record.recycled {
        return Err(ALREADY_RECYCLED.into());
    }
    let path = prepare_delete_path(data_dir, &name, &record)?;
    let first = shell_delete(&path, safe_recycle_flags())?;
    if let Some(report) = report_if_gone(&path, &first) {
        return finish_delete(db, thread_id, record, report);
    }
    if should_retry_as_permanent(first.failure_code) {
        let path = prepare_delete_path(data_dir, &name, &record)?;
        let second = shell_delete(&path, permanent_delete_flags())?;
        if std::fs::symlink_metadata(&path).is_err() {
            return finish_delete(db, thread_id, record, DeleteReport::Permanent);
        }
        return Err(not_deleted_message(second.aborted, second.failure.as_deref()));
    }
    Err(not_deleted_message(first.aborted, first.failure.as_deref()))
}

fn prepare_delete_path(
    data_dir: &Path,
    name: &str,
    record: &crate::db::CreatedFileRecord,
) -> Result<PathBuf, String> {
    let path = match output_file_for_delete(data_dir, name) {
        Ok(path) => path,
        Err(message) if message == "ファイルが見つかりません。" => {
            // A missing file is not a confirmed recycle unless this row already says so.
            return Err(message);
        }
        Err(message) => return Err(message),
    };
    let stamp = file_stamp(&path).ok_or_else(|| RECYCLE_LEFT_AS_IS.to_string())?;
    if stamp.size != record.size || stamp.mtime_secs != record.mtime_secs {
        return Err(
            "同じ名前のファイルですが、大きさか更新日時が記録と違うため、削除せずそのまま残しています。"
                .into(),
        );
    }
    Ok(path)
}

fn report_if_gone(path: &Path, facts: &DeleteFacts) -> Option<DeleteReport> {
    let file_gone = std::fs::symlink_metadata(path).is_err();
    let report = deletion_report(
        facts.saw_post,
        facts.hr_succeeded,
        facts.newly_created,
        file_gone,
    );
    if file_gone { Some(report) } else { None }
}

fn finish_delete(
    db: &crate::db::Db,
    thread_id: &str,
    record: crate::db::CreatedFileRecord,
    report: DeleteReport,
) -> Result<Gone, String> {
    let flag = match report {
        DeleteReport::Recycled => 1,
        DeleteReport::Permanent => 2,
        DeleteReport::RemovedUnconfirmed => 3,
        DeleteReport::Kept => return Err(DELETE_KEPT.into()),
    };
    // The file is already gone. A failed record update still reports the
    // outcome, and the card is hidden from the tool result.
    let _ = db.mark_created_file_removed(thread_id, &record.name, flag);
    let name = record.name;
    Ok(match report {
        DeleteReport::Recycled => Gone::Recycled(name),
        DeleteReport::Permanent => Gone::Permanent(name),
        DeleteReport::RemovedUnconfirmed => Gone::Unconfirmed(name),
        DeleteReport::Kept => return Err(DELETE_KEPT.into()),
    })
}

enum Gone {
    Recycled(String),
    Permanent(String),
    Unconfirmed(String),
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
    let meta = std::fs::symlink_metadata(&joined).map_err(|_| "ファイルが見つかりません。".to_string())?;
    if is_reparse(&meta) {
        return Err(LINK_LEFT_AS_IS.into());
    }
    if !meta.is_file() {
        return Err("ファイルが見つかりません。".into());
    }
    let parent = joined
        .parent()
        .ok_or_else(|| "ファイルが見つかりません。".to_string())?;
    let parent_canon = std::fs::canonicalize(parent).map_err(|_| "ファイルが見つかりません。".to_string())?;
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

fn shell_delete(path: &Path, flags: u32) -> Result<DeleteFacts, String> {
    let hooked = {
        let mut slot = recycle_slot().lock().unwrap_or_else(|err| err.into_inner());
        if let Some(test) = slot.as_mut() {
            let retry = !test.calls.is_empty();
            test.calls.push(path.to_path_buf());
            test.flags_used.push(flags);
            if retry && test.fallback_removes {
                let _ = std::fs::remove_file(path);
                Some(DeleteFacts {
                    aborted: false,
                    saw_post: true,
                    hr_succeeded: true,
                    newly_created: false,
                    failure: None,
                    failure_code: None,
                })
            } else {
                if test.removes_file {
                    let _ = std::fs::remove_file(path);
                } else if test.tamper {
                    let _ = std::fs::write(path, b"tampered-after-recycle-attempt");
                }
                let code = test.failure_code.filter(|code| *code != 0);
                Some(DeleteFacts {
                    aborted: test.aborted,
                    saw_post: test.saw_post,
                    hr_succeeded: test.hr_succeeded,
                    newly_created: test.newly_created,
                    failure: failure_from_codes(code, 0, false),
                    failure_code: code,
                })
            }
        } else {
            None
        }
    };
    match hooked {
        Some(facts) => Ok(facts),
        None => match native_recycle(path, flags) {
            Ok(facts) => Ok(facts),
            Err(NativeFail::Panic) | Err(NativeFail::Error) => {
                if std::fs::symlink_metadata(path).is_err() {
                    facts_after_thread_panic(true).map_err(|message| message.to_string())
                } else {
                    Err(not_deleted_message(false, None))
                }
            }
        },
    }
}

enum NativeFail {
    Error,
    Panic,
}

struct DeleteFacts {
    aborted: bool,
    saw_post: bool,
    hr_succeeded: bool,
    newly_created: bool,
    failure: Option<String>,
    failure_code: Option<u32>,
}

struct RecycleSlot {
    removes_file: bool,
    aborted: bool,
    saw_post: bool,
    hr_succeeded: bool,
    newly_created: bool,
    failure_code: Option<u32>,
    fallback_removes: bool,
    tamper: bool,
    calls: Vec<PathBuf>,
    flags_used: Vec<u32>,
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
fn set_test_recycle(removes_file: bool) {
    set_test_delete(removes_file, false, removes_file, removes_file, removes_file, None);
}

#[cfg(test)]
fn set_test_delete(
    removes_file: bool,
    aborted: bool,
    saw_post: bool,
    hr_succeeded: bool,
    newly_created: bool,
    failure_code: Option<u32>,
) {
    *recycle_slot().lock().unwrap_or_else(|err| err.into_inner()) = Some(RecycleSlot {
        removes_file,
        aborted,
        saw_post,
        hr_succeeded,
        newly_created,
        failure_code,
        fallback_removes: false,
        tamper: false,
        calls: Vec::new(),
        flags_used: Vec::new(),
    });
}

#[cfg(test)]
fn enable_fallback_remove() {
    if let Some(slot) = recycle_slot()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .as_mut()
    {
        slot.fallback_removes = true;
    }
}

#[cfg(test)]
fn enable_tamper_after_attempt() {
    if let Some(slot) = recycle_slot()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .as_mut()
    {
        slot.tamper = true;
    }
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

#[cfg(test)]
fn test_delete_flags() -> Vec<u32> {
    recycle_slot()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .as_ref()
        .map(|slot| slot.flags_used.clone())
        .unwrap_or_default()
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn native_recycle(path: &Path, flags: u32) -> Result<DeleteFacts, NativeFail> {
    // Unit tests must not reach the real Recycle Bin when the hook is unset.
    #[cfg(test)]
    {
        let _ = (path, flags);
        return Err(NativeFail::Error);
    }
    #[cfg(not(test))]
    {
        let path = path.to_path_buf();
        let join = match std::thread::Builder::new()
            .name("argos-file-delete".into())
            .spawn(move || sta_delete(&path, flags))
        {
            Ok(join) => join,
            Err(_) => return Err(NativeFail::Error),
        };
        match join.join() {
            Ok(Ok(facts)) => Ok(facts),
            Ok(Err(_)) => Err(NativeFail::Error),
            Err(_) => Err(NativeFail::Panic),
        }
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn sta_delete(path: &Path, flags: u32) -> Result<DeleteFacts, String> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if hr.is_err() {
        return Err(RECYCLE_LEFT_AS_IS.into());
    }
    struct ReleaseCom;
    impl Drop for ReleaseCom {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    // S_OK and S_FALSE are both successful. S_FALSE means this thread was already
    // initialized. Each success, including S_FALSE, is balanced by one CoUninitialize.
    let _release = ReleaseCom;
    delete_on_sta(path, flags)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn delete_on_sta(path: &Path, flags: u32) -> Result<DeleteFacts, String> {
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Arc;
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
        FOFX_RECYCLEONDELETE as WIN_RECYCLE, FOF_ALLOWUNDO as WIN_UNDO,
        FOF_NOCONFIRMATION as WIN_NOCONFIRM, FOF_NOERRORUI as WIN_NOERROR, FOF_SILENT as WIN_SILENT,
        FOF_WANTNUKEWARNING as WIN_NUKE, FILEOPERATION_FLAGS,
    };

    const _: () = assert!(WIN_UNDO.0 == FOF_ALLOWUNDO);
    const _: () = assert!(WIN_RECYCLE.0 == FOFX_RECYCLEONDELETE);
    const _: () = assert!(WIN_NOCONFIRM.0 == FOF_NOCONFIRMATION);
    const _: () = assert!(WIN_SILENT.0 == FOF_SILENT);
    const _: () = assert!(WIN_NOERROR.0 == FOF_NOERRORUI);
    const _: () = assert!(WIN_NUKE.0 == FOF_WANTNUKEWARNING);
    const _: () = assert!(safe_recycle_flags() & FOF_ALLOWUNDO == FOF_ALLOWUNDO);
    const _: () = assert!(safe_recycle_flags() & FOFX_RECYCLEONDELETE == FOFX_RECYCLEONDELETE);
    const _: () = assert!(safe_recycle_flags() & FOF_NOCONFIRMATION == FOF_NOCONFIRMATION);
    const _: () = assert!(safe_recycle_flags() & FOF_SILENT == FOF_SILENT);
    const _: () = assert!(safe_recycle_flags() & FOF_NOERRORUI == FOF_NOERRORUI);
    const _: () = assert!(safe_recycle_flags() & FOF_WANTNUKEWARNING == 0);
    const _: () = assert!(permanent_delete_flags() & FOF_ALLOWUNDO == 0);
    const _: () = assert!(permanent_delete_flags() & FOFX_RECYCLEONDELETE == 0);
    const _: () = assert!(permanent_delete_flags() & FOF_NOCONFIRMATION == FOF_NOCONFIRMATION);
    const _: () = assert!(permanent_delete_flags() & FOF_SILENT == FOF_SILENT);
    const _: () = assert!(permanent_delete_flags() & FOF_NOERRORUI == FOF_NOERRORUI);
    const _: () = assert!(permanent_delete_flags() & FOF_WANTNUKEWARNING == 0);

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let item: IShellItem =
        unsafe { SHCreateItemFromParsingName(PCWSTR::from_raw(wide.as_ptr()), None) }
            .map_err(|_| RECYCLE_LEFT_AS_IS.to_string())?;
    let operation: IFileOperation =
        unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| RECYCLE_LEFT_AS_IS.to_string())?;
    unsafe { operation.SetOperationFlags(FILEOPERATION_FLAGS(flags)) }
        .map_err(|_| RECYCLE_LEFT_AS_IS.to_string())?;
    let watch = Arc::new(WatchState::default());
    let sink = progress_sink(watch.clone());
    unsafe { operation.DeleteItem(&item, &sink) }.map_err(|_| RECYCLE_LEFT_AS_IS.to_string())?;
    let performed = unsafe { operation.PerformOperations() };
    let aborted_flag = unsafe { operation.GetAnyOperationsAborted() }
        .map(|flag| flag.as_bool())
        .unwrap_or(false);
    let op_code = performed.as_ref().err().map(|err| err.code().0 as u32);
    let cancelled = performed.as_ref().err().is_some_and(hresult_is_cancel);
    let saw_post = watch.saw.load(Ordering::Relaxed);
    let hr_succeeded = watch.hr_ok.load(Ordering::Relaxed);
    let post_code = watch.hr_code.load(Ordering::Relaxed) as u32;
    let saw_failed_post = saw_post && !hr_succeeded;
    let aborted = aborted_flag || cancelled;
    Ok(DeleteFacts {
        aborted,
        saw_post,
        hr_succeeded,
        newly_created: watch.newly.load(Ordering::Relaxed),
        failure: failure_from_codes(op_code, post_code, saw_failed_post),
        failure_code: operation_failure_code(op_code, post_code, saw_failed_post),
    })
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn hresult_is_cancel(err: &windows::core::Error) -> bool {
    use windows::Win32::UI::Shell::{
        COPYENGINE_E_ACCESS_DENIED_DEST, COPYENGINE_E_ACCESS_DENIED_SRC,
        COPYENGINE_E_ACCESSDENIED_READONLY, COPYENGINE_E_SHARING_VIOLATION_DEST,
        COPYENGINE_E_SHARING_VIOLATION_SRC, COPYENGINE_E_USER_CANCELLED,
    };
    const _: () = assert!(COPYENGINE_E_USER_CANCELLED.0 as u32 == 0x8027_0000);
    const _: () = assert!(COPYENGINE_E_SHARING_VIOLATION_SRC.0 as u32 == COPYENGINE_SHARING_SRC);
    const _: () = assert!(COPYENGINE_E_SHARING_VIOLATION_DEST.0 as u32 == COPYENGINE_SHARING_DEST);
    const _: () = assert!(COPYENGINE_E_ACCESS_DENIED_SRC.0 as u32 == COPYENGINE_ACCESS_SRC);
    const _: () = assert!(COPYENGINE_E_ACCESS_DENIED_DEST.0 as u32 == COPYENGINE_ACCESS_DEST);
    const _: () = assert!(COPYENGINE_E_ACCESSDENIED_READONLY.0 as u32 == COPYENGINE_ACCESS_READONLY);
    hresult_code_is_cancel(err.code().0 as u32)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
#[derive(Default)]
struct WatchState {
    saw: std::sync::atomic::AtomicBool,
    hr_ok: std::sync::atomic::AtomicBool,
    hr_code: std::sync::atomic::AtomicI32,
    newly: std::sync::atomic::AtomicBool,
}

/// A progress sink kept on its own vtable so the delete thread does not depend
/// on the `implement` macro's `windows_core` crate.
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
#[repr(C)]
struct DeleteSink {
    vtbl: *const windows::Win32::UI::Shell::IFileOperationProgressSink_Vtbl,
    refs: std::sync::atomic::AtomicI32,
    state: std::sync::Arc<WatchState>,
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn progress_sink(
    state: std::sync::Arc<WatchState>,
) -> windows::Win32::UI::Shell::IFileOperationProgressSink {
    use windows::core::Interface;
    let sink = Box::new(DeleteSink {
        vtbl: &SINK_VTBL,
        refs: std::sync::atomic::AtomicI32::new(1),
        state,
    });
    let raw = Box::into_raw(sink);
    unsafe { Interface::from_raw(raw as *mut _) }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
static SINK_VTBL: windows::Win32::UI::Shell::IFileOperationProgressSink_Vtbl = {
    use windows::core::IUnknown_Vtbl;
    use windows::Win32::UI::Shell::IFileOperationProgressSink_Vtbl;
    IFileOperationProgressSink_Vtbl {
        base__: IUnknown_Vtbl {
            QueryInterface: sink_query,
            AddRef: sink_add,
            Release: sink_release,
        },
        StartOperations: sink_ok0,
        FinishOperations: sink_ok_hr,
        PreRenameItem: sink_ok_rename_pre,
        PostRenameItem: sink_ok_rename_post,
        PreMoveItem: sink_ok_move_pre,
        PostMoveItem: sink_ok_move_post,
        PreCopyItem: sink_ok_copy_pre,
        PostCopyItem: sink_ok_copy_post,
        PreDeleteItem: sink_pre_delete,
        PostDeleteItem: sink_post_delete,
        PreNewItem: sink_ok_new_pre,
        PostNewItem: sink_ok_new_post,
        UpdateProgress: sink_ok_progress,
        ResetTimer: sink_ok0,
        PauseTimer: sink_ok0,
        ResumeTimer: sink_ok0,
    }
};

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_query(
    this: *mut core::ffi::c_void,
    iid: *const windows::core::GUID,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    if iid.is_null() || out.is_null() {
        return windows::core::HRESULT(0x8000_4003u32 as i32);
    }
    let iid = unsafe { &*iid };
    let unknown = windows::core::GUID::from_u128(0x0000_0000_0000_0000_C000_0000_0000_0046);
    let sink = windows::core::GUID::from_u128(0x04b0_f1a7_9490_44bc_96e1_4296_a312_52e2);
    if iid == &unknown || iid == &sink {
        unsafe { sink_add(this) };
        unsafe { *out = this };
        windows::core::HRESULT(0)
    } else {
        unsafe { *out = std::ptr::null_mut() };
        windows::core::HRESULT(0x8000_4002u32 as i32)
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_add(this: *mut core::ffi::c_void) -> u32 {
    let sink = unsafe { &*(this as *const DeleteSink) };
    sink.refs.fetch_add(1, Ordering::Relaxed) as u32 + 1
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_release(this: *mut core::ffi::c_void) -> u32 {
    let sink = unsafe { &*(this as *const DeleteSink) };
    let prev = sink.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(unsafe { Box::from_raw(this as *mut DeleteSink) });
        0
    } else {
        prev as u32 - 1
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok0(_this: *mut core::ffi::c_void) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_hr(
    _this: *mut core::ffi::c_void,
    _hr: windows::core::HRESULT,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_rename_pre(
    _this: *mut core::ffi::c_void,
    _flags: u32,
    _item: *mut core::ffi::c_void,
    _name: windows::core::PCWSTR,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_rename_post(
    _this: *mut core::ffi::c_void,
    _flags: u32,
    _item: *mut core::ffi::c_void,
    _name: windows::core::PCWSTR,
    _hr: windows::core::HRESULT,
    _created: *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_move_pre(
    _this: *mut core::ffi::c_void,
    _flags: u32,
    _item: *mut core::ffi::c_void,
    _dest: *mut core::ffi::c_void,
    _name: windows::core::PCWSTR,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_move_post(
    _this: *mut core::ffi::c_void,
    _flags: u32,
    _item: *mut core::ffi::c_void,
    _dest: *mut core::ffi::c_void,
    _name: windows::core::PCWSTR,
    _hr: windows::core::HRESULT,
    _created: *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_copy_pre(
    _this: *mut core::ffi::c_void,
    _flags: u32,
    _item: *mut core::ffi::c_void,
    _dest: *mut core::ffi::c_void,
    _name: windows::core::PCWSTR,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_copy_post(
    _this: *mut core::ffi::c_void,
    _flags: u32,
    _item: *mut core::ffi::c_void,
    _dest: *mut core::ffi::c_void,
    _name: windows::core::PCWSTR,
    _hr: windows::core::HRESULT,
    _created: *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_pre_delete(
    _this: *mut core::ffi::c_void,
    _flags: u32,
    _item: *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_post_delete(
    this: *mut core::ffi::c_void,
    _flags: u32,
    _item: *mut core::ffi::c_void,
    hr: windows::core::HRESULT,
    created: *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    let sink = unsafe { &*(this as *const DeleteSink) };
    sink.state.saw.store(true, Ordering::Relaxed);
    sink.state.hr_ok.store(hr.is_ok(), Ordering::Relaxed);
    sink.state.hr_code.store(hr.0, Ordering::Relaxed);
    sink.state
        .newly
        .store(!created.is_null(), Ordering::Relaxed);
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_new_pre(
    _this: *mut core::ffi::c_void,
    _flags: u32,
    _dest: *mut core::ffi::c_void,
    _name: windows::core::PCWSTR,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_new_post(
    _this: *mut core::ffi::c_void,
    _flags: u32,
    _dest: *mut core::ffi::c_void,
    _name: windows::core::PCWSTR,
    _template: windows::core::PCWSTR,
    _attrs: u32,
    _hr: windows::core::HRESULT,
    _created: *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_ok_progress(
    _this: *mut core::ffi::c_void,
    _total: u32,
    _so_far: u32,
) -> windows::core::HRESULT {
    windows::core::HRESULT(0)
}

#[cfg(not(windows))]
fn native_recycle(_path: &Path, _flags: u32) -> Result<DeleteFacts, NativeFail> {
    Err(NativeFail::Error)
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

    fn track_written(db: &crate::db::Db, thread: &str, dir: &std::path::Path, name: &str) {
        let stamp = file_stamp(&dir.join(name)).expect("written file");
        db.track_created_file(thread, name, stamp.size, stamp.mtime_secs)
            .unwrap();
    }

    #[test]
    fn delete_moves_only_this_chats_matching_file_and_names_it() {
        let _hold = Hold::new();
        set_test_recycle(true);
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
        assert!(!dir.join("契約.docx").exists(), "a successful recycle removes the file");
        assert!(dir.join("利用者の原本.docx").is_file());
        assert!(dir.join("別紙.docx").is_file());
        assert!(outside.is_file());
        let moved = db.created_file_record(&thread, "契約.docx").unwrap().unwrap();
        assert!(moved.recycled);
        assert!(db
            .created_file_record(&other, "別紙.docx")
            .unwrap()
            .is_some());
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
        set_test_recycle(true);
        let again = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "契約.docx"}));
        assert!(again.contains(ALREADY_RECYCLED), "{again}");
        assert!(!again.contains("この会話で作ったファイルではありません"), "{again}");
        assert!(
            test_recycle_calls().is_empty(),
            "a file already in the recycle bin is not sent again"
        );
    }

    #[test]
    fn a_full_delete_without_a_new_item_is_permanent() {
        let _hold = Hold::new();
        set_test_delete(true, false, true, true, false, None);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(PERMANENT_DELETE), "{text}");
        assert!(text.contains("[[argos-deleted]]\t下書き.docx"), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
        assert!(!dir.join("下書き.docx").exists());
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(record.permanent);
        assert!(!record.recycled);
        assert!(!record.unconfirmed);
        clear_test_recycle();
        set_test_delete(true, false, true, true, false, None);
        let again = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(again.contains(ALREADY_PERMANENT), "{again}");
        assert!(!again.contains(ALREADY_RECYCLED), "{again}");
        assert!(test_recycle_calls().is_empty());
    }

    #[test]
    fn a_recycle_failure_retries_once_as_a_permanent_delete() {
        let _hold = Hold::new();
        set_test_delete(false, true, true, false, false, Some(0x8027_0037));
        enable_fallback_remove();
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(PERMANENT_DELETE), "{text}");
        assert!(text.contains("[[argos-deleted]]\t下書き.docx"), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
        assert!(!dir.join("下書き.docx").exists());
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(record.permanent);
        assert!(!record.recycled);
        let flags = test_delete_flags();
        assert_eq!(flags.len(), 2, "{flags:?}");
        assert_eq!(flags[0] & FOFX_RECYCLEONDELETE, FOFX_RECYCLEONDELETE);
        assert_eq!(flags[1] & FOFX_RECYCLEONDELETE, 0);
        assert_eq!(flags[1] & FOF_ALLOWUNDO, 0);
        assert_eq!(test_recycle_calls().len(), 2);
    }

    #[test]
    fn an_in_use_file_is_not_permanently_retried() {
        let _hold = Hold::new();
        set_test_delete(false, true, true, false, false, Some(0x8007_0020));
        enable_fallback_remove();
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("ファイルが使用中です"), "{text}");
        assert!(!text.contains(PERMANENT_DELETE), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert_eq!(test_recycle_calls().len(), 1);
        assert!(!db
            .created_file_record(&thread, "下書き.docx")
            .unwrap()
            .unwrap()
            .permanent);
    }

    #[test]
    fn an_access_denied_file_is_not_permanently_retried() {
        let _hold = Hold::new();
        set_test_delete(false, true, true, false, false, Some(0x8007_0005));
        enable_fallback_remove();
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("アクセスが拒否されました"), "{text}");
        assert!(!text.contains(PERMANENT_DELETE), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert_eq!(test_recycle_calls().len(), 1);
    }

    #[test]
    fn a_cancelled_failure_is_not_permanently_retried() {
        let _hold = Hold::new();
        set_test_delete(false, true, true, false, false, Some(0x8027_0000));
        enable_fallback_remove();
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(DELETE_KEPT), "{text}");
        assert!(!text.contains(PERMANENT_DELETE), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert_eq!(test_recycle_calls().len(), 1);
    }

    #[test]
    fn a_changed_file_is_not_retried_after_the_guard() {
        let _hold = Hold::new();
        set_test_delete(false, false, true, false, false, Some(0x8027_0037));
        enable_fallback_remove();
        enable_tamper_after_attempt();
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("大きさか更新日時が記録と違う"), "{text}");
        assert!(!text.contains(PERMANENT_DELETE), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert_eq!(test_recycle_calls().len(), 1);
        assert_eq!(
            fs::read(dir.join("下書き.docx")).unwrap(),
            b"tampered-after-recycle-attempt"
        );
        assert!(!db
            .created_file_record(&thread, "下書き.docx")
            .unwrap()
            .unwrap()
            .permanent);
    }

    #[test]
    fn a_recycle_that_leaves_the_file_is_not_reported_as_moved() {
        let _hold = Hold::new();
        set_test_recycle(false);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(RECYCLE_LEFT_AS_IS), "{text}");
        assert!(!text.contains("削除しました"), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert!(!db
            .created_file_record(&thread, "下書き.docx")
            .unwrap()
            .unwrap()
            .recycled);
        assert_eq!(test_recycle_calls().len(), 1);
    }

    #[test]
    fn a_changed_file_with_the_same_name_is_left_in_place() {
        let _hold = Hold::new();
        set_test_recycle(true);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        db.track_created_file(&thread, "下書き.docx", 1, 1).unwrap();
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("大きさか更新日時が記録と違う"), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert!(test_recycle_calls().is_empty());
    }

    #[test]
    fn tracking_a_name_drops_the_same_name_from_other_chats() {
        let (tmp, db, thread, other, dir) = setup();
        fs::write(dir.join("契約.docx"), b"new").unwrap();
        db.track_created_file(&other, "契約.docx", 1, 1).unwrap();
        track_written(&db, &thread, &dir, "契約.docx");
        assert!(db.created_file_record(&other, "契約.docx").unwrap().is_none());
        assert!(db.created_file_record(&thread, "契約.docx").unwrap().is_some());
        let _ = tmp;
    }

    #[test]
    fn a_symlink_is_not_recycled() {
        let _hold = Hold::new();
        set_test_recycle(true);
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
        assert!(test_recycle_calls().is_empty());
    }

    #[test]
    fn rename_keeps_the_allowlist_on_the_new_name_only() {
        let _hold = Hold::new();
        set_test_recycle(true);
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
        assert!(test_recycle_calls().is_empty());
        let next = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "メモ改.docx"}));
        assert!(next.contains("メモ改.docx"), "{next}");
        assert!(next.contains("ごみ箱に移しました"), "{next}");
        assert!(!dir.join("メモ改.docx").exists());
        assert_eq!(test_recycle_calls().len(), 1);
    }

    #[test]
    fn recycle_flags_are_silent_and_still_ask_the_shell_to_recycle() {
        let flags = safe_recycle_flags();
        assert_eq!(flags & FOF_ALLOWUNDO, FOF_ALLOWUNDO);
        assert_eq!(flags & FOFX_RECYCLEONDELETE, FOFX_RECYCLEONDELETE);
        assert_eq!(flags & FOF_NOCONFIRMATION, FOF_NOCONFIRMATION);
        assert_eq!(flags & FOF_SILENT, FOF_SILENT);
        assert_eq!(flags & FOF_NOERRORUI, FOF_NOERRORUI);
        assert_eq!(flags & FOF_WANTNUKEWARNING, 0);
        let plain = permanent_delete_flags();
        assert_eq!(plain & FOF_ALLOWUNDO, 0);
        assert_eq!(plain & FOFX_RECYCLEONDELETE, 0);
        assert_eq!(plain & FOF_NOCONFIRMATION, FOF_NOCONFIRMATION);
        assert_eq!(plain & FOF_SILENT, FOF_SILENT);
        assert_eq!(plain & FOF_NOERRORUI, FOF_NOERRORUI);
        assert_eq!(plain & FOF_WANTNUKEWARNING, 0);
        assert!(blocks_permanent_fallback(0x8007_0020));
        assert!(blocks_permanent_fallback(33));
        assert!(blocks_permanent_fallback(COPYENGINE_SHARING_SRC));
        assert!(blocks_permanent_fallback(COPYENGINE_SHARING_DEST));
        assert!(blocks_permanent_fallback(0x8007_0005));
        assert!(blocks_permanent_fallback(COPYENGINE_ACCESS_SRC));
        assert!(blocks_permanent_fallback(COPYENGINE_ACCESS_DEST));
        assert!(blocks_permanent_fallback(COPYENGINE_ACCESS_READONLY));
        assert!(blocks_permanent_fallback(0x8027_0000));
        assert!(!blocks_permanent_fallback(0x8027_0037));
        assert!(!should_retry_as_permanent(None));
        assert!(should_retry_as_permanent(Some(0x8027_0037)));
    }

    #[test]
    fn sink_result_reports_a_recycle_only_when_a_new_item_was_created() {
        let report = |saw, hr, newly, gone| deletion_report(saw, hr, newly, gone);
        assert_eq!(report(true, true, true, true), DeleteReport::Recycled);
        assert_eq!(report(true, true, false, true), DeleteReport::Permanent);
        assert_eq!(report(true, false, false, true), DeleteReport::RemovedUnconfirmed);
        assert_eq!(report(false, false, false, true), DeleteReport::RemovedUnconfirmed);
        assert_eq!(report(true, true, true, false), DeleteReport::Kept);
        assert!(!UNCONFIRMED_DELETE.contains("完全に削除"));
        assert!(UNCONFIRMED_DELETE.contains("ごみ箱に入ったかは確認できませんでした"));
        assert!(PERMANENT_DELETE.contains("完全に削除しました"));
        assert!(PERMANENT_DELETE.contains("ごみ箱には入りませんでした"));
        assert_eq!(shell_failure_text(0x8007_0020), "ファイルが使用中です");
        assert_eq!(shell_failure_text(32), "ファイルが使用中です");
        assert_eq!(shell_failure_text(5), "アクセスが拒否されました");
        assert!(not_deleted_message(false, Some("ファイルが使用中です")).contains("ファイルが使用中です"));
        assert_eq!(not_deleted_message(true, None), DELETE_KEPT);
        assert_eq!(not_deleted_message(false, None), RECYCLE_LEFT_AS_IS);
        assert_eq!(
            failure_from_codes(Some(0x8007_0020), 0, false).as_deref(),
            Some("ファイルが使用中です")
        );
        assert_eq!(failure_from_codes(Some(0x8027_0000), 0, false), None);
        assert_eq!(
            failure_from_codes(None, 0x8007_0020, true).as_deref(),
            Some("ファイルが使用中です")
        );
        assert!(hresult_code_is_cancel(0x8027_0000));
        assert!(hresult_code_is_cancel(0x8007_04C7));
        assert!(hresult_code_is_cancel(0x8000_4004));
        assert!(!hresult_code_is_cancel(0x8000_4005));
        let panicked = facts_after_thread_panic(true).unwrap();
        assert_eq!(
            deletion_report(
                panicked.saw_post,
                panicked.hr_succeeded,
                panicked.newly_created,
                true,
            ),
            DeleteReport::RemovedUnconfirmed
        );
        assert!(matches!(
            facts_after_thread_panic(false),
            Err(RECYCLE_LEFT_AS_IS)
        ));
    }

    #[test]
    fn a_cancelled_delete_keeps_the_file() {
        let _hold = Hold::new();
        set_test_delete(false, true, true, false, false, None);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(DELETE_KEPT), "{text}");
        assert!(text.contains("下書き.docx"), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
        assert!(!text.contains("完全に削除しました"), "{text}");
        assert!(!text.contains("[[argos-deleted]]"), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert!(!db
            .created_file_record(&thread, "下書き.docx")
            .unwrap()
            .unwrap()
            .recycled);
        assert_eq!(test_recycle_calls().len(), 1);
    }

    #[test]
    fn a_removal_without_post_delete_info_stays_neutral() {
        let _hold = Hold::new();
        set_test_delete(true, false, false, false, false, None);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(UNCONFIRMED_DELETE), "{text}");
        assert!(text.contains("[[argos-deleted]]\t下書き.docx"), "{text}");
        assert!(!text.contains(PERMANENT_DELETE), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
        assert!(!dir.join("下書き.docx").exists());
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(record.unconfirmed);
        assert!(!record.permanent);
        assert!(!record.recycled);
        let again = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(again.contains(ALREADY_UNCONFIRMED), "{again}");
        assert!(!again.contains(ALREADY_PERMANENT), "{again}");
    }

    #[test]
    fn a_file_still_present_reports_why_it_was_not_deleted() {
        let _hold = Hold::new();
        set_test_delete(false, false, true, false, false, Some(0x8007_0020));
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(DELETE_KEPT), "{text}");
        assert!(text.contains("ファイルが使用中です"), "{text}");
        assert!(!text.contains("[[argos-deleted]]"), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
        assert!(!text.contains("完全に削除しました"), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(!record.recycled);
        assert!(!record.permanent);
        assert!(!record.unconfirmed);
    }

    #[test]
    fn an_aborted_sharing_violation_keeps_the_reason() {
        let _hold = Hold::new();
        set_test_delete(false, true, true, false, false, Some(0x8007_0020));
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(DELETE_KEPT), "{text}");
        assert!(text.contains("ファイルが使用中です"), "{text}");
        assert!(!text.contains("[[argos-deleted]]"), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
        assert!(!text.contains("完全に削除しました"), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(!record.recycled);
        assert!(!record.permanent);
        assert!(!record.unconfirmed);
    }

    #[test]
    fn a_missing_file_is_not_called_already_recycled() {
        let _hold = Hold::new();
        set_test_recycle(true);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        fs::remove_file(dir.join("下書き.docx")).unwrap();
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("ファイルが見つかりません"), "{text}");
        assert!(!text.contains(ALREADY_RECYCLED), "{text}");
        assert!(!text.contains(ALREADY_PERMANENT), "{text}");
        assert!(test_recycle_calls().is_empty());
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(!record.recycled);
        assert!(!record.permanent);
    }

    #[test]
    fn a_missing_recycle_hook_does_not_touch_the_file() {
        let _hold = Hold::new();
        clear_test_recycle();
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(RECYCLE_LEFT_AS_IS), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        assert!(test_recycle_calls().is_empty());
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
        assert!(sys.contains("確認なしで完全に削除します"), "{sys}");
        assert!(sys.contains("ごみ箱に移します"), "{sys}");
        assert!(!sys.contains("完全には削除しません"), "{sys}");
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
        assert!(schema.contains("確認なしで完全に削除する"), "{schema}");
        assert!(schema.contains("Argos のフォルダ"), "{schema}");
        assert!(!schema.contains("完全には削除しない"), "{schema}");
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
                "削除しました。ごみ箱に移しました: 契約.docx\n[[argos-deleted]]\t契約.docx"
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
