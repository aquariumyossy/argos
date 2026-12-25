//! Excel cell, column, and print formatting for `create_xlsx` and `edit_office`.
//!
//! Word-only keys are rejected here. Element order follows the SpreadsheetML
//! sequence. The rank table is only for writing; tests check order with their
//! own lists.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::docx_fmt::{self, direct_children, Piece};

const MAX_RANGE_CELLS: u64 = 2_000;
const MAX_AREAS: usize = 40;
const MAX_MERGES: usize = 50;
const MAX_COL_SPECS: usize = 40;

pub(crate) const WORD_KEYS: &[&str] = &[
    "east_asia_font",
    "eastAsiaFont",
    "east_asia",
    "page",
    "page_number",
    "pageNumber",
    "blocks",
    "italic",
    "underline",
    "line_spacing",
    "lineSpacing",
    "line_spacing_pt",
    "lineSpacingPt",
    "indent_left_mm",
    "indent_right_mm",
    "first_line_mm",
    "hanging_mm",
    "indent_left_chars",
    "indent_right_chars",
    "first_line_chars",
    "hanging_chars",
    "page_break_before",
    "pageBreakBefore",
    "legal_level",
    "legalLevel",
    "heading_numbers",
    "headingNumbers",
    "restart",
    "runs",
    "chars_per_line",
    "lines_per_page",
    "margin_mm",
    "margin_top_mm",
    "margin_bottom_mm",
    "margin_left_mm",
    "margin_right_mm",
    "widths_mm",
    "header",
];

