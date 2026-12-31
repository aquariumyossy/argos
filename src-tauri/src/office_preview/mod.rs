//! Read-only layout for indexed Word and Excel files.
//!
//! The preview window asks for this instead of the plain extracted text.
//! Rendering stays on the machine: zip and calamine, no network.

mod docx;
mod docx_page;
mod xlsx;
mod xlsx_format;
mod xlsx_style;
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
    /// Word sheets stacked in reading order. Empty for Excel.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<DocPage>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DocBlock {
    Paragraph {
        heading: u8,
        align: Align,
        runs: Vec<TextRun>,
        /// This paragraph starts on a new sheet when the current one already has text.
        #[serde(default, skip_serializing_if = "is_false")]
        page_break_before: bool,
        /// Left indent in CSS pixels. Zero when the paragraph sits on the margin.
        #[serde(rename = "indentLeftPx", default, skip_serializing_if = "is_zero_i32")]
        indent_left_px: i32,
        /// Right indent in CSS pixels.
        #[serde(rename = "indentRightPx", default, skip_serializing_if = "is_zero_i32")]
        indent_right_px: i32,
        /// First-line indent in CSS pixels. Negative for a hanging indent.
        #[serde(rename = "textIndentPx", default, skip_serializing_if = "is_zero_i32")]
        text_indent_px: i32,
    },
    Table {
        rows: Vec<TableRow>,
        /// Column widths in CSS pixels. Empty when the file does not set them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        col_widths_px: Vec<u32>,
        /// `Some(false)` when every border is explicitly off. Absent keeps the grid lines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        borders: Option<bool>,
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

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VAlign {
    Top,
    Center,
    Bottom,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TextRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size_pt: Option<f32>,
    /// East Asian face when the run or the document default sets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub underline: bool,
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

/// One Word sheet. `block_indices` point at `OfficePreview.blocks` so the
/// story is not stored twice.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DocPage {
    pub width_px: u32,
    pub height_px: u32,
    pub margin_top_px: u32,
    pub margin_right_px: u32,
    pub margin_bottom_px: u32,
    pub margin_left_px: u32,
    pub block_indices: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SheetPreview {
    pub name: String,
    pub col_widths_px: Vec<u32>,
    /// Row height in CSS pixels, one entry per displayed row. Empty when the sheet is empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_heights_px: Vec<u32>,
    /// Shared cell looks. Cells point here with `style` so a large sheet does not repeat them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<CellStyle>,
    pub rows: Vec<Vec<SheetCell>>,
    /// The sheet XML was read, but calamine could not read its values.
    pub read_error: bool,
}

/// Shared look for many cells. Omitted fields mean the plain grid.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CellStyle {
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub underline: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size_pt: Option<f32>,
    /// `#RRGGBB`. Omitted for automatic or black. Number-format red stays on the cell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_color: Option<String>,
    /// Solid fill, `#RRGGBB`. Pattern fills are not reproduced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<CellBorder>,
    /// Typeface from the cell style. Omitted when the file does not name one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
}

/// One side of a cell border. Unknown styles are left out so the grid line stays.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BorderEdge {
    /// `thin`, `medium`, `thick`, `dotted`, `dashed`, or `double`.
    pub style: String,
    /// CSS pixel weight of that Excel style.
    pub weight: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CellBorder {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<BorderEdge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<BorderEdge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<BorderEdge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom: Option<BorderEdge>,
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
    /// Explicit vertical alignment. Omitted when the file leaves it unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valign: Option<VAlign>,
    /// `red` when the number format's section asks for red text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Text paints over the empty cells to the right. Those cells keep their borders.
    #[serde(default, skip_serializing_if = "is_false")]
    pub spill: bool,
    /// Index into the sheet's `styles` table.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<u32>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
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
        pages: Vec::new(),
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
