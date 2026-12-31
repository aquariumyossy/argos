//! Checks every tool call's JSON arguments before a tool runs.
//!
//! Cut-off or invalid JSON is an error, never `{}`. A top-level key the tool does
//! not take stops a write tool and is noted after a read tool. History keeps a
//! valid JSON object so the next request is not rejected by the server.

use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

use serde_json::{json, Map, Value};

use crate::llm::tools;

const NOTE_PREFIX: &str = "（指定できない引数は無視しました: ";

pub fn invalid_arguments_message(name: &str) -> String {
    format!(
        "エラー: {name} の引数が JSON として途中で切れているか壊れているため、実行していません。引数全体を正しい JSON オブジェクトにして、もう一度呼んでください。"
    )
}

/// An absent or blank value is an empty object. Anything else must be an object.
pub fn parse_object(arguments: &str) -> Option<Value> {
    let trimmed = arguments.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Some(json!({}));
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .filter(Value::is_object)
}

pub fn parse_tool_arguments(name: &str, arguments: &str) -> Result<Value, String> {
    parse_object(arguments).ok_or_else(|| invalid_arguments_message(name))
}

/// What conversation history stores. Call ids are untouched.
pub fn history_arguments(arguments: &str) -> String {
    if serde_json::from_str::<Value>(arguments).is_ok_and(|value| value.is_object()) {
        arguments.to_string()
    } else {
        "{}".to_string()
    }
}

/// [`history_arguments`] over a stored `tool_calls` array.
pub fn normalize_history_calls(calls: &Value) -> Value {
    let mut calls = calls.clone();
    for call in calls.as_array_mut().into_iter().flatten() {
        let Some(function) = call.get_mut("function").and_then(Value::as_object_mut) else {
            continue;
        };
        let arguments = match function.get("arguments") {
            Some(Value::String(text)) => history_arguments(text),
            Some(object @ Value::Object(_)) => object.to_string(),
            _ => "{}".to_string(),
        };
        function.insert("arguments".into(), Value::String(arguments));
    }
    calls
}

/// Apply aliases, then look for keys the tool does not take. A write tool with
/// one returns `Err` and must not run. A read tool returns the note to append.
pub fn check_keys(name: &str, args: &mut Value) -> Result<Option<String>, String> {
    let Some(map) = args.as_object_mut() else {
        return Ok(None);
    };
    apply_aliases(name, map);
    let Some(schema) = schema_keys().get(name) else {
        return Ok(None);
    };
    let unknown: Vec<&str> = map
        .keys()
        .map(String::as_str)
        .filter(|key| !schema.contains(*key) && !accepted_outside_schema(name, key))
        .collect();
    if unknown.is_empty() {
        return Ok(None);
    }
    let unknown = unknown.join("、");
    if !writes(name, args) {
        return Ok(Some(format!("{NOTE_PREFIX}{unknown}）")));
    }
    let valid = if schema.is_empty() {
        "なし".to_string()
    } else {
        schema
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("、")
    };
    Err(format!(
        "エラー: {name} に指定できない引数があるため、実行も保存もしていません: {unknown}。指定できる引数: {valid}。名前を直して、もう一度呼んでください。"
    ))
}

fn apply_aliases(name: &str, map: &mut Map<String, Value>) {
    if name == tools::TOOL_EDIT_OFFICE && !map.contains_key("replacements") {
        if let Some(value) = map.remove("replace_texts") {
            map.insert("replacements".into(), value);
        }
    }
}

/// Top-level properties of every schema the app can offer.
fn schema_keys() -> &'static HashMap<String, BTreeSet<String>> {
    static KEYS: OnceLock<HashMap<String, BTreeSet<String>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let mut out: HashMap<String, BTreeSet<String>> = HashMap::new();
        for schema in [
            tools::tools_schema_with(true, false, false, true, true, true),
            tools::tools_schema_with(true, true, false, true, true, true),
            tools::tools_schema_with(true, false, true, true, true, true),
            tools::tools_schema_with(true, false, false, true, false, true),
            tools::routine_tools_schema(true),
            serde_json::json!([crate::llm::subagent::tool_schema()]),
        ] {
            for tool in schema.as_array().into_iter().flatten() {
                let Some(name) = tool.pointer("/function/name").and_then(Value::as_str) else {
                    continue;
                };
                let keys = out.entry(name.to_string()).or_default();
                if let Some(properties) = tool
                    .pointer("/function/parameters/properties")
                    .and_then(Value::as_object)
                {
                    keys.extend(properties.keys().cloned());
                }
            }
        }
        out
    })
}

