//! Lightweight folder-structure inspection.
//!
//! Setup status uses this to suggest unregistered user folders and to summarize
//! the top of already registered search folders. Later search filtering can
//! reuse the same tree instead of scanning every folder blindly.

use std::fs;
use std::path::{Path, PathBuf};

/// Immediate children kept for one root. Extra names become a remaining count.
pub const MAX_CHILDREN: usize = 24;
/// Indexable files counted in one folder before the scan stops.
pub const FILE_COUNT_CAP: u32 = 400;
/// How deep a file-count walk may go under one folder.
pub const COUNT_MAX_DEPTH: u32 = 3;
/// Directory entries visited while counting one folder.
pub const COUNT_VISIT_CAP: u32 = 800;
/// Setup candidates kept after listing standard roots and one child level.
pub const MAX_CANDIDATES: usize = 32;

const SKIP_DIR_NAMES: &[&str] = &[
    "appdata",
    "node_modules",
    "$recycle.bin",
    "system volume information",
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
];

/// Caps that keep a status scan fast on a large disk.
#[derive(Debug, Clone, Copy)]
pub struct InspectLimits {
    pub max_children: usize,
    pub file_count_cap: u32,
    pub count_max_depth: u32,
    pub visit_cap: u32,
    pub max_candidates: usize,
}

impl Default for InspectLimits {
    fn default() -> Self {
        Self {
            max_children: MAX_CHILDREN,
            file_count_cap: FILE_COUNT_CAP,
            count_max_depth: COUNT_MAX_DEPTH,
            visit_cap: COUNT_VISIT_CAP,
            max_candidates: MAX_CANDIDATES,
        }
    }
}

/// One folder and, when asked, its immediate non-hidden children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirSummary {
    pub path: PathBuf,
    pub name: String,
    pub label: String,
    pub exists: bool,
    pub indexable_files: u32,
    pub files_capped: bool,
    pub children: Vec<DirSummary>,
    pub omitted_children: u32,
}

/// A standard user directory that setup may suggest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandardRoot {
    pub label: String,
    pub path: PathBuf,
}

/// True for hidden names and folders that should not be walked.
pub fn skip_dir_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.starts_with('.') {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    SKIP_DIR_NAMES.iter().any(|skip| lower == *skip)
}

/// Compare paths after the same simplification the folder list uses.
pub fn path_key(path: &Path) -> String {
    crate::pathutil::simplify_windows_path(&path.to_string_lossy()).to_ascii_lowercase()
}

/// True when `path` is the registered folder or sits inside it.
pub fn is_under_registered(path: &Path, registered: &[PathBuf]) -> bool {
    let key = path_key(path);
    registered.iter().any(|root| {
        let root_key = path_key(root);
        key == root_key || crate::pathutil::path_starts_with(&key, &root_key)
    })
}

/// Inspect one folder. `child_depth` 1 lists immediate children; 0 lists none.
pub fn inspect_dir(path: &Path, label: &str, limits: &InspectLimits, child_depth: u8) -> DirSummary {
    let name = folder_name(path);
    let exists = path.is_dir();
    let (indexable_files, files_capped) = if exists {
        count_indexable_files(path, limits)
    } else {
        (0, false)
    };
    let (children, omitted_children) = if exists && child_depth > 0 {
        list_children(path, limits)
    } else {
        (Vec::new(), 0)
    };
    DirSummary {
        path: path.to_path_buf(),
        name,
        label: if label.trim().is_empty() {
            folder_name(path)
        } else {
            label.to_string()
        },
        exists,
        indexable_files,
        files_capped,
        children,
        omitted_children,
    }
}

/// Summarize a registered search folder and its immediate subfolders.
pub fn inspect_registered(path: &Path, limits: &InspectLimits) -> DirSummary {
    inspect_dir(path, "", limits, 1)
}

/// Standard user folders that exist on this PC.
pub fn standard_user_roots() -> Vec<StandardRoot> {
    let mut roots = Vec::new();
    push_root(&mut roots, "ドキュメント", dirs::document_dir());
    push_root(&mut roots, "デスクトップ", dirs::desktop_dir());
    push_root(&mut roots, "ダウンロード", dirs::download_dir());
    for path in onedrive_dirs() {
        push_root(&mut roots, "OneDrive", Some(path));
    }
    roots
}

/// Unregistered standard folders and their immediate children.
pub fn discover_setup_candidates(registered: &[PathBuf], limits: &InspectLimits) -> Vec<DirSummary> {
    discover_setup_candidates_from(&standard_user_roots(), registered, limits)
}