pub(crate) const EXCEL_KEYS: &[&str] = &[
    "xlsx",
    "columns",
    "heights",
    "row_heights",
    "freeze",
    "freeze_rows",
    "merges",
    "merge",
    "print",
    "print_area",
    "fill",
    "wrap",
    "valign",
    "vertical",
    "number_format",
    "num_fmt",
    "border",
    "fit_width",
    "fit_height",
    "fitWidth",
    "fitHeight",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BookFont {
    pub name: Option<String>,
    pub size_pt: Option<f64>,
}

impl BookFont {
    pub fn is_empty(&self) -> bool {
        self.name.is_none() && self.size_pt.is_none()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BorderSpec {
    pub style: String,
    pub color: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NumFmt {
    Builtin(u32),
    Custom(String),
}

impl NumFmt {
    pub fn is_date(&self) -> bool {
        match self {
            NumFmt::Builtin(id) => matches!(
                id,
                14 | 15 | 16 | 17 | 22 | 27 | 28 | 30 | 31 | 34 | 35 | 50 | 51 | 57 | 58
            ),
            NumFmt::Custom(code) => is_date_code(code),
        }
    }
}

/// Date tokens after brackets, quotes, and backslash escapes are removed.
/// `e` before `+` or `-` is an exponent, not an era year.
fn is_date_code(code: &str) -> bool {
    let body = strip_format_literals(code).to_ascii_lowercase();
    if body == "general" {
        return false;
    }
    let chars: Vec<char> = body.chars().collect();
    let mut date = false;
    for (index, ch) in chars.iter().enumerate() {
        match ch {
            'y' | 'g' | 'd' => date = true,
            'e' => {
                let next = chars.get(index + 1).copied();
                if !matches!(next, Some('+' | '-')) {
                    date = true;
                }
            }
            _ => {}
        }
    }
    date && !body.contains("h:")
}

fn strip_format_literals(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let mut index = 0;
    let mut out = String::new();
    while index < chars.len() {
        match chars[index] {
            '[' => {
                index += 1;
                while index < chars.len() && chars[index] != ']' {
                    index += 1;
                }
                if index < chars.len() {
                    index += 1;
                }
            }
            '"' => {
                index += 1;
                while index < chars.len() {
                    if chars[index] == '"' {
                        if chars.get(index + 1) == Some(&'"') {
                            index += 2;
                        } else {
                            index += 1;
                            break;
                        }
                    } else {
                        index += 1;
                    }
                }
            }
            '\\' => {
                index += 1;
                if index < chars.len() {
                    index += 1;
                }
            }
            ch => {
                out.push(ch);
                index += 1;
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HAlign {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VAlign {
    Top,
    Center,
    Bottom,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellLook {
    pub font: Option<String>,
    pub size_pt: Option<f64>,
    pub bold: Option<bool>,
    pub fill: Option<String>,
    pub border: Option<BorderSpec>,
    pub align: Option<HAlign>,
    pub valign: Option<VAlign>,
    pub wrap: Option<bool>,
    pub num_fmt: Option<NumFmt>,
}

impl CellLook {
    pub fn is_empty(&self) -> bool {
        self.font.is_none()
            && self.size_pt.is_none()
            && self.bold.is_none()
            && self.fill.is_none()
            && self.border.is_none()
            && self.align.is_none()
            && self.valign.is_none()
            && self.wrap.is_none()
            && self.num_fmt.is_none()
    }

    fn touches_font(&self) -> bool {
        self.font.is_some() || self.size_pt.is_some() || self.bold.is_some()
    }

    fn touches_align(&self) -> bool {
        self.align.is_some() || self.valign.is_some() || self.wrap.is_some()
    }

    pub fn overlay(&mut self, over: &CellLook) {
        if over.font.is_some() {
            self.font.clone_from(&over.font);
        }
        if over.size_pt.is_some() {
            self.size_pt = over.size_pt;
        }
        if over.bold.is_some() {
            self.bold = over.bold;
        }
        if over.fill.is_some() {
            self.fill.clone_from(&over.fill);
        }
        if over.border.is_some() {
            self.border.clone_from(&over.border);
        }
        if over.align.is_some() {
            self.align = over.align;
        }
        if over.valign.is_some() {
            self.valign = over.valign;
        }
        if over.wrap.is_some() {
            self.wrap = over.wrap;
        }
        if over.num_fmt.is_some() {
            self.num_fmt.clone_from(&over.num_fmt);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Range {
    pub c1: u32,
    pub r1: u32,
    pub c2: u32,
    pub r2: u32,
}

impl Range {
    pub fn contains(&self, col: u32, row: u32) -> bool {
        (self.c1..=self.c2).contains(&col) && (self.r1..=self.r2).contains(&row)
    }

    pub fn display(&self) -> String {
        if self.c1 == self.c2 && self.r1 == self.r2 {
            format!("{}{}", col_letters(self.c1), self.r1)
        } else {
            format!(
                "{}{}:{}{}",
                col_letters(self.c1),
                self.r1,
                col_letters(self.c2),
                self.r2
            )
        }
    }

    fn absolute(&self) -> String {
        if self.c1 == self.c2 && self.r1 == self.r2 {
            format!("${}${}", col_letters(self.c1), self.r1)
        } else {
            format!(
                "${}${}:${}${}",
                col_letters(self.c1),
                self.r1,
                col_letters(self.c2),
                self.r2
            )
        }
    }

    fn overlaps(&self, other: &Range) -> bool {
        self.c1 <= other.c2 && other.c1 <= self.c2 && self.r1 <= other.r2 && other.r1 <= self.r2
    }

    fn cell_count(&self) -> u64 {
        u64::from(self.c2 - self.c1 + 1) * u64::from(self.r2 - self.r1 + 1)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrintSetup {
    pub paper: Option<u16>,
    pub landscape: Option<bool>,
    pub fit_width: Option<u32>,
    pub fit_height: Option<u32>,
    pub area: Option<Range>,
}

impl PrintSetup {
    fn is_empty(&self) -> bool {
        self.paper.is_none()
            && self.landscape.is_none()
            && self.fit_width.is_none()
            && self.fit_height.is_none()
            && self.area.is_none()
    }

    fn touches_sheet(&self) -> bool {
        self.paper.is_some()
            || self.landscape.is_some()
            || self.fit_width.is_some()
            || self.fit_height.is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SheetFormat {
    pub columns: Vec<(u32, u32, f64)>,
    pub heights: Vec<(u32, f64)>,
    pub freeze_rows: Option<u32>,
    pub merges: Vec<Range>,
    pub print: PrintSetup,
    pub areas: Vec<(Range, CellLook)>,
}

impl SheetFormat {
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
            && self.heights.is_empty()
            && self.freeze_rows.is_none()
            && self.merges.is_empty()
            && self.print.is_empty()
            && self.areas.is_empty()
    }

    pub fn chrome(&self) -> bool {
        !self.columns.is_empty()
            || self.freeze_rows.is_some()
            || !self.merges.is_empty()
            || self.print.touches_sheet()
    }
}

#[derive(Clone, Debug)]
pub struct NamedSheet {
    pub name: Option<String>,
    pub format: SheetFormat,
}

#[derive(Clone, Debug, Default)]
pub struct ExcelEdit {
    pub font: BookFont,
    pub sheets: Vec<NamedSheet>,
}

impl ExcelEdit {
    pub fn requested(&self) -> bool {
        !self.font.is_empty() || self.sheets.iter().any(|sheet| !sheet.format.is_empty())
    }
}

pub fn reject_word_on_excel(value: &Value) -> Result<(), String> {
    walk_keys(value, &mut |key| {
        if WORD_KEYS.contains(&key) {
            Err(format!("{key} は Word の項目です。Excel では使えません。"))
        } else {
            Ok(())
        }
    })
}

pub fn reject_excel_on_word(value: &Value) -> Result<(), String> {
    if value.get("sheets").is_some() {
        return Err("sheets は Excel の項目です。Word では使えません。".into());
    }
    walk_keys(value, &mut |key| {
        if EXCEL_KEYS.contains(&key) {
            Err(format!("{key} は Excel の項目です。Word では使えません。"))
        } else {
            Ok(())
        }
    })
}

/// Excel keys at the top of `edit_office` belong inside `xlsx`.
pub fn reject_excel_outside_xlsx(value: &Value) -> Result<(), String> {
    let Some(obj) = value.as_object() else {
        return Ok(());
    };
    for (key, child) in obj {
        if key == "xlsx" || key == "page" || key == "page_number" || key == "pageNumber" {
            continue;
        }
        if EXCEL_KEYS.contains(&key.as_str()) {
            return Err(format!(
                "{key} は Excel の項目です。Word では使えません。編集するときは xlsx に入れてください。"
            ));
        }
        reject_excel_on_word(child)?;
    }
    Ok(())
}

pub fn parse_book_font(value: &Value) -> Result<BookFont, String> {
    let Some(obj) = value.as_object() else {
        return Err("引数が不正です。".into());
    };
    font_of(obj)
}

pub fn parse_excel_edit(value: &Value) -> Result<ExcelEdit, String> {
    reject_excel_outside_xlsx(value)?;
    let Some(raw) = value.get("xlsx") else {
        return Ok(ExcelEdit::default());
    };
    let Some(obj) = raw.as_object() else {
        return Err("xlsx はオブジェクトにしてください。".into());
    };
    reject_word_on_excel(raw)?;
    let font = font_of(obj)?;
    let mut sheets = Vec::new();
    if let Some(list) = obj.get("sheets") {
        let list = list
            .as_array()
            .ok_or_else(|| "sheets は配列にしてください。".to_string())?;
        if list.len() > 8 {
            return Err("シートが多すぎます。分けてください。".into());
        }
        for item in list {
            let Some(sheet) = item.as_object() else {
                return Err("シートはオブジェクトにしてください。".into());
            };
            reject_word_on_excel(item)?;
            let name = match sheet.get("name").and_then(|v| v.as_str()) {
                Some(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
                Some(_) => return Err("シート名が空です。".into()),
                None => None,
            };
            sheets.push(NamedSheet {
                name,
                format: parse_sheet_format(sheet)?,
            });
        }
    }
    Ok(ExcelEdit { font, sheets })
}

pub fn parse_sheet_format(obj: &Map<String, Value>) -> Result<SheetFormat, String> {
    let mut format = SheetFormat {
        columns: parse_columns(obj)?,
        heights: parse_heights(obj)?,
        freeze_rows: parse_freeze(obj)?,
        merges: parse_merges(obj)?,
        print: parse_print(obj)?,
        areas: Vec::new(),
    };
    if format.print.paper.is_none() {
        if let Some(value) = first(obj, &["paper", "paper_size", "paperSize"]) {
            format.print.paper = Some(parse_excel_paper(value)?);
        }
    }
    if let Some(cells) = obj.get("cells") {
        let cells = cells
            .as_array()
            .ok_or_else(|| "cells は配列にしてください。".to_string())?;
        if cells.len() > MAX_AREAS {
            return Err("cells が多すぎます。分けてください。".into());
        }
        for cell in cells {
            let Some(item) = cell.as_object() else {
                return Err("cells の要素はオブジェクトにしてください。".into());
            };
            reject_word_on_excel(cell)?;
            let raw = first_str(item, &["range", "ref", "cells"])
                .ok_or_else(|| "cells の range がありません。".to_string())?;
            let range = parse_range(&raw)?;
            check_range_size(&range)?;
            let look = parse_cell_look(item)?;
            if look.is_empty() {
                return Err("cells に書式がありません。".into());
            }
            format.areas.push((range, look));
        }
    }
    Ok(format)
}

pub fn parse_cell_look(obj: &Map<String, Value>) -> Result<CellLook, String> {
    let font = match first(obj, &["font", "font_name", "fontName"]) {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err("フォント名は文字列にしてください。".into());
            };
            Some(docx_fmt::parse_font_name(text)?)
        }
    };
    let size_pt = match first(obj, &["size", "font_size", "fontSize"]) {
        None => None,
        Some(value) => Some(parse_points(value)?),
    };
    let bold = optional_bool(obj, &["bold"])?;
    let fill = match first(obj, &["fill", "bg", "background"]) {
        None => None,
        Some(value) => Some(parse_color(value)?),
    };
    let border = parse_border(obj)?;
    let align = match first(obj, &["align", "horizontal", "hAlign"]) {
        None => None,
        Some(value) => Some(parse_h_align(value)?),
    };
    let valign = match first(obj, &["valign", "vertical", "vAlign"]) {
        None => None,
        Some(value) => Some(parse_v_align(value)?),
    };
    let wrap = optional_bool(obj, &["wrap", "wrap_text", "wrapText"])?;
    let num_fmt = match first(obj, &["format", "number_format", "num_fmt", "numFmt"]) {
        None => None,
        Some(value) => Some(parse_num_fmt(value)?),
    };
    Ok(CellLook {
        font,
        size_pt,
        bold,
        fill,
        border,
        align,
        valign,
        wrap,
        num_fmt,
    })
}

pub fn date_serial(text: &str) -> Result<Option<f64>, String> {
    let folded = fold_width(text).trim().to_string();
    let chars: Vec<char> = folded.chars().collect();
    if iso_date_prefix(&chars, '-') || iso_date_prefix(&chars, '/') {
        let y = digits_at(&chars, 0, 4)
            .ok_or_else(|| date_part_error(text, "年", &char_slice(&chars, 0, 4)))?;
        let m = digits_at(&chars, 5, 7)
            .ok_or_else(|| date_part_error(text, "月", &char_slice(&chars, 5, 7)))?;
        let day_end = (8..chars.len())
            .find(|&index| !chars[index].is_ascii_digit())
            .unwrap_or(chars.len());
        if day_end == 8 {
            return Err(date_part_error(text, "日", &char_slice(&chars, 8, chars.len())));
        }
        // 10文字の日付の直後が空白か T なら、時刻は読まず日付だけ使う。
        let time_sep = day_end == 10 && matches!(chars.get(10), Some(' ' | 'T' | 't'));
        if day_end != chars.len() && !time_sep {
            let (label, from) = if day_end == 10 {
                ("後ろ", day_end)
            } else {
                ("日", 8)
            };
            return Err(date_part_error(
                text,
                label,
                &char_slice(&chars, from, chars.len()),
            ));
        }
        let d = digits_at(&chars, 8, day_end)
            .ok_or_else(|| date_part_error(text, "日", &char_slice(&chars, 8, day_end)))?;
        return finish_date(text, y, m, d);
    }
    let year = chars.iter().position(|c| *c == '年');
    let month = chars.iter().position(|c| *c == '月');
    let day = chars.iter().position(|c| *c == '日');
    if let (Some(year), Some(month), Some(day)) = (year, month, day) {
        if year == 0 || month <= year || day <= month {
            return Ok(None);
        }
        let y = digits_at(&chars, 0, year).ok_or_else(|| {
            date_part_error(text, "年", &char_slice(&chars, 0, year))
        })?;
        let m = digits_at(&chars, year + 1, month).ok_or_else(|| {
            date_part_error(text, "月", &char_slice(&chars, year + 1, month))
        })?;
        let d = digits_at(&chars, month + 1, day).ok_or_else(|| {
            date_part_error(text, "日", &char_slice(&chars, month + 1, day))
        })?;
        return finish_date(text, y, m, d);
    }
    Ok(None)
}

fn finish_date(text: &str, year: u32, month: u32, day: u32) -> Result<Option<f64>, String> {
    excel_serial(year as i32, month, day)
        .map(Some)
        .ok_or_else(|| invalid_calendar(text, year, month, day))
}

fn date_part_error(text: &str, part: &str, value: &str) -> String {
    if value.is_empty() {
        format!("日付「{}」の{part}を読めません。", text.trim())
    } else {
        format!("日付「{}」の{part}「{value}」を読めません。", text.trim())
    }
}

fn invalid_calendar(text: &str, year: u32, month: u32, day: u32) -> String {
    if !(1..=12).contains(&month) {
        return date_part_error(text, "月", &month.to_string());
    }
    if chrono::NaiveDate::from_ymd_opt(year as i32, month, day).is_none() {
        return date_part_error(text, "日", &day.to_string());
    }
    format!("日付「{}」は Excel の日付にできません。", text.trim())
}

fn char_slice(chars: &[char], start: usize, end: usize) -> String {
    let start = start.min(chars.len());
    let end = end.min(chars.len()).max(start);
    chars[start..end].iter().collect()
}

fn iso_date_prefix(chars: &[char], sep: char) -> bool {
    chars.len() >= 8
        && chars.get(4) == Some(&sep)
        && chars.get(7) == Some(&sep)
        && chars[..4].iter().all(|c| c.is_ascii_digit())
        && chars[5..7].iter().all(|c| c.is_ascii_digit())
}

fn digits_at(chars: &[char], start: usize, end: usize) -> Option<u32> {
    if start >= end || end > chars.len() {
        return None;
    }
    let slice = &chars[start..end];
    if slice.is_empty() || !slice.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    slice.iter().collect::<String>().parse().ok()
}

pub fn probe_markup(xml: &str) -> usize {
    direct_children(xml).len()
        + root_inner(xml)
            .map(|inner| direct_children(&inner).len())
            .unwrap_or(0)
}

pub fn plain_worksheet(dimension: &str, sheet_data: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
<dimension ref=\"{dimension}\"/><sheetData>{sheet_data}</sheetData></worksheet>"
    )
}

pub fn assemble_worksheet(dimension: &str, sheet_data: &str, format: &SheetFormat) -> String {
    if !format.chrome() {
        return plain_worksheet(dimension, sheet_data);
    }
    let mut parts: Vec<Piece> = Vec::new();
    if let Some(sheet_pr) = sheet_pr_xml(&format.print) {
        parts.push(piece("sheetPr", sheet_pr));
    }
    parts.push(piece(
        "dimension",
        format!("<dimension ref=\"{dimension}\"/>"),
    ));
    if let Some(rows) = format.freeze_rows.filter(|n| *n > 0) {
        parts.push(piece("sheetViews", freeze_xml(rows)));
    }
    if !format.columns.is_empty() {
        parts.push(piece("cols", cols_xml(&format.columns)));
    }
    parts.push(piece(
        "sheetData",
        format!("<sheetData>{sheet_data}</sheetData>"),
    ));
    if !format.merges.is_empty() {
        parts.push(piece("mergeCells", merges_xml(&format.merges)));
    }
    if page_setup_xml(&format.print).is_some() {
        parts.push(piece(
            "pageMargins",
            "<pageMargins left=\"0.7\" right=\"0.7\" top=\"0.75\" bottom=\"0.75\" header=\"0.3\" footer=\"0.3\"/>".to_string(),
        ));
    }
    if let Some(setup) = page_setup_xml(&format.print) {
        parts.push(piece("pageSetup", setup));
    }
    let body = docx_fmt::upsert_children(Vec::new(), parts, worksheet_rank);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
{body}</worksheet>"
    )
}

pub fn with_print_areas(workbook: &str, areas: &[(u32, String)]) -> String {
    if areas.is_empty() {
        return workbook.to_string();
    }
    let mut body = String::from("<definedNames>");
    for (id, formula) in areas {
        body.push_str(&format!(
            "<definedName name=\"_xlnm.Print_Area\" localSheetId=\"{id}\">{}</definedName>",
            docx_fmt::escape_text(formula)
        ));
    }
    body.push_str("</definedNames>");
    insert_defined_names(workbook, &body)
}

#[derive(Clone, Debug)]
pub struct BuiltStyles {
    fonts: Vec<String>,
    fills: Vec<String>,
    borders: Vec<String>,
    nums: Vec<(u32, String)>,
    xfs: Vec<String>,
}

impl BuiltStyles {
    pub fn new(font: &BookFont) -> Self {
        let name = font.name.as_deref().unwrap_or("游ゴシック");
        let size = font.size_pt.unwrap_or(11.0);
        Self {
            fonts: vec![font_xml(name, size, false)],
            fills: vec![
                "<fill><patternFill patternType=\"none\"/></fill>".into(),
                "<fill><patternFill patternType=\"gray125\"/></fill>".into(),
            ],
            borders: vec![
                "<border><left/><right/><top/><bottom/><diagonal/></border>".into(),
            ],
            nums: Vec::new(),
            xfs: vec!["<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\"/>".into()],
        }
    }

    pub fn intern(&mut self, look: &CellLook) -> u32 {
        if look.is_empty() {
            return 0;
        }
        let font_id = self.intern_font(0, look);
        let fill_id = look
            .fill
            .as_deref()
            .map(|rgb| self.intern_fill(rgb))
            .unwrap_or(0);
        let border_id = look
            .border
            .as_ref()
            .map(|spec| self.intern_border(spec))
            .unwrap_or(0);
        let num_id = look
            .num_fmt
            .as_ref()
            .map(|fmt| self.intern_num(fmt))
            .unwrap_or(0);
        let raw = render_xf(num_id, font_id, fill_id, border_id, look, None);
        if raw == self.xfs[0] {
            return 0;
        }
        if let Some(index) = self.xfs.iter().position(|item| item == &raw) {
            return index as u32;
        }
        self.xfs.push(raw);
        (self.xfs.len() - 1) as u32
    }

    pub fn xml(&self) -> String {
        let mut body = String::new();
        if !self.nums.is_empty() {
            body.push_str(&format!("<numFmts count=\"{}\">", self.nums.len()));
            for (id, code) in &self.nums {
                body.push_str(&format!(
                    "<numFmt numFmtId=\"{id}\" formatCode=\"{}\"/>",
                    docx_fmt::escape_text(code)
                ));
            }
            body.push_str("</numFmts>");
        }
        body.push_str(&collection("fonts", &self.fonts));
        body.push_str(&collection("fills", &self.fills));
        body.push_str(&collection("borders", &self.borders));
        body.push_str(
            "<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>",
        );
        body.push_str(&collection("cellXfs", &self.xfs));
        body.push_str(
            "<cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles>",
        );
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">{body}</styleSheet>"
        )
    }

    fn intern_font(&mut self, base: usize, look: &CellLook) -> usize {
        let source = self
            .fonts
            .get(base)
            .cloned()
            .unwrap_or_else(|| font_xml("游ゴシック", 11.0, false));
        let next = match patch_font(&source, look) {
            Ok(text) => text,
            Err(_) => source.clone(),
        };
        intern_raw(&mut self.fonts, &next)
    }

    fn intern_fill(&mut self, rgb: &str) -> usize {
        let raw = fill_xml(rgb);
        if let Some(index) = self
            .fills
            .iter()
            .position(|item| fill_rgb(item).as_deref() == Some(rgb))
        {
            return index;
        }
        self.fills.push(raw);
        self.fills.len() - 1
    }

    fn intern_border(&mut self, spec: &BorderSpec) -> usize {
        if spec.style == "none" {
            return 0;
        }
        let raw = border_xml(spec);
        intern_raw(&mut self.borders, &raw)
    }

    fn intern_num(&mut self, fmt: &NumFmt) -> u32 {
        match fmt {
            NumFmt::Builtin(id) => *id,
            NumFmt::Custom(code) => {
                if let Some((id, _)) = self.nums.iter().find(|(_, item)| item == code) {
                    return *id;
                }
                let id = self
                    .nums
                    .iter()
                    .map(|(id, _)| *id)
                    .max()
                    .unwrap_or(163)
                    .saturating_add(1)
                    .max(164);
                self.nums.push((id, code.clone()));
                id
            }
        }
    }
}

pub struct ApplyReport {
    pub changed: bool,
    pub notes: Vec<String>,
}

pub fn apply_package(
    entries: &mut [(String, Vec<u8>)],
    edit: &ExcelEdit,
) -> Result<ApplyReport, String> {
    if !edit.requested() {
        return Ok(ApplyReport {
            changed: false,
            notes: Vec::new(),
        });
    }
    let styles_i = find_entry(entries, |name| name == "xl/styles.xml")
        .ok_or_else(|| "styles.xml がありません。".to_string())?;
    let book_i = find_entry(entries, |name| name == "xl/workbook.xml")
        .ok_or_else(|| "workbook.xml がありません。".to_string())?;
    let styles_xml =
        decode(&entries[styles_i].1).ok_or_else(|| "styles.xml を読めません。".to_string())?;
    let book_xml =
        decode(&entries[book_i].1).ok_or_else(|| "workbook.xml を読めません。".to_string())?;
    let names = sheet_names(&book_xml);
    let targets = sheet_targets(&book_xml, entries);
    let shared = shared_string_table(entries);
    let mut styles = StyleDoc::parse(&styles_xml)?;
    if !edit.font.is_empty() {
        styles.patch_book_fonts(&edit.font)?;
    }
    let mut sheet_xmls: Vec<(usize, String)> = Vec::new();
    let mut notes = Vec::new();
    for (index, format) in resolve_sheets(edit, &names)? {
        let Some(entry) = targets.get(index).copied() else {
            return Err(format!(
                "シート「{}」の本体がありません。",
                names.get(index).map(String::as_str).unwrap_or("")
            ));
        };
        let current = sheet_xmls
            .iter()
            .find(|(i, _)| *i == entry)
            .map(|(_, xml)| xml.clone())
            .or_else(|| decode(&entries[entry].1));
        let Some(current) = current else {
            return Err("シートを読めません。".into());
        };
        let (next, sheet_notes) = apply_sheet(&current, format, &mut styles, &shared)?;
        notes.extend(sheet_notes);
        if let Some(slot) = sheet_xmls.iter_mut().find(|(i, _)| *i == entry) {
            slot.1 = next;
        } else {
            sheet_xmls.push((entry, next));
        }
        if let Some(area) = &format.print.area {
            let sheet_name = names.get(index).map(String::as_str).unwrap_or("Sheet1");
            styles
                .print_areas
                .push((index as u32, print_formula(sheet_name, area)));
        }
    }
    let new_styles = styles.render(&styles_xml);
    let new_book = apply_print_areas(&book_xml, &styles.print_areas);
    let mut changed = false;
    if new_styles != styles_xml {
        entries[styles_i].1 = new_styles.into_bytes();
        changed = true;
    }
    if new_book != book_xml {
        entries[book_i].1 = new_book.into_bytes();
        changed = true;
    }
    for (index, xml) in sheet_xmls {
        let old = decode(&entries[index].1).unwrap_or_default();
        if xml != old {
            entries[index].1 = xml.into_bytes();
            changed = true;
        }
    }
    Ok(ApplyReport { changed, notes })
}

struct StyleDoc {
    fonts: Vec<String>,
    fills: Vec<String>,
    borders: Vec<String>,
    nums: Vec<String>,
    xfs: Vec<String>,
    fonts_el: String,
    fills_el: String,
    borders_el: String,
    nums_el: String,
    xfs_el: String,
    print_areas: Vec<(u32, String)>,
}

impl StyleDoc {
    fn parse(xml: &str) -> Result<Self, String> {
        let inner = root_inner(xml).ok_or_else(|| "styles.xml が不正です。".to_string())?;
        let mut doc = Self {
            fonts: Vec::new(),
            fills: Vec::new(),
            borders: Vec::new(),
            nums: Vec::new(),
            xfs: Vec::new(),
            fonts_el: String::new(),
            fills_el: String::new(),
            borders_el: String::new(),
            nums_el: String::new(),
            xfs_el: String::new(),
            print_areas: Vec::new(),
        };
        for child in direct_children(&inner) {
            let kids = element_inner(&child.raw)
                .map(|inner| direct_children(&inner))
                .unwrap_or_default();
            let raws: Vec<String> = kids.into_iter().map(|kid| kid.raw).collect();
            match child.local.as_str() {
                "fonts" => {
                    doc.fonts_el = child.raw;
                    doc.fonts = raws;
                }
                "fills" => {
                    doc.fills_el = child.raw;
                    doc.fills = raws;
                }
                "borders" => {
                    doc.borders_el = child.raw;
                    doc.borders = raws;
                }
                "numFmts" => {
                    doc.nums_el = child.raw;
                    doc.nums = raws;
                }
                "cellXfs" => {
                    doc.xfs_el = child.raw;
                    doc.xfs = raws;
                }
                _ => {}
            }
        }
        if doc.fonts.is_empty() || doc.xfs.is_empty() {
            return Err("styles.xml に書式がありません。".into());
        }
        Ok(doc)
    }

    fn patch_book_fonts(&mut self, font: &BookFont) -> Result<(), String> {
        if self.fonts.is_empty() {
            return Ok(());
        }
        let old_name = font_child_val(&self.fonts[0], "name");
        let old_scheme = font_child_val(&self.fonts[0], "scheme");
        let old_size = font_child_val(&self.fonts[0], "sz");
        for slot in &mut self.fonts {
            let name = font_child_val(slot, "name");
            let scheme = font_child_val(slot, "scheme");
            let same_name = old_name.is_some() && name == old_name;
            let same_scheme = old_scheme.is_some() && scheme == old_scheme;
            if !(same_name || same_scheme) {
                continue;
            }
            let size_pt = match font.size_pt {
                Some(size) if same_point_size(&font_child_val(slot, "sz"), &old_size) => {
                    Some(size)
                }
                _ => None,
            };
            if font.name.is_none() && size_pt.is_none() {
                continue;
            }
            let look = CellLook {
                font: font.name.clone(),
                size_pt,
                ..CellLook::default()
            };
            *slot = patch_font(slot, &look)?;
        }
        Ok(())
    }

    fn xf_for(&mut self, base: usize, look: &CellLook) -> Result<usize, String> {
        let base = base.min(self.xfs.len().saturating_sub(1));
        let base_raw = self.xfs[base].clone();
        let attrs = tag_attrs(&base_raw);
        let font_base = attr_usize(&attrs, "fontId").unwrap_or(0);
        let fill_base = attr_usize(&attrs, "fillId").unwrap_or(0);
        let border_base = attr_usize(&attrs, "borderId").unwrap_or(0);
        let num_base = attr_u32(&attrs, "numFmtId").unwrap_or(0);
        let font_id = if look.touches_font() {
            let source = self
                .fonts
                .get(font_base)
                .cloned()
                .unwrap_or_else(|| font_xml("游ゴシック", 11.0, false));
            let next = patch_font(&source, look)?;
            intern_raw(&mut self.fonts, &next)
        } else {
            font_base
        };
        let fill_id = if let Some(rgb) = &look.fill {
            self.intern_fill(rgb)
        } else {
            fill_base
        };
        let border_id = if let Some(spec) = &look.border {
            if spec.style == "none" {
                0
            } else {
                intern_raw(&mut self.borders, &border_xml(spec))
            }
        } else {
            border_base
        };
        let num_id = if let Some(fmt) = &look.num_fmt {
            self.intern_num(fmt)
        } else {
            num_base
        };
        if font_id == font_base
            && fill_id == fill_base
            && border_id == border_base
            && num_id == num_base
            && !look.touches_align()
        {
            return Ok(base);
        }
        let existing_align = element_inner(&base_raw).and_then(|inner| {
            direct_children(&inner)
                .into_iter()
                .find(|child| child.local == "alignment")
                .map(|child| child.raw)
        });
        let raw = render_xf_from(
            &base_raw,
            num_id,
            font_id,
            fill_id,
            border_id,
            look,
            existing_align.as_deref(),
        );
        Ok(intern_raw(&mut self.xfs, &raw))
    }

    fn intern_fill(&mut self, rgb: &str) -> usize {
        if let Some(index) = self
            .fills
            .iter()
            .position(|item| fill_rgb(item).as_deref() == Some(rgb))
        {
            if index >= 2 {
                return index;
            }
        }
        self.fills.push(fill_xml(rgb));
        self.fills.len() - 1
    }

    fn intern_num(&mut self, fmt: &NumFmt) -> u32 {
        match fmt {
            NumFmt::Builtin(id) => *id,
            NumFmt::Custom(code) => {
                for item in &self.nums {
                    if attr_value(item, "formatCode").as_deref() == Some(code) {
                        if let Some(id) = attr_u32_el(item, "numFmtId") {
                            return id;
                        }
                    }
                }
                let id = self
                    .nums
                    .iter()
                    .filter_map(|item| attr_u32_el(item, "numFmtId"))
                    .max()
                    .unwrap_or(163)
                    .saturating_add(1)
                    .max(164);
                self.nums.push(format!(
                    "<numFmt numFmtId=\"{id}\" formatCode=\"{}\"/>",
                    docx_fmt::escape_text(code)
                ));
                id
            }
        }
    }

    fn render(&self, original: &str) -> String {
        let mut xml = original.to_string();
        xml = replace_collection(&xml, &self.fonts_el, "fonts", &self.fonts);
        xml = replace_collection(&xml, &self.fills_el, "fills", &self.fills);
        xml = replace_collection(&xml, &self.borders_el, "borders", &self.borders);
        xml = replace_collection(&xml, &self.xfs_el, "cellXfs", &self.xfs);
        if self.nums.is_empty() {
            return xml;
        }
        if self.nums_el.is_empty() {
            return insert_before_tag(&xml, "fonts", &collection("numFmts", &self.nums));
        }
        let rebuilt = rebuild_collection(&self.nums_el, "numFmts", &self.nums);
        if rebuilt == self.nums_el {
            xml
        } else {
            replace_once(&xml, &self.nums_el, &rebuilt)
        }
    }
}

fn resolve_sheets<'a>(
    edit: &'a ExcelEdit,
    names: &[String],
) -> Result<Vec<(usize, &'a SheetFormat)>, String> {
    let mut out = Vec::new();
    for spec in &edit.sheets {
        if spec.format.is_empty() {
            continue;
        }
        let index = if let Some(name) = &spec.name {
            names
                .iter()
                .position(|item| item == name)
                .ok_or_else(|| format!("シート「{name}」がありません。"))?
        } else if names.len() == 1 {
            0
        } else {
            return Err("シートが複数あるときは name を指定してください。".into());
        };
        out.push((index, &spec.format));
    }
    Ok(out)
}

fn apply_sheet(
    xml: &str,
    format: &SheetFormat,
    styles: &mut StyleDoc,
    shared: &[String],
) -> Result<(String, Vec<String>), String> {
    let mut xml = xml.to_string();
    let mut dates = 0u32;
    if !format.columns.is_empty() {
        xml = apply_columns(&xml, &format.columns);
    }
    for (row, height) in &format.heights {
        xml = apply_row_height(&xml, *row, *height);
    }
    for (range, look) in &format.areas {
        check_range_size(range)?;
        for row in range.r1..=range.r2 {
            for col in range.c1..=range.c2 {
                let base = cell_xf(&xml, col, row).unwrap_or(0);
                let xf = styles.xf_for(base, look)?;
                xml = set_cell_xf(&xml, col, row, xf)?;
                if xf_is_date(styles, xf) {
                    let (next, converted) = write_date_serial(&xml, col, row, shared);
                    xml = next;
                    if converted {
                        dates += 1;
                    }
                }
            }
        }
    }
    let mut notes = Vec::new();
    if dates > 0 {
        notes.push(format!("{dates}個のセルの日付を数値にしました"));
    }
    if !format.merges.is_empty() {
        let (next, removed) = apply_merges(&xml, &format.merges);
        xml = next;
        if !removed.is_empty() {
            notes.push(format!(
                "重なっていた結合 {} を外しました。",
                removed.join("、")
            ));
        }
    }
    if let Some(rows) = format.freeze_rows {
        xml = apply_freeze(&xml, rows);
    }
    if format.print.touches_sheet() {
        xml = apply_print(&xml, &format.print);
    }
    if format.chrome() || !format.heights.is_empty() || !format.areas.is_empty() {
        xml = order_worksheet(&xml);
    }
    Ok((xml, notes))
}

fn apply_print_areas(workbook: &str, areas: &[(u32, String)]) -> String {
    if areas.is_empty() {
        return workbook.to_string();
    }
    let inner = root_inner(workbook).unwrap_or_default();
    let mut kept = Vec::new();
    let mut defined = String::new();
    if let Some(existing) = direct_children(&inner)
        .into_iter()
        .find(|child| child.local == "definedNames")
    {
        if let Some(body) = element_inner(&existing.raw) {
            for child in direct_children(&body) {
                let name = attr_value(&child.raw, "name").unwrap_or_default();
                let sheet = attr_u32_el(&child.raw, "localSheetId");
                let replaced = name == "_xlnm.Print_Area"
                    && sheet.is_some_and(|id| areas.iter().any(|(sheet_id, _)| *sheet_id == id));
                if !replaced {
                    kept.push(child.raw);
                }
            }
        }
        defined = existing.raw;
    }
    for (id, formula) in areas {
        kept.push(format!(
            "<definedName name=\"_xlnm.Print_Area\" localSheetId=\"{id}\">{}</definedName>",
            docx_fmt::escape_text(formula)
        ));
    }
    let rebuilt = format!("<definedNames>{}</definedNames>", kept.concat());
    if defined.is_empty() {
        insert_defined_names(workbook, &rebuilt)
    } else {
        replace_once(workbook, &defined, &rebuilt)
    }
}

fn order_worksheet(xml: &str) -> String {
    let Some((prefix, open, inner, close)) = split_root(xml) else {
        return xml.to_string();
    };
    let children = direct_children(&inner);
    let mut ranked = children.clone();
    ranked.sort_by_key(|child| worksheet_rank(&child.local));
    let same = ranked.len() == children.len()
        && ranked
            .iter()
            .zip(&children)
            .all(|(next, prev)| next.raw == prev.raw);
    if same {
        return xml.to_string();
    }
    let body: String = ranked.into_iter().map(|child| child.raw).collect();
    format!("{prefix}{open}{body}{close}")
}

fn apply_columns(xml: &str, updates: &[(u32, u32, f64)]) -> String {
    let mut map: BTreeMap<u32, BTreeMap<String, String>> = BTreeMap::new();
    if let Some(cols) = find_child(xml, "cols") {
        if let Some(inner) = element_inner(&cols) {
            for col in direct_children(&inner) {
                let min = attr_u32_el(&col.raw, "min").unwrap_or(0);
                let max = attr_u32_el(&col.raw, "max").unwrap_or(min);
                if min == 0 || max < min {
                    continue;
                }
                let attrs = tag_attrs(&col.raw);
                for col_index in min..=max.min(min.saturating_add(256)) {
                    let mut item = BTreeMap::new();
                    for (key, value) in &attrs {
                        if key == "min" || key == "max" {
                            continue;
                        }
                        item.insert(key.clone(), value.clone());
                    }
                    map.insert(col_index, item);
                }
            }
        }
    }
    for (min, max, width) in updates {
        for col_index in *min..=*max {
            let item = map.entry(col_index).or_default();
            item.insert("width".into(), num(*width));
            item.insert("customWidth".into(), "1".into());
        }
    }
    if map.is_empty() {
        return xml.to_string();
    }
    let mut body = String::new();
    let mut iter = map.iter().peekable();
    while let Some((start, attrs)) = iter.next() {
        let mut end = *start;
        while let Some((next, next_attrs)) = iter.peek() {
            if **next == end + 1 && *next_attrs == attrs {
                end = **next;
                iter.next();
            } else {
                break;
            }
        }
        body.push_str(&render_col(*start, end, attrs));
    }
    let element = format!("<cols>{body}</cols>");
    if let Some(old) = find_child(xml, "cols") {
        replace_once(xml, &old, &element)
    } else {
        upsert_worksheet_child(xml, "cols", element)
    }
}

fn render_col(min: u32, max: u32, attrs: &BTreeMap<String, String>) -> String {
    let mut body = format!("<col min=\"{min}\" max=\"{max}\"");
    for key in [
        "width",
        "customWidth",
        "style",
        "hidden",
        "bestFit",
        "outlineLevel",
    ] {
        if let Some(value) = attrs.get(key) {
            body.push_str(&format!(" {key}=\"{}\"", docx_fmt::escape_text(value)));
        }
    }
    for (key, value) in attrs {
        if matches!(
            key.as_str(),
            "width" | "customWidth" | "style" | "hidden" | "bestFit" | "outlineLevel"
        ) {
            continue;
        }
        body.push_str(&format!(" {key}=\"{}\"", docx_fmt::escape_text(value)));
    }
    body.push_str("/>");
    body
}

fn apply_row_height(xml: &str, row: u32, height: f64) -> String {
    if let Some(old) = find_row(xml, row) {
        let new = set_attr(&set_attr(&old, "ht", &num(height)), "customHeight", "1");
        return replace_once(xml, &old, &new);
    }
    let element = format!(
        "<row r=\"{row}\" ht=\"{}\" customHeight=\"1\"/>",
        num(height)
    );
    insert_row(xml, row, &element)
}

fn set_cell_xf(xml: &str, col: u32, row: u32, xf: usize) -> Result<String, String> {
    let refer = format!("{}{}", col_letters(col), row);
    if let Some(old) = find_cell(xml, &refer) {
        let new = set_attr(&old, "s", &xf.to_string());
        return Ok(replace_once(xml, &old, &new));
    }
    let cell = format!("<c r=\"{refer}\" s=\"{xf}\"/>");
    if let Some(old_row) = find_row(xml, row) {
        let new_row = insert_cell_in_row(&old_row, col, &cell);
        return Ok(replace_once(xml, &old_row, &new_row));
    }
    let element = format!("<row r=\"{row}\">{cell}</row>");
    Ok(insert_row(xml, row, &element))
}

fn insert_cell_in_row(row: &str, col: u32, cell: &str) -> String {
    let Some((open, inner, close)) = split_element(row) else {
        return format!("{row}{cell}");
    };
    if close.is_empty() {
        let open = open
            .trim_end_matches("/>")
            .trim_end()
            .trim_end_matches('/')
            .to_string();
        return format!("{open}>{cell}</row>");
    }
    let cells = direct_children(&inner);
    let mut placed = false;
    let mut body = String::new();
    for existing in &cells {
        let existing_col = attr_value(&existing.raw, "r")
            .as_deref()
            .and_then(parse_cell_ref)
            .map(|(c, _)| c)
            .unwrap_or(u32::MAX);
        if !placed && existing_col > col {
            body.push_str(cell);
            placed = true;
        }
        body.push_str(&existing.raw);
    }
    if !placed {
        body.push_str(cell);
    }
    let _ = cells;
    format!("{open}{body}{close}")
}

fn insert_row(xml: &str, row: u32, element: &str) -> String {
    let Some(sheet_data) = find_child(xml, "sheetData") else {
        return upsert_worksheet_child(
            xml,
            "sheetData",
            format!("<sheetData>{element}</sheetData>"),
        );
    };
    let Some(inner) = element_inner(&sheet_data) else {
        return replace_once(
            xml,
            &sheet_data,
            &format!("<sheetData>{element}</sheetData>"),
        );
    };
    let rows = direct_children(&inner);
    let mut body = String::new();
    let mut placed = false;
    for existing in &rows {
        let existing_row = attr_u32_el(&existing.raw, "r").unwrap_or(u32::MAX);
        if !placed && existing_row > row {
            body.push_str(element);
            placed = true;
        }
        body.push_str(&existing.raw);
    }
    if !placed {
        body.push_str(element);
    }
    let open = start_tag(&sheet_data).unwrap_or_else(|| "<sheetData>".into());
    replace_once(xml, &sheet_data, &format!("{open}{body}</sheetData>"))
}

fn apply_merges(xml: &str, merges: &[Range]) -> (String, Vec<String>) {
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    if let Some(existing) = find_child(xml, "mergeCells") {
        if let Some(inner) = element_inner(&existing) {
            for child in direct_children(&inner) {
                let Some(refer) = attr_value(&child.raw, "ref") else {
                    kept.push(child.raw);
                    continue;
                };
                let Ok(range) = parse_range(&refer) else {
                    kept.push(child.raw);
                    continue;
                };
                if merges.iter().any(|item| item == &range) {
                    continue;
                }
                if merges.iter().any(|item| item.overlaps(&range)) {
                    removed.push(range.display());
                    continue;
                }
                kept.push(child.raw);
            }
        }
    }
    for range in merges {
        let refer = range.display();
        if !kept
            .iter()
            .any(|item| attr_value(item, "ref").as_deref() == Some(refer.as_str()))
        {
            kept.push(format!("<mergeCell ref=\"{refer}\"/>"));
        }
    }
    if kept.is_empty() {
        return (xml.to_string(), removed);
    }
    let element = format!(
        "<mergeCells count=\"{}\">{}</mergeCells>",
        kept.len(),
        kept.concat()
    );
    let xml = if let Some(old) = find_child(xml, "mergeCells") {
        replace_once(xml, &old, &element)
    } else {
        upsert_worksheet_child(xml, "mergeCells", element)
    };
    (xml, removed)
}

fn apply_freeze(xml: &str, rows: u32) -> String {
    if rows == 0 {
        return clear_row_freeze(xml);
    }
    let pane = format!(
        "<pane ySplit=\"{rows}\" topLeftCell=\"A{}\" activePane=\"bottomLeft\" state=\"frozen\"/>",
        rows + 1
    );
    let selection = format!(
        "<selection pane=\"bottomLeft\" activeCell=\"A{0}\" sqref=\"A{0}\"/>",
        rows + 1
    );
    if let Some(views) = find_child(xml, "sheetViews") {
        let next = upsert_in_element(&views, "sheetView", &pane, sheet_view_rank);
        let next = upsert_in_element(&next, "sheetView", &selection, sheet_view_rank);
        // upsert_in_element updates the first sheetView. If sheetViews had no sheetView, add one.
        let next = if find_child(&next, "sheetView").is_none() {
            let view = format!("<sheetView workbookViewId=\"0\">{pane}{selection}</sheetView>");
            replace_once(&views, &views, &format!("<sheetViews>{view}</sheetViews>"))
        } else {
            next
        };
        return replace_once(xml, &views, &next);
    }
    upsert_worksheet_child(xml, "sheetViews", freeze_xml(rows))
}

fn clear_row_freeze(xml: &str) -> String {
    let Some(views) = find_child(xml, "sheetViews") else {
        return xml.to_string();
    };
    let Some(view) = find_child(&views, "sheetView") else {
        return xml.to_string();
    };
    let Some(pane) = find_child(&view, "pane") else {
        return xml.to_string();
    };
    if attr_value(&pane, "xSplit").is_some() {
        let cleared = remove_attr(&remove_attr(&pane, "ySplit"), "state");
        return replace_once(xml, &pane, &cleared);
    }
    let without = remove_element(&view, &pane);
    replace_once(xml, &view, &without)
}

fn apply_print(xml: &str, print: &PrintSetup) -> String {
    let mut xml = xml.to_string();
    if print.fit_width.is_some() || print.fit_height.is_some() {
        xml = ensure_fit_to_page(&xml);
    }
    let setup = if let Some(old) = find_child(&xml, "pageSetup") {
        let mut next = old.clone();
        if let Some(paper) = print.paper {
            next = set_attr(&next, "paperSize", &paper.to_string());
        }
        if let Some(land) = print.landscape {
            next = set_attr(
                &next,
                "orientation",
                if land { "landscape" } else { "portrait" },
            );
        }
        if let Some(width) = print.fit_width {
            next = set_attr(&next, "fitToWidth", &width.to_string());
        }
        if let Some(height) = print.fit_height {
            next = set_attr(&next, "fitToHeight", &height.to_string());
        }
        replace_once(&xml, &old, &next)
    } else if let Some(fresh) = page_setup_xml(print) {
        upsert_worksheet_child(&xml, "pageSetup", fresh)
    } else {
        xml
    };
    if find_child(&setup, "pageSetup").is_some() && find_child(&setup, "pageMargins").is_none() {
        upsert_worksheet_child(
            &setup,
            "pageMargins",
            "<pageMargins left=\"0.7\" right=\"0.7\" top=\"0.75\" bottom=\"0.75\" header=\"0.3\" footer=\"0.3\"/>".into(),
        )
    } else {
        setup
    }
}

fn ensure_fit_to_page(xml: &str) -> String {
    let flag = "<pageSetUpPr fitToPage=\"1\"/>";
    if let Some(sheet_pr) = find_child(xml, "sheetPr") {
        if let Some(old) = find_child(&sheet_pr, "pageSetUpPr") {
            let next = set_attr(&old, "fitToPage", "1");
            replace_once(xml, &old, &next)
        } else {
            let next = upsert_children_of(&sheet_pr, flag, sheet_pr_rank);
            replace_once(xml, &sheet_pr, &next)
        }
    } else {
        upsert_worksheet_child(xml, "sheetPr", format!("<sheetPr>{flag}</sheetPr>"))
    }
}

fn cell_xf(xml: &str, col: u32, row: u32) -> Option<usize> {
    let refer = format!("{}{}", col_letters(col), row);
    if let Some(cell) = find_cell(xml, &refer) {
        // An existing cell without `s` uses the normal style (xf 0).
        // Row and column styles apply only when the cell element is created.
        return Some(attr_usize_el(&cell, "s").unwrap_or(0));
    }
    if let Some(row_el) = find_row(xml, row) {
        if let Some(id) = attr_usize_el(&row_el, "s") {
            return Some(id);
        }
    }
    if let Some(cols) = find_child(xml, "cols") {
        if let Some(inner) = element_inner(&cols) {
            for col_el in direct_children(&inner) {
                let min = attr_u32_el(&col_el.raw, "min").unwrap_or(0);
                let max = attr_u32_el(&col_el.raw, "max").unwrap_or(min);
                if (min..=max).contains(&col) {
                    return attr_usize_el(&col_el.raw, "style");
                }
            }
        }
    }
    None
}

fn upsert_worksheet_child(xml: &str, local: &str, element: String) -> String {
    let Some((prefix, open, inner, close)) = split_root(xml) else {
        return xml.to_string();
    };
    let children = direct_children(&inner);
    let body = docx_fmt::upsert_children(children, vec![piece(local, element)], worksheet_rank);
    format!("{prefix}{open}{body}{close}")
}

fn upsert_in_element(
    parent: &str,
    child_local: &str,
    insertion: &str,
    rank: fn(&str) -> i32,
) -> String {
    let Some(view) = find_child(parent, child_local) else {
        return parent.to_string();
    };
    let next = upsert_children_of(&view, insertion, rank);
    replace_once(parent, &view, &next)
}

fn upsert_children_of(element: &str, insertion: &str, rank: fn(&str) -> i32) -> String {
    let Some((open, inner, close)) = split_element(element) else {
        return element.to_string();
    };
    let local = local_name(insertion);
    let children = if close.is_empty() {
        Vec::new()
    } else {
        direct_children(&inner)
    };
    let open = if close.is_empty() {
        let trimmed = open
            .trim_end_matches("/>")
            .trim_end()
            .trim_end_matches('/')
            .trim_end();
        format!("{trimmed}>")
    } else {
        open
    };
    let close = if close.is_empty() {
        let name = qname_of(&open).unwrap_or_else(|| local_name(element));
        format!("</{name}>")
    } else {
        close
    };
    let body =
        docx_fmt::upsert_children(children, vec![piece(&local, insertion.to_string())], rank);
    format!("{open}{body}{close}")
}

fn remove_element(parent: &str, child: &str) -> String {
    replace_once(parent, child, "")
}

fn find_child(xml: &str, local: &str) -> Option<String> {
    let inner = root_inner(xml).unwrap_or_else(|| xml.to_string());
    direct_children(&inner)
        .into_iter()
        .find(|child| child.local == local)
        .map(|child| child.raw)
        .or_else(|| {
            // One level deeper (sheetView inside sheetViews, pane inside sheetView).
            for child in direct_children(&inner) {
                if let Some(body) = element_inner(&child.raw) {
                    if let Some(found) = direct_children(&body)
                        .into_iter()
                        .find(|grand| grand.local == local)
                    {
                        return Some(found.raw);
                    }
                }
            }
            None
        })
}

fn find_row(xml: &str, row: u32) -> Option<String> {
    let data = find_child(xml, "sheetData")?;
    let inner = element_inner(&data)?;
    direct_children(&inner).into_iter().find_map(|child| {
        if child.local == "row" && attr_u32_el(&child.raw, "r") == Some(row) {
            Some(child.raw)
        } else {
            None
        }
    })
}

fn xf_is_date(styles: &StyleDoc, xf: usize) -> bool {
    let Some(raw) = styles.xfs.get(xf) else {
        return false;
    };
    let id = attr_u32_el(raw, "numFmtId").unwrap_or(0);
    if NumFmt::Builtin(id).is_date() {
        return true;
    }
    styles
        .nums
        .iter()
        .find(|item| attr_u32_el(item, "numFmtId") == Some(id))
        .and_then(|item| attr_value(item, "formatCode"))
        .is_some_and(|code| NumFmt::Custom(code).is_date())
}

fn write_date_serial(xml: &str, col: u32, row: u32, shared: &[String]) -> (String, bool) {
    let refer = format!("{}{}", col_letters(col), row);
    let Some(cell) = find_cell(xml, &refer) else {
        return (xml.to_string(), false);
    };
    let Some(text) = cell_stored_text(&cell, shared) else {
        return (xml.to_string(), false);
    };
    let Some(serial) = edit_date_serial(&text) else {
        return (xml.to_string(), false);
    };
    let mark = attr_value(&cell, "s")
        .map(|id| format!(" s=\"{id}\""))
        .unwrap_or_default();
    let next = format!("<c r=\"{refer}\"{mark}><v>{}</v></c>", num(serial));
    (replace_once(xml, &cell, &next), true)
}

/// Edit converts only a whole ISO date, optionally with a time and nothing else.
/// Unreadable dates stay as text instead of failing the edit.
fn edit_date_serial(text: &str) -> Option<f64> {
    let folded = fold_width(text).trim().to_string();
    let chars: Vec<char> = folded.chars().collect();
    if !iso_date_prefix(&chars, '-') || digits_at(&chars, 8, 10).is_none() {
        return None;
    }
    let timed = chars.len() > 10
        && matches!(chars.get(10), Some(' ' | 'T' | 't'))
        && is_pure_time(&chars[11..]);
    if chars.len() != 10 && !timed {
        return None;
    }
    date_serial(&folded).ok().flatten()
}

fn is_pure_time(chars: &[char]) -> bool {
    let mut index = 0;
    if !take_digits(chars, &mut index, 1, 2) || !take_char(chars, &mut index, ':') {
        return false;
    }
    if !take_digits(chars, &mut index, 2, 2) {
        return false;
    }
    if take_char(chars, &mut index, ':') && !take_digits(chars, &mut index, 2, 2) {
        return false;
    }
    if take_char(chars, &mut index, '.') && !take_digits(chars, &mut index, 1, 6) {
        return false;
    }
    index == chars.len()
}

fn take_char(chars: &[char], index: &mut usize, expect: char) -> bool {
    if chars.get(*index) == Some(&expect) {
        *index += 1;
        true
    } else {
        false
    }
}

fn take_digits(chars: &[char], index: &mut usize, min: usize, max: usize) -> bool {
    let start = *index;
    while *index < chars.len() && *index - start < max && chars[*index].is_ascii_digit() {
        *index += 1;
    }
    let count = *index - start;
    count >= min && count <= max
}

fn cell_stored_text(cell: &str, shared: &[String]) -> Option<String> {
    let inner = element_inner(cell)?;
    if direct_children(&inner).iter().any(|child| child.local == "f") {
        return None;
    }
    match attr_value(cell, "t").as_deref() {
        Some("s") => {
            let index = child_text(cell, "v")?.parse::<usize>().ok()?;
            shared.get(index).cloned()
        }
        Some("inlineStr") => Some(plain_text(cell)),
        Some("str") => child_text(cell, "v"),
        _ => None,
    }
}

fn child_text(cell: &str, local: &str) -> Option<String> {
    let inner = element_inner(cell)?;
    let child = direct_children(&inner)
        .into_iter()
        .find(|child| child.local == local)?;
    element_inner(&child.raw).map(|text| xml_unescape(&text))
}

fn shared_string_table(entries: &[(String, Vec<u8>)]) -> Vec<String> {
    let Some(index) = find_entry(entries, |name| name == "xl/sharedstrings.xml") else {
        return Vec::new();
    };
    let Some(xml) = decode(&entries[index].1) else {
        return Vec::new();
    };
    let inner = root_inner(&xml).unwrap_or_default();
    direct_children(&inner)
        .into_iter()
        .filter(|child| child.local == "si")
        .map(|child| plain_text(&child.raw))
        .collect()
}

fn plain_text(xml: &str) -> String {
    let mut out = String::new();
    append_t_text(xml, &mut out);
    out
}

fn append_t_text(xml: &str, out: &mut String) {
    let Some(inner) = element_inner(xml) else {
        return;
    };
    for child in direct_children(&inner) {
        if child.local == "t" {
            if let Some(text) = element_inner(&child.raw) {
                out.push_str(&xml_unescape(&text));
            }
        } else {
            append_t_text(&child.raw, out);
        }
    }
}

fn find_cell(xml: &str, refer: &str) -> Option<String> {
    let data = find_child(xml, "sheetData")?;
    let inner = element_inner(&data)?;
    for row in direct_children(&inner) {
        let Some(body) = element_inner(&row.raw) else {
            continue;
        };
        for cell in direct_children(&body) {
            if cell.local == "c" && attr_value(&cell.raw, "r").as_deref() == Some(refer) {
                return Some(cell.raw);
            }
        }
    }
    None
}

fn find_entry(entries: &[(String, Vec<u8>)], pred: impl Fn(&str) -> bool) -> Option<usize> {
    entries.iter().position(|(name, _)| pred(&norm_part(name)))
}

fn norm_part(name: &str) -> String {
    name.replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

fn decode(bytes: &[u8]) -> Option<String> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8(bytes.to_vec()).ok()
}

fn sheet_names(workbook: &str) -> Vec<String> {
    let inner = root_inner(workbook).unwrap_or_default();
    let mut names = Vec::new();
    for child in direct_children(&inner) {
        if child.local != "sheets" {
            continue;
        }
        let Some(body) = element_inner(&child.raw) else {
            continue;
        };
        for sheet in direct_children(&body) {
            if let Some(name) = attr_value(&sheet.raw, "name") {
                names.push(name);
            }
        }
    }
    names
}

fn sheet_targets(workbook: &str, entries: &[(String, Vec<u8>)]) -> Vec<usize> {
    let rels = entries
        .iter()
        .enumerate()
        .find_map(|(index, (name, bytes))| {
            if norm_part(name) == "xl/_rels/workbook.xml.rels" {
                decode(bytes).map(|xml| (index, xml))
            } else {
                None
            }
        });
    let Some((_, rels_xml)) = rels else {
        return Vec::new();
    };
    let mut rels_map = BTreeMap::new();
    let rels_inner = root_inner(&rels_xml).unwrap_or_default();
    for child in direct_children(&rels_inner) {
        if let (Some(id), Some(target)) = (
            attr_value(&child.raw, "Id"),
            attr_value(&child.raw, "Target"),
        ) {
            rels_map.insert(id, target);
        }
    }
    let inner = root_inner(workbook).unwrap_or_default();
    let mut out = Vec::new();
    for child in direct_children(&inner) {
        if child.local != "sheets" {
            continue;
        }
        let Some(body) = element_inner(&child.raw) else {
            continue;
        };
        for sheet in direct_children(&body) {
            let Some(rid) = attr_value(&sheet.raw, "id") else {
                continue;
            };
            let Some(target) = rels_map.get(&rid) else {
                continue;
            };
            let path = join_xl(target);
            if let Some(index) = find_entry(entries, |name| name == path.to_ascii_lowercase()) {
                out.push(index);
            }
        }
    }
    out
}

fn join_xl(target: &str) -> String {
    let target = target.trim_start_matches('/');
    if target.len() >= 3 && target[..3].eq_ignore_ascii_case("xl/") {
        target.to_string()
    } else {
        format!("xl/{target}")
    }
}

pub fn print_formula(sheet: &str, area: &Range) -> String {
    format!("{}{}", sheet_prefix(sheet), area.absolute())
}

fn sheet_prefix(name: &str) -> String {
    let ascii_ident = !name.is_empty()
        && !name.chars().next().is_some_and(|c| c.is_ascii_digit())
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && !looks_like_cell(name);
    if ascii_ident {
        format!("{name}!")
    } else {
        format!("'{}'!", name.replace('\'', "''"))
    }
}

fn looks_like_cell(name: &str) -> bool {
    parse_cell_ref(name).is_some() && !name.chars().any(|ch| !ch.is_ascii())
}

fn font_of(obj: &Map<String, Value>) -> Result<BookFont, String> {
    let name = match first(obj, &["font", "font_name", "fontName"]) {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err("フォント名は文字列にしてください。".into());
            };
            Some(docx_fmt::parse_font_name(text)?)
        }
    };
    let size_pt = match first(obj, &["size", "font_size", "fontSize"]) {
        None => None,
        Some(value) => Some(parse_points(value)?),
    };
    Ok(BookFont { name, size_pt })
}

fn parse_columns(obj: &Map<String, Value>) -> Result<Vec<(u32, u32, f64)>, String> {
    let Some(raw) = obj.get("columns").or_else(|| obj.get("cols")) else {
        return Ok(Vec::new());
    };
    let raw = raw
        .as_array()
        .ok_or_else(|| "columns は配列にしてください。".to_string())?;
    if raw.len() > MAX_COL_SPECS {
        return Err("列の指定が多すぎます。".into());
    }
    let mut out = Vec::new();
    for item in raw {
        let Some(col) = item.as_object() else {
            return Err("列はオブジェクトにしてください。".into());
        };
        let start = column_value(
            first(col, &["col", "from", "min"])
                .ok_or_else(|| "列の col がありません。".to_string())?,
        )?;
        let end = match first(col, &["to", "max"]) {
            Some(value) => column_value(value)?,
            None => start,
        };
        if end < start {
            return Err("列の範囲が逆です。".into());
        }
        let width = json_f64(
            first(col, &["width"]).ok_or_else(|| "列の width がありません。".to_string())?,
        )?;
        if !(0.1..=255.0).contains(&width) {
            return Err("列幅は 0.1〜255 にしてください。".into());
        }
        out.push((start, end, width));
    }
    Ok(out)
}

fn parse_heights(obj: &Map<String, Value>) -> Result<Vec<(u32, f64)>, String> {
    let Some(raw) = obj.get("heights").or_else(|| obj.get("rows_height")) else {
        return Ok(Vec::new());
    };
    let raw = raw
        .as_array()
        .ok_or_else(|| "heights は配列にしてください。".to_string())?;
    if raw.len() > 200 {
        return Err("行の高さが多すぎます。".into());
    }
    let mut out = Vec::new();
    for item in raw {
        let Some(row) = item.as_object() else {
            return Err("行の高さはオブジェクトにしてください。".into());
        };
        let index =
            json_u32(first(row, &["row"]).ok_or_else(|| "行番号がありません。".to_string())?)?;
        if index == 0 || index > 1_048_576 {
            return Err("行番号が不正です。".into());
        }
        let height = json_f64(
            first(row, &["height", "ht"])
                .ok_or_else(|| "行の height がありません。".to_string())?,
        )?;
        if !(1.0..=409.0).contains(&height) {
            return Err("行の高さは 1〜409 ポイントにしてください。".into());
        }
        out.push((index, height));
    }
    Ok(out)
}

fn parse_freeze(obj: &Map<String, Value>) -> Result<Option<u32>, String> {
    let Some(value) = first(obj, &["freeze", "freeze_rows", "freezeRows"]) else {
        return Ok(None);
    };
    let rows = json_u32(value)?;
    if rows > 200 {
        return Err("固定する行は 200 までです。".into());
    }
    Ok(Some(rows))
}

fn parse_merges(obj: &Map<String, Value>) -> Result<Vec<Range>, String> {
    let Some(raw) = obj.get("merges").or_else(|| obj.get("merge")) else {
        return Ok(Vec::new());
    };
    let raw = raw
        .as_array()
        .ok_or_else(|| "merges は配列にしてください。".to_string())?;
    if raw.len() > MAX_MERGES {
        return Err("結合が多すぎます。".into());
    }
    let mut out: Vec<Range> = Vec::new();
    for item in raw {
        let Some(text) = item.as_str() else {
            return Err("結合は A1:C1 の形にしてください。".into());
        };
        let range = parse_range(text)?;
        if range.c1 == range.c2 && range.r1 == range.r2 {
            return Err("結合は2つ以上のセルにしてください。".into());
        }
        if let Some(prev) = out.iter().find(|existing| existing.overlaps(&range)) {
            if prev == &range {
                continue;
            }
            return Err(format!(
                "結合 {} と {} が重なっています。",
                prev.display(),
                range.display()
            ));
        }
        out.push(range);
    }
    Ok(out)
}

fn parse_print(obj: &Map<String, Value>) -> Result<PrintSetup, String> {
    let Some(raw) = obj.get("print") else {
        return Ok(PrintSetup::default());
    };
    let Some(print) = raw.as_object() else {
        return Err("print はオブジェクトにしてください。".into());
    };
    reject_word_on_excel(raw)?;
    let paper = match first(print, &["paper", "paper_size", "paperSize"]) {
        None => None,
        Some(value) => Some(parse_excel_paper(value)?),
    };
    let landscape = match first(print, &["orientation"]) {
        None => None,
        Some(value) => Some(parse_orientation(value)?),
    };
    let fit_width = match first(print, &["fit_width", "fitWidth"]) {
        None => None,
        Some(value) => Some(parse_fit(value)?),
    };
    let fit_height = match first(print, &["fit_height", "fitHeight"]) {
        None => None,
        Some(value) => Some(parse_fit(value)?),
    };
    let area = match first(print, &["area", "print_area", "printArea"]) {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err("印刷範囲は A1:G40 の形にしてください。".into());
            };
            let range = parse_range(text)?;
            check_range_size(&range)?;
            Some(range)
        }
    };
    Ok(PrintSetup {
        paper,
        landscape,
        fit_width,
        fit_height,
        area,
    })
}

fn parse_excel_paper(value: &Value) -> Result<u16, String> {
    let Some(raw) = value.as_str() else {
        return Err("用紙は A4, A3, B4, B5, Letter のいずれかにしてください。".into());
    };
    let key = fold_width(raw)
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '_', '-'], "");
    match key.as_str() {
        "a4" => Ok(9),
        "a3" => Ok(8),
        "b4" | "jisb4" => Ok(12),
        "b5" | "jisb5" => Ok(13),
        "letter" | "usletter" => Ok(1),
        _ => Err("用紙は A4, A3, B4, B5, Letter のいずれかにしてください。".into()),
    }
}

fn parse_border(obj: &Map<String, Value>) -> Result<Option<BorderSpec>, String> {
    let Some(value) = obj.get("border") else {
        return Ok(None);
    };
    match value {
        Value::Bool(false) => Ok(Some(BorderSpec {
            style: "none".into(),
            color: None,
        })),
        Value::Bool(true) => Ok(Some(BorderSpec {
            style: "thin".into(),
            color: None,
        })),
        Value::String(text) => Ok(Some(BorderSpec {
            style: border_style(text)?,
            color: None,
        })),
        Value::Object(map) => {
            let style = match map.get("style").or_else(|| map.get("weight")) {
                Some(Value::String(text)) => border_style(text)?,
                None => "thin".into(),
                _ => return Err("罫線の style が不正です。".into()),
            };
            let color = match map.get("color") {
                None => None,
                Some(value) => Some(parse_color(value)?),
            };
            Ok(Some(BorderSpec { style, color }))
        }
        _ => Err("罫線は thin や {style, color} にしてください。".into()),
    }
}

fn border_style(raw: &str) -> Result<String, String> {
    let key = fold_width(raw).trim().to_ascii_lowercase();
    let style = match key.as_str() {
        "thin" | "細" | "細線" => "thin",
        "medium" | "中" => "medium",
        "thick" | "太" | "太線" => "thick",
        "dotted" | "点線" => "dotted",
        "dashed" | "破線" => "dashed",
        "double" | "二重" => "double",
        "hair" => "hair",
        "none" | "なし" | "off" => "none",
        _ => return Err(
            "罫線は thin, medium, thick, dotted, dashed, double, none のいずれかにしてください。"
                .into(),
        ),
    };
    Ok(style.into())
}

fn parse_num_fmt(value: &Value) -> Result<NumFmt, String> {
    let Some(raw) = value.as_str() else {
        return Err("表示形式は yen, comma, date, era、または Excel の書式にしてください。".into());
    };
    let folded = fold_width(raw).trim().to_string();
    let key = folded.to_ascii_lowercase();
    let named = match key.as_str() {
        "comma" | "thousands" | "#,##0" | "桁区切り" => Some(NumFmt::Builtin(3)),
        "comma2" | "#,##0.00" => Some(NumFmt::Builtin(4)),
        "yen" | "¥" | "円" | "￥" | "¥#,##0" => Some(NumFmt::Custom("[$¥-411]#,##0".into())),
        "yen2" | "¥#,##0.00" => Some(NumFmt::Custom("[$¥-411]#,##0.00".into())),
        "date" | "日付" => Some(NumFmt::Custom("yyyy/mm/dd".into())),
        "date_jp" | "年月日" => Some(NumFmt::Custom("yyyy\"年\"m\"月\"d\"日\"".into())),
        "era" | "wareki" | "和暦" => Some(NumFmt::Custom(
            "[$-ja-JP-x-gannen]ggge\"年\"m\"月\"d\"日\"".into(),
        )),
        _ => None,
    };
    if let Some(fmt) = named {
        return Ok(fmt);
    }
    if folded.chars().count() > 80
        || folded
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | '&'))
    {
        return Err("表示形式が不正です。".into());
    }
    let token = folded.chars().any(|c| {
        matches!(
            c,
            '#' | '0'
                | 'y'
                | 'Y'
                | 'm'
                | 'M'
                | 'd'
                | 'D'
                | 'g'
                | 'G'
                | '¥'
                | '￥'
                | '%'
                | '@'
                | '['
        )
    });
    if !token {
        return Err("表示形式は yen, comma, date, era、または Excel の書式にしてください。".into());
    }
    Ok(NumFmt::Custom(folded))
}

fn parse_h_align(value: &Value) -> Result<HAlign, String> {
    let Some(text) = value.as_str() else {
        return Err("横位置は left, center, right, justify のいずれかにしてください。".into());
    };
    let key = fold_width(text).trim().to_ascii_lowercase();
    match key.as_str() {
        "left" | "start" | "左" => Ok(HAlign::Left),
        "center" | "middle" | "中央" | "中" => Ok(HAlign::Center),
        "right" | "end" | "右" => Ok(HAlign::Right),
        "justify" | "both" | "両端" | "両端揃え" => Ok(HAlign::Justify),
        _ => Err("横位置は left, center, right, justify のいずれかにしてください。".into()),
    }
}

fn parse_v_align(value: &Value) -> Result<VAlign, String> {
    let Some(text) = value.as_str() else {
        return Err("縦位置は top, center, bottom のいずれかにしてください。".into());
    };
    let key = fold_width(text).trim().to_ascii_lowercase();
    match key.as_str() {
        "top" | "上" => Ok(VAlign::Top),
        "center" | "middle" | "中央" | "中" => Ok(VAlign::Center),
        "bottom" | "下" => Ok(VAlign::Bottom),
        _ => Err("縦位置は top, center, bottom のいずれかにしてください。".into()),
    }
}

fn parse_orientation(value: &Value) -> Result<bool, String> {
    let Some(text) = value.as_str() else {
        return Err("向きは portrait か landscape にしてください。".into());
    };
    let key = fold_width(text).trim().to_ascii_lowercase();
    match key.as_str() {
        "portrait" | "縦" | "縦向き" => Ok(false),
        "landscape" | "横" | "横向き" => Ok(true),
        _ => Err("向きは portrait か landscape にしてください。".into()),
    }
}

fn parse_fit(value: &Value) -> Result<u32, String> {
    let n = json_u32(value)?;
    if n > 20 {
        return Err(" fit のページ数は 0〜20 にしてください。"
            .trim()
            .to_string());
    }
    Ok(n)
}

fn parse_range(raw: &str) -> Result<Range, String> {
    let text = fold_width(raw).trim().replace('$', "");
    if text.contains(':') && !text.chars().any(|c| c.is_ascii_digit()) {
        return Err("列全体ではなく A1:C20 のように範囲を指定してください。".into());
    }
    let (left, right) = text.split_once(':').unwrap_or((text.as_str(), ""));
    let Some((c1, r1)) = parse_cell_ref(left) else {
        return Err(format!(
            "範囲「{raw}」が不正です。A1 または A1:C3 にしてください。"
        ));
    };
    if right.is_empty() {
        return Ok(Range {
            c1,
            r1,
            c2: c1,
            r2: r1,
        });
    }
    let Some((c2, r2)) = parse_cell_ref(right) else {
        return Err(format!(
            "範囲「{raw}」が不正です。A1 または A1:C3 にしてください。"
        ));
    };
    Ok(Range {
        c1: c1.min(c2),
        r1: r1.min(r2),
        c2: c1.max(c2),
        r2: r1.max(r2),
    })
}

fn check_range_size(range: &Range) -> Result<(), String> {
    if range.cell_count() > MAX_RANGE_CELLS {
        return Err("範囲が広すぎます。A1:C20 のように狭めてください。".into());
    }
    Ok(())
}

fn parse_cell_ref(raw: &str) -> Option<(u32, u32)> {
    let text = raw.trim().trim_matches('$');
    if text.is_empty() {
        return None;
    }
    let mut col = 0u32;
    let mut chars = text.chars();
    let mut consumed = 0usize;
    for ch in chars.by_ref() {
        if !ch.is_ascii_alphabetic() {
            if consumed == 0 {
                return None;
            }
            let rest: String = std::iter::once(ch).chain(chars).collect();
            let row: u32 = rest.trim_matches('$').parse().ok()?;
            if row == 0 || row > 1_048_576 || col > 16_384 {
                return None;
            }
            return Some((col, row));
        }
        consumed += 1;
        if consumed > 3 {
            return None;
        }
        col = col
            .saturating_mul(26)
            .saturating_add(u32::from(ch.to_ascii_uppercase() as u8 - b'A' + 1));
    }
    None
}

fn column_value(value: &Value) -> Result<u32, String> {
    match value {
        Value::String(text) => parse_column_name(text),
        Value::Number(_) => {
            let n = json_u32(value)?;
            if n == 0 || n > 16_384 {
                return Err("列番号が不正です。".into());
            }
            Ok(n)
        }
        _ => Err("列は A や 1 にしてください。".into()),
    }
}

fn parse_column_name(raw: &str) -> Result<u32, String> {
    let text = fold_width(raw).trim().to_string();
    if text.is_empty() || text.chars().any(|c| !c.is_ascii_alphabetic()) || text.len() > 3 {
        return Err("列は A や B にしてください。".into());
    }
    let mut col = 0u32;
    for ch in text.chars() {
        col = col
            .saturating_mul(26)
            .saturating_add(u32::from(ch.to_ascii_uppercase() as u8 - b'A' + 1));
    }
    if col == 0 || col > 16_384 {
        return Err("列が不正です。".into());
    }
    Ok(col)
}

fn col_letters(mut n: u32) -> String {
    let mut out = String::new();
    while n > 0 {
        n -= 1;
        let ch = (b'A' + (n % 26) as u8) as char;
        out.insert(0, ch);
        n /= 26;
    }
    out
}

fn parse_points(value: &Value) -> Result<f64, String> {
    let pt = match value {
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| "文字サイズが不正です。".to_string())?,
        Value::String(text) => {
            let folded = fold_width(text).trim().to_ascii_lowercase();
            let folded = folded.strip_suffix("pt").unwrap_or(&folded).trim();
            folded
                .parse::<f64>()
                .map_err(|_| "文字サイズはポイントの数値にしてください。".to_string())?
        }
        _ => return Err("文字サイズはポイントの数値にしてください。".into()),
    };
    if !pt.is_finite() || !(1.0..=96.0).contains(&pt) {
        return Err("文字サイズは 1〜96 ポイントにしてください。".into());
    }
    Ok(pt)
}

fn parse_color(value: &Value) -> Result<String, String> {
    let Some(text) = value.as_str() else {
        return Err("色は #RRGGBB にしてください。".into());
    };
    let hex = text.trim().trim_start_matches('#');
    let hex = if hex.len() == 8 { &hex[2..] } else { hex };
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("色は #RRGGBB にしてください。".into());
    }
    Ok(hex.to_ascii_uppercase())
}

fn optional_bool(obj: &Map<String, Value>, keys: &[&str]) -> Result<Option<bool>, String> {
    let Some(value) = first(obj, keys) else {
        return Ok(None);
    };
    match value {
        Value::Bool(flag) => Ok(Some(*flag)),
        Value::Number(n) => Ok(Some(n.as_i64() == Some(1))),
        Value::String(text) => match fold_width(text).trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(Some(true)),
            "0" | "false" | "no" | "off" => Ok(Some(false)),
            _ => Err("真偽の指定が不正です。".into()),
        },
        _ => Err("真偽の指定が不正です。".into()),
    }
}

