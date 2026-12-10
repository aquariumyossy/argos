//! Read-only layout for indexed Word and Excel files.
//!
//! The preview window asks for this instead of the plain extracted text.
//! Rendering stays on the machine: zip and calamine, no network.

mod docx;
mod xlsx;
mod xlsx_format;
mod xmlutil;

use std::path::Path;

use serde::Serialize;

pub const PARTIAL_NOTICE: &str = "一部の要素は表示されません";

const MAX_OFFICE_BYTES: u64 = 40 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OfficePreview {
    pub kind: String,
    pub partial: bool,
    pub notice: Option<String>,
    /// Rows, columns, or blocks past the preview cap were left out.
    pub limit_notice: Option<String>,
    pub blocks: Vec<DocBlock>,
    pub sheets: Vec<SheetPreview>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DocBlock {
    Paragraph {
        heading: u8,
        align: Align,
        runs: Vec<TextRun>,
    },
    Table {
        rows: Vec<TableRow>,
    },
    PageBreak,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TextRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size_pt: Option<f32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableRow {
    pub cells: Vec<TableCell>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableCell {
    pub blocks: Vec<DocBlock>,
    pub colspan: u32,
    pub rowspan: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SheetPreview {
    pub name: String,
    pub col_widths_px: Vec<u32>,
    pub rows: Vec<Vec<SheetCell>>,
    /// The sheet XML was read, but calamine could not read its values.
    pub read_error: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SheetCell {
    pub text: String,
    pub colspan: u32,
    pub rowspan: u32,
    pub covered: bool,
    /// `wrapText` from the cell style. Omitted when the cell does not wrap.
    #[serde(default, skip_serializing_if = "is_false")]
    pub wrap: bool,
    /// Explicit horizontal alignment. Omitted for General.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// `red` when the number format's section asks for red text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Text paints over the empty cells to the right. Those cells keep their borders.
    #[serde(default, skip_serializing_if = "is_false")]
    pub spill: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

pub fn load(path: &Path) -> Result<OfficePreview, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "docx" => docx::load(path),
        "xlsx" => xlsx::load(path),
        _ => Err("プレビューできるのは .docx と .xlsx です。".into()),
    }
}

fn finish(
    kind: &str,
    partial: bool,
    limit_notice: Option<String>,
    blocks: Vec<DocBlock>,
    sheets: Vec<SheetPreview>,
) -> OfficePreview {
    OfficePreview {
        kind: kind.to_string(),
        partial,
        notice: partial.then(|| PARTIAL_NOTICE.to_string()),
        limit_notice,
        blocks,
        sheets,
    }
}

fn file_too_large(path: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|_| "ファイルを読めません。".to_string())?;
    if !meta.is_file() {
        return Err("ファイルを読めません。".into());
    }
    if meta.len() > MAX_OFFICE_BYTES {
        return Err("ファイルが大きすぎます。".into());
    }
    Ok(())
}

pub(crate) fn read_zip_string(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
) -> Result<Option<String>, String> {
    let entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(_) => return Ok(None),
    };
    // The declared size can be wrong. Read one byte past the cap and refuse that.
    let mut limited = std::io::Read::take(entry, MAX_OFFICE_BYTES + 1);
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut limited, &mut buf)
        .map_err(|_| "ファイルを読めません。".to_string())?;
    if buf.len() as u64 > MAX_OFFICE_BYTES {
        return Err("ファイルが大きすぎます。".into());
    }
    let text = String::from_utf8(buf).map_err(|_| "ファイルを読めません。".to_string())?;
    Ok(Some(text))
}

pub(crate) fn zip_names(archive: &mut zip::ZipArchive<std::fs::File>) -> Vec<String> {
    (0..archive.len())
        .filter_map(|i| {
            archive
                .by_index(i)
                .ok()
                .map(|e| e.name().replace('\\', "/"))
        })
        .collect()
}
