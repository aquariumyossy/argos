//! `targets`: edits addressed by position instead of by text.

use serde_json::{Map, Value};

use super::cells;

const MAX_TARGETS: usize = 50;
const MAX_CELL_CHARS: usize = 32_767;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WordSpot {
    /// 1-based body paragraph, tables not counted.
    Paragraph(usize),
    Cell {
        table: usize,
        row: usize,
        /// 1-based grid column.
        column: usize,
        /// 1-based paragraph inside the cell. `None` writes the whole cell.
        line: Option<usize>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CellValue {
    Text(String),
    /// A JSON number, kept as written.
    Number(String),
    Bool(bool),
    /// Checked but still as written: sheet names are needed to normalize it.
    Formula(String),
}

#[derive(Debug, Clone)]
pub(crate) struct CellTarget {
    pub sheet: Option<String>,
    pub column: u32,
    pub row: u32,
    pub value: CellValue,
    /// The caller asked to overwrite a cell that holds a formula.
    pub replace_formula: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum Target {
    Word { spot: WordSpot, text: String },
    Cell(CellTarget),
}

pub(crate) fn parse(args: &Value) -> Result<Vec<Target>, String> {
    let items = super::value_list(args.get("targets"));
    if items.len() > MAX_TARGETS {
        return Err(format!(
            "targets は1回の呼び出しで {MAX_TARGETS} 件までです。"
        ));
    }
    if items.is_empty() && args.get("targets").is_some_and(|value| !is_blank(value)) {
        return Err("targets は {cell, value} や {index, text} の配列で指定してください。".into());
    }
    items.iter().map(parse_one).collect()
}

pub(crate) fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty() || text.trim() == "[]",
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

fn parse_one(item: &Value) -> Result<Target, String> {
    let Some(item) = item.as_object() else {
        return Err("targets の各要素はオブジェクトにしてください。".into());
    };
    let word = ["index", "table", "row", "column"]
        .iter()
        .any(|key| present(item, key).is_some());
    let cell = present(item, "cell").is_some();
    match (word, cell) {
        (true, false) => parse_word(item),
        (false, true) => parse_cell(item),
        (true, true) => Err(
            "targets の1件に Word の index/table と Excel の cell が混ざっています。どちらかにしてください。"
                .into(),
        ),
        (false, false) => Err(
            "targets には位置が必要です。Word は index か table・row・column、Excel は cell を指定してください。"
                .into(),
        ),
    }
}

fn present<'a>(item: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    item.get(key).filter(|value| match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        _ => true,
    })
}

pub(crate) fn position(item: &Map<String, Value>, key: &str) -> Result<Option<usize>, String> {
    let Some(value) = present(item, key) else {
        return Ok(None);
    };
    super::arg_i64(Some(value))
        .and_then(|number| usize::try_from(number).ok())
        .filter(|number| *number > 0)
        .map(Some)
        .ok_or_else(|| format!("{key} は 1 以上の整数で指定してください。"))
}

/// Text or a number written as text. `None` when the key is absent.
pub(crate) fn written_text(item: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| match item.get(*key)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

fn parse_word(item: &Map<String, Value>) -> Result<Target, String> {
    let index = position(item, "index")?;
    let table = position(item, "table")?;
    let row = position(item, "row")?;
    let column = position(item, "column")?;
    let line = position(item, "line")?;
    let spot = match (index, table, row, column) {
        (Some(index), None, None, None) => WordSpot::Paragraph(index),
        (None, Some(table), Some(row), Some(column)) => WordSpot::Cell {
            table,
            row,
            column,
            line,
        },
        _ => {
            return Err(
                "Word の位置は index だけか、table・row・column の3つで指定してください。".into(),
            )
        }
    };
    let Some(text) = written_text(item, &["text", "value"]) else {
        return Err("targets の Word の位置には text が必要です（消すときは \"\"）。".into());
    };
    if text.chars().count() > super::MAX_PARAGRAPH_CHARS {
        return Err("targets の text が長すぎます。".into());
    }
    Ok(Target::Word { spot, text })
}

fn parse_cell(item: &Map<String, Value>) -> Result<Target, String> {
    let raw = item
        .get("cell")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let Some((column, row)) = cells::parse_coordinate(raw) else {
        return Err(format!(
            "cell「{raw}」は B4 のような番地で指定してください。"
        ));
    };
    let sheet = item
        .get("sheet")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    let written = ["value", "text"]
        .iter()
        .find_map(|key| item.get(*key))
        .filter(|value| !value.is_null());
    let value = if let Some(formula) = present(item, "formula") {
        if written.is_some_and(|value| !is_blank(value)) {
            return Err(format!(
                "セル {raw} は value と formula のどちらか一方にしてください。"
            ));
        }
        let Some(formula) = formula.as_str() else {
            return Err(format!("セル {raw} の formula は文字列にしてください。"));
        };
        crate::llm::create_office::normalize_formula(formula)
            .map_err(|err| format!("セル {raw}: {err}"))?;
        // Kept as written; it is normalized again with the workbook's sheet names.
        CellValue::Formula(formula.to_string())
    } else {
        match written {
            Some(Value::String(text)) => CellValue::Text(text.clone()),
            Some(Value::Number(number)) => CellValue::Number(number.to_string()),
            Some(Value::Bool(flag)) => CellValue::Bool(*flag),
            _ => {
                return Err(format!(
                    "セル {raw} に入れる value がありません（消すときは \"\"）。"
                ))
            }
        }
    };
    if let CellValue::Text(text) = &value {
        if text.chars().count() > MAX_CELL_CHARS {
            return Err(format!("セル {raw} の文字列が長すぎます。"));
        }
        if text.trim_start().starts_with(['=', '＝']) {
            return Err(format!(
                "セル {raw} の value が = で始まっています。数式は value ではなく formula に指定してください。"
            ));
        }
    }
    Ok(Target::Cell(CellTarget {
        sheet,
        column,
        row,
        value,
        replace_formula: super::arg_bool(item.get("replace_formula")),
    }))
}
