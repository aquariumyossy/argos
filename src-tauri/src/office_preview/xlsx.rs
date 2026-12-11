//! SpreadsheetML → sheet tabs, a grid, merged cells, column widths, and cell looks.
//!
//! Cell values come from calamine. Widths, row heights, merges, and styles are
//! read from the sheet XML, which calamine does not expose. Charts, drawings,
//! headers, and conditional formatting are not drawn; the preview says so
//! for the parts it already called out.

use std::collections::HashMap;
use std::fs::File;
use std::path::Path;

use calamine::{open_workbook_auto, Data, ExcelDateTime, ExcelDateTimeType, Reader};
use zip::ZipArchive;

use super::xlsx_format::{self, Rendered};
use super::xlsx_style::{self, CellLook};
use super::xmlutil::{attr, Ev, XmlReader};
use super::{
    file_too_large, finish, read_zip_string, zip_names, Align, BorderEdge, CellBorder, CellStyle,
    OfficePreview, SheetCell, SheetPreview, VAlign,
};

const MAX_ROWS: usize = 2_000;
const MAX_COLS: usize = 64;
const DEFAULT_WIDTH: f64 = 8.43;

struct SheetLayout {
    name: String,
    default_px: u32,
    default_row_px: u32,
    cols: Vec<ColSpec>,
    merges: Vec<(u32, u32, u32, u32)>,
    /// Absolute `(row, col)` → cellXfs index.
    cell_styles: HashMap<(u32, u32), u32>,
    row_heights: HashMap<u32, u32>,
    row_styles: HashMap<u32, u32>,
    /// Kept so a workbook calamine rejects (broken styles) can still show cell text.
    sheet_xml: String,
    partial: bool,
}

struct ColSpec {
    min: u32,
    max: u32,
    /// Missing when the column record has a style but no width.
    px: Option<u32>,
    style: Option<u32>,
}

pub(crate) fn load(path: &Path) -> Result<OfficePreview, String> {
    file_too_large(path)?;
    let file = File::open(path).map_err(|_| "ファイルを読めません。".to_string())?;
    let mut archive =
        ZipArchive::new(file).map_err(|_| "Excel のファイルを読めません。".to_string())?;
    let names = zip_names(&mut archive);
    let mut partial = names.iter().any(|name| {
        let lower = name.to_ascii_lowercase();
        lower.contains("xl/charts/")
            || lower.contains("xl/drawings/")
            || lower.contains("xl/media/")
            || lower.contains("xl/comments")
            || lower.contains("xl/threadedcomments")
    });
    let layouts = sheet_layouts(&mut archive, &mut partial)?;
    // A broken styles or theme part must not hide the sheet values.
    let styles_xml = read_zip_string(&mut archive, "xl/styles.xml")
        .ok()
        .flatten()
        .unwrap_or_default();
    let theme_xml = read_zip_string(&mut archive, "xl/theme/theme1.xml")
        .ok()
        .flatten();
    let formats = parse_style_formats(&styles_xml);
    let looks = xlsx_style::parse_looks(&styles_xml, theme_xml.as_deref());
    let workbook_xml = read_zip_string(&mut archive, "xl/workbook.xml")?.unwrap_or_default();
    let is_1904 = workbook_is_1904(&workbook_xml);
    let mut workbook = open_workbook_auto(path).ok();
    let mut sheets = Vec::new();
    let mut row_cut = false;
    let mut col_cut = false;
    for layout in &layouts {
        let mut grid: Vec<GridCell> = Vec::new();
        let mut read_error = false;
        match workbook
            .as_mut()
            .and_then(|book| book.worksheet_range(&layout.name).ok())
        {
            Some(range) => {
                // `cells()` is relative to the first used cell. Merges and widths are absolute.
                let (origin_row, origin_col) = range.start().unwrap_or((0, 0));
                for (row, col, value) in range.cells() {
                    let abs_row = (row as u32).saturating_add(origin_row);
                    let abs_col = (col as u32).saturating_add(origin_col);
                    if abs_row as usize >= MAX_ROWS {
                        row_cut = true;
                        continue;
                    }
                    if abs_col as usize >= MAX_COLS {
                        col_cut = true;
                        continue;
                    }
                    let style = layout
                        .cell_styles
                        .get(&(abs_row, abs_col))
                        .and_then(|idx| formats.get(*idx as usize))
                        .cloned()
                        .unwrap_or_default();
                    let rendered = render_value(value, &style.kind, is_1904);
                    if !rendered.handled {
                        partial = true;
                    }
                    if rendered.text.is_empty() {
                        continue;
                    }
                    grid.push(GridCell {
                        row: abs_row,
                        col: abs_col,
                        text: rendered.text,
                        wrap: style.wrap,
                        align: align_of(style.horizontal),
                        valign: style.vertical,
                        red: rendered.red,
                    });
                }
            }
            None => {
                let recovered = fallback_cell_text(&layout.sheet_xml);
                if recovered.is_empty() {
                    partial = true;
                    read_error = true;
                } else {
                    for (row, col, text) in recovered {
                        if row as usize >= MAX_ROWS {
                            row_cut = true;
                            continue;
                        }
                        if col as usize >= MAX_COLS {
                            col_cut = true;
                            continue;
                        }
                        grid.push(GridCell {
                            row,
                            col,
                            text,
                            wrap: false,
                            align: None,
                            valign: None,
                            red: false,
                        });
                    }
                }
            }
        }
        let mut merges = Vec::new();
        for merge in &layout.merges {
            if merge.2 as usize >= MAX_ROWS {
                row_cut = true;
                continue;
            }
            if merge.3 as usize >= MAX_COLS {
                col_cut = true;
                continue;
            }
            merges.push(*merge);
        }
        if layout.partial {
            partial = true;
        }
        let mut sheet = build_sheet(layout, grid, merges, &looks);
        sheet.read_error = read_error;
        sheets.push(sheet);
    }
    if sheets.is_empty() {
        return Err("Excel のシートがありません。".into());
    }
    Ok(finish(
        "xlsx",
        partial,
        limit_notice(row_cut, col_cut),
        Vec::new(),
        sheets,
    ))
}

fn limit_notice(rows: bool, cols: bool) -> Option<String> {
    match (rows, cols) {
        (true, true) => Some(format!(
            "先頭の{MAX_ROWS}行・{MAX_COLS}列のみ表示しています"
        )),
        (true, false) => Some(format!("先頭の{MAX_ROWS}行のみ表示しています")),
        (false, true) => Some(format!("先頭の{MAX_COLS}列のみ表示しています")),
        (false, false) => None,
    }
}

struct GridCell {
    row: u32,
    col: u32,
    text: String,
    wrap: bool,
    align: Option<Align>,
    valign: Option<VAlign>,
    red: bool,
}

