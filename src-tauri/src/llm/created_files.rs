//! Files Argos saved in one chat, and the tools that show or delete them.
//!
//! `show_output_files` chooses which of this send's files become cards.
//! `delete_output_file` moves a file to the Windows Recycle Bin. The allowlist
//! is only files this chat created. A path, a user's original file, a file from
//! another chat, and anything else is refused. A file that cannot be recycled
//! is left in place. Argos never deletes permanently.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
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
ユーザーに見せるファイルは show_output_files の names に入れてください。指定しないときは、この送信でできたファイルをすべてカードにします。カードに出さないファイルの名前は、その結果に残します。不要なファイルは delete_output_file でごみ箱に移します。完全には削除しません。ごみ箱に入れられないときは、ファイルを残します。移せるのは、この会話で作ったファイルだけです。ユーザーの元のファイルや、別の会話のファイルは削除しません。削除したファイル名は回答に書いてください。";

/// `FOF_ALLOWUNDO`. Ask the shell to keep an undo path, which for a delete is the Recycle Bin.
pub const FOF_ALLOWUNDO: u32 = 0x0040;
/// `FOFX_RECYCLEONDELETE`. Ask the shell to recycle instead of erasing.
pub const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;
/// `FOF_WANTNUKEWARNING`. Extra warning if Windows would erase the file.
/// The copy-and-restore guard still puts the file back if it disappears.
pub const FOF_WANTNUKEWARNING: u32 = 0x0000_4000;
/// `TSF_DELETE_RECYCLE_IF_POSSIBLE`. A request to recycle if the shell can.
/// The shell decides after PreDeleteItem, so a missing flag cancels that delete
/// and a private copy is restored if the file still disappears.
pub const TSF_DELETE_RECYCLE_IF_POSSIBLE: u32 = 0x80;
pub const FOF_NOCONFIRMATION: u32 = 0x0010;
pub const FOF_SILENT: u32 = 0x0004;
pub const FOF_NOERRORUI: u32 = 0x0400;

pub const RECYCLE_LEFT_AS_IS: &str =
    "ごみ箱に移せなかったため、ファイルはそのまま残しています。";
pub const DELETE_KEPT: &str = "削除していません。ファイルはそのまま残しています。";
pub const NOT_RECYCLABLE: &str =
    "ごみ箱に入れられないため削除していません。ファイルはそのまま残しています。";

pub fn hold_kept_message(path: &Path) -> String {
    format!(
        "ごみ箱に入れられず、元の場所へ戻せませんでした。控えは {} に残しています。",
        path.display()
    )
}
pub const UNCONFIRMED_DELETE: &str = "削除しました（ごみ箱に入ったかは確認できませんでした）";
pub const ALREADY_RECYCLED: &str = "すでにごみ箱に移しています。";
pub const ALREADY_UNCONFIRMED: &str =
    "すでに削除しています（ごみ箱に入ったかは確認できませんでした）。";
pub const LINK_LEFT_AS_IS: &str = "リンク先は削除しません。ファイルはそのまま残しています。";

/// Flags for IFileOperation. Recycle with undo, and warn if Windows would erase
/// the file. The progress sink still cancels a delete that is not a recycle,
/// and a private copy is restored if the file disappears without one.
pub const fn safe_recycle_flags() -> u32 {
    FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING
}

/// PreDeleteItem should cancel when the shell is not going to recycle.
/// Microsoft documents that an error from PreDeleteItem cancels that delete.
pub fn refuse_permanent_delete(dw_flags: u32) -> bool {
    dw_flags & TSF_DELETE_RECYCLE_IF_POSSIBLE == 0
}

/// What PostDeleteItem reported, combined with whether the file is gone and
/// whether the user skipped or cancelled the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteReport {
    /// hrDelete succeeded and psiNewlyCreated was non-null.
    Recycled,
    /// The file is gone, but the sink did not record a recycle.
    RemovedUnconfirmed,
    /// Skip, Cancel, or the file is still in place.
    Kept,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostDeleteNote {
    pub flags: u32,
    pub hr_succeeded: bool,
    pub newly_created: bool,
}

pub fn recycle_was_confirmed(note: PostDeleteNote) -> bool {
    note.hr_succeeded && note.newly_created
}

/// The sink is the source of truth. "Moved to the Recycle Bin" is reported only
/// when PostDeleteItem saw a new item and a successful hrDelete.
pub fn deletion_report(
    saw_post: bool,
    hr_succeeded: bool,
    newly_created: bool,
    aborted: bool,
    file_gone: bool,
) -> DeleteReport {
    if aborted || !file_gone {
        return DeleteReport::Kept;
    }
    if saw_post && hr_succeeded && newly_created {
        return DeleteReport::Recycled;
    }
    DeleteReport::RemovedUnconfirmed
}

/// `COPYENGINE_E_USER_CANCELLED`, `ERROR_CANCELLED`, and `E_ABORT`.
pub fn hresult_code_is_cancel(code: u32) -> bool {
    code == 0x8007_04C7 || code == 0x8000_4004 || code == 0x8027_0000
}

