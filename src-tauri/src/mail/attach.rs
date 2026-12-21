//! Outlook attachment indexing helpers.
//!
//! COM code collects attachment metadata. This module decides what to skip,
//! extracts supported files through the existing text extractor, and builds
//! search units. Temp files live under the local app-data directory and are
//! deleted after each extraction, including on error or timeout.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use uuid::Uuid;

use crate::extract_host::{ExtractHost, ExtractOutcome, IoFail};
use crate::extractor::{self, SearchUnit, MAIL_UNIT_MAX_CHARS};

/// Same folder name as the rest of Argos local app data.
const APP_DIR_NAME: &str = "Argos";

/// Per-attachment size cap. Larger files are indexed by filename only.
pub const MAX_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;
/// Bound one attachment so a stuck extractor cannot stall the whole sync.
pub const ATTACHMENT_EXTRACT_TIMEOUT: Duration = Duration::from_secs(60);
/// Directory name under `%LOCALAPPDATA%\Argos`.
pub const TEMP_DIR_NAME: &str = "mail-attach-tmp";
/// Prefix used for generated temp file names.
pub const TEMP_FILE_PREFIX: &str = "argos-att-";

/// Outlook `OlAttachmentType`.
pub const OL_BY_VALUE: i32 = 1;
pub const OL_BY_REFERENCE: i32 = 4;
pub const OL_EMBEDDED_ITEM: i32 = 5;
pub const OL_OLE: i32 = 6;

/// `PR_ATTACH_FLAGS` bit: the attachment is referenced from the HTML body.
pub const ATT_MHTML_REF: i32 = 0x4;

/// One real (non-inline) attachment collected from a mail item.
#[derive(Debug, Clone, Default)]
pub struct MailAttachment {
    /// 1-based index in the Outlook `Attachments` collection.
    pub index: i32,
    pub file_name: String,
    pub size: u64,
    pub attach_type: i32,
    /// Extracted text. Empty means the filename is indexed without body text.
    pub text: String,
}

/// Values read from Outlook COM / MAPI before deciding whether an attachment is inline.
#[derive(Debug, Clone, Default)]
pub struct AttachmentSignals {
    pub file_name: String,
    pub attach_type: i32,
    /// `PR_ATTACHMENT_HIDDEN`. Missing properties are treated as false.
    pub hidden: bool,
    /// `PR_ATTACH_CONTENT_ID`, with or without angle brackets.
    pub content_id: String,
    /// `PR_ATTACH_FLAGS`.
    pub attach_flags: i32,
    pub html_body: String,
}

/// Skip signature logos and other embedded images.
///
/// Outlook often stores inline images as ordinary `olByValue` attachments.
/// They are identified by `PR_ATTACHMENT_HIDDEN`, by a Content-ID that the HTML
/// body references as `cid:…`, or by `PR_ATTACH_FLAGS` `ATT_MHTML_REF`.
/// A non-image file is kept even when it has a Content-ID, unless it is hidden.
/// `olOLE` objects that look like images are skipped; other OLE objects stay as
/// filename-only attachments because `SaveAsFile` is not reliable for them.
pub fn skip_inline_attachment(signals: &AttachmentSignals) -> bool {
    if signals.hidden {
        return true;
    }
    let image = is_image_file_name(&signals.file_name);
    if signals.attach_type == OL_OLE && (image || signals.file_name.trim().is_empty()) {
        return true;
    }
    if !image {
        return false;
    }
    if signals.attach_flags & ATT_MHTML_REF != 0 {
        return true;
    }
    html_references_cid(&signals.html_body, &signals.content_id)
}

pub fn is_image_file_name(file_name: &str) -> bool {
    matches!(
        extension_of(file_name).as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "bmp"
            | "emf"
            | "wmf"
            | "tif"
            | "tiff"
            | "ico"
            | "svg"
            | "webp"
    )
}