fn build_sheet(
    layout: &SheetLayout,
    cells: Vec<GridCell>,
    merges: Vec<(u32, u32, u32, u32)>,
    looks: &[CellLook],
) -> SheetPreview {
    let mut max_r = 0u32;
    let mut max_c = 0u32;
    let mut any = false;
    for cell in &cells {
        any = true;
        max_r = max_r.max(cell.row);
        max_c = max_c.max(cell.col);
    }
    for (r1, c1, r2, c2) in &merges {
        any = true;
        max_r = max_r.max(*r2);
        max_c = max_c.max(*c2);
        let _ = (r1, c1);
    }
    for (&(row, col), &idx) in &layout.cell_styles {
        if row as usize >= MAX_ROWS || col as usize >= MAX_COLS {
            continue;
        }
        let Some(look) = looks.get(idx as usize) else {
            continue;
        };
        if !look.has_box() {
            continue;
        }
        any = true;
        max_r = max_r.max(row);
        max_c = max_c.max(col);
    }
    if !any {
        return SheetPreview {
            name: layout.name.clone(),
            col_widths_px: Vec::new(),
            row_heights_px: Vec::new(),
            styles: Vec::new(),
            rows: Vec::new(),
            read_error: false,
        };
    }
    let rows_n = (max_r as usize) + 1;
    let cols_n = (max_c as usize) + 1;
    let mut rows = vec![vec![blank_cell(); cols_n]; rows_n];
    for cell in cells {
        let slot = &mut rows[cell.row as usize][cell.col as usize];
        slot.text = cell.text;
        slot.wrap = cell.wrap;
        slot.align = cell.align;
        slot.valign = cell.valign;
        slot.color = cell.red.then(|| "red".to_string());
    }
    let mut styles = Vec::new();
    paint_looks(&mut rows, layout, looks, &mut styles);
    for (r1, c1, r2, c2) in merges {
        let r1 = r1 as usize;
        let c1 = c1 as usize;
        let r2 = r2 as usize;
        let c2 = c2 as usize;
        if r1 >= rows_n || c1 >= cols_n {
            continue;
        }
        let origin = &mut rows[r1][c1];
        if origin.covered {
            continue;
        }
        origin.colspan = (c2 - c1 + 1) as u32;
        origin.rowspan = (r2 - r1 + 1) as u32;
        for r in r1..=r2.min(rows_n - 1) {
            for c in c1..=c2.min(cols_n - 1) {
                if r == r1 && c == c1 {
                    continue;
                }
                rows[r][c].covered = true;
                rows[r][c].text.clear();
            }
        }
    }
    hoist_merged_borders(&mut rows, &mut styles);
    let widths: Vec<u32> = (0..cols_n)
        .map(|col| width_for(&layout.cols, layout.default_px, (col as u32) + 1))
        .collect();
    let row_heights_px = (0..rows_n)
        .map(|row| {
            layout
                .row_heights
                .get(&(row as u32))
                .copied()
                .unwrap_or(layout.default_row_px)
        })
        .collect();
    apply_overflow(&mut rows, &widths);
    SheetPreview {
        name: layout.name.clone(),
        col_widths_px: widths,
        row_heights_px,
        styles,
        rows,
        read_error: false,
    }
}

fn blank_cell() -> SheetCell {
    SheetCell {
        text: String::new(),
        colspan: 1,
        rowspan: 1,
        covered: false,
        wrap: false,
        align: None,
        valign: None,
        color: None,
        spill: false,
        style: None,
    }
}

fn paint_looks(
    rows: &mut [Vec<SheetCell>],
    layout: &SheetLayout,
    looks: &[CellLook],
    styles: &mut Vec<CellStyle>,
) {
    for (r, row) in rows.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            let Some(idx) = xf_index(layout, r as u32, c as u32) else {
                continue;
            };
            let Some(look) = looks.get(idx) else {
                continue;
            };
            if let Some(style) = style_from_look(look, cell.color.as_deref() == Some("red")) {
                cell.style = Some(intern_style(styles, style));
            }
        }
    }
}

fn style_from_look(look: &CellLook, skip_font_color: bool) -> Option<CellStyle> {
    let font_size_pt = look.font_size_pt.filter(|size| (*size - 11.0).abs() > 0.15);
    let style = CellStyle {
        bold: look.bold,
        italic: look.italic,
        underline: look.underline,
        font_size_pt,
        font_color: if skip_font_color {
            None
        } else {
            look.font_color.clone()
        },
        fill: look.fill.clone(),
        border: look.border.clone(),
        font_family: look.font_family.clone(),
    };
    let empty = !style.bold
        && !style.italic
        && !style.underline
        && style.font_size_pt.is_none()
        && style.font_color.is_none()
        && style.fill.is_none()
        && style.border.is_none()
        && style.font_family.is_none();
    if empty {
        None
    } else {
        Some(style)
    }
}

fn intern_style(styles: &mut Vec<CellStyle>, style: CellStyle) -> u32 {
    if let Some(index) = styles.iter().position(|item| item == &style) {
        return index as u32;
    }
    let index = styles.len() as u32;
    styles.push(style);
    index
}

fn xf_index(layout: &SheetLayout, row: u32, col: u32) -> Option<usize> {
    let id = if let Some(id) = layout.cell_styles.get(&(row, col)) {
        *id
    } else if let Some(id) = layout.row_styles.get(&row) {
        *id
    } else {
        col_style(&layout.cols, col + 1)?
    };
    Some(id as usize)
}

fn col_style(cols: &[ColSpec], col_1based: u32) -> Option<u32> {
    cols.iter()
        .find(|spec| spec.style.is_some() && spec.min <= col_1based && col_1based <= spec.max)
        .and_then(|spec| spec.style)
}

fn hoist_merged_borders(rows: &mut [Vec<SheetCell>], styles: &mut Vec<CellStyle>) {
    let origins: Vec<(usize, usize)> = rows
        .iter()
        .enumerate()
        .flat_map(|(r, row)| {
            row.iter().enumerate().filter_map(move |(c, cell)| {
                if !cell.covered && (cell.colspan > 1 || cell.rowspan > 1) {
                    Some((r, c))
                } else {
                    None
                }
            })
        })
        .collect();
    for (r, c) in origins {
        let rowspan = rows[r][c].rowspan as usize;
        let colspan = rows[r][c].colspan as usize;
        let r2 = (r + rowspan - 1).min(rows.len() - 1);
        let c2 = (c + colspan - 1).min(rows[r].len() - 1);
        let mut left = None;
        let mut right = None;
        let mut top = None;
        let mut bottom = None;
        for cc in c..=c2 {
            top = stronger(top, side_edge(styles, &rows[r][cc], "top"));
            bottom = stronger(bottom, side_edge(styles, &rows[r2][cc], "bottom"));
        }
        for row in rows.iter().take(r2 + 1).skip(r) {
            left = stronger(left, side_edge(styles, &row[c], "left"));
            right = stronger(right, side_edge(styles, &row[c2], "right"));
        }
        let border = pack_border(left, right, top, bottom);
        let mut style = rows[r][c]
            .style
            .and_then(|id| styles.get(id as usize))
            .cloned()
            .unwrap_or_default();
        style.border = border;
        rows[r][c].style = if style_is_empty(&style) {
            None
        } else {
            Some(intern_style(styles, style))
        };
    }
    for row in rows.iter_mut() {
        for cell in row.iter_mut() {
            if cell.covered {
                cell.style = None;
            }
        }
    }
}

fn style_is_empty(style: &CellStyle) -> bool {
    !style.bold
        && !style.italic
        && !style.underline
        && style.font_size_pt.is_none()
        && style.font_color.is_none()
        && style.fill.is_none()
        && style.border.is_none()
        && style.font_family.is_none()
}

fn side_edge(styles: &[CellStyle], cell: &SheetCell, side: &str) -> Option<BorderEdge> {
    let border = cell
        .style
        .and_then(|id| styles.get(id as usize))
        .and_then(|style| style.border.as_ref())?;
    match side {
        "left" => border.left.clone(),
        "right" => border.right.clone(),
        "top" => border.top.clone(),
        "bottom" => border.bottom.clone(),
        _ => None,
    }
}