/// Spellings the implementation already reads, and keys it rejects with a more
/// specific message of its own.
fn accepted_outside_schema(name: &str, key: &str) -> bool {
    const FONT: &[&str] = &["font_name", "size", "font_size", "fontSize"];
    const WORD_FORMAT: &[&str] = &[
        "font",
        "font_family",
        "fontFamily",
        "east_asia_font",
        "eastAsiaFont",
        "east_asia",
        "page",
        "page_number",
        "pageNumber",
        "heading_numbers",
        "headingNumbers",
    ];
    let listed = |keys: &[&str]| keys.contains(&key);
    match name {
        tools::TOOL_EDIT_OFFICE => {
            listed(FONT)
                || listed(WORD_FORMAT)
                || listed(crate::xlsx_fmt::EXCEL_KEYS)
                || listed(&[
                    "cite_no",
                    "filename",
                    "file",
                    "path",
                    "fresh",
                    "new_filename",
                    "overwrite",
                    "tracked",
                    "replacements",
                    "find",
                    "from",
                    "old",
                    "replace",
                    "to",
                    "new",
                    "comment",
                    "note",
                    "paragraphs",
                    "creator",
                    "clear_creator",
                    "last_modified_by",
                    "clear_last_modified_by",
                ])
        }
        tools::TOOL_CREATE_DOCX => {
            listed(FONT)
                || listed(WORD_FORMAT)
                || listed(crate::xlsx_fmt::EXCEL_KEYS)
                || key == "sheets"
        }
        tools::TOOL_CREATE_XLSX => {
            listed(FONT) || listed(&["font", "fontName"]) || listed(crate::xlsx_fmt::WORD_KEYS)
        }
        tools::TOOL_CREATE_HTML | tools::TOOL_EDIT_HTML => key == "name",
        tools::TOOL_COPY_INDEXED_OFFICE => listed(&["paragraph_id", "id"]),
        tools::TOOL_LAW => listed(&["law", "article"]),
        tools::TOOL_SEARCH => key == "ext" || key == "query",
        tools::TOOL_SEARCH_WEB => key == "ext",
        crate::llm::output_files::TOOL_OUTPUT_FILE => key == "name",
        crate::llm::created_files::TOOL_DELETE_OUTPUT => key == "name",
        "create_routine" | "update_routine" => {
            listed(&["schedule_kind", "interval_minutes", "once_at"])
        }
        _ => false,
    }
}