/// A visible, non-minimized window can own the delete dialog.
/// A hidden tray window or a minimized window would hide the dialog.
pub fn owner_hwnd_if_usable(
    stored: isize,
    is_window: bool,
    is_visible: bool,
    is_iconic: bool,
) -> Option<isize> {
    if stored == 0 || !is_window || !is_visible || is_iconic {
        None
    } else {
        Some(stored)
    }
}

/// After the delete thread panics, look at the file before saying it was left in place.
pub fn facts_after_thread_panic(file_gone: bool) -> Result<DeleteFacts, &'static str> {
    if file_gone {
        Ok(DeleteFacts {
            aborted: false,
            saw_post: false,
            hr_succeeded: false,
            newly_created: false,
            not_recyclable: false,
            post_flags: 0,
            fail_restore: false,
        })
    } else {
        Err(RECYCLE_LEFT_AS_IS)
    }
}

pub fn kept_message(aborted: bool) -> &'static str {
    if aborted {
        DELETE_KEPT
    } else {
        RECYCLE_LEFT_AS_IS
    }
}

static DELETE_OWNER: AtomicIsize = AtomicIsize::new(0);

/// Remember the main Argos window so a delete dialog is owned by it.
pub fn set_delete_owner_hwnd(hwnd: isize) {
    if hwnd != 0 {
        DELETE_OWNER.store(hwnd, Ordering::Relaxed);
    }
}

fn delete_owner_hwnd() -> Option<isize> {
    let stored = DELETE_OWNER.load(Ordering::Relaxed);
    let (is_window, is_visible, is_iconic) = owner_window_flags(stored);
    owner_hwnd_if_usable(stored, is_window, is_visible, is_iconic)
}

#[cfg(test)]
fn clear_delete_owner_hwnd() {
    DELETE_OWNER.store(0, Ordering::Relaxed);
}

fn owner_window_flags(hwnd: isize) -> (bool, bool, bool) {
    if hwnd == 0 {
        return (false, false, false);
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindow, IsWindowVisible};
        let handle = HWND(hwnd as *mut core::ffi::c_void);
        let is_window = unsafe { IsWindow(Some(handle)).as_bool() };
        if !is_window {
            return (false, false, false);
        }
        let visible = unsafe { IsWindowVisible(handle).as_bool() };
        let iconic = unsafe { IsIconic(handle).as_bool() };
        return (true, visible, iconic);
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        (true, true, false)
    }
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
            "description": "この会話で作ったファイルをごみ箱に移す。完全には削除しない。ごみ箱に入れられないときは削除せず、ファイルを残す。filename または names でファイル名を渡す。パス、ユーザーの元のファイル、別の会話のファイル、この会話で作っていないファイルは拒否する。削除したファイル名は結果と回答に書く。削除したファイルはカードに出さない。",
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
    let mut unconfirmed = Vec::new();
    let mut refused = Vec::new();
    for raw in requested {
        match delete_one(db, data_dir, thread_id, &raw) {
            Ok(Gone::Recycled(name)) => recycled.push(name),
            Ok(Gone::Unconfirmed(name)) => unconfirmed.push(name),
            Err(message) => {
                refused.push(format!("削除していません（{}）: {message}", one_line(&raw)))
            }
        }
    }
    delete_result(&recycled, &unconfirmed, &refused)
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
    unconfirmed: &[String],
    refused: &[String],
) -> String {
    let mut lines = Vec::new();
    push_removed(
        &mut lines,
        recycled,
        "削除しました。ごみ箱に移しました",
    );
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
    // Column value 2 is an old permanent-delete mark. Treat it like an
    // unconfirmed removal so a later reply does not claim a permanent delete.
    if record.permanent || record.unconfirmed {
        return Err(ALREADY_UNCONFIRMED.into());
    }
    if record.recycled {
        return Err(ALREADY_RECYCLED.into());
    }
    let path = match output_file_for_delete(data_dir, &name) {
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
    let report = recycle_path(data_dir, &path)?;
    let flag = match report {
        DeleteReport::Recycled => 1,
        DeleteReport::RemovedUnconfirmed => 3,
        DeleteReport::Kept => return Err(DELETE_KEPT.into()),
    };
    // The file is already gone. A failed record update still reports the
    // outcome, and the card is hidden from the tool result.
    let _ = db.mark_created_file_removed(thread_id, &record.name, flag);
    let name = record.name;
    Ok(match report {
        DeleteReport::Recycled => Gone::Recycled(name),
        DeleteReport::RemovedUnconfirmed => Gone::Unconfirmed(name),
        DeleteReport::Kept => return Err(DELETE_KEPT.into()),
    })
}

enum Gone {
    Recycled(String),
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

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct HoldMeta {
    status: String,
    original: String,
    size: u64,
    mtime_secs: i64,
    /// `PostDeleteItem` dwFlags. Written when a recycle is confirmed, before the copy is removed.
    #[serde(default)]
    post_flags: u32,
}

struct HoldCopy {
    bin: PathBuf,
    meta: PathBuf,
}

fn hold_root(data_dir: &Path) -> PathBuf {
    data_dir.join("delete-hold")
}

fn park_for_delete(data_dir: &Path, source: &Path) -> Result<HoldCopy, String> {
    let root = hold_root(data_dir);
    std::fs::create_dir_all(&root).map_err(|err| format!("控えのフォルダを作れませんでした（{err}）。"))?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let bin = root.join(format!("{id}.bin"));
    let meta_path = root.join(format!("{id}.meta"));
    let part = root.join(format!("{id}.bin.part"));
    let bytes = std::fs::read(source).map_err(|err| format!("控えを読めませんでした（{err}）。"))?;
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&part)
            .map_err(|err| format!("控えを書けませんでした（{err}）。"))?;
        file.write_all(&bytes)
            .map_err(|err| format!("控えを書けませんでした（{err}）。"))?;
        if let Ok(src) = std::fs::symlink_metadata(source) {
            if let Ok(modified) = src.modified() {
                let _ = file.set_modified(modified);
            }
        }
        let _ = file.sync_all();
    }
    std::fs::rename(&part, &bin).map_err(|err| format!("控えを確定できませんでした（{err}）。"))?;
    let mtime_secs = file_stamp(source).map(|stamp| stamp.mtime_secs).unwrap_or(0);
        write_meta_atomic(
        &meta_path,
        &HoldMeta {
            status: "pending".into(),
            original: source.to_string_lossy().into_owned(),
            size: bytes.len() as u64,
            mtime_secs,
            post_flags: 0,
        },
    )?;
    Ok(HoldCopy { bin, meta: meta_path })
}