/// True when the existing extractor can read this attachment and it is within the size cap.
/// Size `0` means Outlook did not report a size; the saved file is checked again.
pub fn should_extract_content(att: &MailAttachment) -> bool {
    if att.attach_type == OL_OLE || att.attach_type == OL_BY_REFERENCE {
        return false;
    }
    if att.size > MAX_ATTACHMENT_BYTES {
        return false;
    }
    extractor::is_supported(Path::new(&att.file_name))
}

pub fn html_references_cid(html: &str, content_id: &str) -> bool {
    let id = normalize_content_id(content_id);
    if id.is_empty() || html.is_empty() {
        return false;
    }
    let needle = format!("cid:{id}");
    html.to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

pub fn normalize_content_id(content_id: &str) -> String {
    content_id
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_string()
}

/// `%LOCALAPPDATA%\Argos\mail-attach-tmp` on Windows.
pub fn default_temp_dir() -> Result<PathBuf, String> {
    let root = dirs::data_local_dir().ok_or_else(|| {
        "利用者ごとの保存先（ローカルアプリデータ）が見つかりません。".to_string()
    })?;
    Ok(root.join(APP_DIR_NAME).join(TEMP_DIR_NAME))
}

pub fn ensure_temp_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("添付の一時フォルダを作れません: {e}"))
}

/// Remove leftover files from a previous run. Missing directories are ignored.
pub fn cleanup_temp_dir(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let result = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(err) = result {
            eprintln!(
                "argos: leftover mail attachment temp cleanup failed ({}): {err}",
                path.display()
            );
        }
    }
}

pub fn cleanup_default_temp_dir() {
    if let Ok(dir) = default_temp_dir() {
        cleanup_temp_dir(&dir);
    }
}

/// Create the temp directory and delete leftovers from an earlier sync or crash.
pub fn prepare_temp_dir() -> Result<PathBuf, String> {
    let dir = default_temp_dir()?;
    ensure_temp_dir(&dir)?;
    cleanup_temp_dir(&dir);
    Ok(dir)
}

/// Result of reading attachment bodies for one email.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentFill {
    /// Per-file skips are final. The email may be stored as indexed.
    Complete,
    /// Temp dir, COM, or extractor worker failed. Retry on the next sync.
    Transient,
}

/// True when at least one attachment should be opened and extracted.
pub fn needs_content_extract(attachments: &[MailAttachment]) -> bool {
    attachments.iter().any(should_extract_content)
}

/// True when this email must not be stored as `indexed` yet.
pub fn defer_attachment_index(
    index_attachments: bool,
    attachments: &[MailAttachment],
    temp_ready: bool,
    fill: AttachmentFill,
) -> bool {
    if !index_attachments || !needs_content_extract(attachments) {
        return false;
    }
    !temp_ready || fill == AttachmentFill::Transient
}

/// Save each extractable attachment, extract text, and delete the temp file.
/// A failure on one attachment leaves its filename and continues with the rest.
/// A worker that cannot start is [`AttachmentFill::Transient`].
pub fn fill_attachment_texts<F>(
    attachments: &mut [MailAttachment],
    save: F,
    host: &mut ExtractHost,
    temp_dir: &Path,
) -> AttachmentFill
where
    F: FnMut(i32, &Path) -> Result<(), String>,
{
    fill_attachment_texts_limited(
        attachments,
        save,
        host,
        temp_dir,
        MAX_ATTACHMENT_BYTES,
        ATTACHMENT_EXTRACT_TIMEOUT,
    )
}