fn writes(name: &str, args: &Value) -> bool {
    match name {
        tools::TOOL_EDIT_OFFICE
        | tools::TOOL_CREATE_DOCX
        | tools::TOOL_CREATE_XLSX
        | tools::TOOL_CREATE_HTML
        | tools::TOOL_EDIT_HTML
        | tools::TOOL_EDIT_SCAN
        | tools::TOOL_CREATE_NOTE
        | tools::TOOL_WRITE_NOTE
        | tools::TOOL_UPDATE_SETTING
        | tools::TOOL_COPY_INDEXED_OFFICE
        | crate::llm::created_files::TOOL_DELETE_OUTPUT => true,
        crate::llm::output_files::TOOL_OUTPUT_FILE => args
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|action| action.trim() == "rename"),
        _ => crate::routines::manage::chat_routine_tool_mutates(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_or_non_object_json_is_never_an_empty_object() {
        for bad in [r#"{"query":"契"#, "[1]", r#""{}""#, "query=a"] {
            let err = parse_tool_arguments(tools::TOOL_SEARCH, bad).unwrap_err();
            assert!(err.contains("壊れている"), "{err}");
            assert_eq!(history_arguments(bad), "{}");
        }
        for empty in ["", "  ", "null"] {
            assert_eq!(parse_object(empty), Some(json!({})));
            assert_eq!(history_arguments(empty), "{}");
        }
        assert_eq!(history_arguments(r#"{"a":1}"#), r#"{"a":1}"#);
    }

    #[test]
    fn stored_calls_keep_ids_and_get_valid_arguments() {
        let calls = json!([
            {"id": "call-1", "type": "function", "function": {"name": "create_docx", "arguments": "{\"blocks\":["}},
            {"id": "call-2", "type": "function", "function": {"name": "read_unit", "arguments": {"cite_no": 1}}}
        ]);
        let fixed = normalize_history_calls(&calls);
        assert_eq!(fixed[0]["id"], "call-1");
        assert_eq!(fixed[0]["function"]["arguments"], "{}");
        assert_eq!(fixed[1]["id"], "call-2");
        assert_eq!(fixed[1]["function"]["arguments"], r#"{"cite_no":1}"#);
    }

    #[test]
    fn write_tools_reject_unknown_keys_and_list_valid_ones() {
        for name in [
            tools::TOOL_EDIT_OFFICE,
            tools::TOOL_CREATE_DOCX,
            tools::TOOL_CREATE_XLSX,
            tools::TOOL_CREATE_HTML,
            tools::TOOL_EDIT_HTML,
            tools::TOOL_EDIT_SCAN,
            tools::TOOL_CREATE_NOTE,
            tools::TOOL_WRITE_NOTE,
            tools::TOOL_UPDATE_SETTING,
            tools::TOOL_COPY_INDEXED_OFFICE,
            "create_routine",
            "update_routine",
            "set_routine_enabled",
            "delete_routine",
            "delete_output_file",
        ] {
            let mut args = json!({"mystery": 1});
            let err = check_keys(name, &mut args).unwrap_err();
            assert!(err.contains("mystery"), "{name}: {err}");
            assert!(err.contains("指定できる引数"), "{name}: {err}");
        }
        let mut rename = json!({"action": "rename", "filename": "a.docx", "newname": "b.docx"});
        let err = check_keys("output_file", &mut rename).unwrap_err();
        assert!(err.contains("newname"), "{err}");
        assert!(err.contains("new_filename"), "{err}");
    }

    #[test]
    fn read_tools_run_and_note_the_ignored_keys() {
        for (name, mut args) in [
            (tools::TOOL_SEARCH, json!({"query": "a", "limit": 3})),
            (tools::TOOL_READ, json!({"cite_no": 1, "limit": 3})),
            ("output_file", json!({"action": "list", "limit": 3})),
            ("list_routines", json!({"limit": 3})),
        ] {
            let note = check_keys(name, &mut args).unwrap().expect(name);
            assert!(note.contains("limit"), "{name}: {note}");
        }
        let mut unknown_tool = json!({"limit": 3});
        assert_eq!(check_keys("no_such_tool", &mut unknown_tool), Ok(None));
        let mut query_only = json!({"query": "AlphaOnlyTerm"});
        assert_eq!(
            check_keys(tools::TOOL_SEARCH, &mut query_only),
            Ok(None),
            "query stays accepted at runtime"
        );
    }

    #[test]
    fn law_article_top_level_law_and_article_are_not_noted_as_ignored() {
        let mut args = json!({"law": "民法", "article": "555"});
        assert_eq!(check_keys(tools::TOOL_LAW, &mut args), Ok(None));
    }

    #[test]
    fn replace_texts_becomes_replacements_in_edit_office() {
        let mut args =
            json!({"filename": "a.docx", "replace_texts": [{"find": "甲", "replace": "乙"}]});
        assert_eq!(check_keys(tools::TOOL_EDIT_OFFICE, &mut args), Ok(None));
        assert!(args.get("replace_texts").is_none());
        assert_eq!(args["replacements"][0]["find"], "甲");
        let mut both = json!({"replacements": [], "replace_texts": []});
        let err = check_keys(tools::TOOL_EDIT_OFFICE, &mut both).unwrap_err();
        assert!(err.contains("replace_texts"), "{err}");
    }

    #[test]
    fn edit_office_takes_position_and_formula_arguments() {
        let mut args = json!({
            "filename": "a.docx",
            "targets": [{"index": 1, "text": "甲"}],
            "operations": [{"op": "clone", "table": 1, "row": 2}],
            "freeze_formulas": true
        });
        assert_eq!(check_keys(tools::TOOL_EDIT_OFFICE, &mut args), Ok(None));
        let mut unknown = json!({"filename": "a.docx", "rows": []});
        assert!(check_keys(tools::TOOL_EDIT_OFFICE, &mut unknown).is_err());
    }

    #[test]
    fn spellings_the_tools_already_read_are_not_unknown() {
        for (name, mut args) in [
            (
                tools::TOOL_EDIT_OFFICE,
                json!({"file": "a.docx", "find": "甲", "to": "乙", "fontSize": 11, "creator": "x"}),
            ),
            (
                tools::TOOL_CREATE_DOCX,
                json!({"filename": "a", "fontFamily": "x", "pageNumber": "center", "blocks": []}),
            ),
            (
                tools::TOOL_CREATE_XLSX,
                json!({"font_name": "x", "sheets": []}),
            ),
            (
                tools::TOOL_CREATE_HTML,
                json!({"name": "a", "html": "<p></p>"}),
            ),
            (
                "create_routine",
                json!({"name": "a", "schedule_kind": "daily"}),
            ),
        ] {
            assert_eq!(check_keys(name, &mut args), Ok(None), "{name}");
        }
    }
}
