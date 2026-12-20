//! Folder tree for the chat tool `list_folders`.
//!
//! Manual search already knows every indexed subfolder through `collect_search_scopes`.
//! Chat reuses that tree, adds document counts, and can walk deeper than the one-level
//! summary shown in setup status. Listing is optional: the model asks only when a full
//! folder path would help. Nothing here narrows a later search.

use serde_json::{json, Value};

use crate::db::RecentSearchScope;
use crate::pathutil;
use crate::search::SearchScopeRow;
use crate::state::AppState;

pub const TOOL_LIST_FOLDERS: &str = "list_folders";

/// Folders printed in one reply. Extra rows are counted, not listed.
pub const LIST_CAP: usize = 80;

const LIST_FOOTER: &str = "フォルダの一覧は任意です。過去の類似文書や書式を探すときは、一覧を使わずフォルダを横断して search_index してください。一覧を見ただけでは検索範囲は変わりません。";

/// Schema offered only while this thread's index search is on.
pub fn tool_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": TOOL_LIST_FOLDERS,
            "description": "索引フォルダのパスと文書数。任意。検索は絞らない。",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "この配下だけ。" },
                    "query": { "type": "string", "description": "フォルダ名の一部。" }
                }
            }
        }
    })
}

/// Folder listing for one tool call. Honours the thread scope as a hard limit.
pub fn list_folders_text(state: &AppState, args: &Value, thread_scope: Option<&str>) -> String {
    let thread = thread_scope
        .map(crate::llm::tools::parse_thread_scopes)
        .unwrap_or_default();
    if crate::llm::tools::scopes_are_remote_only(&thread) {
        return "この会話の索引検索は別PCの共有フォルダだけです。このPCのフォルダ一覧はありません。"
            .into();
    }

    let folders = state.db.list_folders().unwrap_or_default();
    let scopes = match crate::search::collect_search_scopes(&folders, |folder_id| {
        state
            .db
            .list_file_paths_by_folder(folder_id)
            .map_err(|e| e.to_string())
    }) {
        Ok(rows) => rows,
        Err(err) => return format!("フォルダ一覧を取得できませんでした（{err}）。"),
    };
    let mut file_paths: Vec<String> = Vec::new();
    for folder in folders.iter().filter(|folder| folder.enabled) {
        if let Ok(paths) = state.db.list_file_paths_by_folder(folder.id) {
            file_paths.extend(paths);
        }
    }

    let recent = state.db.list_recent_search_scopes();
    let mail_folders = if state.settings.read().mail_enabled {
        state
            .db
            .list_indexed_email_folder_names()
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    format_folder_list(
        &scopes,
        &file_paths,
        &recent,
        &mail_folders,
        path,
        query,
        &thread,
    )
}

/// Render the indexed folder tree. `file_paths` are the indexed documents used for counts.
pub fn format_folder_list(
    scopes: &[SearchScopeRow],
    file_paths: &[String],
    recent: &[RecentSearchScope],
    mail_folders: &[String],
    path: Option<&str>,
    query: Option<&str>,
    thread_scopes: &[String],
) -> String {
    if let Some(requested) = path {
        if !folder_visible(requested, thread_scopes) {
            return format!(
                "「{requested}」はこの会話の検索範囲の外です。範囲内のフォルダだけを一覧できます。"
            );
        }
    }

    let mut rows: Vec<&SearchScopeRow> = scopes
        .iter()
        .filter(|row| folder_visible(&row.path, thread_scopes))
        .filter(|row| path_matches(row, path))
        .filter(|row| query_matches(row, query))
        .collect();
    rows.sort_by(|a, b| {
        a.path
            .to_ascii_lowercase()
            .cmp(&b.path.to_ascii_lowercase())
    });

    let omitted = rows.len().saturating_sub(LIST_CAP);
    rows.truncate(LIST_CAP);

    let mut lines = Vec::new();
    lines.push("索引フォルダ".to_string());
    if rows.is_empty() {
        if scopes
            .iter()
            .any(|row| folder_visible(&row.path, thread_scopes))
        {
            lines.push("- 条件に合うフォルダはありません".into());
        } else {
            lines.push("- 登録フォルダはありません".into());
        }
    } else {
        for row in rows {
            let count = document_count(&row.path, file_paths);
            let kind = if row.is_root { "登録" } else { "配下" };
            lines.push(format!("- {} （{}、文書 {}件）", row.path, kind, count));
        }
        if omitted > 0 {
            lines.push(format!(
                "- ほか {omitted} フォルダ。path か query で絞ってください。"
            ));
        }
    }

    let recent_rows: Vec<&RecentSearchScope> = recent
        .iter()
        .filter(|row| folder_visible(&row.path, thread_scopes))
        .filter(|row| path.is_none_or(|prefix| pathutil::path_starts_with(&row.path, prefix)))
        .filter(|row| {
            query.is_none_or(|q| {
                contains_ignore_case(&row.path, q) || contains_ignore_case(&row.label, q)
            })
        })
        .collect();
    if !recent_rows.is_empty() {
        lines.push(String::new());
        lines.push("最近使った検索範囲（候補のヒント。検索は制限しない）".into());
        for row in recent_rows {
            let label = row.label.trim();
            if label.is_empty() || label.eq_ignore_ascii_case(&row.path) {
                lines.push(format!("- {}", row.path));
            } else {
                lines.push(format!("- {} （{}）", row.path, label));
            }
        }
    }

    let mail_rows = visible_mail_folders(mail_folders, path, query, thread_scopes);
    if !mail_rows.is_empty() {
        lines.push(String::new());
        lines.push("メールフォルダ".into());
        for scope in mail_rows {
            lines.push(format!("- {scope}"));
        }
    }

    lines.push(String::new());
    lines.push(LIST_FOOTER.into());
    lines.join("\n")
}

/// Mail folders are not a filesystem tree. Show them when the thread can search mail.
fn visible_mail_folders(
    mail_folders: &[String],
    path: Option<&str>,
    query: Option<&str>,
    thread_scopes: &[String],
) -> Vec<String> {
    if let Some(prefix) = path {
        if !prefix.starts_with("mailfolder:") {
            return Vec::new();
        }
    } else if !thread_scopes.is_empty()
        && !thread_scopes
            .iter()
            .any(|scope| scope.starts_with("mailfolder:"))
    {
        return Vec::new();
    }
    mail_folders
        .iter()
        .map(|name| format!("mailfolder:{name}"))
        .filter(|scope| {
            path.is_none_or(|prefix| scope.eq_ignore_ascii_case(prefix))
                && (thread_scopes.is_empty()
                    || thread_scopes
                        .iter()
                        .any(|limit| limit.eq_ignore_ascii_case(scope)))
                && query.is_none_or(|q| contains_ignore_case(scope, q))
        })
        .collect()
}

fn folder_visible(path: &str, thread_scopes: &[String]) -> bool {
    if thread_scopes.is_empty() {
        return true;
    }
    if path.starts_with("mailfolder:") {
        return thread_scopes
            .iter()
            .any(|scope| scope.eq_ignore_ascii_case(path));
    }
    thread_scopes.iter().any(|scope| {
        if scope.starts_with("mailfolder:") {
            return false;
        }
        // The thread scope is a hard limit. Ancestors sit outside it and would
        // expose sibling folders and their document counts.
        pathutil::path_starts_with(path, scope)
    })
}

fn path_matches(row: &SearchScopeRow, path: Option<&str>) -> bool {
    let Some(prefix) = path else {
        return true;
    };
    if prefix.starts_with("mailfolder:") {
        return false;
    }
    pathutil::path_starts_with(&row.path, prefix)
}

fn query_matches(row: &SearchScopeRow, query: Option<&str>) -> bool {
    let Some(query) = query else {
        return true;
    };
    contains_ignore_case(&row.path, query) || contains_ignore_case(&row.label, query)
}

fn document_count(folder: &str, file_paths: &[String]) -> u32 {
    file_paths
        .iter()
        .filter(|path| pathutil::path_starts_with(path, folder))
        .count() as u32
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::FolderRow;
    use crate::search::collect_search_scopes;

    fn folder(id: i64, path: &str) -> FolderRow {
        FolderRow {
            id,
            path: path.to_string(),
            public_path: String::new(),
            enabled: true,
            indexed_count: 0,
            exists: false,
            share_remote: false,
            index_status: String::new(),
            index_updated_at: None,
            index_busy: false,
        }
    }

    fn nested_tree() -> (Vec<SearchScopeRow>, Vec<String>) {
        let root = r"C:\docs";
        let paths = vec![
            format!(r"{root}\案件A\準備書面\訴状.txt"),
            format!(r"{root}\案件A\証拠\契約.pdf"),
            format!(r"{root}\案件B\メモ.md"),
            format!(r"{root}\法令\民法.txt"),
        ];
        let scopes = collect_search_scopes(&[folder(1, root)], |_| Ok(paths.clone())).unwrap();
        (scopes, paths)
    }

    #[test]
    fn lists_deeper_indexed_subfolders_with_document_counts() {
        let (scopes, paths) = nested_tree();
        let text = format_folder_list(&scopes, &paths, &[], &[], None, None, &[]);
        assert!(text.contains(r"C:\docs\案件A\準備書面"), "{text}");
        assert!(text.contains(r"C:\docs\案件A\証拠"), "{text}");
        assert!(text.contains("文書 4件"), "{text}");
        assert!(text.contains("文書 2件"), "{text}");
        assert!(text.contains("任意"), "{text}");
        assert!(text.contains("横断"), "{text}");
    }

    #[test]
    fn query_finds_the_full_path_of_a_nested_folder() {
        let (scopes, paths) = nested_tree();
        let text = format_folder_list(&scopes, &paths, &[], &[], None, Some("準備書面"), &[]);
        assert!(text.contains(r"C:\docs\案件A\準備書面"), "{text}");
        assert!(!text.contains(r"C:\docs\案件B"), "{text}");
    }

    #[test]
    fn path_lists_only_that_subtree() {
        let (scopes, paths) = nested_tree();
        let text = format_folder_list(&scopes, &paths, &[], &[], Some(r"C:\docs\案件A"), None, &[]);
        assert!(text.contains(r"C:\docs\案件A\準備書面"), "{text}");
        assert!(!text.contains(r"C:\docs\案件B"), "{text}");
        assert!(!text.contains(r"C:\docs\法令"), "{text}");
    }

    #[test]
    fn thread_scope_hides_folders_outside_the_limit() {
        let (scopes, paths) = nested_tree();
        let text = format_folder_list(
            &scopes,
            &paths,
            &[],
            &[],
            None,
            None,
            &[r"C:\docs\案件A".into()],
        );
        assert!(text.contains(r"C:\docs\案件A"), "{text}");
        assert!(text.contains(r"C:\docs\案件A\準備書面"), "{text}");
        assert!(!text.contains(r"C:\docs\案件B"), "{text}");
        assert!(
            !text.contains(r"- C:\docs （"),
            "parent folder must stay outside the thread scope: {text}"
        );
        assert!(
            !text.contains("文書 4件"),
            "parent count would include folders outside the scope: {text}"
        );
        assert!(text.contains("文書 2件"), "{text}");
        let outside = format_folder_list(
            &scopes,
            &paths,
            &[],
            &[],
            Some(r"C:\docs\案件B"),
            None,
            &[r"C:\docs\案件A".into()],
        );
        assert!(outside.contains("検索範囲の外"), "{outside}");
        let parent = format_folder_list(
            &scopes,
            &paths,
            &[],
            &[],
            Some(r"C:\docs"),
            None,
            &[r"C:\docs\案件A".into()],
        );
        assert!(parent.contains("検索範囲の外"), "{parent}");
        let recent = vec![RecentSearchScope {
            path: r"C:\docs".into(),
            label: "docs".into(),
        }];
        let hinted = format_folder_list(
            &scopes,
            &paths,
            &recent,
            &[],
            None,
            None,
            &[r"C:\docs\案件A".into()],
        );
        assert!(
            !hinted.contains("最近使った検索範囲"),
            "a parent recent scope is outside the thread limit: {hinted}"
        );
    }

    #[test]
    fn recent_scopes_are_hints_only() {
        let (scopes, paths) = nested_tree();
        let recent = vec![RecentSearchScope {
            path: r"C:\docs\案件B".into(),
            label: "案件B".into(),
        }];
        let text = format_folder_list(&scopes, &paths, &recent, &[], None, None, &[]);
        assert!(text.contains("最近使った検索範囲"), "{text}");
        assert!(text.contains("検索は制限しない"), "{text}");
        assert!(text.contains(r"C:\docs\案件B"), "{text}");
    }

    #[test]
    fn listing_does_not_claim_to_restrict_search() {
        let (scopes, paths) = nested_tree();
        let text = format_folder_list(&scopes, &paths, &[], &[], None, Some("案件A"), &[]);
        assert!(
            text.contains("一覧を見ただけでは検索範囲は変わりません"),
            "{text}"
        );
        assert!(!text.contains("このフォルダに限定"), "{text}");
    }
}