pub fn fill_attachment_texts_limited<F>(
    attachments: &mut [MailAttachment],
    mut save: F,
    host: &mut ExtractHost,
    temp_dir: &Path,
    max_bytes: u64,
    timeout: Duration,
) -> AttachmentFill
where
    F: FnMut(i32, &Path) -> Result<(), String>,
{
    if let Err(err) = ensure_temp_dir(temp_dir) {
        eprintln!("argos: mail attachment temp dir: {err}");
        return AttachmentFill::Transient;
    }
    let mut transient = false;
    for att in attachments.iter_mut() {
        att.text.clear();
        if !should_extract_with_cap(att, max_bytes) {
            continue;
        }
        let path = temp_file_path(temp_dir, &att.file_name);
        let guard = TempFileGuard(path.clone());
        match save(att.index, &path) {
            Ok(()) => match extract_saved_file(host, &path, max_bytes, timeout, &att.file_name) {
                Ok(text) => att.text = text,
                Err(()) => transient = true,
            },
            Err(err) => {
                eprintln!(
                    "argos: mail attachment save failed ({}): {err}",
                    att.file_name
                );
            }
        }
        drop(guard);
    }
    if transient {
        AttachmentFill::Transient
    } else {
        AttachmentFill::Complete
    }
}

fn should_extract_with_cap(att: &MailAttachment, max_bytes: u64) -> bool {
    if att.attach_type == OL_OLE || att.attach_type == OL_BY_REFERENCE {
        return false;
    }
    if att.size > max_bytes {
        return false;
    }
    extractor::is_supported(Path::new(&att.file_name))
}

fn extract_saved_file(
    host: &mut ExtractHost,
    path: &Path,
    max_bytes: u64,
    timeout: Duration,
    file_name: &str,
) -> Result<String, ()> {
    let size = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(err) => {
            eprintln!("argos: mail attachment missing after save ({file_name}): {err}");
            return Ok(String::new());
        }
    };
    if size > max_bytes {
        return Ok(String::new());
    }
    // Text-based extraction only. Scanned PDFs that yield no text stay filename-only.
    // OCR is not used for mail attachments.
    match host.extract(path, timeout, max_bytes) {
        Ok(loaded) => Ok(match loaded.outcome {
            ExtractOutcome::Text { pages, .. } => join_pages(&pages),
            ExtractOutcome::NoText | ExtractOutcome::TooBig => String::new(),
            ExtractOutcome::Failed(err) => {
                eprintln!("argos: mail attachment extract failed ({file_name}): {err}");
                String::new()
            }
        }),
        Err(IoFail::TimedOut) => {
            eprintln!("argos: mail attachment extract timed out ({file_name})");
            Ok(String::new())
        }
        Err(IoFail::Unavailable(err)) => {
            eprintln!("argos: mail attachment extractor unavailable ({file_name}): {err}");
            Err(())
        }
        Err(err) => {
            eprintln!(
                "argos: mail attachment extract failed ({file_name}): {}",
                io_fail_text(err)
            );
            Ok(String::new())
        }
    }
}

fn join_pages(pages: &[String]) -> String {
    pages
        .iter()
        .map(|page| page.trim())
        .filter(|page| !page.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn io_fail_text(err: IoFail) -> String {
    match err {
        IoFail::Failed(message) | IoFail::Crashed(message) | IoFail::Unavailable(message) => {
            message
        }
        IoFail::TimedOut => "timed out".into(),
    }
}

fn temp_file_path(dir: &Path, original_name: &str) -> PathBuf {
    let ext = safe_extension(original_name);
    let stem = format!("{TEMP_FILE_PREFIX}{}", Uuid::new_v4().simple());
    if ext.is_empty() {
        dir.join(stem)
    } else {
        dir.join(format!("{stem}.{ext}"))
    }
}

/// Keep the original extension so the extractor can detect the format.
/// Reject anything that is not a short ASCII extension.
fn safe_extension(file_name: &str) -> String {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    if ext.is_empty() || ext.len() > 16 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return String::new();
    }
    ext.to_string()
}

fn extension_of(file_name: &str) -> String {
    Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        remove_temp_file(&self.0);
    }
}

fn remove_temp_file(path: &Path) {
    for _ in 0..8 {
        match fs::remove_file(path) {
            Ok(()) => return,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return,
            Err(_) => thread::sleep(Duration::from_millis(25)),
        }
    }
    if let Err(err) = fs::remove_file(path) {
        if err.kind() != io::ErrorKind::NotFound {
            eprintln!(
                "argos: mail attachment temp delete failed ({}): {err}",
                path.display()
            );
        }
    }
}

