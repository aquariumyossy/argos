//! SpreadsheetML → sheet tabs, a grid, merged cells, and column widths.
//!
//! Cell values come from calamine. Column widths and merges are read from the
//! sheet XML, which calamine does not expose. Charts, drawings, and headers
//! are not drawn; the preview says so instead.

use std::fs::File;
use std::path::Path;

use calamine::{open_workbook_auto, Data, Reader};
use zip::ZipArchive;

use super::xmlutil::{attr, Ev, XmlReader};
use super::{
    file_too_large, finish, read_zip_string, zip_names, OfficePreview, SheetCell, SheetPreview,
};

const MAX_ROWS: usize = 2_000;
const MAX_COLS: usize = 64;
const DEFAULT_WIDTH: f64 = 8.43;

struct SheetLayout {
    name: String,
    default_px: u32,
    cols: Vec<ColSpec>,
    merges: Vec<(u32, u32, u32, u32)>,
    partial: bool,
}

struct ColSpec {
    min: u32,
    max: u32,
    px: u32,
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
    let mut workbook =
        open_workbook_auto(path).map_err(|_| "Excel のファイルを読めません。".to_string())?;
    let mut sheets = Vec::new();
    for layout in &layouts {
        let mut grid: Vec<(u32, u32, String)> = Vec::new();
        match workbook.worksheet_range(&layout.name) {
            Ok(range) => {
                for (row, col, value) in range.cells() {
                    let text = cell_text(value);
                    if text.is_empty() {
                        continue;
                    }
                    if row >= MAX_ROWS || col >= MAX_COLS {
                        partial = true;
                        continue;
                    }
                    grid.push((row as u32, col as u32, text));
                }
            }
            Err(_) => {}
        }
        let mut merges = Vec::new();
        for merge in &layout.merges {
            if merge.2 as usize >= MAX_ROWS || merge.3 as usize >= MAX_COLS {
                partial = true;
                continue;
            }
            merges.push(*merge);
        }
        if layout.partial {
            partial = true;
        }
        sheets.push(build_sheet(layout, grid, merges));
    }
    if sheets.is_empty() {
        return Err("Excel のシートがありません。".into());
    }
    Ok(finish("xlsx", partial, Vec::new(), sheets))
}

fn build_sheet(
    layout: &SheetLayout,
    cells: Vec<(u32, u32, String)>,
    merges: Vec<(u32, u32, u32, u32)>,
) -> SheetPreview {
    let mut max_r = 0u32;
    let mut max_c = 0u32;
    let mut any = false;
    for (row, col, _) in &cells {
        any = true;
        max_r = max_r.max(*row);
        max_c = max_c.max(*col);
    }
    for (r1, c1, r2, c2) in &merges {
        any = true;
        max_r = max_r.max(*r2);
        max_c = max_c.max(*c2);
        let _ = (r1, c1);
    }
    if !any {
        return SheetPreview {
            name: layout.name.clone(),
            col_widths_px: Vec::new(),
            rows: Vec::new(),
        };
    }
    let rows_n = (max_r as usize) + 1;
    let cols_n = (max_c as usize) + 1;
    let mut rows = vec![
        vec![
            SheetCell {
                text: String::new(),
                colspan: 1,
                rowspan: 1,
                covered: false,
            };
            cols_n
        ];
        rows_n
    ];
    for (row, col, text) in cells {
        rows[row as usize][col as usize].text = text;
    }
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
    let widths = (0..cols_n)
        .map(|col| width_for(&layout.cols, layout.default_px, (col as u32) + 1))
        .collect();
    SheetPreview {
        name: layout.name.clone(),
        col_widths_px: widths,
        rows,
    }
}

fn width_for(cols: &[ColSpec], default_px: u32, col_1based: u32) -> u32 {
    cols.iter()
        .find(|spec| spec.min <= col_1based && col_1based <= spec.max)
        .map(|spec| spec.px)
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
    let mut cols = Vec::new();
    let mut merges = Vec::new();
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
                }
                "col" => {
                    if let (Some(min), Some(max), Some(width)) = (
                        attr(&attrs, "min").and_then(|v| v.parse::<u32>().ok()),
                        attr(&attrs, "max").and_then(|v| v.parse::<u32>().ok()),
                        attr(&attrs, "width").and_then(|v| v.parse::<f64>().ok()),
                    ) {
                        if min >= 1 && max >= min {
                            cols.push(ColSpec {
                                min,
                                max: max.min(min + MAX_COLS as u32),
                                px: width_to_px(width),
                            });
                        }
                    }
                }
                "mergeCell" => {
                    if let Some(r#ref) = attr(&attrs, "ref") {
                        if let Some(merge) = parse_merge(r#ref) {
                            merges.push(merge);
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
        cols,
        merges,
        partial,
    }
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

fn cell_text(data: &Data) -> String {
    match data {
        Data::Empty | Data::Error(_) => String::new(),
        Data::Float(n) => format_number(*n),
        Data::Int(n) => n.to_string(),
        Data::Bool(true) => "TRUE".into(),
        Data::Bool(false) => "FALSE".into(),
        other => {
            let text = other.to_string();
            if text.chars().count() > 4_000 {
                text.chars().take(4_000).collect()
            } else {
                text
            }
        }
    }
}

fn format_number(n: f64) -> String {
    if !n.is_finite() {
        return String::new();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    format!("{n}")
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
}
