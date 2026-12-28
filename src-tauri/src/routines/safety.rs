//! Tools a background routine may call. Destructive edits and outbound sends stay off.

use crate::llm::tools::{
    TOOL_CREATE_NOTE, TOOL_LAW, TOOL_LIST_CALENDAR, TOOL_LIST_NOTES, TOOL_READ, TOOL_READ_NOTE,
    TOOL_READ_USAGE, TOOL_SEARCH, TOOL_WRITE_NOTE,
};
use crate::llm::folder_list::TOOL_LIST_FOLDERS;

/// Read, search, summarize, and note-taking only.
pub fn routine_allows_tool(name: &str) -> bool {
    matches!(
        name,
        TOOL_LIST_FOLDERS
            | TOOL_SEARCH
            | TOOL_LAW
            | TOOL_LIST_CALENDAR
            | TOOL_READ
            | TOOL_LIST_NOTES
            | TOOL_READ_NOTE
            | TOOL_CREATE_NOTE
            | TOOL_WRITE_NOTE
            | TOOL_READ_USAGE
    )
}

pub fn routine_blocked_tool_message(name: &str) -> String {
    format!(
        "行動予定では {name} は使えません。検索、閲覧、要約、ノートへの記録だけができます。"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::create_office::{TOOL_CREATE_DOCX, TOOL_CREATE_XLSX};
    use crate::llm::tools::{TOOL_READ_URL, TOOL_SEARCH_WEB, TOOL_UPDATE_SETTING};

    #[test]
    fn allows_read_search_and_notes() {
        for name in [
            TOOL_LIST_FOLDERS,
            TOOL_SEARCH,
            TOOL_LAW,
            TOOL_LIST_CALENDAR,
            TOOL_READ,
            TOOL_LIST_NOTES,
            TOOL_READ_NOTE,
            TOOL_CREATE_NOTE,
            TOOL_WRITE_NOTE,
            TOOL_READ_USAGE,
        ] {
            assert!(routine_allows_tool(name), "{name}");
        }
    }

    #[test]
    fn routine_schema_includes_read_usage() {
        let schema = crate::llm::tools::routine_tools_schema(true).to_string();
        assert!(schema.contains(TOOL_READ_USAGE), "{schema}");
    }

    #[test]
    fn blocks_destructive_and_outbound_tools() {
        for name in [
            TOOL_CREATE_DOCX,
            TOOL_CREATE_XLSX,
            TOOL_SEARCH_WEB,
            TOOL_READ_URL,
            TOOL_UPDATE_SETTING,
            "delete_output_file",
            "edit_office",
            "create_html",
            "edit_html",
            "edit_scan",
            "copy_indexed_office",
            "create_routine",
            "delete_routine",
            "search_routine_runs",
        ] {
            assert!(!routine_allows_tool(name), "{name}");
        }
    }
}
