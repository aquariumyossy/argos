//! Read an indexed local file for preview. A path that is not in the index,
//! or that escapes its search folder, is never opened.

use std::fs;
use std::path::{Path, PathBuf};

use crate::db::{Db, FolderRow};
use crate::extractor::decode_indexed_text;
use crate::pathutil;

/// Full markdown above this size stays on the chunk preview.
pub const MAX_MARKDOWN_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedMarkdown {
    pub text: String,
    pub too_large: bool,
}

pub fn read_markdown(db: &Db, raw: &str) -> Result<IndexedMarkdown, String> {
    let path = resolve_indexed_file(db, raw, &["md", "markdown"])?;
    let meta = fs::metadata(&path).map_err(|_| "ファイルが見つかりません。".to_string())?;
    if !meta.is_file() {
        return Err("ファイルが見つかりません。".into());
    }
    if meta.len() > MAX_MARKDOWN_BYTES {
        return Ok(IndexedMarkdown {
            text: String::new(),
            too_large: true,
        });
    }
    let bytes = fs::read(&path).map_err(|_| "ファイルを読めません。".to_string())?;
    let text = decode_indexed_text(&bytes)?;
    Ok(IndexedMarkdown {
        text,
        too_large: false,
    })
}

/// Canonical file for an indexed document under a registered folder.
pub fn resolve_indexed_file(db: &Db, raw: &str, exts: &[&str]) -> Result<PathBuf, String> {
    let requested = sanitize_request(raw)?;
    let row = db
        .find_indexed_file(&requested)
        .map_err(|err| format!("索引を読めません（{err}）。"))?
        .ok_or_else(|| "索引にそのファイルはありません。".to_string())?;
    if !matches!(row.status.as_str(), "ok" | "skipped") {
        return Err("索引にそのファイルはありません。".into());
    }
    let ext = row.ext.to_ascii_lowercase();
    if !exts.iter().any(|want| ext == *want) {
        return Err("このファイルは開けません。".into());
    }
    let folder = db
        .get_folder(row.folder_id)
        .map_err(|err| format!("索引を読めません（{err}）。"))?
        .ok_or_else(|| "索引フォルダが見つかりません。".to_string())?;
    if !folder.enabled {
        return Err("そのフォルダは検索対象外です。".into());
    }
    open_under_folder(&row.path, &folder)
}

