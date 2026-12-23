//! Chatwork file download + text extraction (reuses mail attachment pipeline).

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::extract_host::ExtractHost;
use crate::mail::attach::{
    self, ensure_temp_dir, cleanup_temp_dir, MailAttachment, AttachmentFill, MAX_ATTACHMENT_BYTES,
    ATTACHMENT_EXTRACT_TIMEOUT,
};

const APP_DIR_NAME: &str = "Argos";
pub const TEMP_DIR_NAME: &str = "chatwork-attach-tmp";

pub fn default_temp_dir() -> Result<PathBuf, String> {
    let root = dirs::data_local_dir().ok_or_else(|| {
        "利用者ごとの保存先（ローカルアプリデータ）が見つかりません。".to_string()
    })?;
    Ok(root.join(APP_DIR_NAME).join(TEMP_DIR_NAME))
}

pub fn cleanup_default_temp_dir() {
    if let Ok(dir) = default_temp_dir() {
        cleanup_temp_dir(&dir);
    }
}

pub fn prepare_temp_dir() -> Result<PathBuf, String> {
    let dir = default_temp_dir()?;
    ensure_temp_dir(&dir)?;
    cleanup_temp_dir(&dir);
    Ok(dir)
}

pub fn download_to_temp(url: &str, file_name: &str, temp_dir: &Path) -> Result<PathBuf, String> {
    let safe_name = sanitize_file_name(file_name);
    let path = temp_dir.join(format!(
        "argos-cw-{}-{}",
        uuid::Uuid::new_v4(),
        safe_name
    ));
    let bytes = reqwest::blocking::get(url).map_err(|e| format!("ダウンロードに失敗: {e}"))?;
    if !bytes.status().is_success() {
        return Err(format!("ダウンロードに失敗 ({})", bytes.status()));
    }
    let data = bytes.bytes().map_err(|e| e.to_string())?;
    if data.len() as u64 > MAX_ATTACHMENT_BYTES {
        return Err("ファイルが大きすぎます".into());
    }
    let mut file = File::create(&path).map_err(|e| e.to_string())?;
    file.write_all(&data).map_err(|e| e.to_string())?;
    Ok(path)
}

fn sanitize_file_name(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return "file.bin".into();
    }
    name.chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// Extract text for one downloaded Chatwork file; temp file is always deleted.
pub fn extract_chatwork_file(
    host: &mut ExtractHost,
    temp_dir: &Path,
    url: &str,
    file_name: &str,
) -> (String, AttachmentFill) {
    let path = match download_to_temp(url, file_name, temp_dir) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("argos: chatwork file download failed ({file_name}): {err}");
            return (String::new(), AttachmentFill::Transient);
        }
    };
    let mut attachments = vec![MailAttachment {
        index: 1,
        file_name: file_name.to_string(),
        size: fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
        attach_type: attach::OL_BY_VALUE,
        text: String::new(),
    }];
    let fill = attach::fill_attachment_texts(
        &mut attachments,
        |_idx, dest| {
            fs::copy(&path, dest).map_err(|e| e.to_string())?;
            Ok(())
        },
        host,
        temp_dir,
    );
    let _ = fs::remove_file(&path);
    (attachments.into_iter().next().map(|a| a.text).unwrap_or_default(), fill)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract_host::ExtractHost;
    use crate::mail::attach::AttachmentFill;

    #[test]
    fn sanitize_strips_path_chars() {
        assert_eq!(sanitize_file_name(r"a/b\c"), "a_b_c");
        assert_eq!(sanitize_file_name("  "), "file.bin");
    }

    #[test]
    fn download_failure_returns_transient() {
        let dir = std::env::temp_dir().join(format!("argos-cw-att-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut host = ExtractHost::new();
        let (text, fill) = extract_chatwork_file(
            &mut host,
            &dir,
            "http://127.0.0.1:9/invalid",
            "note.pdf",
        );
        assert!(text.is_empty());
        assert_eq!(fill, AttachmentFill::Transient);
        let _ = std::fs::remove_dir_all(dir);
    }
}