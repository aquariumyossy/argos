//! A short map of an Office file: paragraph numbers, table positions, and cell
//! addresses, so a position edit can name its target. Capped for local models.
//!
//! Content is kept on one line each, and every line starts with a fixed label,
//! so a document cannot forge a line of the edit report around it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use super::cells::{self, Grid};
use super::tree::Tree;
use super::word::{self, Block, Fields, VMerge};
use super::xmlscan::decode_xml_bytes;

pub(crate) const OUTLINE_CHARS: usize = 4_000;
/// Attachments get a little less, since their text is already in the prompt.
const ATTACHMENT_OUTLINE_CHARS: usize = 3_000;
const CACHE_ENTRIES: usize = 64;
const PARAGRAPH_CHARS: usize = 60;
const CELL_CHARS: usize = 30;
const FORMULA_CHARS: usize = 60;
/// Empty columns are listed only for tables no wider than this.
const GAP_COLUMNS: u32 = 26;

/// `None` for a file that is not a readable .docx or .xlsx.
pub(crate) fn outline_for_path(path: &Path, cap: usize) -> Option<String> {
    let ext = super::extension_of(path);
    if ext != "docx" && ext != "xlsx" {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > super::MAX_FILE_BYTES {
        return None;
    }
    let entries = super::read_zip(path).ok()?;
    let title = path.file_name()?.to_string_lossy().into_owned();
    outline(&ext, &title, &entries, cap)
}

/// The outline of an attached original, for the prompt. Cached by size and
/// modification time, because every send and meter update rebuilds the context
/// and the text must stay byte-identical for the KV cache.
pub(crate) fn attachment_outline(path: &Path) -> Option<String> {
    type Key = (PathBuf, u64, Option<SystemTime>);
    static CACHE: OnceLock<Mutex<HashMap<Key, Option<String>>>> = OnceLock::new();
    let meta = std::fs::metadata(path).ok()?;
    let key = (path.to_path_buf(), meta.len(), meta.modified().ok());
    let cache = CACHE.get_or_init(Default::default);
    if let Some(found) = cache.lock().ok()?.get(&key) {
        return found.clone();
    }
    let made = outline_for_path(path, ATTACHMENT_OUTLINE_CHARS).map(|text| {
        format!("添付の原本の構造です。編集した後は edit_office の結果の構造を使う。\n{text}")
    });
    let mut cache = cache.lock().ok()?;
    if cache.len() >= CACHE_ENTRIES {
        cache.clear();
    }
    cache.insert(key, made.clone());
    made
}

pub(crate) fn outline(
    ext: &str,
    title: &str,
    entries: &[(String, Vec<u8>)],
    cap: usize,
) -> Option<String> {
    let title = one_line(title);
    match ext {
        "docx" => word_outline(&title, entries, cap),
        "xlsx" => excel_outline(&title, entries, cap),
        _ => None,
    }
}

/// Lines up to a character budget.
struct Lines {
    text: String,
    used: usize,
    cap: usize,
}

impl Lines {
    fn new(cap: usize) -> Self {
        Self {
            text: String::new(),
            used: 0,
            cap,
        }
    }

    fn push(&mut self, line: &str) -> bool {
        let count = line.chars().count() + 1;
        if self.used + count > self.cap {
            return false;
        }
        self.used += count;
        self.text.push_str(line);
        self.text.push('\n');
        true
    }

    /// A closing note is always written, even past the budget.
    fn note(&mut self, line: &str) {
        self.text.push_str(line);
        self.text.push('\n');
    }
}

fn one_line(text: &str) -> String {
    text.chars()
        .filter_map(|ch| match ch {
            '\n' | '\u{2028}' | '\u{2029}' => Some('⏎'),
            '\t' => Some(' '),
            '\r' => None,
            ch if ch.is_control() => None,
            ch => Some(ch),
        })
        .collect()
}

fn clip(text: &str, max: usize) -> String {
    let text = one_line(text);
    if text.chars().count() <= max {
        return text;
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

fn word_outline(title: &str, entries: &[(String, Vec<u8>)], cap: usize) -> Option<String> {
    let xml = entries
        .iter()
        .find(|(name, _)| name.replace('\\', "/") == "word/document.xml")
        .and_then(|(_, bytes)| decode_xml_bytes(bytes))?;
    let tree = Tree::parse(&xml);
    let body = word::body(&tree)?;
    let fields = Fields::scan(&tree);
    let mut lines = Lines::new(cap);
    lines.note(&format!("【構造: {title}】P=段落、R=行、C=列"));
    lines.note("位置指定: targets に {index:P番号, text} か {table, row, column, text}。行と段落の複製・削除は operations。");
    let mut paragraph = 0usize;
    let mut table = 0usize;
    let mut full = true;
    'blocks: for block in &body.blocks {
        match *block {
            Block::Paragraph(element) => {
                paragraph += 1;
                let found = word::paragraph(&tree, &fields, element);
                let text = found.marked(&tree, &fields);
                let shown = if text.trim().is_empty() {
                    "（空）".to_string()
                } else {
                    clip(&text, PARAGRAPH_CHARS)
                };
                if !lines.push(&format!("P{paragraph}: {shown}")) {
                    full = false;
                    break;
                }
            }
            Block::Table(element) => {
                table += 1;
                let rows = word::rows(&tree, element);
                let columns = rows
                    .iter()
                    .flat_map(|row| row.cells.iter())
                    .map(|cell| cell.column + cell.span - 1)
                    .max()
                    .unwrap_or(0);
                if !lines.push(&format!("表{table}（{}行×{columns}列）", rows.len())) {
                    full = false;
                    break;
                }
                for (number, row) in rows.iter().enumerate() {
                    let cells = row
                        .cells
                        .iter()
                        .map(|cell| word_cell(&tree, &fields, cell))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    if !lines.push(&format!(" R{}: {cells}", number + 1)) {
                        full = false;
                        break 'blocks;
                    }
                }
            }
        }
    }
    if !full {
        lines.note(&format!(
            "…（省略。本文は段落 {}、表 {}。省略した位置も番号は続き）",
            body.paragraphs.len(),
            body.tables.len()
        ));
    }
    Some(lines.text)
}

fn word_cell(tree: &Tree, fields: &Fields, cell: &word::Cell) -> String {
    let column = cell.column;
    if cell.vmerge == VMerge::Continue {
        return format!("C{column}（縦結合の続き）");
    }
    let mut parts = Vec::new();
    let mut nested = false;
    for block in word::blocks(tree, cell.element) {
        match block {
            Block::Paragraph(element) => {
                let text = word::paragraph(tree, fields, element).marked(tree, fields);
                if !text.trim().is_empty() {
                    parts.push(text);
                }
            }
            Block::Table(_) => nested = true,
        }
    }
    let mut out = if parts.is_empty() {
        format!("C{column}（空）")
    } else {
        let joined = parts.join(" / ");
        let max = if joined.contains("［数式") {
            FORMULA_CHARS
        } else {
            CELL_CHARS
        };
        format!("C{column}「{}」", clip(&joined, max))
    };
    if cell.span > 1 {
        out.push_str(&format!("（横{}列結合）", cell.span));
    }
    if cell.vmerge == VMerge::Start {
        out.push_str("（縦結合の開始）");
    }
    if nested {
        out.push_str("［表内の表］");
    }
    out
}

fn excel_outline(title: &str, entries: &[(String, Vec<u8>)], cap: usize) -> Option<String> {
    let (sheets, _) = cells::sheets(entries);
    if sheets.is_empty() {
        return None;
    }
    let shared = cells::shared_strings(entries);
    let mut lines = Lines::new(cap);
    lines.note(&format!("【構造: {title}】"));
    lines.note("位置指定: targets に {sheet, cell, value} か {sheet, cell, formula}。計算式のセルは replace_formula: true も付ける。");
    for (index, sheet) in sheets.iter().enumerate() {
        let left = lines.cap.saturating_sub(lines.used);
        let share = left / (sheets.len() - index);
        let mut own = Lines::new(share);
        let Some(xml) = decode_xml_bytes(&entries[sheet.entry].1) else {
            continue;
        };
        let complete = sheet_lines(&mut own, &sheet.name, &xml, &shared);
        lines.used += own.used;
        lines.text.push_str(&own.text);
        if !complete {
            lines.note(&format!(
                "…（シート「{}」の残りは省略）",
                clip(&sheet.name, CELL_CHARS)
            ));
        }
    }
    Some(lines.text)
}

fn sheet_lines(lines: &mut Lines, name: &str, xml: &str, shared: &[String]) -> bool {
    let grid = Grid::parse(xml);
    let filled = |cell: usize| grid.formula(cell).is_some() || !grid.value(cell, shared).is_empty();
    let mut left = u32::MAX;
    let mut right = 0u32;
    let mut last_row = 0u32;
    for row in &grid.rows {
        for cell in row.cells.iter().filter(|cell| filled(cell.element)) {
            left = left.min(cell.column);
            right = right.max(cell.column);
            last_row = last_row.max(row.number);
        }
    }
    let name = clip(name, CELL_CHARS);
    if right == 0 {
        return lines.push(&format!("シート「{name}」（値なし）"));
    }
    if !lines.push(&format!(
        "シート「{name}」（値のある範囲 {}〜{}）",
        cells::column_name(left),
        cells::coordinate(right, last_row)
    )) {
        return false;
    }
    // Shared formulas keep their text on one cell only.
    let mut masters: HashMap<String, String> = HashMap::new();
    for row in &grid.rows {
        for cell in &row.cells {
            if let Some(formula) = grid.formula(cell.element) {
                if let (Some(index), false) = (formula.shared_index, formula.text.is_empty()) {
                    masters.insert(index, cells::coordinate(cell.column, row.number));
                }
            }
        }
    }
    let gaps = right - left < GAP_COLUMNS;
    let mut empty: Option<(u32, u32)> = None;
    for row in grid.rows.iter().filter(|row| row.number <= last_row) {
        let inside = row
            .cells
            .iter()
            .filter(|cell| (left..=right).contains(&cell.column))
            .collect::<Vec<_>>();
        if !inside.iter().any(|cell| filled(cell.element)) {
            if !inside.is_empty() {
                empty = match empty {
                    Some((first, previous)) if previous + 1 == row.number => {
                        Some((first, row.number))
                    }
                    Some(run) => {
                        if !lines.push(&empty_rows(run)) {
                            return false;
                        }
                        Some((row.number, row.number))
                    }
                    None => Some((row.number, row.number)),
                };
            }
            continue;
        }
        if let Some(run) = empty.take() {
            if !lines.push(&empty_rows(run)) {
                return false;
            }
        }
        let mut parts = Vec::new();
        let mut next = left;
        for cell in inside.iter().filter(|cell| filled(cell.element)) {
            if gaps && cell.column > next {
                parts.push(empty_cells(next, cell.column - 1, row.number));
            }
            next = cell.column + 1;
            let at = cells::coordinate(cell.column, row.number);
            let value = grid.value(cell.element, shared);
            parts.push(match grid.formula(cell.element) {
                Some(formula) => {
                    let body = if formula.kind == "array" {
                        format!("配列 ={}", formula.text)
                    } else if formula.text.is_empty() {
                        match formula.shared_index.and_then(|index| masters.get(&index)) {
                            Some(master) => format!("{master} と同じ形"),
                            None => "共有".into(),
                        }
                    } else {
                        format!("={}", formula.text)
                    };
                    let shown = if value.is_empty() {
                        String::new()
                    } else {
                        format!("（表示 {}）", clip(&value, CELL_CHARS))
                    };
                    format!("{at}［数式: {}{shown}］", clip(&body, FORMULA_CHARS))
                }
                None if grid.is_text(cell.element) => {
                    format!("{at}「{}」", clip(&value, CELL_CHARS))
                }
                None => format!("{at} {}", clip(&value, CELL_CHARS)),
            });
        }
        if gaps && next <= right {
            parts.push(empty_cells(next, right, row.number));
        }
        if !lines.push(&format!("行{}: {}", row.number, parts.join(" | "))) {
            return false;
        }
    }
    if !grid.merges.is_empty() {
        let merged = grid
            .merges
            .iter()
            .take(12)
            .map(|area| {
                format!(
                    "{}:{}",
                    cells::coordinate(area.left, area.top),
                    cells::coordinate(area.right, area.bottom)
                )
            })
            .collect::<Vec<_>>()
            .join("、");
        let more = if grid.merges.len() > 12 {
            " ほか"
        } else {
            ""
        };
        return lines.push(&format!("結合: {merged}{more}"));
    }
    true
}

fn empty_cells(first: u32, last: u32, row: u32) -> String {
    if first == last {
        format!("{}（空）", cells::coordinate(first, row))
    } else {
        format!(
            "{}〜{}（空）",
            cells::coordinate(first, row),
            cells::coordinate(last, row)
        )
    }
}

fn empty_rows((first, last): (u32, u32)) -> String {
    if first == last {
        format!("行{first}: （空）")
    } else {
        format!("行{first}〜{last}: （空）")
    }
}