fn sanitize_request(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('\n')
        || trimmed.contains('\r')
    {
        return Err("パスを指定してください。".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || trimmed.contains("://")
        || crate::chatwork::uses_mail_index(trimmed)
        || lower.starts_with("note:")
        || lower.starts_with("mailfolder:")
    {
        return Err("索引のファイルのパスを指定してください。".into());
    }
    if trimmed.split(['/', '\\']).any(|part| part == "..") {
        return Err("索引フォルダの外は読めません。".into());
    }
    let simplified = pathutil::simplify_windows_path(trimmed);
    if simplified.is_empty() || simplified.split(['\\', '/']).any(|part| part == "..") {
        return Err("索引フォルダの外は読めません。".into());
    }
    Ok(simplified)
}

/// Whether a path string is allowed for remote preview (no `..`, outlook, URLs, etc.).
pub fn preview_path_syntax_ok(raw: &str) -> bool {
    sanitize_request(raw).is_ok()
}

/// Join an indexed path onto its folder without canonicalizing.
///
/// The page-number migration probes the folder once. Canonicalizing an
/// unreachable UNC path here would block outside the extract timeout.
pub(crate) fn joined_indexed_path(stored: &str, folder: &FolderRow) -> Result<PathBuf, String> {
    let parts = relative_parts(stored, folder)?;
    Ok(join_parts(Path::new(&folder.path), &parts))
}

fn open_under_folder(stored: &str, folder: &FolderRow) -> Result<PathBuf, String> {
    let parts = relative_parts(stored, folder)?;
    let local = join_parts(Path::new(&folder.path), &parts);
    contained_file(Path::new(&folder.path), &local)
}

fn relative_parts(stored: &str, folder: &FolderRow) -> Result<Vec<String>, String> {
    let stored = pathutil::simplify_windows_path(stored);
    let public = pathutil::effective_public_root(&folder.path, &folder.public_path);
    let local = pathutil::simplify_windows_path(&folder.path);
    let root = if pathutil::path_starts_with(&stored, &local) {
        local
    } else if pathutil::path_starts_with(&stored, &public) {
        public
    } else {
        return Err("索引フォルダの外は読めません。".into());
    };
    let rest = stored[root.len()..].trim_start_matches(['\\', '/']);
    if rest.is_empty() {
        return Err("ファイルが見つかりません。".into());
    }
    let mut parts = Vec::new();
    for part in rest.split(['\\', '/']) {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains(':')
            || part.contains('\0')
        {
            return Err("索引フォルダの外は読めません。".into());
        }
        parts.push(part.to_string());
    }
    Ok(parts)
}

fn join_parts(root: &Path, parts: &[String]) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in parts {
        path.push(part);
    }
    path
}

fn contained_file(root: &Path, file: &Path) -> Result<PathBuf, String> {
    let canon_root =
        fs::canonicalize(root).map_err(|_| "索引フォルダが見つかりません。".to_string())?;
    if !canon_root.is_dir() {
        return Err("索引フォルダが見つかりません。".into());
    }
    let canon_file =
        fs::canonicalize(file).map_err(|_| "ファイルが見つかりません。".to_string())?;
    if !canon_file.is_file() {
        return Err("ファイルが見つかりません。".into());
    }
    if !canon_file.starts_with(&canon_root) {
        return Err("索引フォルダの外は読めません。".into());
    }
    Ok(canon_file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> (tempfile_dir::Dir, Db) {
        let dir = tempfile_dir::Dir::new();
        let db = Db::open(&dir.path.join("argos.db")).unwrap();
        (dir, db)
    }

    #[test]
    fn preview_path_syntax_ok_rejects_traversal_and_outlook() {
        assert!(!preview_path_syntax_ok(r"C:\docs\..\secret.txt"));
        assert!(!preview_path_syntax_ok("outlook:item/abc"));
        assert!(preview_path_syntax_ok(r"C:\docs\memo.txt"));
    }

    #[test]
    fn rejects_paths_that_are_not_indexed() {
        let (dir, db) = temp_db();
        let folder = dir.path.join("docs");
        fs::create_dir_all(&folder).unwrap();
        db.add_folder(folder.to_str().unwrap(), "").unwrap();
        let secret = folder.join("secret.md");
        fs::write(&secret, "# 秘密").unwrap();
        let err = resolve_indexed_file(&db, secret.to_str().unwrap(), &["md"]).unwrap_err();
        assert!(err.contains("索引"), "{err}");
        let dotted = folder.join("..").join("secret.md");
        let err = resolve_indexed_file(&db, dotted.to_str().unwrap(), &["md"]).unwrap_err();
        assert!(err.contains("外"), "{err}");
        let _ = dir;
    }

    #[test]
    fn reads_an_indexed_markdown_file_and_refuses_a_large_one() {
        let (dir, db) = temp_db();
        let folder = dir.path.join("docs");
        fs::create_dir_all(&folder).unwrap();
        let row = db.add_folder(folder.to_str().unwrap(), "").unwrap();
        let file = folder.join("memo.md");
        fs::write(&file, "# 見出し\n\n本文です。").unwrap();
        let stored =
            pathutil::to_indexed_path(&file.to_string_lossy(), &folder.to_string_lossy(), "");
        let meta = fs::metadata(&file).unwrap();
        db.upsert_file(row.id, &stored, "md", meta.len() as i64, 1, "abc")
            .unwrap();
        let read = read_markdown(&db, &stored).unwrap();
        assert!(!read.too_large);
        assert!(read.text.contains("本文です。"), "{}", read.text);
        let big = folder.join("big.md");
        let big_file = fs::File::create(&big).unwrap();
        big_file.set_len(MAX_MARKDOWN_BYTES + 1).unwrap();
        drop(big_file);
        let big_stored =
            pathutil::to_indexed_path(&big.to_string_lossy(), &folder.to_string_lossy(), "");
        db.upsert_file(
            row.id,
            &big_stored,
            "md",
            (MAX_MARKDOWN_BYTES + 1) as i64,
            1,
            "big",
        )
        .unwrap();
        let large = read_markdown(&db, &big_stored).unwrap();
        assert!(large.too_large);
        assert!(large.text.is_empty());
        let outside = dir.path.join("outside.md");
        fs::write(&outside, "no").unwrap();
        let err = resolve_indexed_file(&db, outside.to_str().unwrap(), &["md"]).unwrap_err();
        assert!(err.contains("索引"), "{err}");
    }
}

/// Tiny temp dir so this module does not grow a tempfile dependency.
#[cfg(test)]
mod tempfile_dir {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    pub struct Dir {
        pub path: PathBuf,
    }

    impl Dir {
        pub fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!("argos-indexed-read-{nanos}"));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}