fn write_meta_atomic(path: &Path, meta: &HoldMeta) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("hold.meta");
    let tmp = path.with_file_name(format!("{name}.part"));
    let text = serde_json::to_string(meta).map_err(|err| format!("控えの記録を書けませんでした（{err}）。"))?;
    std::fs::write(&tmp, text).map_err(|err| format!("控えの記録を書けませんでした（{err}）。"))?;
    std::fs::rename(&tmp, path).map_err(|err| format!("控えの記録を確定できませんでした（{err}）。"))?;
    Ok(())
}

fn read_meta(path: &Path) -> Option<HoldMeta> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn mark_hold_status(meta_path: &Path, status: &str, post_flags: u32) -> Result<(), String> {
    let mut meta = read_meta(meta_path).ok_or_else(|| "控えの記録がありません。".to_string())?;
    meta.status = status.to_string();
    meta.post_flags = post_flags;
    write_meta_atomic(meta_path, &meta)
}

fn discard_hold(hold: &HoldCopy) {
    let _ = std::fs::remove_file(&hold.bin);
    let _ = std::fs::remove_file(&hold.meta);
}

fn restore_from_hold(original: &Path, hold: &HoldCopy) -> Result<(), String> {
    if std::fs::symlink_metadata(original).is_ok() {
        return Ok(());
    }
    let bytes = std::fs::read(&hold.bin).map_err(|err| format!("控えを読めませんでした（{err}）。"))?;
    let parent = original
        .parent()
        .ok_or_else(|| "元の場所が分かりません。".to_string())?;
    let file_name = original
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let tmp = parent.join(format!(".{file_name}.argos-restore"));
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)
            .map_err(|err| format!("元の場所へ書けませんでした（{err}）。"))?;
        file.write_all(&bytes)
            .map_err(|err| format!("元の場所へ書けませんでした（{err}）。"))?;
        if let Some(meta) = read_meta(&hold.meta) {
            if let Some(modified) = system_time_from_secs(meta.mtime_secs) {
                let _ = file.set_modified(modified);
            }
        }
        let _ = file.sync_all();
    }
    if let Err(err) = std::fs::rename(&tmp, original) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("元の場所へ戻せませんでした（{err}）。"));
    }
    let restored = std::fs::read(original).map_err(|err| format!("戻したファイルを読めませんでした（{err}）。"))?;
    if restored != bytes {
        let _ = std::fs::remove_file(original);
        return Err("戻したファイルの内容が控えと違います。".into());
    }
    Ok(())
}

fn system_time_from_secs(secs: i64) -> Option<std::time::SystemTime> {
    if secs < 0 {
        return None;
    }
    std::time::SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(secs as u64))
}

/// Finish interrupted deletes. A holding copy is removed only after the original
/// is back, or when a confirmed recycle was already recorded. A lone copy is kept.
pub fn recover_delete_holds(data_dir: &Path) {
    let root = hold_root(data_dir);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let names: Vec<_> = entries.filter_map(|entry| entry.ok().map(|item| item.file_name())).collect();
    for name in &names {
        let text = name.to_string_lossy();
        if text.ends_with(".bin.part") || text.ends_with(".meta.part") {
            let _ = std::fs::remove_file(root.join(name));
        }
    }
    for name in &names {
        let text = name.to_string_lossy();
        if !text.ends_with(".meta") || text.ends_with(".meta.part") {
            continue;
        }
        let meta_path = root.join(name);
        let Some(meta) = read_meta(&meta_path) else {
            continue;
        };
        let bin = meta_path.with_extension("bin");
        let original = PathBuf::from(&meta.original);
        let hold = HoldCopy {
            bin: bin.clone(),
            meta: meta_path.clone(),
        };
        if meta.status == "recycled" {
            discard_hold(&hold);
            continue;
        }
        if std::fs::symlink_metadata(&original).is_ok() {
            discard_hold(&hold);
            continue;
        }
        if !bin.is_file() {
            continue;
        }
        if restore_from_hold(&original, &hold).is_ok() {
            discard_hold(&hold);
        }
    }
}