/// Append one search unit per attachment under the same mail path.
/// `unit_label` is the attachment filename. The text starts with `〔添付: <filename>〕`.
pub fn append_attachment_units(units: &mut Vec<SearchUnit>, attachments: &[MailAttachment]) {
    let mut unit_id = units
        .iter()
        .map(|u| u.unit_id)
        .max()
        .map(|id| id + 1)
        .unwrap_or(0);
    for att in attachments {
        let name = att.file_name.trim();
        if name.is_empty() {
            continue;
        }
        push_attachment_units(units, &mut unit_id, name, att.text.trim());
    }
}

fn push_attachment_units(
    units: &mut Vec<SearchUnit>,
    unit_id: &mut u32,
    file_name: &str,
    text: &str,
) {
    let prefix = format!("〔添付: {file_name}〕");
    let body = if text.is_empty() {
        prefix.clone()
    } else {
        format!("{prefix}\n{text}")
    };
    if body.chars().count() <= MAIL_UNIT_MAX_CHARS {
        units.push(SearchUnit {
            text: body,
            page: None,
            unit_id: *unit_id,
            label: file_name.to_string(),
            kind: "attachment".into(),
        });
        *unit_id += 1;
        return;
    }
    let prefix_chars = prefix.chars().count() + 1;
    let budget = MAIL_UNIT_MAX_CHARS.saturating_sub(prefix_chars).max(1);
    let chars: Vec<char> = text.chars().collect();
    let mut start = 0usize;
    while start < chars.len() {
        let end = (start + budget).min(chars.len());
        let piece: String = chars[start..end].iter().collect();
        units.push(SearchUnit {
            text: format!("{prefix}\n{piece}"),
            page: None,
            unit_id: *unit_id,
            label: file_name.to_string(),
            kind: "attachment".into(),
        });
        *unit_id += 1;
        start = end;
    }
}