/// Same as [`discover_setup_candidates`], with the roots supplied by the caller.
pub fn discover_setup_candidates_from(
    roots: &[StandardRoot],
    registered: &[PathBuf],
    limits: &InspectLimits,
) -> Vec<DirSummary> {
    let mut out = Vec::new();
    for root in roots {
        if out.len() >= limits.max_candidates {
            break;
        }
        if !root.path.is_dir() {
            continue;
        }
        if is_under_registered(&root.path, registered) {
            continue;
        }
        let mut summary = inspect_dir(&root.path, &root.label, limits, 1);
        summary
            .children
            .retain(|child| !is_under_registered(&child.path, registered));
        out.push(summary);
    }
    out
}

/// Compact Japanese lines for one inspected folder.
pub fn format_summary_lines(summary: &DirSummary, indent: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let pad = "  ".repeat(indent);
    let count = format_file_count(summary.indexable_files, summary.files_capped);
    if summary.label != summary.name && !summary.label.is_empty() {
        lines.push(format!(
            "{pad}{} {} （{count}）",
            summary.label,
            summary.path.display()
        ));
    } else {
        lines.push(format!("{pad}{} （{count}）", summary.path.display()));
    }
    for child in &summary.children {
        let child_count = format_file_count(child.indexable_files, child.files_capped);
        lines.push(format!(
            "{pad}  {} （{child_count}）",
            child.path.display()
        ));
    }
    if summary.omitted_children > 0 {
        lines.push(format!(
            "{pad}  ほか {} フォルダ",
            summary.omitted_children
        ));
    }
    lines
}

fn format_file_count(count: u32, capped: bool) -> String {
    if capped {
        format!("文書 約{count}件以上")
    } else {
        format!("文書 約{count}件")
    }
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string()
}

fn push_root(roots: &mut Vec<StandardRoot>, label: &str, path: Option<PathBuf>) {
    let Some(path) = path else {
        return;
    };
    if !path.is_dir() {
        return;
    }
    let key = path_key(&path);
    if roots.iter().any(|root| path_key(&root.path) == key) {
        return;
    }
    roots.push(StandardRoot {
        label: label.to_string(),
        path,
    });
}

fn onedrive_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for key in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        if let Ok(value) = std::env::var(key) {
            let path = PathBuf::from(value.trim());
            if path.is_dir() {
                out.push(path);
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        let direct = home.join("OneDrive");
        if direct.is_dir() {
            out.push(direct);
        }
        if let Ok(entries) = fs::read_dir(&home) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if name.starts_with("OneDrive") && entry.path().is_dir() {
                    out.push(entry.path());
                }
            }
        }
    }
    out
}

fn list_children(path: &Path, limits: &InspectLimits) -> (Vec<DirSummary>, u32) {
    let Ok(entries) = fs::read_dir(path) else {
        return (Vec::new(), 0);
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if skip_dir_name(name) {
            continue;
        }
        let child = entry.path();
        if !is_real_dir(&child) {
            continue;
        }
        dirs.push(child);
    }
    dirs.sort_by(|a, b| folder_name(a).to_lowercase().cmp(&folder_name(b).to_lowercase()));
    let omitted = dirs.len().saturating_sub(limits.max_children) as u32;
    dirs.truncate(limits.max_children);
    let children = dirs
        .into_iter()
        .map(|child| inspect_dir(&child, "", limits, 0))
        .collect();
    (children, omitted)
}

fn count_indexable_files(root: &Path, limits: &InspectLimits) -> (u32, bool) {
    let mut count = 0u32;
    let mut visits = 0u32;
    let mut capped = false;
    let mut stack = vec![(root.to_path_buf(), 0u32)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visits = visits.saturating_add(1);
            if visits > limits.visit_cap || count >= limits.file_count_cap {
                capped = true;
                return (count, capped);
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let path = entry.path();
            if is_real_dir(&path) {
                if skip_dir_name(name) || depth + 1 > limits.count_max_depth {
                    continue;
                }
                stack.push((path, depth + 1));
                continue;
            }
            if !is_real_file(&path) {
                continue;
            }
            if crate::extractor::is_supported(&path) || crate::ocr::is_scan_image(&path) {
                count = count.saturating_add(1);
            }
        }
    }
    (count, capped)
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.is_dir() && !meta.file_type().is_symlink())
        .unwrap_or(false)
}