fn recycle_path(data_dir: &Path, path: &Path) -> Result<DeleteReport, String> {
    let hold = park_for_delete(data_dir, path)?;
    let facts = {
        let mut slot = recycle_slot().lock().unwrap_or_else(|err| err.into_inner());
        if let Some(test) = slot.as_mut() {
            if !test.bin_available {
                drop(slot);
                if std::fs::symlink_metadata(path).is_ok() {
                    discard_hold(&hold);
                }
                return Err(RECYCLE_LEFT_AS_IS.into());
            }
            test.calls.push(path.to_path_buf());
            if test.removes_file {
                let _ = std::fs::remove_file(path);
            }
            Some(DeleteFacts {
                aborted: test.aborted,
                saw_post: test.saw_post,
                hr_succeeded: test.hr_succeeded,
                newly_created: test.newly_created,
                not_recyclable: test.not_recyclable,
                post_flags: test.post_flags,
                fail_restore: test.fail_restore,
            })
        } else {
            None
        }
    };
    let facts = match facts {
        Some(facts) => facts,
        None => match native_recycle(path) {
            Ok(facts) => facts,
            Err(NativeFail::Panic) | Err(NativeFail::Error) => {
                if std::fs::symlink_metadata(path).is_err() {
                    return restore_unconfirmed(path, &hold, false);
                }
                discard_hold(&hold);
                return Err(RECYCLE_LEFT_AS_IS.into());
            }
        },
    };
    settle_hold(path, &hold, &facts)
}

fn settle_hold(path: &Path, hold: &HoldCopy, facts: &DeleteFacts) -> Result<DeleteReport, String> {
    let file_gone = std::fs::symlink_metadata(path).is_err();
    let confirmed = file_gone
        && deletion_report(
            facts.saw_post,
            facts.hr_succeeded,
            facts.newly_created,
            false,
            true,
        ) == DeleteReport::Recycled;
    if confirmed {
        let _ = mark_hold_status(&hold.meta, "recycled", facts.post_flags);
        discard_hold(hold);
        return Ok(DeleteReport::Recycled);
    }
    if !file_gone {
        discard_hold(hold);
        if facts.not_recyclable {
            return Err(NOT_RECYCLABLE.into());
        }
        return match deletion_report(
            facts.saw_post,
            facts.hr_succeeded,
            facts.newly_created,
            facts.aborted,
            false,
        ) {
            DeleteReport::Kept => Err(kept_message(facts.aborted).into()),
            DeleteReport::Recycled | DeleteReport::RemovedUnconfirmed => Err(NOT_RECYCLABLE.into()),
        };
    }
    restore_unconfirmed(path, hold, facts.fail_restore)
}