fn stronger(current: Option<BorderEdge>, next: Option<BorderEdge>) -> Option<BorderEdge> {
    match (current, next) {
        (None, edge) | (edge, None) => edge,
        (Some(current), Some(next)) => {
            if border_rank(&next) > border_rank(&current) {
                Some(next)
            } else {
                Some(current)
            }
        }
    }
}

fn border_rank(edge: &BorderEdge) -> u8 {
    match edge.style.as_str() {
        "double" => 6,
        "thick" => 5,
        "medium" => 4,
        "thin" => 3,
        "dashed" => 2,
        "dotted" => 1,
        _ => edge.weight,
    }
}

fn pack_border(
    left: Option<BorderEdge>,
    right: Option<BorderEdge>,
    top: Option<BorderEdge>,
    bottom: Option<BorderEdge>,
) -> Option<CellBorder> {
    if left.is_none() && right.is_none() && top.is_none() && bottom.is_none() {
        None
    } else {
        Some(CellBorder {
            left,
            right,
            top,
            bottom,
        })
    }
}

/// Left-aligned text that does not fit paints over empty cells to the right.
/// Those cells stay in the grid, so their borders remain. Centered text, and
/// text whose neighbor already has content, wraps instead of being clipped.
fn apply_overflow(rows: &mut [Vec<SheetCell>], widths: &[u32]) {
    let coords: Vec<(usize, usize)> = rows
        .iter()
        .enumerate()
        .flat_map(|(r, row)| {
            row.iter().enumerate().filter_map(move |(c, cell)| {
                if cell.covered || cell.text.is_empty() {
                    None
                } else {
                    Some((r, c))
                }
            })
        })
        .collect();
    for (r, c) in coords {
        let cell = &rows[r][c];
        if cell.wrap || cell.covered || cell.colspan > 1 || cell.rowspan > 1 {
            continue;
        }
        let col_px = widths.get(c).copied().unwrap_or(72);
        let need = text_px(&cell.text);
        if need <= content_px(col_px) {
            continue;
        }
        let can_spill = matches!(cell.align, None | Some(Align::Left));
        if can_spill && spill_reaches(&rows[r], c, widths, need) {
            rows[r][c].spill = true;
        } else {
            rows[r][c].wrap = true;
        }
    }
}

/// Horizontal padding in the grid CSS (`1px 4px` on each side).
fn content_px(col_px: u32) -> u32 {
    col_px.saturating_sub(8).max(1)
}

/// Rough 12px Yu Gothic width: ASCII is narrower than a CJK cell.
fn text_px(text: &str) -> u32 {
    text.chars()
        .map(|ch| if ch.is_ascii() { 7 } else { 12 })
        .sum()
}

fn spill_reaches(row: &[SheetCell], c: usize, widths: &[u32], need: u32) -> bool {
    let mut room = content_px(widths.get(c).copied().unwrap_or(72));
    if room >= need {
        return true;
    }
    for (i, next) in row.iter().enumerate().skip(c + 1) {
        if next.covered || !next.text.is_empty() || next.colspan > 1 || next.rowspan > 1 {
            return false;
        }
        room = room.saturating_add(widths.get(i).copied().unwrap_or(72));
        if room >= need {
            return true;
        }
    }
    false
}

fn width_for(cols: &[ColSpec], default_px: u32, col_1based: u32) -> u32 {
    cols.iter()
        .find(|spec| spec.px.is_some() && spec.min <= col_1based && col_1based <= spec.max)
        .and_then(|spec| spec.px)
        .unwrap_or(default_px)
}

pub(crate) fn width_to_px(width: f64) -> u32 {
    if !width.is_finite() || width <= 0.0 {
        return width_to_px(DEFAULT_WIDTH);
    }
    let px = (width * 8.0 + 5.0).round();
    px.clamp(28.0, 640.0) as u32
}

fn sheet_layouts(
    archive: &mut ZipArchive<File>,
    partial: &mut bool,
) -> Result<Vec<SheetLayout>, String> {
    let workbook = read_zip_string(archive, "xl/workbook.xml")?.unwrap_or_default();
    let rels = read_zip_string(archive, "xl/_rels/workbook.xml.rels")?.unwrap_or_default();
    let sheets = workbook_sheets(&workbook);
    let rel_map = rel_targets(&rels);
    let mut layouts = Vec::new();
    for (name, rid) in sheets {
        let Some(target) = rel_map.get(&rid) else {
            continue;
        };
        let path = join_xl(target);
        let xml = read_zip_string(archive, &path)?.unwrap_or_default();
        let layout = parse_sheet_xml(&name, &xml);
        if layout.partial {
            *partial = true;
        }
        layouts.push(layout);
    }
    Ok(layouts)
}

fn join_xl(target: &str) -> String {
    let target = target.trim_start_matches('/');
    if target.starts_with("xl/") {
        target.to_string()
    } else {
        format!("xl/{target}")
    }
}

fn workbook_sheets(xml: &str) -> Vec<(String, String)> {
    let mut reader = XmlReader::new(xml);
    let mut out = Vec::new();
    while let Ok(ev) = reader.next() {
        match ev {
            Ev::Start(name, attrs) | Ev::Empty(name, attrs) if name == "sheet" => {
                let sheet_name = attr(&attrs, "name").unwrap_or("").to_string();
                let rid = attr(&attrs, "id").unwrap_or("").to_string();
                if !sheet_name.is_empty() && !rid.is_empty() {
                    out.push((sheet_name, rid));
                }
            }
            Ev::Eof => break,
            _ => {}
        }
    }
    out
}

fn rel_targets(xml: &str) -> std::collections::HashMap<String, String> {
    let mut reader = XmlReader::new(xml);
    let mut out = std::collections::HashMap::new();
    while let Ok(ev) = reader.next() {
        match ev {
            Ev::Start(_, attrs) | Ev::Empty(_, attrs) => {
                if let (Some(id), Some(target)) = (attr(&attrs, "Id"), attr(&attrs, "Target")) {
                    out.insert(id.to_string(), target.to_string());
                }
            }
            Ev::Eof => break,
            _ => {}
        }
    }
    out
}