fn is_real_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.is_file() && !meta.file_type().is_symlink())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "argos-folder-inspect-{label}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn skips_hidden_and_system_folders_and_counts_indexable_files() {
        let root = temp_dir("skip");
        let docs = root.join("Documents");
        fs::create_dir_all(docs.join("案件")).unwrap();
        fs::create_dir_all(docs.join(".git")).unwrap();
        fs::create_dir_all(docs.join("node_modules")).unwrap();
        fs::create_dir_all(docs.join("AppData")).unwrap();
        fs::write(docs.join("memo.txt"), "本文").unwrap();
        fs::write(docs.join("案件").join("契約.docx"), "x").unwrap();
        fs::write(docs.join(".git").join("hidden.txt"), "no").unwrap();
        fs::write(docs.join("node_modules").join("pkg.txt"), "no").unwrap();
        fs::write(docs.join("skip.bin"), "no").unwrap();

        let summary = inspect_registered(&docs, &InspectLimits::default());
        assert!(summary.exists);
        assert_eq!(summary.indexable_files, 2);
        assert!(!summary.files_capped);
        assert_eq!(summary.children.len(), 1);
        assert_eq!(summary.children[0].name, "案件");
        assert_eq!(summary.children[0].indexable_files, 1);
        let lines = format_summary_lines(&summary, 0).join("\n");
        assert!(lines.contains("案件"), "{lines}");
        assert!(!lines.contains(".git"), "{lines}");
        assert!(!lines.contains("node_modules"), "{lines}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn truncates_children_and_notes_the_rest() {
        let root = temp_dir("cap");
        for index in 0..6 {
            fs::create_dir_all(root.join(format!("d{index}"))).unwrap();
        }
        let limits = InspectLimits {
            max_children: 3,
            ..InspectLimits::default()
        };
        let summary = inspect_registered(&root, &limits);
        assert_eq!(summary.children.len(), 3);
        assert_eq!(summary.omitted_children, 3);
        let lines = format_summary_lines(&summary, 0).join("\n");
        assert!(lines.contains("ほか 3 フォルダ"), "{lines}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn discovers_standard_roots_and_one_child_level() {
        let home = temp_dir("discover");
        let docs = home.join("Documents");
        let desktop = home.join("Desktop");
        fs::create_dir_all(docs.join("案件")).unwrap();
        fs::create_dir_all(docs.join(".secret")).unwrap();
        fs::create_dir_all(&desktop).unwrap();
        fs::write(docs.join("a.txt"), "a").unwrap();
        fs::write(docs.join("案件").join("b.md"), "b").unwrap();
        fs::write(desktop.join("c.pdf"), "c").unwrap();

        let roots = vec![
            StandardRoot {
                label: "ドキュメント".into(),
                path: docs.clone(),
            },
            StandardRoot {
                label: "デスクトップ".into(),
                path: desktop.clone(),
            },
        ];
        let found = discover_setup_candidates_from(&roots, &[], &InspectLimits::default());
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].label, "ドキュメント");
        assert!(found[0].children.iter().any(|child| child.name == "案件"));
        assert!(!found[0].children.iter().any(|child| child.name == ".secret"));
        assert_eq!(found[1].indexable_files, 1);

        let registered = vec![docs.clone()];
        let remaining = discover_setup_candidates_from(&roots, &registered, &InspectLimits::default());
        assert!(remaining.iter().any(|item| item.path == desktop));
        assert!(!remaining.iter().any(|item| item.path == docs));
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn candidate_children_drop_already_registered_subfolders() {
        let home = temp_dir("registered-child");
        let docs = home.join("Documents");
        let cases = docs.join("案件");
        let other = docs.join("メモ");
        fs::create_dir_all(&cases).unwrap();
        fs::create_dir_all(&other).unwrap();
        let roots = vec![StandardRoot {
            label: "ドキュメント".into(),
            path: docs.clone(),
        }];
        let found = discover_setup_candidates_from(&roots, &[cases.clone()], &InspectLimits::default());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, docs);
        assert!(found[0].children.iter().any(|child| child.path == other));
        assert!(!found[0].children.iter().any(|child| child.path == cases));
        let covered = discover_setup_candidates_from(&roots, &[docs.clone()], &InspectLimits::default());
        assert!(covered.is_empty());
        assert!(is_under_registered(
            Path::new(r"D:\Users\me\Documents"),
            &[PathBuf::from(r"D:\")]
        ));
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn file_count_stops_at_the_cap() {
        let root = temp_dir("files");
        for index in 0..8 {
            fs::write(root.join(format!("n{index}.txt")), "x").unwrap();
        }
        let limits = InspectLimits {
            file_count_cap: 3,
            visit_cap: 50,
            ..InspectLimits::default()
        };
        let summary = inspect_dir(&root, "", &limits, 0);
        assert_eq!(summary.indexable_files, 3);
        assert!(summary.files_capped);
        let _ = fs::remove_dir_all(root);
    }
}