fn restore_unconfirmed(path: &Path, hold: &HoldCopy, fail_restore: bool) -> Result<DeleteReport, String> {
    if fail_restore {
        return Err(hold_kept_message(&hold.bin));
    }
    match restore_from_hold(path, hold) {
        Ok(()) => {
            discard_hold(hold);
            Err(NOT_RECYCLABLE.into())
        }
        Err(_) => Err(hold_kept_message(&hold.bin)),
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
    not_recyclable: bool,
    post_flags: u32,
    fail_restore: bool,
}

struct RecycleSlot {
    bin_available: bool,
    removes_file: bool,
    aborted: bool,
    saw_post: bool,
    hr_succeeded: bool,
    newly_created: bool,
    not_recyclable: bool,
    post_flags: u32,
    fail_restore: bool,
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
fn set_test_recycle(bin_available: bool, removes_file: bool) {
    set_test_delete(
        bin_available,
        removes_file,
        false,
        removes_file,
        removes_file,
        removes_file,
        false,
    );
}

#[cfg(test)]
fn set_test_delete(
    bin_available: bool,
    removes_file: bool,
    aborted: bool,
    saw_post: bool,
    hr_succeeded: bool,
    newly_created: bool,
    not_recyclable: bool,
) {
    *recycle_slot().lock().unwrap_or_else(|err| err.into_inner()) = Some(RecycleSlot {
        bin_available,
        removes_file,
        aborted,
        saw_post,
        hr_succeeded,
        newly_created,
        not_recyclable,
        post_flags: 0,
        fail_restore: false,
        calls: Vec::new(),
    });
}

#[cfg(test)]
fn enable_fail_restore() {
    if let Some(slot) = recycle_slot()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .as_mut()
    {
        slot.fail_restore = true;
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

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn native_recycle(path: &Path) -> Result<DeleteFacts, NativeFail> {
    // Unit tests must not reach the real Recycle Bin when the hook is unset.
    #[cfg(test)]
    {
        let _ = path;
        return Err(NativeFail::Error);
    }
    #[cfg(not(test))]
    {
        let path = path.to_path_buf();
        let owner = delete_owner_hwnd();
        let join = match std::thread::Builder::new()
            .name("argos-file-delete".into())
            .spawn(move || sta_delete(&path, owner))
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
fn sta_delete(path: &Path, owner: Option<isize>) -> Result<DeleteFacts, String> {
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
    // S_OK means this thread initialized COM. S_FALSE means it was already
    // initialized, and uninitializing would release someone else's apartment.
    let _release = if hr.0 == 0 { Some(ReleaseCom) } else { None };
    delete_on_sta(path, owner)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn delete_on_sta(path: &Path, owner: Option<isize>) -> Result<DeleteFacts, String> {
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Arc;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IShellItem,
        SHCreateItemFromParsingName, FOFX_RECYCLEONDELETE as WIN_RECYCLE,
        FOF_ALLOWUNDO as WIN_UNDO, FOF_WANTNUKEWARNING as WIN_NUKE,
        TSF_DELETE_RECYCLE_IF_POSSIBLE as WIN_RECYCLE_FLAG, FILEOPERATION_FLAGS,
    };

    const _: () = assert!(WIN_UNDO.0 == FOF_ALLOWUNDO);
    const _: () = assert!(WIN_RECYCLE.0 == FOFX_RECYCLEONDELETE);
    const _: () = assert!(WIN_NUKE.0 == FOF_WANTNUKEWARNING);
    const _: () = assert!(WIN_RECYCLE_FLAG.0 == TSF_DELETE_RECYCLE_IF_POSSIBLE as i32);
    const _: () = assert!(safe_recycle_flags() & FOF_ALLOWUNDO == FOF_ALLOWUNDO);
    const _: () = assert!(safe_recycle_flags() & FOF_WANTNUKEWARNING == FOF_WANTNUKEWARNING);
    const _: () = assert!(safe_recycle_flags() & FOF_NOCONFIRMATION == 0);
    const _: () = assert!(safe_recycle_flags() & FOF_SILENT == 0);
    const _: () = assert!(safe_recycle_flags() & FOF_NOERRORUI == 0);

    if !recycle_bin_available(path) {
        return Err(RECYCLE_LEFT_AS_IS.into());
    }
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let item: IShellItem =
        unsafe { SHCreateItemFromParsingName(PCWSTR::from_raw(wide.as_ptr()), None) }
            .map_err(|_| RECYCLE_LEFT_AS_IS.to_string())?;
    let operation: IFileOperation =
        unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| RECYCLE_LEFT_AS_IS.to_string())?;
    unsafe { operation.SetOperationFlags(FILEOPERATION_FLAGS(safe_recycle_flags())) }
        .map_err(|_| RECYCLE_LEFT_AS_IS.to_string())?;
    if let Some(bits) = owner {
        let hwnd = HWND(bits as *mut core::ffi::c_void);
        let _ = unsafe { operation.SetOwnerWindow(hwnd) };
    }
    let watch = Arc::new(WatchState::default());
    let sink = progress_sink(watch.clone());
    unsafe { operation.DeleteItem(&item, &sink) }.map_err(|_| RECYCLE_LEFT_AS_IS.to_string())?;
    let performed = unsafe { operation.PerformOperations() };
    let aborted_flag = unsafe { operation.GetAnyOperationsAborted() }
        .map(|flag| flag.as_bool())
        .unwrap_or(false);
    let cancelled = performed
        .as_ref()
        .err()
        .is_some_and(hresult_is_cancel);
    Ok(DeleteFacts {
        aborted: aborted_flag || cancelled,
        saw_post: watch.saw.load(Ordering::Relaxed),
        hr_succeeded: watch.hr_ok.load(Ordering::Relaxed),
        newly_created: watch.newly.load(Ordering::Relaxed),
        not_recyclable: watch.refused_permanent.load(Ordering::Relaxed),
        post_flags: watch.post_flags.load(Ordering::Relaxed),
        fail_restore: false,
    })
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn hresult_is_cancel(err: &windows::core::Error) -> bool {
    use windows::Win32::UI::Shell::COPYENGINE_E_USER_CANCELLED;
    const _: () = assert!(COPYENGINE_E_USER_CANCELLED.0 as u32 == 0x8027_0000);
    hresult_code_is_cancel(err.code().0 as u32)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
#[derive(Default)]
struct WatchState {
    saw: std::sync::atomic::AtomicBool,
    hr_ok: std::sync::atomic::AtomicBool,
    newly: std::sync::atomic::AtomicBool,
    refused_permanent: std::sync::atomic::AtomicBool,
    post_flags: std::sync::atomic::AtomicU32,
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
    this: *mut core::ffi::c_void,
    flags: u32,
    _item: *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    if refuse_permanent_delete(flags) {
        let sink = unsafe { &*(this as *const DeleteSink) };
        sink.state
            .refused_permanent
            .store(true, Ordering::Relaxed);
        // An error from PreDeleteItem cancels this delete before the file is removed.
        return windows::core::HRESULT(0x8027_0000u32 as i32);
    }
    windows::core::HRESULT(0)
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
unsafe extern "system" fn sink_post_delete(
    this: *mut core::ffi::c_void,
    flags: u32,
    _item: *mut core::ffi::c_void,
    hr: windows::core::HRESULT,
    created: *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    let sink = unsafe { &*(this as *const DeleteSink) };
    let note = PostDeleteNote {
        flags,
        hr_succeeded: hr.is_ok(),
        newly_created: !created.is_null(),
    };
    sink.state.saw.store(true, Ordering::Relaxed);
    sink.state.hr_ok.store(note.hr_succeeded, Ordering::Relaxed);
    sink.state.newly.store(note.newly_created, Ordering::Relaxed);
    sink.state.post_flags.store(note.flags, Ordering::Relaxed);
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

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn recycle_bin_available(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};

    let Some(root) = drive_root(path) else {
        return false;
    };
    let mut wide: Vec<u16> = std::ffi::OsStr::new(&root).encode_wide().collect();
    wide.push(0);
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    unsafe { SHQueryRecycleBinW(PCWSTR::from_raw(wide.as_ptr()), &mut info) }.is_ok()
}

fn drive_root(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let mut chars = text.chars();
    let letter = chars.next()?;
    if !letter.is_ascii_alphabetic() || chars.next() != Some(':') {
        return None;
    }
    Some(format!("{letter}:\\"))
}

#[cfg(not(windows))]
fn native_recycle(_path: &Path) -> Result<DeleteFacts, NativeFail> {
    Err(NativeFail::Error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::{Path, PathBuf};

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

    fn hold_names(data_dir: &Path) -> Vec<String> {
        let Ok(entries) = fs::read_dir(data_dir.join("delete-hold")) else {
            return Vec::new();
        };
        let mut names: Vec<_> = entries
            .filter_map(|entry| entry.ok().and_then(|entry| entry.file_name().into_string().ok()))
            .collect();
        names.sort();
        names
    }

    fn write_hold(dir: &Path, id: &str, status: &str, original: &Path, bytes: &[u8]) {
        fs::write(dir.join(format!("{id}.bin")), bytes).unwrap();
        let meta = HoldMeta {
            status: status.into(),
            original: original.to_string_lossy().into_owned(),
            size: bytes.len() as u64,
            mtime_secs: 0,
            post_flags: 0,
        };
        write_meta_atomic(&dir.join(format!("{id}.meta")), &meta).unwrap();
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
        set_test_recycle(true, true);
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
        set_test_recycle(true, true);
        let again = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "契約.docx"}));
        assert!(again.contains(ALREADY_RECYCLED), "{again}");
        assert!(!again.contains("この会話で作ったファイルではありません"), "{again}");
        assert!(
            test_recycle_calls().is_empty(),
            "a file already in the recycle bin is not sent again"
        );
    }

    #[test]
    fn a_missing_recycle_bin_leaves_the_file_and_does_not_call_the_shell() {
        let _hold = Hold::new();
        set_test_recycle(false, true);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(RECYCLE_LEFT_AS_IS), "{text}");
        assert!(text.contains("削除していません"), "{text}");
        assert!(!text.contains("削除しました"), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(!record.recycled);
        assert!(test_recycle_calls().is_empty());
    }

    #[test]
    fn a_recycle_that_leaves_the_file_is_not_reported_as_moved() {
        let _hold = Hold::new();
        set_test_recycle(true, false);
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
        set_test_recycle(true, true);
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
        set_test_recycle(true, true);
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
        set_test_recycle(true, true);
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
    fn recycle_flags_require_the_bin_and_refuse_a_quiet_permanent_delete() {
        let flags = safe_recycle_flags();
        assert_eq!(flags & FOF_ALLOWUNDO, FOF_ALLOWUNDO);
        assert_eq!(flags & FOFX_RECYCLEONDELETE, FOFX_RECYCLEONDELETE);
        assert_eq!(flags & FOF_WANTNUKEWARNING, FOF_WANTNUKEWARNING);
        assert!(refuse_permanent_delete(0));
        assert!(refuse_permanent_delete(FOFX_RECYCLEONDELETE));
        assert!(!refuse_permanent_delete(TSF_DELETE_RECYCLE_IF_POSSIBLE));
        assert!(!refuse_permanent_delete(
            TSF_DELETE_RECYCLE_IF_POSSIBLE | 0x200
        ));
        assert_eq!(flags & FOF_NOCONFIRMATION, 0);
        assert_eq!(flags & FOF_SILENT, 0);
        assert_eq!(flags & FOF_NOERRORUI, 0);
        assert_eq!(drive_root(Path::new(r"C:\output\契約.docx")).as_deref(), Some(r"C:\"));
        assert!(drive_root(Path::new("output/契約.docx")).is_none());
    }

    #[test]
    fn sink_result_reports_a_recycle_only_when_a_new_item_was_created() {
        let report = |saw, hr, newly, aborted, gone| deletion_report(saw, hr, newly, aborted, gone);
        assert_eq!(report(true, true, true, false, true), DeleteReport::Recycled);
        assert_eq!(
            report(true, true, false, false, true),
            DeleteReport::RemovedUnconfirmed
        );
        assert_eq!(
            report(true, false, false, false, true),
            DeleteReport::RemovedUnconfirmed
        );
        assert_eq!(
            report(false, false, false, false, true),
            DeleteReport::RemovedUnconfirmed
        );
        assert_eq!(report(true, true, true, true, true), DeleteReport::Kept);
        assert_eq!(report(true, true, true, false, false), DeleteReport::Kept);
        assert!(!UNCONFIRMED_DELETE.contains("完全に削除"));
        assert!(UNCONFIRMED_DELETE.contains("ごみ箱に入ったかは確認できませんでした"));
        let recycled = PostDeleteNote {
            flags: TSF_DELETE_RECYCLE_IF_POSSIBLE,
            hr_succeeded: true,
            newly_created: true,
        };
        assert!(recycle_was_confirmed(recycled));
        assert_eq!(recycled.flags, TSF_DELETE_RECYCLE_IF_POSSIBLE);
        assert!(!recycle_was_confirmed(PostDeleteNote {
            flags: 0,
            hr_succeeded: true,
            newly_created: false,
        }));
        assert!(hresult_code_is_cancel(0x8027_0000));
        assert!(hresult_code_is_cancel(0x8007_04C7));
        assert!(hresult_code_is_cancel(0x8000_4004));
        assert!(!hresult_code_is_cancel(0x8000_4005));
        assert_eq!(owner_hwnd_if_usable(0x1200, true, false, false), None);
        assert_eq!(owner_hwnd_if_usable(0x1200, false, true, false), None);
        assert_eq!(owner_hwnd_if_usable(0x1200, true, true, true), None);
        assert_eq!(owner_hwnd_if_usable(0, true, true, false), None);
        assert_eq!(owner_hwnd_if_usable(0x1200, true, true, false), Some(0x1200));
        let panicked = facts_after_thread_panic(true).unwrap();
        assert_eq!(
            deletion_report(
                panicked.saw_post,
                panicked.hr_succeeded,
                panicked.newly_created,
                panicked.aborted,
                true,
            ),
            DeleteReport::RemovedUnconfirmed
        );
        assert!(matches!(
            facts_after_thread_panic(false),
            Err(RECYCLE_LEFT_AS_IS)
        ));
        assert_eq!(kept_message(true), DELETE_KEPT);
        assert_eq!(kept_message(false), RECYCLE_LEFT_AS_IS);
        assert!(NOT_RECYCLABLE.contains("ごみ箱に入れられないため削除していません"));
        assert!(NOT_RECYCLABLE.contains("ファイルはそのまま残しています"));
        assert!(!NOT_RECYCLABLE.contains("完全に削除"));
    }

    #[test]
    fn a_cancelled_delete_keeps_the_file() {
        let _hold = Hold::new();
        set_test_delete(true, false, true, true, false, false, false);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(DELETE_KEPT), "{text}");
        assert!(text.contains("下書き.docx"), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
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
    fn an_unconfirmed_removal_is_restored_and_kept() {
        let _hold = Hold::new();
        set_test_delete(true, true, false, true, true, false, false);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft-body").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(NOT_RECYCLABLE), "{text}");
        assert!(!text.contains("[[argos-deleted]]"), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
        assert!(!text.contains("完全に削除"), "{text}");
        assert_eq!(fs::read(dir.join("下書き.docx")).unwrap(), b"draft-body");
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(!record.unconfirmed);
        assert!(!record.permanent);
        assert!(!record.recycled);
        assert!(hold_names(&tmp.0).is_empty(), "{:?}", hold_names(&tmp.0));
    }

    #[test]
    fn a_file_that_cannot_be_recycled_is_left_in_place() {
        let _hold = Hold::new();
        set_test_delete(true, false, true, true, false, false, true);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains(NOT_RECYCLABLE), "{text}");
        assert!(!text.contains("[[argos-deleted]]"), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
        assert!(!text.contains("完全に削除"), "{text}");
        assert!(dir.join("下書き.docx").is_file());
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(!record.recycled);
        assert!(!record.unconfirmed);
        assert!(!record.permanent);
    }

    #[test]
    fn a_failed_restore_keeps_the_holding_copy() {
        let _hold = Hold::new();
        set_test_delete(true, true, false, false, false, false, true);
        enable_fail_restore();
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft-body").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("元の場所へ戻せませんでした"), "{text}");
        assert!(text.contains("控えは"), "{text}");
        assert!(!text.contains("ごみ箱に移しました"), "{text}");
        assert!(!text.contains("[[argos-deleted]]"), "{text}");
        assert!(!dir.join("下書き.docx").exists());
        let copies: Vec<_> = hold_names(&tmp.0)
            .into_iter()
            .filter(|name| name.ends_with(".bin"))
            .collect();
        assert_eq!(copies.len(), 1, "{:?}", hold_names(&tmp.0));
        let saved = fs::read(tmp.0.join("delete-hold").join(&copies[0])).unwrap();
        assert_eq!(saved, b"draft-body");
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(!record.recycled);
        assert!(!record.unconfirmed);
    }

    #[test]
    fn a_confirmed_recycle_discards_the_holding_copy() {
        let _hold = Hold::new();
        set_test_recycle(true, true);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("契約.docx"), b"made-here").unwrap();
        track_written(&db, &thread, &dir, "契約.docx");
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "契約.docx"}));
        assert!(text.contains("ごみ箱に移しました"), "{text}");
        assert!(!dir.join("契約.docx").exists());
        assert!(hold_names(&tmp.0).is_empty(), "{:?}", hold_names(&tmp.0));
        assert!(db
            .created_file_record(&thread, "契約.docx")
            .unwrap()
            .unwrap()
            .recycled);
    }

    #[test]
    fn a_confirmed_recycle_records_post_delete_flags_before_cleanup() {
        let (tmp, _db, _thread, _other, dir) = setup();
        let hold = tmp.0.join("delete-hold");
        fs::create_dir_all(&hold).unwrap();
        write_hold(&hold, "flags", "pending", &dir.join("契約.docx"), b"body");
        mark_hold_status(
            &hold.join("flags.meta"),
            "recycled",
            TSF_DELETE_RECYCLE_IF_POSSIBLE,
        )
        .unwrap();
        let meta = read_meta(&hold.join("flags.meta")).unwrap();
        assert_eq!(meta.status, "recycled");
        assert_eq!(meta.post_flags, TSF_DELETE_RECYCLE_IF_POSSIBLE);
        recover_delete_holds(&tmp.0);
        assert!(!hold.join("flags.bin").exists());
    }

    #[test]
    fn a_missing_file_is_not_called_already_recycled() {
        let _hold = Hold::new();
        set_test_recycle(true, true);
        let (tmp, db, thread, _other, dir) = setup();
        fs::write(dir.join("下書き.docx"), b"draft").unwrap();
        track_written(&db, &thread, &dir, "下書き.docx");
        fs::remove_file(dir.join("下書き.docx")).unwrap();
        let text = exec_delete(&db, &tmp.0, &thread, &json!({"filename": "下書き.docx"}));
        assert!(text.contains("ファイルが見つかりません"), "{text}");
        assert!(!text.contains(ALREADY_RECYCLED), "{text}");
        assert!(test_recycle_calls().is_empty());
        let record = db.created_file_record(&thread, "下書き.docx").unwrap().unwrap();
        assert!(!record.recycled);
    }

    #[test]
    fn startup_cleanup_restores_or_drops_only_safe_copies() {
        let (tmp, _db, _thread, _other, dir) = setup();
        let hold = tmp.0.join("delete-hold");
        fs::create_dir_all(&hold).unwrap();
        fs::write(dir.join("残っている.docx"), b"still").unwrap();
        write_hold(&hold, "keep-original", "pending", &dir.join("残っている.docx"), b"old");
        write_hold(&hold, "needs-restore", "pending", &dir.join("消えた.docx"), b"saved");
        write_hold(&hold, "was-recycled", "recycled", &dir.join("ごみ箱.docx"), b"gone");
        fs::write(hold.join("orphan.bin"), b"only-copy").unwrap();
        recover_delete_holds(&tmp.0);
        assert_eq!(fs::read(dir.join("残っている.docx")).unwrap(), b"still");
        assert_eq!(fs::read(dir.join("消えた.docx")).unwrap(), b"saved");
        assert!(!dir.join("ごみ箱.docx").exists());
        assert!(!hold.join("keep-original.bin").exists());
        assert!(!hold.join("needs-restore.bin").exists());
        assert!(!hold.join("was-recycled.bin").exists());
        assert_eq!(fs::read(hold.join("orphan.bin")).unwrap(), b"only-copy");
        recover_delete_holds(&tmp.0);
        assert_eq!(fs::read(dir.join("消えた.docx")).unwrap(), b"saved");
        assert_eq!(fs::read(hold.join("orphan.bin")).unwrap(), b"only-copy");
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
    fn the_main_window_handle_is_kept_for_delete_dialogs() {
        struct ClearOwner;
        impl Drop for ClearOwner {
            fn drop(&mut self) {
                clear_delete_owner_hwnd();
            }
        }
        let _clear = ClearOwner;
        clear_delete_owner_hwnd();
        assert!(delete_owner_hwnd().is_none());
        set_delete_owner_hwnd(0x1200);
        set_delete_owner_hwnd(0);
        #[cfg(windows)]
        assert!(
            delete_owner_hwnd().is_none(),
            "a handle that is not a visible window is not the dialog owner"
        );
        #[cfg(not(windows))]
        assert_eq!(delete_owner_hwnd(), Some(0x1200));
        clear_delete_owner_hwnd();
        assert!(delete_owner_hwnd().is_none());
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
        assert!(sys.contains("完全には削除しません"), "{sys}");
        assert!(sys.contains("ごみ箱に入れられないときは、ファイルを残します"), "{sys}");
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
        assert!(schema.contains("完全には削除しない"), "{schema}");
        assert!(schema.contains("ごみ箱に入れられないときは削除せず"), "{schema}");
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