fn parse_sheet_xml(name: &str, xml: &str) -> SheetLayout {
    let mut reader = XmlReader::new(xml);
    let mut default_width = DEFAULT_WIDTH;
    let mut default_row_px = xlsx_style::points_to_px(15.0);
    let mut cols = Vec::new();
    let mut merges = Vec::new();
    let mut cell_styles = HashMap::new();
    let mut row_heights = HashMap::new();
    let mut row_styles = HashMap::new();
    let mut partial = false;
    let mut header_depth = 0u32;
    let mut header_text = String::new();
    while let Ok(ev) = reader.next() {
        match ev {
            Ev::Empty(name, attrs) | Ev::Start(name, attrs) => match name.as_str() {
                "sheetFormatPr" => {
                    if let Some(width) =
                        attr(&attrs, "defaultColWidth").and_then(|v| v.parse().ok())
                    {
                        default_width = width;
                    }
                    if let Some(height) =
                        attr(&attrs, "defaultRowHeight").and_then(|v| v.parse::<f64>().ok())
                    {
                        default_row_px = xlsx_style::points_to_px(height);
                    }
                }
                "col" => {
                    if let (Some(min), Some(max)) = (
                        attr(&attrs, "min").and_then(|v| v.parse::<u32>().ok()),
                        attr(&attrs, "max").and_then(|v| v.parse::<u32>().ok()),
                    ) {
                        if min >= 1 && max >= min {
                            let hidden = attr_on(attr(&attrs, "hidden"));
                            let width = attr(&attrs, "width").and_then(|v| v.parse::<f64>().ok());
                            let px = if hidden || width.is_some_and(|w| !w.is_finite() || w <= 0.0)
                            {
                                Some(0)
                            } else {
                                width.map(width_to_px)
                            };
                            cols.push(ColSpec {
                                min,
                                max: max.min(min + MAX_COLS as u32),
                                px,
                                style: attr(&attrs, "style").and_then(|v| v.parse().ok()),
                            });
                        }
                    }
                }
                "row" => note_row(&attrs, &mut row_heights, &mut row_styles),
                "mergeCell" => {
                    if let Some(r#ref) = attr(&attrs, "ref") {
                        if let Some(merge) = parse_merge(r#ref) {
                            merges.push(merge);
                        }
                    }
                }
                "c" => {
                    if let Some(r#ref) = attr(&attrs, "r") {
                        if let (Some((row, col)), Some(style)) = (
                            parse_a1(r#ref),
                            attr(&attrs, "s").and_then(|v| v.parse::<u32>().ok()),
                        ) {
                            cell_styles.insert((row, col), style);
                        }
                    }
                }
                "drawing" | "picture" | "legacyDrawing" | "oleObject" => partial = true,
                "headerFooter" => header_depth = 1,
                "oddHeader" | "oddFooter" | "evenHeader" | "evenFooter" | "firstHeader"
                | "firstFooter" => {
                    if header_depth > 0 {
                        header_depth += 1;
                    }
                }
                _ => {}
            },
            Ev::Text(text) => {
                if header_depth > 0 {
                    header_text.push_str(&text);
                }
            }
            Ev::End(name) => {
                if name == "headerFooter" || header_depth > 0 {
                    header_depth = header_depth.saturating_sub(1);
                    if header_depth == 0 && header_has_content(&header_text) {
                        partial = true;
                        header_text.clear();
                    }
                }
            }
            Ev::Eof => break,
        }
    }
    SheetLayout {
        name: name.to_string(),
        default_px: width_to_px(default_width),
        default_row_px,
        cols,
        merges,
        cell_styles,
        row_heights,
        row_styles,
        sheet_xml: xml.to_string(),
        partial,
    }
}

/// Inline strings and plain numbers, used when calamine cannot open the book.
fn fallback_cell_text(xml: &str) -> Vec<(u32, u32, String)> {
    let mut reader = XmlReader::new(xml);
    let mut cell: Option<(u32, u32, bool)> = None;
    let mut capture: Option<String> = None;
    let mut out = Vec::new();
    while let Ok(ev) = reader.next() {
        match ev {
            Ev::Start(name, attrs) | Ev::Empty(name, attrs) if name == "c" => {
                cell = attr(&attrs, "r").and_then(parse_a1).map(|(row, col)| {
                    let inline = attr(&attrs, "t") == Some("inlineStr");
                    (row, col, inline)
                });
            }
            Ev::Start(name, _) if name == "v" || name == "t" => {
                let take = match (name.as_str(), cell) {
                    ("t", Some((_, _, true))) | ("v", Some((_, _, false))) => true,
                    _ => false,
                };
                if take {
                    capture = Some(String::new());
                }
            }
            Ev::Text(text) => {
                if let Some(buf) = capture.as_mut() {
                    buf.push_str(&text);
                }
            }
            Ev::End(name) if name == "v" || name == "t" => {
                if let (Some((row, col, _)), Some(text)) = (cell, capture.take()) {
                    if !text.is_empty() {
                        out.push((row, col, text));
                    }
                }
            }
            Ev::Eof => break,
            _ => {}
        }
    }
    out
}

fn note_row(
    attrs: &[(String, String)],
    row_heights: &mut HashMap<u32, u32>,
    row_styles: &mut HashMap<u32, u32>,
) {
    let Some(row) = attr(attrs, "r").and_then(|v| v.parse::<u32>().ok()) else {
        return;
    };
    if row == 0 {
        return;
    }
    let idx = row - 1;
    if idx as usize >= MAX_ROWS {
        return;
    }
    if attr_on(attr(attrs, "hidden")) {
        row_heights.insert(idx, 0);
    } else if let Some(height) = attr(attrs, "ht").and_then(|v| v.parse::<f64>().ok()) {
        row_heights.insert(idx, xlsx_style::points_to_px(height));
    }
    if attr_on(attr(attrs, "customFormat")) {
        if let Some(style) = attr(attrs, "s").and_then(|v| v.parse().ok()) {
            row_styles.insert(idx, style);
        }
    }
}

fn attr_on(value: Option<&str>) -> bool {
    matches!(value, Some("1") | Some("true"))
}

fn header_has_content(text: &str) -> bool {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&' {
            chars.next();
            continue;
        }
        if !ch.is_whitespace() {
            return true;
        }
    }
    false
}

fn parse_merge(r#ref: &str) -> Option<(u32, u32, u32, u32)> {
    let (a, b) = r#ref.split_once(':')?;
    let (r1, c1) = parse_a1(a)?;
    let (r2, c2) = parse_a1(b)?;
    let (r1, r2) = if r1 <= r2 { (r1, r2) } else { (r2, r1) };
    let (c1, c2) = if c1 <= c2 { (c1, c2) } else { (c2, c1) };
    if r1 == r2 && c1 == c2 {
        return None;
    }
    Some((r1, c1, r2, c2))
}

fn parse_a1(cell: &str) -> Option<(u32, u32)> {
    let cell = cell.trim();
    let bytes = cell.as_bytes();
    let mut i = 0;
    let mut col = 0u32;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        col = col
            .saturating_mul(26)
            .saturating_add((bytes[i].to_ascii_uppercase() - b'A' + 1) as u32);
        i += 1;
        if col > 16_384 {
            return None;
        }
    }
    if col == 0 || i >= bytes.len() {
        return None;
    }
    let row: u32 = cell[i..].parse().ok()?;
    if row == 0 || row > 1_048_576 {
        return None;
    }
    Some((row - 1, col - 1))
}

#[derive(Clone)]
enum FmtKind {
    General,
    Number {
        decimals: Option<u8>,
        thousands: bool,
        percent: u8,
    },
    Date,
    /// Clock only (`h:mm`), with no year or day in the format.
    Time,
    /// A format string we render (dates, yen, sections).
    Code(String),
    /// Scientific notation, fractions, and other codes we do not reproduce.
    Unsupported,
}

#[derive(Clone)]
struct CellXf {
    kind: FmtKind,
    wrap: bool,
    horizontal: Horiz,
    vertical: Option<VAlign>,
}