/// Attachment metadata included in the mail content fingerprint.
pub fn attachment_fingerprint_lines(attachments: &[MailAttachment]) -> String {
    let mut out = String::new();
    for att in attachments {
        out.push('\n');
        out.push_str(&att.index.to_string());
        out.push('\t');
        out.push_str(&att.file_name);
        out.push('\t');
        out.push_str(&att.size.to_string());
        out.push('\t');
        out.push_str(&att.attach_type.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, Settings};
    use crate::extract_host::ExtractHost;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "argos-mail-attach-{label}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn att(name: &str, size: u64) -> MailAttachment {
        MailAttachment {
            index: 1,
            file_name: name.into(),
            size,
            attach_type: OL_BY_VALUE,
            text: String::new(),
        }
    }

    #[test]
    fn skips_hidden_attachments_and_inline_signature_images() {
        let hidden = AttachmentSignals {
            file_name: "logo.png".into(),
            attach_type: OL_BY_VALUE,
            hidden: true,
            ..AttachmentSignals::default()
        };
        assert!(skip_inline_attachment(&hidden));

        let hidden_pdf = AttachmentSignals {
            file_name: "secret.pdf".into(),
            hidden: true,
            attach_type: OL_BY_VALUE,
            ..AttachmentSignals::default()
        };
        assert!(skip_inline_attachment(&hidden_pdf));

        let cid = AttachmentSignals {
            file_name: "image001.png".into(),
            attach_type: OL_BY_VALUE,
            content_id: "<image001.png@01D>".into(),
            html_body: r#"<img src="cid:image001.png@01D">"#.into(),
            ..AttachmentSignals::default()
        };
        assert!(skip_inline_attachment(&cid));

        let flagged = AttachmentSignals {
            file_name: "sign.jpg".into(),
            attach_type: OL_BY_VALUE,
            attach_flags: ATT_MHTML_REF,
            ..AttachmentSignals::default()
        };
        assert!(skip_inline_attachment(&flagged));

        let ole_image = AttachmentSignals {
            file_name: "embedded.png".into(),
            attach_type: OL_OLE,
            ..AttachmentSignals::default()
        };
        assert!(skip_inline_attachment(&ole_image));
    }

    #[test]
    fn keeps_real_attachments_even_when_a_content_id_is_present() {
        let pdf = AttachmentSignals {
            file_name: "契約.pdf".into(),
            attach_type: OL_BY_VALUE,
            content_id: "file@example".into(),
            html_body: r#"<img src="cid:file@example">"#.into(),
            ..AttachmentSignals::default()
        };
        assert!(!skip_inline_attachment(&pdf));

        let photo = AttachmentSignals {
            file_name: "現場写真.jpg".into(),
            attach_type: OL_BY_VALUE,
            content_id: "photo@example".into(),
            html_body: "<p>写真を添付します</p>".into(),
            ..AttachmentSignals::default()
        };
        assert!(!skip_inline_attachment(&photo));

        let ole_doc = AttachmentSignals {
            file_name: "表.xlsx".into(),
            attach_type: OL_OLE,
            ..AttachmentSignals::default()
        };
        assert!(!skip_inline_attachment(&ole_doc));

        let embedded_message = AttachmentSignals {
            file_name: "転送.msg".into(),
            attach_type: OL_EMBEDDED_ITEM,
            ..AttachmentSignals::default()
        };
        assert!(!skip_inline_attachment(&embedded_message));
    }

    #[test]
    fn extracts_only_formats_the_existing_extractor_supports() {
        for name in [
            "a.pdf",
            "a.docx",
            "a.doc",
            "a.jtd",
            "a.xlsx",
            "a.xls",
            "a.txt",
            "a.md",
            "a.markdown",
            "a.json",
            "a.html",
            "a.htm",
        ] {
            assert!(should_extract_content(&att(name, 10)), "{name}");
        }
        for name in ["a.zip", "a.pptx", "a.png", "a.msg", "a.eml", "a.jpg"] {
            assert!(!should_extract_content(&att(name, 10)), "{name}");
        }
        assert!(!should_extract_content(&att(
            "big.pdf",
            MAX_ATTACHMENT_BYTES + 1
        )));
        assert!(should_extract_content(&att("unknown-size.pdf", 0)));

        let mut ole = att("book.xlsx", 10);
        ole.attach_type = OL_OLE;
        assert!(!should_extract_content(&ole));
        let mut link = att("note.txt", 10);
        link.attach_type = OL_BY_REFERENCE;
        assert!(!should_extract_content(&link));
    }

    #[test]
    fn extracts_text_and_deletes_the_temp_file() {
        let dir = temp_dir("ok");
        let mut attachments = vec![att("memo.txt", 12)];
        let mut host = ExtractHost::new();
        let fill = fill_attachment_texts(
            &mut attachments,
            |_index, dest| fs::write(dest, "ArgosAttachProbeToken 本文").map_err(|e| e.to_string()),
            &mut host,
            &dir,
        );
        assert_eq!(fill, AttachmentFill::Complete);
        assert!(
            attachments[0].text.contains("ArgosAttachProbeToken"),
            "{}",
            attachments[0].text
        );
        assert!(
            dir_is_empty(&dir),
            "temp file must be deleted after extract"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_corrupt_and_unsupported_attachments_stay_filename_only() {
        let dir = temp_dir("fail");
        let saves = Arc::new(AtomicUsize::new(0));
        let saves_cb = saves.clone();
        let mut attachments = vec![
            att("broken.pdf", 20),
            att("archive.zip", 20),
            att("ok.txt", 8),
        ];
        attachments[1].index = 2;
        attachments[2].index = 3;
        let mut host = ExtractHost::new();
        let fill = fill_attachment_texts(
            &mut attachments,
            move |index, dest| {
                saves_cb.fetch_add(1, Ordering::SeqCst);
                if index == 1 {
                    fs::write(dest, b"%PDF-1.4 not a real pdf").map_err(|e| e.to_string())?;
                    return Ok(());
                }
                if index == 2 {
                    return Err("zip should not be saved".into());
                }
                fs::write(dest, "second file text").map_err(|e| e.to_string())
            },
            &mut host,
            &dir,
        );
        assert_eq!(fill, AttachmentFill::Complete);
        assert_eq!(
            saves.load(Ordering::SeqCst),
            2,
            "unsupported zip must not be saved"
        );
        assert!(attachments[0].text.is_empty());
        assert!(attachments[1].text.is_empty());
        assert!(attachments[2].text.contains("second file text"));
        assert!(dir_is_empty(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversize_saved_file_is_not_extracted_and_is_deleted() {
        let dir = temp_dir("big");
        let mut attachments = vec![att("note.txt", 0)];
        let mut host = ExtractHost::new();
        let fill = fill_attachment_texts_limited(
            &mut attachments,
            |_index, dest| fs::write(dest, vec![b'a'; 64]).map_err(|e| e.to_string()),
            &mut host,
            &dir,
            32,
            Duration::from_secs(5),
        );
        assert_eq!(fill, AttachmentFill::Complete);
        assert!(attachments[0].text.is_empty());
        assert!(dir_is_empty(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_timeout_deletes_the_temp_file_and_keeps_going() {
        // The extractor test hook that stalls a read is compiled in debug builds.
        if !cfg!(debug_assertions) {
            return;
        }
        let dir = temp_dir("timeout");
        let mut attachments = vec![att("slow.txt", 4), att("fast.txt", 4)];
        attachments[1].index = 2;
        let mut host = ExtractHost::new();
        host.set_block_name(Some(format!("{TEMP_FILE_PREFIX}*")));
        let fill = fill_attachment_texts_limited(
            &mut attachments,
            |_index, dest| fs::write(dest, "timeout body").map_err(|e| e.to_string()),
            &mut host,
            &dir,
            MAX_ATTACHMENT_BYTES,
            Duration::from_millis(200),
        );
        assert_eq!(fill, AttachmentFill::Complete);
        assert!(attachments[0].text.is_empty());
        assert!(attachments[1].text.is_empty());
        assert!(dir_is_empty(&dir), "timeout must still delete temp files");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_error_does_not_stop_later_attachments() {
        let dir = temp_dir("save-err");
        let mut attachments = vec![att("missing.txt", 4), att("present.txt", 4)];
        attachments[1].index = 2;
        let mut host = ExtractHost::new();
        let fill = fill_attachment_texts(
            &mut attachments,
            |index, dest| {
                if index == 1 {
                    return Err("save failed".into());
                }
                fs::write(dest, "kept text").map_err(|e| e.to_string())
            },
            &mut host,
            &dir,
        );
        assert_eq!(fill, AttachmentFill::Complete);
        assert!(attachments[0].text.is_empty());
        assert!(attachments[1].text.contains("kept text"));
        assert!(dir_is_empty(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_cleanup_removes_leftover_temp_files_only() {
        let root = temp_dir("clean");
        let dir = root.join(TEMP_DIR_NAME);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("argos-att-old.txt"), b"left").unwrap();
        fs::write(root.join("keep.txt"), b"keep").unwrap();
        cleanup_temp_dir(&dir);
        assert!(dir_is_empty(&dir));
        assert!(root.join("keep.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn default_temp_dir_is_under_local_app_data_argos() {
        let dir = default_temp_dir().unwrap();
        let rendered = dir.to_string_lossy().replace('/', "\\");
        assert!(
            rendered.ends_with(r"Argos\mail-attach-tmp")
                || dir.ends_with(Path::new("Argos").join(TEMP_DIR_NAME)),
            "{rendered}"
        );
    }

    #[test]
    fn attachment_units_use_filename_label_and_prefix() {
        let mut units = vec![SearchUnit {
            text: "本文".into(),
            page: Some(1),
            unit_id: 0,
            label: "本文".into(),
            kind: "message".into(),
        }];
        append_attachment_units(
            &mut units,
            &[
                MailAttachment {
                    index: 1,
                    file_name: "見積.pdf".into(),
                    size: 10,
                    attach_type: OL_BY_VALUE,
                    text: "見積金額は100円です".into(),
                },
                MailAttachment {
                    index: 2,
                    file_name: "資料.zip".into(),
                    size: 10,
                    attach_type: OL_BY_VALUE,
                    text: String::new(),
                },
            ],
        );
        assert_eq!(units.len(), 3);
        assert_eq!(units[1].unit_id, 1);
        assert_eq!(units[1].label, "見積.pdf");
        assert!(units[1].text.starts_with("〔添付: 見積.pdf〕"));
        assert!(units[1].text.contains("見積金額は100円です"));
        assert_eq!(units[2].label, "資料.zip");
        assert_eq!(units[2].text, "〔添付: 資料.zip〕");
    }

    #[test]
    fn attachment_setting_defaults_on_and_roundtrips() {
        assert!(Settings::default().mail_index_attachments);
        let dir = temp_dir("settings");
        let db = Db::open(&dir.join("argos.db")).unwrap();
        let loaded = db.load_settings();
        assert!(loaded.mail_index_attachments);
        let mut saved = loaded;
        saved.mail_index_attachments = false;
        db.save_settings(&saved).unwrap();
        assert!(!db.load_settings().mail_index_attachments);
        saved.mail_index_attachments = true;
        db.save_settings(&saved).unwrap();
        assert!(db.load_settings().mail_index_attachments);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unavailable_extractor_is_transient_and_corrupt_file_is_final() {
        let dir = temp_dir("transient");
        let mut attachments = vec![att("memo.txt", 8)];
        let mut host = ExtractHost::new();
        host.set_extract_unavailable(true);
        let fill = fill_attachment_texts(
            &mut attachments,
            |_index, dest| fs::write(dest, "retry later").map_err(|e| e.to_string()),
            &mut host,
            &dir,
        );
        assert_eq!(fill, AttachmentFill::Transient);
        assert!(attachments[0].text.is_empty());
        assert!(dir_is_empty(&dir));
        assert!(defer_attachment_index(
            true,
            &attachments,
            true,
            fill
        ));
        assert!(defer_attachment_index(
            true,
            &attachments,
            false,
            AttachmentFill::Complete
        ));

        host.set_extract_unavailable(false);
        host.set_extract_crash(true);
        let crashed = fill_attachment_texts(
            &mut attachments,
            |_index, dest| fs::write(dest, "broken").map_err(|e| e.to_string()),
            &mut host,
            &dir,
        );
        assert_eq!(crashed, AttachmentFill::Complete);
        assert!(!defer_attachment_index(true, &attachments, true, crashed));

        let zip_only = vec![att("archive.zip", 8)];
        assert!(!needs_content_extract(&zip_only));
        assert!(!defer_attachment_index(
            true,
            &zip_only,
            false,
            AttachmentFill::Transient
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unfinalized_mail_is_retried_on_the_next_sync() {
        let hash = "attach-v1";
        assert_eq!(
            crate::mail::sync::decide_mail_sync(
                "outlook:STORE/ENTRY",
                10,
                "CONV",
                hash,
                "受信トレイ",
                None,
                false,
                None,
            ),
            crate::mail::sync::MailSyncDecision::Index { retire_path: None }
        );
        let pending = crate::mail::sync::ExistingMailState {
            content_hash: hash.into(),
            status: "pending".into(),
            folder_name: "受信トレイ".into(),
            date_unix: 10,
            indexed_in_search: false,
        };
        assert_eq!(
            crate::mail::sync::decide_mail_sync(
                "outlook:STORE/ENTRY",
                10,
                "CONV",
                hash,
                "受信トレイ",
                Some(&pending),
                false,
                None,
            ),
            crate::mail::sync::MailSyncDecision::Index { retire_path: None }
        );
    }

    fn dir_is_empty(dir: &Path) -> bool {
        fs::read_dir(dir)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(true)
    }
}