fn json_f64(value: &Value) -> Result<f64, String> {
    match value {
        Value::Number(n) => n
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| "数値が不正です。".into()),
        Value::String(text) => fold_width(text)
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| "数値が不正です。".into()),
        _ => Err("数値が不正です。".into()),
    }
}

fn json_u32(value: &Value) -> Result<u32, String> {
    let n = json_f64(value)?;
    if n < 0.0 || n > u32::MAX as f64 || n.fract() != 0.0 {
        return Err("数値が不正です。".into());
    }
    Ok(n as u32)
}

fn first<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| obj.get(*key))
}

fn first_str(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    first(obj, keys)
        .and_then(|value| value.as_str())
        .map(|text| text.to_string())
}

fn walk_keys(
    value: &Value,
    visit: &mut dyn FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    match value {
        Value::Array(items) => {
            for item in items {
                walk_keys(item, visit)?;
            }
        }
        Value::Object(map) => {
            for (key, child) in map {
                visit(key)?;
                walk_keys(child, visit)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn fold_width(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{3000}' => ' ',
            c if ('\u{FF01}'..='\u{FF5E}').contains(&c) => {
                char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
            }
            c => c,
        })
        .collect()
}

fn same_point_size(left: &Option<String>, right: &Option<String>) -> bool {
    match (left.as_deref(), right.as_deref()) {
        (Some(left), Some(right)) => {
            left == right
                || matches!(
                    (left.parse::<f64>(), right.parse::<f64>()),
                    (Ok(left), Ok(right)) if (left - right).abs() < 1e-4
                )
        }
        (None, None) => true,
        _ => false,
    }
}

fn font_child_val(font: &str, local: &str) -> Option<String> {
    let inner = element_inner(font)?;
    direct_children(&inner)
        .into_iter()
        .find(|child| child.local == local)
        .and_then(|child| attr_value(&child.raw, "val"))
}

fn excel_serial(year: i32, month: u32, day: u32) -> Option<f64> {
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    let epoch = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?;
    let days = (date - epoch).num_days();
    if days < 0 {
        None
    } else {
        Some(days as f64)
    }
}

fn num(n: f64) -> String {
    if (n - n.round()).abs() < 1e-9 && n.abs() < 1e12 {
        return format!("{}", n.round() as i64);
    }
    let mut text = format!("{n:.4}");
    while text.contains('.') && text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

fn piece(local: &str, raw: String) -> Piece {
    Piece {
        local: local.to_string(),
        raw,
    }
}

fn collection(name: &str, items: &[String]) -> String {
    format!(
        "<{name} count=\"{}\">{}</{name}>",
        items.len(),
        items.concat()
    )
}

fn font_xml(name: &str, size: f64, bold: bool) -> String {
    let family = if name.contains('明') || name.to_ascii_lowercase().contains("mincho") {
        1
    } else {
        3
    };
    let charset = if name.chars().any(|c| !c.is_ascii()) {
        "<charset val=\"128\"/>"
    } else {
        ""
    };
    let bold = if bold { "<b/>" } else { "" };
    format!(
        "<font>{bold}<sz val=\"{}\"/><name val=\"{}\"/><family val=\"{family}\"/>{charset}</font>",
        num(size),
        docx_fmt::escape_text(name)
    )
}

fn fill_xml(rgb: &str) -> String {
    format!(
        "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"FF{rgb}\"/><bgColor indexed=\"64\"/></patternFill></fill>"
    )
}

fn fill_rgb(raw: &str) -> Option<String> {
    let marker = "rgb=\"FF";
    let at = raw.find(marker)?;
    let rest = &raw[at + marker.len()..];
    let end = rest.find('"')?;
    let hex = &rest[..end];
    if hex.len() == 6 {
        Some(hex.to_ascii_uppercase())
    } else {
        None
    }
}

fn border_xml(spec: &BorderSpec) -> String {
    if spec.style == "none" {
        return "<border><left/><right/><top/><bottom/><diagonal/></border>".into();
    }
    let color = spec
        .color
        .as_deref()
        .map(|rgb| format!("<color rgb=\"FF{rgb}\"/>"))
        .unwrap_or_else(|| "<color rgb=\"FF000000\"/>".into());
    let side = |name: &str| format!("<{name} style=\"{}\">{color}</{name}>", spec.style);
    format!(
        "<border>{}{}{}{}<diagonal/></border>",
        side("left"),
        side("right"),
        side("top"),
        side("bottom")
    )
}

fn patch_font(raw: &str, look: &CellLook) -> Result<String, String> {
    let Some((open, inner, close)) = split_element(raw) else {
        return Ok(raw.to_string());
    };
    let mut children = if close.is_empty() {
        Vec::new()
    } else {
        direct_children(&inner)
    };
    if let Some(bold) = look.bold {
        let already = children
            .iter()
            .any(|child| child.local == "b" && !attr_is_false(&child.raw));
        if bold != already {
            children.retain(|child| child.local != "b");
            if bold {
                children.insert(0, piece("b", "<b/>".into()));
            }
        }
    }
    if let Some(size) = look.size_pt {
        let sz = format!("<sz val=\"{}\"/>", num(size));
        if let Some(slot) = children.iter_mut().find(|child| child.local == "sz") {
            if attr_value(&slot.raw, "val").as_deref() != Some(num(size).as_str()) {
                slot.raw = sz;
            }
        } else {
            children.push(piece("sz", sz));
        }
    }
    if let Some(name) = &look.font {
        let family = if name.contains('明') || name.to_ascii_lowercase().contains("mincho") {
            "1"
        } else {
            "3"
        };
        let name_el = format!("<name val=\"{}\"/>", docx_fmt::escape_text(name));
        if let Some(slot) = children.iter_mut().find(|child| child.local == "name") {
            if attr_value(&slot.raw, "val").as_deref() != Some(name.as_str()) {
                slot.raw = name_el;
            }
        } else {
            children.push(piece("name", name_el));
        }
        if let Some(slot) = children.iter_mut().find(|child| child.local == "family") {
            slot.raw = format!("<family val=\"{family}\"/>");
        } else {
            children.push(piece("family", format!("<family val=\"{family}\"/>")));
        }
        children.retain(|child| child.local != "charset" && child.local != "scheme");
        if name.chars().any(|c| !c.is_ascii()) {
            children.push(piece("charset", "<charset val=\"128\"/>".into()));
        }
    }
    let body: String = children.into_iter().map(|child| child.raw).collect();
    if close.is_empty() {
        let open = open
            .trim_end_matches("/>")
            .trim_end()
            .trim_end_matches('/')
            .trim_end()
            .to_string();
        Ok(format!("{open}>{body}</font>"))
    } else {
        Ok(format!("{open}{body}{close}"))
    }
}

fn render_xf(
    num: u32,
    font: usize,
    fill: usize,
    border: usize,
    look: &CellLook,
    _align: Option<&str>,
) -> String {
    render_xf_from(
        "<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\"/>",
        num,
        font,
        fill,
        border,
        look,
        None,
    )
}

fn render_xf_from(
    base: &str,
    num: u32,
    font: usize,
    fill: usize,
    border: usize,
    look: &CellLook,
    existing_align: Option<&str>,
) -> String {
    let mut element = set_attr(base, "numFmtId", &num.to_string());
    element = set_attr(&element, "fontId", &font.to_string());
    element = set_attr(&element, "fillId", &fill.to_string());
    element = set_attr(&element, "borderId", &border.to_string());
    if !element.contains("xfId=") {
        element = set_attr(&element, "xfId", "0");
    }
    if look.touches_font() {
        element = set_attr(&element, "applyFont", "1");
    }
    if look.fill.is_some() {
        element = set_attr(&element, "applyFill", "1");
    }
    if look.border.is_some() {
        element = set_attr(&element, "applyBorder", "1");
    }
    if look.num_fmt.is_some() {
        element = set_attr(&element, "applyNumberFormat", "1");
    }
    if look.touches_align() {
        element = set_attr(&element, "applyAlignment", "1");
        let align = merge_alignment(existing_align, look);
        element = upsert_children_of(&element, &align, |_| 10);
    }
    element
}

fn merge_alignment(existing: Option<&str>, look: &CellLook) -> String {
    let mut element = existing.unwrap_or("<alignment/>").to_string();
    if let Some(align) = look.align {
        let value = match align {
            HAlign::Left => "left",
            HAlign::Center => "center",
            HAlign::Right => "right",
            HAlign::Justify => "justify",
        };
        element = set_attr(&element, "horizontal", value);
    }
    if let Some(align) = look.valign {
        let value = match align {
            VAlign::Top => "top",
            VAlign::Center => "center",
            VAlign::Bottom => "bottom",
        };
        element = set_attr(&element, "vertical", value);
    }
    if let Some(wrap) = look.wrap {
        element = set_attr(&element, "wrapText", if wrap { "1" } else { "0" });
    }
    element
}

fn sheet_pr_xml(print: &PrintSetup) -> Option<String> {
    if print.fit_width.is_some() || print.fit_height.is_some() {
        Some("<sheetPr><pageSetUpPr fitToPage=\"1\"/></sheetPr>".into())
    } else {
        None
    }
}

fn page_setup_xml(print: &PrintSetup) -> Option<String> {
    let mut attrs = Vec::new();
    if let Some(paper) = print.paper {
        attrs.push(format!("paperSize=\"{paper}\""));
    }
    if let Some(land) = print.landscape {
        attrs.push(format!(
            "orientation=\"{}\"",
            if land { "landscape" } else { "portrait" }
        ));
    }
    if print.fit_width.is_some() || print.fit_height.is_some() {
        attrs.push(format!("fitToWidth=\"{}\"", print.fit_width.unwrap_or(0)));
        attrs.push(format!("fitToHeight=\"{}\"", print.fit_height.unwrap_or(0)));
    }
    if attrs.is_empty() {
        None
    } else {
        Some(format!("<pageSetup {}/>", attrs.join(" ")))
    }
}

fn freeze_xml(rows: u32) -> String {
    let top = rows + 1;
    format!(
        "<sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"{rows}\" topLeftCell=\"A{top}\" activePane=\"bottomLeft\" state=\"frozen\"/><selection pane=\"bottomLeft\" activeCell=\"A{top}\" sqref=\"A{top}\"/></sheetView></sheetViews>"
    )
}

fn cols_xml(cols: &[(u32, u32, f64)]) -> String {
    let mut body = String::new();
    for (min, max, width) in cols {
        body.push_str(&format!(
            "<col min=\"{min}\" max=\"{max}\" width=\"{}\" customWidth=\"1\"/>",
            num(*width)
        ));
    }
    format!("<cols>{body}</cols>")
}

fn merges_xml(ranges: &[Range]) -> String {
    let mut body = String::new();
    for range in ranges {
        body.push_str(&format!("<mergeCell ref=\"{}\"/>", range.display()));
    }
    format!("<mergeCells count=\"{}\">{body}</mergeCells>", ranges.len())
}

fn insert_defined_names(workbook: &str, element: &str) -> String {
    if let Some(at) = workbook.find("<calcPr") {
        let mut out = String::new();
        out.push_str(&workbook[..at]);
        out.push_str(element);
        out.push_str(&workbook[at..]);
        return out;
    }
    if let Some(at) = workbook.rfind("</workbook>") {
        let mut out = String::new();
        out.push_str(&workbook[..at]);
        out.push_str(element);
        out.push_str(&workbook[at..]);
        return out;
    }
    workbook.to_string()
}

fn replace_collection(xml: &str, old: &str, name: &str, items: &[String]) -> String {
    if items.is_empty() {
        return xml.to_string();
    }
    let rebuilt = if old.is_empty() {
        collection(name, items)
    } else {
        rebuild_collection(old, name, items)
    };
    if old.is_empty() {
        return xml.to_string();
    }
    if rebuilt == *old {
        xml.to_string()
    } else {
        replace_once(xml, old, &rebuilt)
    }
}

fn rebuild_collection(old: &str, name: &str, items: &[String]) -> String {
    let open = start_tag(old).unwrap_or_else(|| format!("<{name} count=\"{}\">", items.len()));
    let open = set_attr(&open, "count", &items.len().to_string());
    format!("{open}{}</{name}>", items.concat())
}

fn insert_before_tag(xml: &str, local: &str, insertion: &str) -> String {
    let needle = format!("<{local}");
    let Some(at) = xml.find(&needle) else {
        return xml.to_string();
    };
    let mut out = String::new();
    out.push_str(&xml[..at]);
    out.push_str(insertion);
    out.push_str(&xml[at..]);
    out
}

fn replace_once(xml: &str, old: &str, new: &str) -> String {
    if old.is_empty() || old == new {
        return xml.to_string();
    }
    match xml.find(old) {
        Some(at) => {
            let mut out = String::with_capacity(xml.len() - old.len() + new.len());
            out.push_str(&xml[..at]);
            out.push_str(new);
            out.push_str(&xml[at + old.len()..]);
            out
        }
        None => xml.to_string(),
    }
}

fn intern_raw(items: &mut Vec<String>, raw: &str) -> usize {
    if let Some(index) = items.iter().position(|item| item == raw) {
        return index;
    }
    items.push(raw.to_string());
    items.len() - 1
}

fn worksheet_rank(local: &str) -> i32 {
    match local {
        "sheetPr" => 10,
        "dimension" => 20,
        "sheetViews" => 30,
        "sheetFormatPr" => 40,
        "cols" => 50,
        "sheetData" => 60,
        "sheetCalcPr" => 70,
        "sheetProtection" => 80,
        "protectedRanges" => 90,
        "scenarios" => 100,
        "autoFilter" => 110,
        "sortState" => 120,
        "dataConsolidate" => 130,
        "customSheetViews" => 140,
        "mergeCells" => 150,
        "phoneticPr" => 160,
        "conditionalFormatting" => 170,
        "dataValidations" => 180,
        "hyperlinks" => 190,
        "printOptions" => 200,
        "pageMargins" => 210,
        "pageSetup" => 220,
        "headerFooter" => 230,
        "rowBreaks" => 240,
        "colBreaks" => 250,
        "customProperties" => 260,
        "cellWatches" => 270,
        "ignoredErrors" => 280,
        "smartTags" => 290,
        "drawing" => 300,
        "drawingHF" => 310,
        "picture" => 320,
        "oleObjects" => 330,
        "controls" => 340,
        "webPublishItems" => 350,
        "tableParts" => 360,
        "extLst" => 370,
        _ => 10_000,
    }
}

fn sheet_pr_rank(local: &str) -> i32 {
    match local {
        "tabColor" => 10,
        "outlinePr" => 20,
        "pageSetUpPr" => 30,
        _ => 10_000,
    }
}

fn sheet_view_rank(local: &str) -> i32 {
    match local {
        "pane" => 10,
        "selection" => 20,
        "pivotSelection" => 30,
        _ => 10_000,
    }
}

fn local_name(raw: &str) -> String {
    qname_of(raw)
        .unwrap_or_default()
        .rsplit(':')
        .next()
        .unwrap_or("")
        .to_string()
}

fn qname_of(raw: &str) -> Option<String> {
    let body = raw.trim_start_matches('<').trim_start();
    let name: String = body
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '>' && *c != '/')
        .collect();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

fn root_inner(xml: &str) -> Option<String> {
    split_root(xml).map(|(_, _, inner, _)| inner)
}

fn split_root(xml: &str) -> Option<(String, String, String, String)> {
    let start = find_root(xml)?;
    let (open, inner, close, end) = take_parts(xml, start)?;
    Some((
        xml[..start].to_string(),
        open,
        inner,
        format!("{close}{}", &xml[end..]),
    ))
}

fn find_root(xml: &str) -> Option<usize> {
    let mut pos = 0usize;
    while pos < xml.len() {
        let rel = xml[pos..].find('<')?;
        let at = pos + rel;
        let rest = &xml[at..];
        if rest.starts_with("<?") || rest.starts_with("<!") {
            pos = skip_special(xml, at);
            continue;
        }
        return Some(at);
    }
    None
}

fn skip_special(xml: &str, at: usize) -> usize {
    let rest = &xml[at..];
    if rest.starts_with("<!--") {
        return rest.find("-->").map(|i| at + i + 3).unwrap_or(xml.len());
    }
    end_of_tag(xml, at).map(|gt| gt + 1).unwrap_or(xml.len())
}

fn split_element(raw: &str) -> Option<(String, String, String)> {
    let (open, inner, close, end) = take_parts(raw, 0)?;
    if end != raw.len() && raw[end..].chars().any(|c| !c.is_whitespace()) {
        return Some((open, inner, close));
    }
    Some((open, inner, close))
}

fn element_inner(raw: &str) -> Option<String> {
    split_element(raw).map(|(_, inner, close)| {
        if close.is_empty() {
            String::new()
        } else {
            inner
        }
    })
}

fn start_tag(raw: &str) -> Option<String> {
    split_element(raw).map(|(open, _, _)| open)
}

fn take_parts(xml: &str, start: usize) -> Option<(String, String, String, usize)> {
    if !xml[start..].starts_with('<') {
        return None;
    }
    let gt = end_of_tag(xml, start)?;
    let head = &xml[start..=gt];
    let empty = head.trim_end_matches('>').trim_end().ends_with('/');
    if empty {
        return Some((head.to_string(), String::new(), String::new(), gt + 1));
    }
    let qname = qname_of(head)?;
    let mut depth = 1i32;
    let mut pos = gt + 1;
    while pos < xml.len() {
        let rel = xml[pos..].find('<')?;
        let at = pos + rel;
        let rest = &xml[at..];
        if rest.starts_with("<?") || rest.starts_with("<!") {
            pos = skip_special(xml, at);
            continue;
        }
        let gt2 = end_of_tag(xml, at)?;
        let tag = &xml[at..=gt2];
        if tag.starts_with("</") {
            depth -= 1;
            if depth == 0 {
                return Some((
                    head.to_string(),
                    xml[gt + 1..at].to_string(),
                    xml[at..=gt2].to_string(),
                    gt2 + 1,
                ));
            }
        } else if !tag.trim_end_matches('>').trim_end().ends_with('/') {
            let name = qname_of(tag).unwrap_or_default();
            if name == qname || !name.is_empty() {
                depth += 1;
            }
        }
        pos = gt2 + 1;
    }
    None
}

fn end_of_tag(xml: &str, start: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (index, ch) in xml[start..].char_indices() {
        if index == 0 {
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '>' => return Some(start + index),
            _ => {}
        }
    }
    None
}

fn set_attr(element: &str, key: &str, value: &str) -> String {
    let Some(gt) = end_of_tag(element, 0) else {
        return element.to_string();
    };
    let tag = &element[..=gt];
    let rest = &element[gt + 1..];
    let new_tag = set_attr_tag(tag, key, value);
    format!("{new_tag}{rest}")
}

fn set_attr_tag(tag: &str, key: &str, value: &str) -> String {
    let Some(gt) = end_of_tag(tag, 0) else {
        return tag.to_string();
    };
    let empty = tag[..gt].trim_end().ends_with('/');
    let body = tag[1..gt].trim().trim_end_matches('/').trim();
    let mut name = String::new();
    let mut rest = body;
    for (index, ch) in body.char_indices() {
        if ch.is_whitespace() {
            name = body[..index].to_string();
            rest = body[index..].trim();
            break;
        }
    }
    if name.is_empty() {
        name = body.to_string();
        rest = "";
    }
    let mut attrs = parse_attr_list(rest);
    let rendered = docx_fmt::escape_text(value);
    if let Some(slot) = attrs.iter_mut().find(|(attr, _)| attr == key) {
        slot.1 = rendered;
    } else {
        attrs.push((key.to_string(), rendered));
    }
    let mut out = format!("<{name}");
    for (attr, attr_value) in attrs {
        out.push_str(&format!(" {attr}=\"{attr_value}\""));
    }
    if empty {
        out.push_str("/>");
    } else {
        out.push('>');
    }
    out
}

fn remove_attr(element: &str, key: &str) -> String {
    let Some(gt) = end_of_tag(element, 0) else {
        return element.to_string();
    };
    let tag = &element[..=gt];
    let rest = &element[gt + 1..];
    let empty = tag[..gt].trim_end().ends_with('/');
    let body = tag[1..gt].trim().trim_end_matches('/').trim();
    let mut name = String::new();
    let mut attr_src = body;
    for (index, ch) in body.char_indices() {
        if ch.is_whitespace() {
            name = body[..index].to_string();
            attr_src = body[index..].trim();
            break;
        }
    }
    if name.is_empty() {
        return element.to_string();
    }
    let attrs: Vec<(String, String)> = parse_attr_list(attr_src)
        .into_iter()
        .filter(|(attr, _)| attr != key)
        .collect();
    let mut out = format!("<{name}");
    for (attr, value) in attrs {
        out.push_str(&format!(" {attr}=\"{value}\""));
    }
    if empty {
        out.push_str("/>");
    } else {
        out.push('>');
    }
    format!("{out}{rest}")
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn parse_attr_list(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else {
            break;
        };
        let key = rest[..eq].trim();
        if key.is_empty() {
            break;
        }
        let after = rest[eq + 1..].trim_start();
        let Some(quote) = after.chars().next() else {
            break;
        };
        if quote != '"' && quote != '\'' {
            break;
        }
        let value_src = &after[quote.len_utf8()..];
        let Some(end) = value_src.find(quote) else {
            break;
        };
        out.push((key.to_string(), xml_unescape(&value_src[..end])));
        rest = value_src[end + quote.len_utf8()..].trim_start();
    }
    out
}

fn tag_attrs(element: &str) -> Vec<(String, String)> {
    let Some(gt) = end_of_tag(element, 0) else {
        return Vec::new();
    };
    let body = element[1..gt].trim().trim_end_matches('/').trim();
    let rest = body
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(index, _)| body[index..].trim())
        .unwrap_or("");
    parse_attr_list(rest)
}

fn attr_value(element: &str, key: &str) -> Option<String> {
    tag_attrs(element)
        .into_iter()
        .find(|(attr, _)| attr == key || attr.ends_with(&format!(":{key}")))
        .map(|(_, value)| value)
}

fn attr_u32_el(element: &str, key: &str) -> Option<u32> {
    attr_value(element, key)?.parse().ok()
}

fn attr_usize_el(element: &str, key: &str) -> Option<usize> {
    attr_value(element, key)?.parse().ok()
}

fn attr_usize(attrs: &[(String, String)], key: &str) -> Option<usize> {
    attrs
        .iter()
        .find(|(attr, _)| attr == key)
        .and_then(|(_, value)| value.parse().ok())
}

fn attr_u32(attrs: &[(String, String)], key: &str) -> Option<u32> {
    attrs
        .iter()
        .find(|(attr, _)| attr == key)
        .and_then(|(_, value)| value.parse().ok())
}

fn attr_is_false(element: &str) -> bool {
    matches!(
        attr_value(element, "val").as_deref(),
        Some("0" | "false" | "off")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn order_problem(xml: &str, parent: &str, expected: &[&str]) -> Option<String> {
        let scopes = if parent.is_empty() {
            vec![xml.to_string()]
        } else {
            elements_named(xml, parent)
        };
        if scopes.is_empty() {
            return Some(format!("no {parent}"));
        }
        for scope in scopes {
            let names: Vec<String> = direct_children(&scope_inner(&scope))
                .into_iter()
                .map(|child| child.local)
                .collect();
            let present: Vec<&str> = expected
                .iter()
                .copied()
                .filter(|name| names.iter().any(|item| item == name))
                .collect();
            let mut last = 0usize;
            for name in &present {
                let pos = names.iter().position(|item| item == *name).unwrap_or(0);
                if pos < last {
                    return Some(format!("{name} before an earlier sibling in {names:?}"));
                }
                last = pos;
            }
        }
        None
    }

    fn elements_named(xml: &str, local: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = xml;
        let needle = format!("<{local}");
        while let Some(at) = rest.find(&needle) {
            let slice = &rest[at..];
            if let Some((open, inner, close, end)) = take_parts(slice, 0) {
                if close.is_empty() {
                    out.push(open);
                } else {
                    out.push(format!("{open}{inner}{close}"));
                }
                if end == 0 {
                    break;
                }
                rest = &slice[end..];
            } else {
                break;
            }
        }
        out
    }

    fn scope_inner(scope: &str) -> String {
        element_inner(scope).unwrap_or_default()
    }

    #[test]
    fn order_helper_flags_a_reversed_stylesheet() {
        let xml = "<styleSheet><fonts/><numFmts/><fills/></styleSheet>";
        let err = order_problem(
            xml,
            "styleSheet",
            &["numFmts", "fonts", "fills", "borders", "cellXfs"],
        );
        assert!(err.is_some(), "{err:?}");
    }

    #[test]
    fn short_and_multibyte_markup_does_not_panic() {
        let samples = [
            "",
            "<",
            "<a",
            "<a b=",
            "<a b=\"",
            "<a b=\"游",
            "<フォント>あ</",
            "<row r=\"1\"><c r=\"A1\"><v>あ</v></c></row>",
            "<?xml version=\"1.0\"?><styleSheet><fonts count=\"1\"><font><name val=\"游ゴシック\"/></font></fonts></styleSheet>",
        ];
        for sample in samples {
            let _ = probe_markup(sample);
            let _ = order_problem(sample, "styleSheet", &["numFmts", "fonts"]);
            let _ = set_attr(sample, "val", "1");
        }
    }

    #[test]
    fn assembled_sheet_follows_the_spreadsheet_sequence() {
        let format = SheetFormat {
            columns: vec![(1, 1, 18.0)],
            freeze_rows: Some(1),
            merges: vec![Range {
                c1: 1,
                r1: 1,
                c2: 3,
                r2: 1,
            }],
            print: PrintSetup {
                paper: None,
                landscape: Some(true),
                fit_width: Some(1),
                fit_height: Some(1),
                area: None,
            },
            ..SheetFormat::default()
        };
        let xml = assemble_worksheet("A1:C2", "<row r=\"1\"/>", &format);
        let expected = [
            "sheetPr",
            "dimension",
            "sheetViews",
            "cols",
            "sheetData",
            "mergeCells",
            "pageMargins",
            "pageSetup",
        ];
        assert!(
            order_problem(&xml, "worksheet", &expected).is_none(),
            "{xml}"
        );
        assert!(xml.contains("fitToPage=\"1\""));
        assert!(xml.contains("pageSetUpPr"));
        assert!(with_print_areas(
            "<workbook><sheets/><calcPr/></workbook>",
            &[(0, "S!$A$1:$C$2".into())]
        )
        .contains("_xlnm.Print_Area"));
    }

    #[test]
    fn era_date_serial_matches_the_preview_sample() {
        assert_eq!(date_serial("2026-04-01").unwrap(), Some(46113.0));
        assert_eq!(date_serial("2026年4月1日").unwrap(), Some(46113.0));
        let err = date_serial("2025-03-末日").unwrap_err();
        assert!(err.contains("日") && err.contains("末日"), "{err}");
        assert!(!err.contains("形にして"), "{err}");
        assert!(date_serial("見出し").unwrap().is_none());
        let day = date_serial("2025-03-01").unwrap();
        assert_eq!(date_serial("2025-03-01 12:00").unwrap(), day);
        assert_eq!(date_serial("2025-03-01T00:00:00").unwrap(), day);
        let month = date_serial("2025-13-01").unwrap_err();
        assert!(month.contains("月") && month.contains("13"), "{month}");
        assert!(!month.contains("形にして"), "{month}");
        let tail = date_serial("2025-03-01x").unwrap_err();
        assert!(tail.contains('x'), "{tail}");
    }

    #[test]
    fn page_setup_writes_excel_paper_codes() {
        for (name, code) in [("A4", 9), ("A3", 8), ("B4", 12), ("B5", 13), ("Letter", 1)] {
            let format = parse_sheet_format(
                json!({"print": {"paper": name, "orientation": "landscape", "fit_width": 1, "fit_height": 1}})
                    .as_object()
                    .unwrap(),
            )
            .unwrap();
            let xml = assemble_worksheet("A1", "", &format);
            assert!(
                xml.contains(&format!("paperSize=\"{code}\"")),
                "{name}: {xml}"
            );
            assert!(xml.contains("orientation=\"landscape\""), "{xml}");
        }
        let sheet_paper = parse_sheet_format(
            json!({"paper": "A4"}).as_object().unwrap(),
        )
        .unwrap();
        assert_eq!(sheet_paper.print.paper, Some(9));
        let err = parse_sheet_format(json!({"paper": "タブロイド"}).as_object().unwrap()).unwrap_err();
        assert!(err.contains("用紙"), "{err}");
    }

    #[test]
    fn editing_writes_an_iso_date_as_a_serial_when_the_format_is_a_date() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<numFmts count="1"><numFmt numFmtId="164" formatCode="[$-ja-JP-x-gannen]ggge&quot;年&quot;m&quot;月&quot;d&quot;日&quot;"/></numFmts>
<fonts count="1"><font><sz val="11"/><name val="游ゴシック"/></font></fonts>
<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
<cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/></cellXfs>
</styleSheet>"#;
        let sheet = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<dimension ref="A1:C1"/>
<sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" s="1" t="inlineStr"><is><t>2026-04-01</t></is></c></row></sheetData>
<pageSetup orientation="landscape" fitToWidth="1" fitToHeight="1"/>
</worksheet>"#;
        let shared = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="2" uniqueCount="2"><si><t>2019-05-01</t></si><si><t>2026-04-01 12:00</t></si></sst>"#;
        let workbook = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
        let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
</Relationships>"#;
        let mut entries = vec![
            ("xl/styles.xml".into(), styles.as_bytes().to_vec()),
            ("xl/workbook.xml".into(), workbook.as_bytes().to_vec()),
            ("xl/_rels/workbook.xml.rels".into(), rels.as_bytes().to_vec()),
            ("xl/worksheets/sheet1.xml".into(), sheet.as_bytes().to_vec()),
            ("xl/sharedStrings.xml".into(), shared.as_bytes().to_vec()),
        ];
        let edit = parse_excel_edit(&json!({
            "xlsx": {
                "sheets": [{
                    "name": "S",
                    "print": {"paper": "A4"},
                    "cells": [
                        {"range": "A1", "format": "era"},
                        {"range": "B1", "bold": true},
                        {"range": "C1", "bold": true}
                    ]
                }]
            }
        }))
        .unwrap();
        let report = apply_package(&mut entries, &edit).unwrap();
        assert!(
            report
                .notes
                .iter()
                .any(|note| note == "2個のセルの日付を数値にしました"),
            "{:?}",
            report.notes
        );
        let sheet = String::from_utf8(entries[3].1.clone()).unwrap();
        let a1 = find_cell(&sheet, "A1").unwrap();
        assert!(a1.contains("<v>43586</v>") && !a1.contains("t=\"s\""), "{a1}");
        let b1 = find_cell(&sheet, "B1").unwrap();
        assert!(b1.contains("t=\"s\""), "a non-date format keeps the text: {b1}");
        let c1 = find_cell(&sheet, "C1").unwrap();
        assert!(
            c1.contains("<v>46113</v>") && !c1.contains("inlineStr"),
            "an existing date format becomes a serial: {c1}"
        );
        assert!(sheet.contains("paperSize=\"9\""), "{sheet}");
        assert!(sheet.contains("orientation=\"landscape\""), "{sheet}");
    }

    #[test]
    fn number_formats_with_literals_are_not_dates() {
        assert!(!NumFmt::Custom("#,##0;[Red]-#,##0".into()).is_date());
        assert!(!NumFmt::Custom("General\"円\"".into()).is_date());
        assert!(!NumFmt::Custom("0.00E+00".into()).is_date());
        assert!(!NumFmt::Custom("[$¥-411]#,##0".into()).is_date());
        assert!(NumFmt::Custom("[$-ja-JP-x-gannen]ggge\"年\"m\"月\"d\"日\"".into()).is_date());
        assert!(NumFmt::Custom("yyyy/mm/dd".into()).is_date());
        assert!(NumFmt::Custom("\\d".into()).is_date() == false);
        assert!(NumFmt::Builtin(14).is_date());
        assert!(!NumFmt::Builtin(3).is_date());
    }

    #[test]
    fn editing_keeps_text_that_is_not_a_pure_iso_date() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<numFmts count="1"><numFmt numFmtId="164" formatCode="[$-ja-JP-x-gannen]ggge&quot;年&quot;m&quot;月&quot;d&quot;日&quot;"/></numFmts>
<fonts count="1"><font><sz val="11"/><name val="游ゴシック"/></font></fonts>
<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
<cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/></cellXfs>
</styleSheet>"#;
        let sheet = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetData><row r="1"><c r="A1" s="1" t="s"><v>0</v></c><c r="B1" s="1" t="s"><v>1</v></c></row><row r="2"><c r="A2" s="1" t="s"><v>2</v></c><c r="B2" s="1" t="s"><v>3</v></c></row><row r="3"><c r="A3" s="1" t="s"><v>4</v></c><c r="B3" t="s"><v>5</v></c></row></sheetData>
</worksheet>"#;
        let shared = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>令和6年4月1日</t></si><si><t>2025/03/01(土)</t></si><si><t>1800-01-01</t></si><si><t>2025-05-01 (月)</t></si><si><t>2025年4月1日〜30日</t></si><si><t>メモ</t></si></sst>"#;
        let workbook = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
        let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
</Relationships>"#;
        let mut entries = vec![
            ("xl/styles.xml".into(), styles.as_bytes().to_vec()),
            ("xl/workbook.xml".into(), workbook.as_bytes().to_vec()),
            ("xl/_rels/workbook.xml.rels".into(), rels.as_bytes().to_vec()),
            ("xl/worksheets/sheet1.xml".into(), sheet.as_bytes().to_vec()),
            ("xl/sharedStrings.xml".into(), shared.as_bytes().to_vec()),
        ];
        let edit = parse_excel_edit(&json!({
            "xlsx": { "sheets": [{ "name": "S", "cells": [
                {"range": "A1:B2", "bold": true},
                {"range": "B3", "bold": true}
            ]}] }
        }))
        .unwrap();
        let report = apply_package(&mut entries, &edit).unwrap();
        assert!(
            report.notes.iter().all(|note| !note.contains("日付を数値")),
            "{:?}",
            report.notes
        );
        let sheet = String::from_utf8(entries[3].1.clone()).unwrap();
        for refer in ["A1", "B1", "A2", "B2", "B3"] {
            let cell = find_cell(&sheet, refer).unwrap();
            assert!(cell.contains("t=\"s\""), "{refer} stayed text: {cell}");
        }
        let strings = String::from_utf8(entries[4].1.clone()).unwrap();
        assert!(strings.contains("令和6年4月1日"), "{strings}");
        assert!(strings.contains("2025/03/01(土)"), "{strings}");
        assert!(strings.contains("1800-01-01"), "{strings}");
        assert!(strings.contains("2025-05-01 (月)"), "{strings}");
        assert!(strings.contains("2025年4月1日〜30日"), "{strings}");
    }

    #[test]
    fn book_font_size_keeps_sizes_other_than_the_default() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<fonts count="4"><font><sz val="11"/><name val="Calibri"/><scheme val="minor"/></font><font><b/><sz val="16"/><name val="Calibri"/><scheme val="minor"/></font><font><sz val="9"/><name val="Calibri"/></font><font><sz val="11"/><name val="Arial"/></font></fonts>
<fills count="1"><fill><patternFill patternType="none"/></fill></fills>
<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
<cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#;
        let workbook = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheets/></workbook>"#;
        let mut entries = vec![
            ("xl/styles.xml".into(), styles.as_bytes().to_vec()),
            ("xl/workbook.xml".into(), workbook.as_bytes().to_vec()),
        ];
        let edit = parse_excel_edit(&json!({
            "xlsx": { "font": "游明朝", "size": 12 }
        }))
        .unwrap();
        apply_package(&mut entries, &edit).unwrap();
        let styles = String::from_utf8(entries[0].1.clone()).unwrap();
        let fonts = font_elements(&styles);
        assert_eq!(fonts.len(), 4, "{styles}");
        assert!(
            fonts[0].contains("val=\"12\"") && fonts[0].contains("游明朝") && !fonts[0].contains("scheme"),
            "default size changes with the name: {}",
            fonts[0]
        );
        assert!(
            fonts[1].contains("val=\"16\"")
                && fonts[1].contains("游明朝")
                && fonts[1].contains("<b")
                && !fonts[1].contains("val=\"12\""),
            "a larger title keeps its size: {}",
            fonts[1]
        );
        assert!(
            fonts[2].contains("val=\"9\"") && fonts[2].contains("游明朝") && !fonts[2].contains("val=\"12\""),
            "a smaller note keeps its size: {}",
            fonts[2]
        );
        assert!(
            fonts[3].contains("val=\"11\"") && fonts[3].contains("Arial") && !fonts[3].contains("游明朝"),
            "a different face is left alone: {}",
            fonts[3]
        );
    }

    fn font_elements(styles: &str) -> Vec<String> {
        let start = styles.find("<fonts").expect("fonts");
        let inner = element_inner(&styles[start..]).unwrap_or_default();
        direct_children(&inner)
            .into_iter()
            .map(|child| child.raw)
            .collect()
    }

    #[test]
    fn overlapping_merges_are_rejected_and_duplicates_are_kept_once() {
        let dup = parse_sheet_format(
            json!({"name": "S", "merges": ["A1:B2", "A1:B2"]})
                .as_object()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(dup.merges.len(), 1);
        let err = parse_sheet_format(
            json!({"name": "S", "merges": ["A1:B2", "B2:C3", "A1:B2"]})
                .as_object()
                .unwrap(),
        )
        .unwrap_err();
        assert!(err.contains("重な"), "{err}");
    }

    #[test]
    fn print_area_quotes_a_non_ascii_sheet_name() {
        let area = parse_range("A1:D4").unwrap();
        let formula = print_formula("見積書（第1版）", &area);
        assert_eq!(formula, "'見積書（第1版）'!$A$1:$D$4");
        assert_eq!(
            print_formula("O'Brien", &parse_range("A1").unwrap()),
            "'O''Brien'!$A$1"
        );
        assert_eq!(print_formula("Sales", &area), "Sales!$A$1:$D$4");
    }

    #[test]
    fn editing_keeps_an_existing_num_fmt_and_writes_yen_and_era() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<numFmts count="1"><numFmt numFmtId="176" formatCode="0.0%"/></numFmts>
<fonts count="3"><font><sz val="11"/><name val="Calibri"/><scheme val="minor"/></font><font><b/><sz val="11"/><color rgb="FF0000FF"/><name val="Calibri"/><scheme val="minor"/></font><font><sz val="11"/><name val="游ゴシック"/></font></fonts>
<fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill></fills>
<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
<cellXfs count="6"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="176" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="0" fillId="2" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#;
        let sheet = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<cols><col min="1" max="1" width="10" style="3"/></cols>
<sheetData><row r="1" s="5"><c r="A1"><v>1</v></c></row></sheetData>
<mergeCells count="1"><mergeCell ref="A1:C1"/></mergeCells>
</worksheet>"#;
        let workbook = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="見積書（第1版）" sheetId="1" r:id="rId1"/></sheets>
<calcPr calcMode="auto"/>
</workbook>"#;
        let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
        let mut entries = vec![
            ("xl/styles.xml".into(), styles.as_bytes().to_vec()),
            ("xl/workbook.xml".into(), workbook.as_bytes().to_vec()),
            (
                "xl/_rels/workbook.xml.rels".into(),
                rels.as_bytes().to_vec(),
            ),
            (
                "xl/worksheets/sheet1.xml".into(),
                sheet.as_bytes().to_vec(),
            ),
        ];
        let edit = parse_excel_edit(&json!({
            "xlsx": {
                "font": "游明朝",
                "size": 12,
                "sheets": [{
                    "name": "見積書（第1版）",
                    "merges": ["A1:B1"],
                    "print": {"area": "A1:D4"},
                    "cells": [
                        {"range": "A1", "format": "yen"},
                        {"range": "B1", "bold": true},
                        {"range": "C2", "format": "era"}
                    ]
                }]
            }
        }))
        .unwrap();
        let report = apply_package(&mut entries, &edit).unwrap();
        assert!(report.changed);
        assert!(
            report.notes.iter().any(|note| note.contains("A1:C1")),
            "{:?}",
            report.notes
        );
        let styles = String::from_utf8(entries[0].1.clone()).unwrap();
        let sheet = String::from_utf8(entries[3].1.clone()).unwrap();
        let book = String::from_utf8(entries[1].1.clone()).unwrap();
        assert!(styles.contains("numFmtId=\"176\""), "{styles}");
        assert!(styles.contains("formatCode=\"0.0%\""), "{styles}");
        assert!(styles.contains("[$¥-411]#,##0"), "{styles}");
        assert!(styles.contains("x-gannen"), "{styles}");
        assert!(
            defined_num_fmts(&styles).is_superset(&used_custom_fmts(&styles)),
            "styles missing a numFmt used by cellXfs:\n{styles}"
        );
        assert!(!styles.contains("<scheme"), "{styles}");
        assert!(styles.contains("<b/>") || styles.contains("<b "), "{styles}");
        assert!(styles.contains("FF0000FF"), "{styles}");
        assert!(styles.contains("游ゴシック"), "{styles}");
        assert!(styles.contains("游明朝"), "{styles}");
        assert!(
            book.contains("'見積書（第1版）'!$A$1:$D$4"),
            "{book}"
        );
        let a1 = xf_of_cell(&styles, &sheet, "A1");
        assert!(a1.contains("[$¥-411]#,##0") || a1.contains("numFmtId=\""), "{a1}");
        assert!(
            !a1.contains("fillId=\"2\""),
            "an existing cell without s stays on xf 0, not the row style: {a1}"
        );
        let b1 = xf_of_cell(&styles, &sheet, "B1");
        assert!(
            b1.contains("fillId=\"2\""),
            "a new cell inherits the row style: {b1}"
        );
        let a1_fmt = num_fmt_code(&styles, &a1);
        assert!(a1_fmt.contains('¥'), "A1 should be yen, got {a1_fmt} in {a1}");
        assert!(!a1_fmt.contains("0.0%"), "{a1}");
    }

    fn defined_num_fmts(styles: &str) -> std::collections::HashSet<String> {
        let mut ids = std::collections::HashSet::new();
        let mut rest = styles;
        while let Some(at) = rest.find("<numFmt ") {
            let tag = &rest[at..];
            let end = tag.find('>').unwrap_or(tag.len());
            let tag = &tag[..end];
            if let Some(id_at) = tag.find("numFmtId=\"") {
                let tail = &tag[id_at + "numFmtId=\"".len()..];
                let q = tail.find('"').unwrap_or(tail.len());
                ids.insert(tail[..q].to_string());
            }
            rest = &rest[at + "<numFmt ".len()..];
        }
        ids
    }

fn used_custom_fmts(styles: &str) -> std::collections::HashSet<String> {
    let mut ids = std::collections::HashSet::new();
    let Some(start) = styles.find("<cellXfs") else {
        return ids;
    };
    let Some(end) = styles[start..].find("</cellXfs>") else {
        return ids;
    };
    let body = &styles[start..start + end];
    let mut rest = body;
    while let Some(at) = rest.find("numFmtId=\"") {
        let tail = &rest[at + "numFmtId=\"".len()..];
        let end = tail.find('"').unwrap_or(0);
        let id: u32 = tail[..end].parse().unwrap_or(0);
        if id >= 164 {
            ids.insert(id.to_string());
        }
        rest = &tail[end..];
    }
    ids
}

fn xf_of_cell(styles: &str, sheet: &str, refer: &str) -> String {
    let needle = format!("r=\"{refer}\"");
    let at = sheet.find(&needle).unwrap_or_else(|| panic!("no {refer}"));
    let tag = &sheet[at.saturating_sub(8)..];
    let s_at = tag.find("s=\"").unwrap_or_else(|| panic!("no style on {refer}: {tag}"));
    let id: usize = tag[s_at + 3..].split('"').next().unwrap().parse().unwrap();
    let xfs_at = styles.find("<cellXfs").unwrap();
    let xfs_end = styles[xfs_at..].find("</cellXfs>").unwrap() + xfs_at;
    let body = &styles[xfs_at..xfs_end];
    let mut count = 0usize;
    let mut rest = body;
    while let Some(at) = rest.find("<xf ") {
        if count == id {
            let xf = &rest[at..];
            let end = xf.find("</xf>").map(|i| i + 5).unwrap_or_else(|| {
                xf.find("/>").map(|i| i + 2).unwrap_or(xf.len())
            });
            return xf[..end].to_string();
        }
        let xf = &rest[at..];
        let step = if let Some(close) = xf.find("</xf>") {
            close + 5
        } else {
            xf.find("/>").unwrap() + 2
        };
        rest = &xf[step..];
        count += 1;
    }
    panic!("xf {id} missing");
    }

    fn num_fmt_code(styles: &str, xf: &str) -> String {
        let Some(at) = xf.find("numFmtId=\"") else {
            return String::new();
        };
        let tail = &xf[at + "numFmtId=\"".len()..];
        let id = tail.split('"').next().unwrap_or("");
        let needle = format!("<numFmt numFmtId=\"{id}\"");
        let Some(fmt_at) = styles.find(&needle) else {
            return id.to_string();
        };
        let tag = &styles[fmt_at..];
        let end = tag.find('>').unwrap_or(tag.len());
        let tag = &tag[..end];
        tag.split("formatCode=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or("")
            .to_string()
    }
}