impl Default for CellXf {
    fn default() -> Self {
        Self {
            kind: FmtKind::General,
            wrap: false,
            horizontal: Horiz::General,
            vertical: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Horiz {
    General,
    Left,
    Center,
    Right,
    CenterContinuous,
    Justify,
}

fn align_of(horizontal: Horiz) -> Option<Align> {
    match horizontal {
        Horiz::General => None,
        Horiz::Left => Some(Align::Left),
        Horiz::Center | Horiz::CenterContinuous => Some(Align::Center),
        Horiz::Right => Some(Align::Right),
        Horiz::Justify => Some(Align::Justify),
    }
}

fn render_value(data: &Data, kind: &FmtKind, is_1904: bool) -> Rendered {
    match data {
        Data::Empty | Data::Error(_) => Rendered::plain(String::new(), true),
        Data::Bool(true) => Rendered::plain("TRUE".into(), true),
        Data::Bool(false) => Rendered::plain("FALSE".into(), true),
        Data::String(text) => match kind {
            FmtKind::Code(code) => {
                let rendered = xlsx_format::render_code_text(code, text);
                Rendered {
                    text: clip(&rendered.text),
                    red: rendered.red,
                    handled: true,
                }
            }
            _ => Rendered::plain(clip(text), true),
        },
        Data::DateTime(dt) => match kind {
            FmtKind::Code(code) => xlsx_format::render_code(code, dt.as_f64(), is_1904),
            FmtKind::Time => Rendered::plain(format_datetime(dt, true), true),
            FmtKind::Unsupported => Rendered::plain(format_datetime(dt, false), false),
            _ => Rendered::plain(format_datetime(dt, false), true),
        },
        Data::DateTimeIso(text) => {
            let (text, handled) = format_iso(text);
            Rendered::plain(text, handled)
        }
        Data::DurationIso(text) => Rendered::plain(clip(text), false),
        Data::Float(_) | Data::Int(_) => {
            let n = match data {
                Data::Int(i) => *i as f64,
                Data::Float(n) => *n,
                _ => return Rendered::plain(String::new(), true),
            };
            match kind {
                FmtKind::General => Rendered::plain(format_number(n), true),
                FmtKind::Number {
                    decimals,
                    thousands,
                    percent,
                } => Rendered::plain(format_number_spec(n, *decimals, *thousands, *percent), true),
                FmtKind::Date => Rendered::plain(
                    format_datetime(
                        &ExcelDateTime::new(n, ExcelDateTimeType::DateTime, is_1904),
                        false,
                    ),
                    true,
                ),
                FmtKind::Time => Rendered::plain(
                    format_datetime(
                        &ExcelDateTime::new(n, ExcelDateTimeType::DateTime, is_1904),
                        true,
                    ),
                    true,
                ),
                FmtKind::Code(code) => xlsx_format::render_code(code, n, is_1904),
                FmtKind::Unsupported => Rendered::plain(format_number(n), false),
            }
        }
    }
}

fn clip(text: &str) -> String {
    if text.chars().count() > 4_000 {
        text.chars().take(4_000).collect()
    } else {
        text.to_string()
    }
}

fn format_datetime(dt: &ExcelDateTime, time_format: bool) -> String {
    if dt.is_duration() {
        let total = (dt.as_f64() * 86_400.0).round() as i64;
        let (sign, total) = if total < 0 {
            ("-", -total)
        } else {
            ("", total)
        };
        let h = total / 3600;
        let m = (total % 3600) / 60;
        let s = total % 60;
        return format!("{sign}{h}:{m:02}:{s:02}");
    }
    let (y, m, d, h, min, s, milli) = dt.to_ymd_hms_milli();
    // A fraction of a day is a clock only when the number format has no date.
    let serial = dt.as_f64();
    if time_format && serial >= 0.0 && serial < 1.0 {
        return format_clock(h as u32, min as u32, s as u32, milli);
    }
    format_ymd(
        y as u32, m as u32, d as u32, h as u32, min as u32, s as u32, milli,
    )
}

fn format_clock(h: u32, min: u32, s: u32, milli: u16) -> String {
    if s == 0 && milli == 0 {
        format!("{h}:{min:02}")
    } else {
        format!("{h}:{min:02}:{s:02}")
    }
}

fn format_ymd(y: u32, m: u32, d: u32, h: u32, min: u32, s: u32, milli: u16) -> String {
    if h == 0 && min == 0 && s == 0 && milli == 0 {
        format!("{y}/{m}/{d}")
    } else if s == 0 && milli == 0 {
        format!("{y}/{m}/{d} {h}:{min:02}")
    } else {
        format!("{y}/{m}/{d} {h}:{min:02}:{s:02}")
    }
}

fn format_iso(raw: &str) -> (String, bool) {
    let s = raw.trim().trim_end_matches('Z');
    let (date, time) = s.split_once(['T', ' ']).unwrap_or((s, ""));
    let mut parts = date.split('-');
    let (Some(y), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) else {
        return (clip(raw), false);
    };
    let (Ok(y), Ok(m), Ok(d)) = (y.parse::<u32>(), m.parse::<u32>(), d.parse::<u32>()) else {
        return (clip(raw), false);
    };
    if y == 0 || m == 0 || d == 0 {
        return (clip(raw), false);
    }
    let mut clock = time.split(':');
    let h = clock.next().unwrap_or("0").parse().unwrap_or(0);
    let min = clock.next().unwrap_or("0").parse().unwrap_or(0);
    let sec = clock
        .next()
        .unwrap_or("0")
        .split('.')
        .next()
        .unwrap_or("0")
        .parse()
        .unwrap_or(0);
    (format_ymd(y, m, d, h, min, sec, 0), true)
}

/// Round to 15 significant digits so binary leftovers such as `1100.0000000000002` show as `1100`.
fn round_sig15(n: f64) -> f64 {
    if !n.is_finite() || n == 0.0 {
        return n;
    }
    let text = format!("{n:.14e}");
    text.parse().unwrap_or(n)
}

fn format_number(n: f64) -> String {
    let n = round_sig15(n);
    if !n.is_finite() {
        return String::new();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    let text = format!("{n}");
    text
}

fn format_number_spec(n: f64, decimals: Option<u8>, thousands: bool, percent: u8) -> String {
    if !n.is_finite() {
        return String::new();
    }
    let mut value = n;
    for _ in 0..percent {
        value *= 100.0;
    }
    value = round_sig15(value);
    let neg = value.is_sign_negative() && value != 0.0;
    let value = value.abs();
    let body = if let Some(d) = decimals {
        let scale = 10f64.powi(i32::from(d));
        let rounded = (value * scale).round() / scale;
        let text = format!("{rounded:.prec$}", prec = d as usize);
        if thousands {
            add_thousands(&text)
        } else {
            text
        }
    } else if thousands {
        add_thousands(&format_number(value))
    } else {
        format_number(value)
    };
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(body.trim_start_matches('-'));
    for _ in 0..percent {
        out.push('%');
    }
    out
}

fn add_thousands(text: &str) -> String {
    let (int, frac) = text.split_once('.').unwrap_or((text, ""));
    let digits: Vec<char> = int.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut grouped = String::new();
    for (i, ch) in digits.iter().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(*ch);
    }
    let mut out: String = grouped.chars().rev().collect();
    if text.contains('.') {
        out.push('.');
        out.push_str(frac);
    }
    out
}

fn parse_style_formats(xml: &str) -> Vec<CellXf> {
    let mut custom = HashMap::new();
    let mut formats = Vec::new();
    let mut in_xfs = false;
    let mut open: Option<CellXf> = None;
    let mut reader = XmlReader::new(xml);
    while let Ok(ev) = reader.next() {
        match ev {
            Ev::Start(name, attrs) => {
                note_num_fmt(&name, &attrs, &mut custom);
                if name == "cellXfs" {
                    in_xfs = true;
                }
                if in_xfs && name == "xf" {
                    open = Some(xf_from_attrs(&attrs, &custom));
                }
                if name == "alignment" {
                    if let Some(xf) = open.as_mut() {
                        apply_alignment(xf, &attrs);
                    }
                }
            }
            Ev::Empty(name, attrs) => {
                note_num_fmt(&name, &attrs, &mut custom);
                if in_xfs && name == "xf" {
                    formats.push(xf_from_attrs(&attrs, &custom));
                }
                if name == "alignment" {
                    if let Some(xf) = open.as_mut() {
                        apply_alignment(xf, &attrs);
                    }
                }
            }
            Ev::End(name) if name == "xf" => {
                if let Some(xf) = open.take() {
                    formats.push(xf);
                }
            }
            Ev::End(name) if name == "cellXfs" => in_xfs = false,
            Ev::Eof => break,
            _ => {}
        }
    }
    formats
}

fn note_num_fmt(name: &str, attrs: &[(String, String)], custom: &mut HashMap<u32, String>) {
    if name != "numFmt" {
        return;
    }
    if let (Some(id), Some(code)) = (
        attr(attrs, "numFmtId").and_then(|v| v.parse().ok()),
        attr(attrs, "formatCode"),
    ) {
        custom.insert(id, code.to_string());
    }
}

fn xf_from_attrs(attrs: &[(String, String)], custom: &HashMap<u32, String>) -> CellXf {
    let id = attr(attrs, "numFmtId")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    CellXf {
        kind: kind_for_id(id, custom),
        wrap: false,
        horizontal: Horiz::General,
        vertical: None,
    }
}

fn apply_alignment(xf: &mut CellXf, attrs: &[(String, String)]) {
    if let Some(wrap) = attr(attrs, "wrapText") {
        xf.wrap = wrap == "1" || wrap.eq_ignore_ascii_case("true");
    }
    if let Some(horizontal) = attr(attrs, "horizontal") {
        xf.horizontal = match horizontal {
            "left" => Horiz::Left,
            "center" => Horiz::Center,
            "right" => Horiz::Right,
            "centerContinuous" => Horiz::CenterContinuous,
            "justify" | "distributed" => Horiz::Justify,
            "fill" => Horiz::Left,
            _ => Horiz::General,
        };
    }
    if let Some(vertical) = attr(attrs, "vertical") {
        xf.vertical = match vertical {
            "top" => Some(VAlign::Top),
            "center" => Some(VAlign::Center),
            "bottom" => Some(VAlign::Bottom),
            _ => None,
        };
    }
}

fn kind_for_id(id: u32, custom: &HashMap<u32, String>) -> FmtKind {
    if let Some(code) = custom.get(&id) {
        return classify_code(code);
    }
    builtin_format(id)
}

fn builtin_format(id: u32) -> FmtKind {
    if let Some(code) = xlsx_format::ja_builtin_format(id) {
        return FmtKind::Code(code.to_string());
    }
    match id {
        0 | 49 => FmtKind::General,
        1 => number_fmt(Some(0), false, 0),
        2 => number_fmt(Some(2), false, 0),
        3 | 37 | 38 | 41 | 42 => number_fmt(Some(0), true, 0),
        4 | 39 | 40 | 43 | 44 => number_fmt(Some(2), true, 0),
        9 => number_fmt(Some(0), false, 1),
        10 => number_fmt(Some(2), false, 1),
        11 | 12 | 13 | 48 => FmtKind::Unsupported,
        14..=17 | 22 | 46 => FmtKind::Date,
        18..=21 | 45 | 47 => FmtKind::Time,
        _ => FmtKind::General,
    }
}

fn number_fmt(decimals: Option<u8>, thousands: bool, percent: u8) -> FmtKind {
    FmtKind::Number {
        decimals,
        thousands,
        percent,
    }
}

fn classify_code(code: &str) -> FmtKind {
    if xlsx_format::is_general_format(code) {
        return FmtKind::General;
    }
    if xlsx_format::is_unsupported_format(code) {
        return FmtKind::Unsupported;
    }
    FmtKind::Code(code.to_string())
}

fn workbook_is_1904(xml: &str) -> bool {
    let lower = xml.to_ascii_lowercase();
    lower.contains("date1904=\"1\"") || lower.contains("date1904=\"true\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn write_zip(files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("argos-office-xlsx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.xlsx");
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        for (name, body) in files {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn package(sheet1: &str, sheet2: &str, extra: &[(&str, &str)]) -> std::path::PathBuf {
        let mut files = vec![
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="一覧" sheetId="1" r:id="rId1"/>
    <sheet name="別紙" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#,
            ),
            (
                "xl/styles.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>
  <fills count="1"><fill><patternFill patternType="none"/></fill></fills>
  <borders count="1"><border/></borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#,
            ),
            ("xl/worksheets/sheet1.xml", sheet1),
            ("xl/worksheets/sheet2.xml", sheet2),
        ];
        files.extend(extra.iter().copied());
        let owned: Vec<(&str, &str)> = files;
        write_zip(&owned)
    }

    #[test]
    fn xlsx_preview_has_sheets_merges_values_and_column_widths() {
        let sheet1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetFormatPr defaultColWidth="8"/>
  <cols>
    <col min="1" max="1" width="20" customWidth="1"/>
    <col min="2" max="2" width="10" customWidth="1"/>
  </cols>
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>項目</t></is></c>
      <c r="B1" t="inlineStr"><is><t>金額</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>手数料</t></is></c>
      <c r="B2"><v>1500</v></c>
    </row>
  </sheetData>
  <mergeCells count="1"><mergeCell ref="A1:B1"/></mergeCells>
</worksheet>"#;
        let sheet2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>備考</t></is></c></row>
  </sheetData>
</worksheet>"#;
        let path = package(sheet1, sheet2, &[]);
        let doc = load(&path).unwrap();
        assert_eq!(doc.kind, "xlsx");
        assert!(!doc.partial, "values and merges are fully shown");
        assert!(doc.notice.is_none());
        assert_eq!(doc.sheets.len(), 2);
        assert_eq!(doc.sheets[0].name, "一覧");
        assert_eq!(doc.sheets[1].name, "別紙");
        assert!(doc.sheets[0].col_widths_px[0] > doc.sheets[0].col_widths_px[1]);
        let top = &doc.sheets[0].rows[0];
        assert_eq!(top[0].text, "項目");
        assert_eq!(top[0].colspan, 2);
        assert!(top[1].covered);
        assert_eq!(doc.sheets[0].rows[1][0].text, "手数料");
        assert_eq!(doc.sheets[0].rows[1][1].text, "1500");
        assert_eq!(doc.sheets[1].rows[0][0].text, "備考");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn xlsx_preview_notices_charts_and_headers() {
        let sheet1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>残す</t></is></c></row>
  </sheetData>
  <headerFooter><oddHeader>&amp;C機密</oddHeader></headerFooter>
</worksheet>"#;
        let sheet2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData/>
</worksheet>"#;
        let path = package(
            sheet1,
            sheet2,
            &[(
                "xl/charts/chart1.xml",
                "<c:chart xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\"/>",
            )],
        );
        let doc = load(&path).unwrap();
        assert!(doc.partial);
        assert_eq!(doc.notice.as_deref(), Some(super::super::PARTIAL_NOTICE));
        assert_eq!(doc.sheets[0].rows[0][0].text, "残す");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn wider_excel_columns_become_wider_pixels() {
        assert!(width_to_px(20.0) > width_to_px(10.0));
        assert!(width_to_px(10.0) >= 28);
    }

    fn one_sheet(sheet: &str, styles: &str) -> std::path::PathBuf {
        let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#;
        let rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;
        let workbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="一覧" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
        let workbook_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
        write_zip(&[
            ("[Content_Types].xml", content_types),
            ("_rels/.rels", rels),
            ("xl/workbook.xml", workbook),
            ("xl/_rels/workbook.xml.rels", workbook_rels),
            ("xl/styles.xml", styles),
            ("xl/worksheets/sheet1.xml", sheet),
        ])
    }

    #[test]
    fn xlsx_values_use_absolute_cells_when_the_sheet_starts_at_b2() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#;
        let sheet = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cols>
    <col min="2" max="2" width="20" customWidth="1"/>
    <col min="3" max="3" width="10" customWidth="1"/>
  </cols>
  <sheetData>
    <row r="2"><c r="B2" t="inlineStr"><is><t>右</t></is></c></row>
    <row r="3"><c r="C3"><v>7</v></c></row>
  </sheetData>
  <mergeCells count="1"><mergeCell ref="B2:C2"/></mergeCells>
</worksheet>"#;
        let path = one_sheet(sheet, styles);
        let doc = load(&path).unwrap();
        assert!(!doc.partial);
        assert!(doc.limit_notice.is_none());
        let rows = &doc.sheets[0].rows;
        assert!(rows.len() >= 3, "row 3 must stay on absolute row 3");
        assert_eq!(rows[1][1].text, "右");
        assert_eq!(rows[1][1].colspan, 2);
        assert!(rows[1][2].covered);
        assert_eq!(rows[2][2].text, "7");
        assert!(doc.sheets[0].col_widths_px[1] > doc.sheets[0].col_widths_px[2]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn xlsx_dates_percent_thousands_and_rounded_numbers() {
        assert_eq!(format_number(1100.0000000000002), "1100");
        assert_eq!(format_number(0.30000000000000004), "0.3");
        let clock = ExcelDateTime::new(0.5625, ExcelDateTimeType::DateTime, false);
        assert_eq!(format_datetime(&clock, true), "13:30");
        let epoch = ExcelDateTime::new(0.0, ExcelDateTimeType::DateTime, false);
        let epoch_text = format_datetime(&epoch, false);
        assert_ne!(epoch_text, "0:00");
        assert!(epoch_text.contains('/'), "{epoch_text}");
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cellXfs count="6">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="14" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="9" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="3" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="11" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="20" fontId="0" fillId="0" borderId="0" xfId="0"/>
  </cellXfs>
</styleSheet>"#;
        let sheet = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" s="1"><v>45291</v></c>
      <c r="B1" s="1"><v>45943.5</v></c>
      <c r="C1" s="2"><v>0.15</v></c>
      <c r="D1" s="3"><v>1500</v></c>
      <c r="E1" s="0"><v>1100.0000000000002</v></c>
      <c r="F1" s="4"><v>1234</v></c>
      <c r="G1" s="5"><v>0.5625</v></c>
      <c r="H1" s="1"><v>0</v></c>
    </row>
  </sheetData>
</worksheet>"#;
        let path = one_sheet(sheet, styles);
        let doc = load(&path).unwrap();
        let row = &doc.sheets[0].rows[0];
        assert_eq!(row[0].text, "2023/12/31");
        assert_eq!(row[1].text, "2025/10/13 12:00");
        assert_eq!(row[2].text, "15%");
        assert_eq!(row[3].text, "1,500");
        assert_eq!(row[4].text, "1100");
        assert_eq!(row[5].text, "1234");
        assert_eq!(row[6].text, "13:30");
        assert_ne!(row[7].text, "0:00");
        assert!(row[7].text.contains('/'), "{}", row[7].text);
        assert!(doc.partial, "scientific format is not reproduced");
        assert_eq!(doc.notice.as_deref(), Some(super::super::PARTIAL_NOTICE));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn xlsx_truncation_names_the_kept_rows_and_a_failed_sheet_is_partial() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#;
        let sheet = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>残す</t></is></c>
      <c r="BM1" t="inlineStr"><is><t>右端</t></is></c>
    </row>
    <row r="2001"><c r="A2001" t="inlineStr"><is><t>落ちる</t></is></c></row>
  </sheetData>
</worksheet>"#;
        let path = one_sheet(sheet, styles);
        let doc = load(&path).unwrap();
        assert_eq!(
            doc.limit_notice.as_deref(),
            Some("先頭の2000行・64列のみ表示しています")
        );
        assert!(!doc.partial);
        let text = doc.sheets[0]
            .rows
            .iter()
            .flat_map(|row| row.iter())
            .map(|cell| cell.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("残す"), "{text}");
        assert!(!text.contains("落ちる"), "{text}");
        assert!(!text.contains("右端"), "{text}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        let broken = package(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>残す</t></is></c></row></sheetData>
</worksheet>"#,
            "not xml at all",
            &[],
        );
        let doc = load(&broken).unwrap();
        assert!(doc.partial);
        assert!(doc.sheets[1].read_error);
        assert!(doc.sheets[1].rows.is_empty());
        assert_eq!(doc.sheets[0].rows[0][0].text, "残す");
        let _ = std::fs::remove_dir_all(broken.parent().unwrap());
    }

    #[test]
    fn japanese_formats_currency_and_overflow_span() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="3">
    <numFmt numFmtId="164" formatCode="[$-ja-JP]ge.m.d"/>
    <numFmt numFmtId="165" formatCode="&quot;¥&quot;#,##0;[Red]&quot;¥&quot;\-#,##0"/>
    <numFmt numFmtId="166" formatCode="[$¥-411]#,##0"/>
  </numFmts>
  <cellXfs count="6">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="165" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="166" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" applyAlignment="1">
      <alignment horizontal="centerContinuous"/>
    </xf>
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" applyAlignment="1">
      <alignment wrapText="1"/>
    </xf>
    <xf numFmtId="27" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="28" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="31" fontId="0" fillId="0" borderId="0" xfId="0"/>
  </cellXfs>
</styleSheet>"#;
        let sheet = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" s="4" t="inlineStr"><is><t>令和の見出し</t></is></c>
      <c r="D1" t="inlineStr"><is><t>右</t></is></c>
    </row>
    <row r="2">
      <c r="A2" s="5" t="inlineStr"><is><t>折り返す</t></is></c>
      <c r="B2" t="inlineStr"><is><t>隣</t></is></c>
    </row>
    <row r="3">
      <c r="A3" s="1"><v>46113</v></c>
      <c r="B3" s="2"><v>40000</v></c>
      <c r="C3" s="2"><v>-1234</v></c>
      <c r="D3" s="3"><v>71349251</v></c>
      <c r="E3" s="6"><v>46113</v></c>
      <c r="F3" s="7"><v>46113</v></c>
      <c r="G3" s="8"><v>46113</v></c>
    </row>
  </sheetData>
</worksheet>"#;
        let path = one_sheet(sheet, styles);
        let doc = load(&path).unwrap();
        assert!(!doc.partial, "yen and era formats are shown");
        let title = &doc.sheets[0].rows[0];
        assert_eq!(title[0].text, "令和の見出し");
        assert_eq!(
            title[0].colspan, 1,
            "centered text does not cover neighbors"
        );
        assert!(title[0].wrap, "text wider than the column wraps");
        assert!(!title[0].spill);
        assert!(!title[1].covered);
        assert!(!title[2].covered);
        assert_eq!(title[3].text, "右");
        assert!(!title[3].covered);
        assert_eq!(title[0].align, Some(super::super::Align::Center));
        let wrapped = &doc.sheets[0].rows[1];
        assert!(wrapped[0].wrap);
        assert_eq!(wrapped[0].colspan, 1, "wrapText stays in its own cell");
        assert_eq!(wrapped[1].text, "隣");
        let values = &doc.sheets[0].rows[2];
        assert_eq!(values[0].text, "R8.4.1");
        assert_eq!(values[1].text, "¥40,000");
        assert_eq!(values[2].text, "¥-1,234");
        assert_eq!(values[2].color.as_deref(), Some("red"));
        assert_eq!(values[3].text, "¥71,349,251");
        assert_eq!(values[4].text, "R8.4.1");
        assert_eq!(values[5].text, "令和8年4月1日");
        assert_eq!(values[6].text, "2026年4月1日");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn overflow_span_stops_at_real_text() {
        let mut titled = blank_cell();
        titled.text = "題".into();
        let mut value = blank_cell();
        value.text = "値".into();
        let mut rows = vec![vec![titled, blank_cell(), value]];
        apply_overflow(&mut rows, &[10, 40, 40]);
        assert!(
            rows[0][0].spill,
            "left text paints across the empty neighbor"
        );
        assert_eq!(rows[0][0].colspan, 1);
        assert!(!rows[0][1].covered);
        assert_eq!(rows[0][2].text, "値");
        assert!(!rows[0][2].covered);
    }

    #[test]
    fn xlsx_borders_fill_font_and_row_height_follow_the_file() {
        let theme = r#"<?xml version="1.0"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <a:themeElements><a:clrScheme name="Office">
    <a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1>
    <a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1>
    <a:dk2><a:srgbClr val="1F497D"/></a:dk2>
    <a:lt2><a:srgbClr val="EEECE1"/></a:lt2>
    <a:accent1><a:srgbClr val="5B9BD5"/></a:accent1>
  </a:clrScheme></a:themeElements>
</a:theme>"#;
        let styles = r#"<?xml version="1.0"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="3">
    <font><sz val="11"/><color theme="1"/><name val="Calibri"/></font>
    <font><b/><i/><u/><sz val="18"/><color rgb="FF0000FF"/><name val="Calibri"/></font>
    <font><sz val="11"/><color rgb="zzzz"/><name val="Calibri"/></font>
  </fonts>
  <fills count="3">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill>
    <fill><patternFill patternType="solid"><fgColor theme="4" tint="0.3999755851924192"/></patternFill></fill>
  </fills>
  <borders count="4">
    <border/>
    <border>
      <left style="thin"><color rgb="FF000000"/></left>
      <top style="dashed"><color rgb="FFFF0000"/></top>
      <bottom style="double"/>
      <right/>
    </border>
    <border>
      <left style="dotted"/>
      <right style="hair"/>
      <top style="thick"/>
      <bottom/>
    </border>
    <border><right style="medium"/><left/><top/><bottom/></border>
  </borders>
  <cellXfs count="4">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="0" fontId="1" fillId="1" borderId="1" xfId="0"/>
    <xf numFmtId="0" fontId="0" fillId="2" borderId="2" xfId="0"/>
    <xf numFmtId="0" fontId="2" fillId="0" borderId="3" xfId="0"/>
  </cellXfs>
</styleSheet>"#;
        let sheet = r#"<?xml version="1.0"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetFormatPr defaultRowHeight="15"/>
  <cols>
    <col min="1" max="1" width="22" customWidth="1"/>
    <col min="2" max="2" width="10" customWidth="1"/>
    <col min="3" max="3" width="0" hidden="1"/>
  </cols>
  <sheetData>
    <row r="1" ht="30" customHeight="1">
      <c r="A1" s="1" t="inlineStr"><is><t>見出し</t></is></c>
      <c r="B1" s="3"/>
      <c r="C1" t="inlineStr"><is><t>隠す</t></is></c>
    </row>
    <row r="2">
      <c r="B2" s="2" t="inlineStr"><is><t>色</t></is></c>
    </row>
  </sheetData>
  <mergeCells count="1"><mergeCell ref="A1:B1"/></mergeCells>
  <conditionalFormatting sqref="A1">
    <cfRule type="cellIs" dxfId="0" operator="greaterThan"><formula>0</formula></cfRule>
  </conditionalFormatting>
</worksheet>"#;
        let path = write_zip(&[
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/><Override PartName="/xl/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="一覧" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/></Relationships>"#,
            ),
            ("xl/styles.xml", styles),
            ("xl/theme/theme1.xml", theme),
            ("xl/worksheets/sheet1.xml", sheet),
        ]);
        let doc = load(&path).unwrap();
        assert!(
            !doc.partial,
            "conditional formatting stays unsupported without a notice"
        );
        let sheet = &doc.sheets[0];
        assert!(sheet.col_widths_px[0] > sheet.col_widths_px[1]);
        assert_eq!(sheet.col_widths_px[2], 0, "a hidden column keeps width 0");
        assert_eq!(sheet.row_heights_px[0], 40);
        assert_eq!(sheet.row_heights_px[1], 20);
        let title = &sheet.rows[0][0];
        assert_eq!(title.text, "見出し");
        assert_eq!(title.colspan, 2);
        let look = &sheet.styles[title.style.unwrap() as usize];
        assert!(look.bold && look.italic && look.underline);
        assert_eq!(look.font_size_pt, Some(18.0));
        assert_eq!(look.font_color.as_deref(), Some("#0000FF"));
        assert_eq!(look.fill.as_deref(), Some("#FFFF00"));
        let border = look.border.as_ref().unwrap();
        assert_eq!(border.left.as_ref().unwrap().style, "thin");
        assert_eq!(border.left.as_ref().unwrap().weight, 1);
        assert_eq!(border.top.as_ref().unwrap().style, "dashed");
        assert_eq!(border.top.as_ref().unwrap().weight, 1);
        assert_eq!(
            border.top.as_ref().unwrap().color.as_deref(),
            Some("#FF0000")
        );
        assert_eq!(border.bottom.as_ref().unwrap().style, "double");
        assert_eq!(border.bottom.as_ref().unwrap().weight, 3);
        assert_eq!(border.right.as_ref().unwrap().style, "medium");
        assert_eq!(border.right.as_ref().unwrap().weight, 2);
        assert!(sheet.rows[0][1].covered);
        let tinted = &sheet.rows[1][1];
        assert_eq!(tinted.text, "色");
        assert_ne!(tinted.style, title.style);
        let tinted_look = &sheet.styles[tinted.style.unwrap() as usize];
        assert_eq!(tinted_look.fill.as_deref(), Some("#9DC3E6"));
        let tinted_border = tinted_look.border.as_ref().unwrap();
        assert_eq!(tinted_border.left.as_ref().unwrap().style, "dotted");
        assert!(
            tinted_border.right.is_none(),
            "hair falls back to the grid line"
        );
        assert_eq!(tinted_border.top.as_ref().unwrap().style, "thick");
        assert_eq!(tinted_border.top.as_ref().unwrap().weight, 3);
        assert!(look.font_size_pt.is_some());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        let broken = one_sheet(
            r#"<?xml version="1.0"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" s="1" t="inlineStr"><is><t>残す</t></is></c></row>
  </sheetData>
</worksheet>"#,
            "<<<not styles",
        );
        let doc = load(&broken).unwrap();
        assert_eq!(doc.sheets[0].rows[0][0].text, "残す");
        assert!(doc.sheets[0].styles.is_empty());
        assert!(doc.sheets[0].rows[0][0].style.is_none());
        let _ = std::fs::remove_dir_all(broken.parent().unwrap());
    }
}
