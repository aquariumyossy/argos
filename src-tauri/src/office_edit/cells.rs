//! Worksheet structure that cell-address edits and the outline share.

use super::tree::Tree;
use super::xlsx::{is_worksheet, norm_part, read_sheet_names, read_sheet_rels, sheet_part_names};
use super::xmlscan::decode_xml_bytes;

pub(crate) const MAX_COLUMN: u32 = 16_384;
pub(crate) const MAX_ROW: u32 = 1_048_576;

pub(crate) struct SheetRef {
    pub name: String,
    pub entry: usize,
}

/// Worksheets in workbook order, and the one the file opens on.
pub(crate) fn sheets(entries: &[(String, Vec<u8>)]) -> (Vec<SheetRef>, usize) {
    let find = |suffix: &str| {
        entries
            .iter()
            .find(|(name, _)| norm_part(name).to_ascii_lowercase().ends_with(suffix))
            .and_then(|(_, bytes)| decode_xml_bytes(bytes))
    };
    let workbook = find("xl/workbook.xml").unwrap_or_default();
    let rels = find("xl/_rels/workbook.xml.rels").unwrap_or_default();
    let names = read_sheet_names(&workbook);
    let parts = sheet_part_names(&names, &read_sheet_rels(&rels));
    let mut found: Vec<SheetRef> = entries
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| is_worksheet(name))
        .map(|(entry, (name, _))| {
            let key = norm_part(name);
            SheetRef {
                name: parts
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| super::xlsx::file_name(name)),
                entry,
            }
        })
        .collect();
    found.sort_by_key(|sheet| {
        names
            .iter()
            .position(|(name, _)| *name == sheet.name)
            .unwrap_or(usize::MAX)
    });
    let tree = Tree::parse(&workbook);
    let active = tree
        .first("workbookView")
        .and_then(|view| tree.attr(view, "activeTab"))
        .and_then(|tab| tab.trim().parse::<usize>().ok())
        .and_then(|tab| names.get(tab))
        .and_then(|(name, _)| found.iter().position(|sheet| &sheet.name == name))
        .unwrap_or(0);
    (found, active)
}

/// Shared strings by index. Ruby (`rPh`) is not part of the value.
pub(crate) fn shared_strings(entries: &[(String, Vec<u8>)]) -> Vec<String> {
    let Some(xml) = entries
        .iter()
        .find(|(name, _)| super::xlsx::file_name(name) == "sharedstrings.xml")
        .and_then(|(_, bytes)| decode_xml_bytes(bytes))
    else {
        return Vec::new();
    };
    let tree = Tree::parse(&xml);
    let Some(root) = tree.first("sst") else {
        return Vec::new();
    };
    tree.children(root)
        .iter()
        .copied()
        .filter(|&item| tree.local(item) == "si")
        .map(|item| rich_text(&tree, item))
        .collect()
}

/// Text of an `<si>` or `<is>`, without ruby.
pub(crate) fn rich_text(tree: &Tree, element: usize) -> String {
    let mut out = String::new();
    for &child in tree.children(element) {
        match tree.local(child) {
            "t" => out.push_str(&tree.text(child)),
            "r" => {
                if let Some(text) = tree.child(child, "t") {
                    out.push_str(&tree.text(text));
                }
            }
            _ => {}
        }
    }
    out
}

pub(crate) fn column_name(mut column: u32) -> String {
    let mut out = Vec::new();
    while column > 0 {
        let rest = (column - 1) % 26;
        out.push(b'A' + rest as u8);
        column = (column - 1) / 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

pub(crate) fn coordinate(column: u32, row: u32) -> String {
    format!("{}{row}", column_name(column))
}

/// `B4` or `$B$4` as `(column, row)`.
pub(crate) fn parse_coordinate(text: &str) -> Option<(u32, u32)> {
    let cleaned: String = text
        .trim()
        .chars()
        .filter(|ch| *ch != '$')
        .collect::<String>()
        .to_ascii_uppercase();
    let letters = cleaned.chars().take_while(char::is_ascii_uppercase).count();
    if letters == 0 || letters > 3 || letters == cleaned.len() {
        return None;
    }
    let digits = &cleaned[letters..];
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let column = cleaned[..letters]
        .bytes()
        .fold(0u32, |total, byte| total * 26 + u32::from(byte - b'A' + 1));
    let row: u32 = digits.parse().ok()?;
    (column <= MAX_COLUMN && (1..=MAX_ROW).contains(&row)).then_some((column, row))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl Area {
    pub fn parse(text: &str) -> Option<Self> {
        let (first, last) = text.split_once(':').unwrap_or((text, text));
        let (left, top) = parse_coordinate(first)?;
        let (right, bottom) = parse_coordinate(last)?;
        Some(Self {
            left: left.min(right),
            top: top.min(bottom),
            right: left.max(right),
            bottom: top.max(bottom),
        })
    }

    pub fn contains(&self, column: u32, row: u32) -> bool {
        (self.left..=self.right).contains(&column) && (self.top..=self.bottom).contains(&row)
    }

    pub fn single(&self) -> bool {
        self.left == self.right && self.top == self.bottom
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Formula {
    pub text: String,
    /// `shared`, `array`, `dataTable`, or empty for a normal formula.
    pub kind: String,
    pub shared_index: Option<String>,
    pub area: Option<Area>,
}

pub(crate) struct GridCell {
    pub column: u32,
    pub element: usize,
}

pub(crate) struct GridRow {
    pub number: u32,
    pub element: usize,
    pub cells: Vec<GridCell>,
}

pub(crate) struct Grid<'a> {
    pub tree: Tree<'a>,
    pub sheet_data: Option<usize>,
    pub rows: Vec<GridRow>,
    pub merges: Vec<Area>,
}

impl<'a> Grid<'a> {
    pub fn parse(xml: &'a str) -> Self {
        let tree = Tree::parse(xml);
        let sheet_data = tree.first("sheetData");
        let mut rows = Vec::new();
        let mut row_number = 0u32;
        for &element in sheet_data.map(|data| tree.children(data)).unwrap_or(&[]) {
            if tree.local(element) != "row" {
                continue;
            }
            row_number = tree
                .attr(element, "r")
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(row_number + 1);
            let mut column = 0u32;
            let cells = tree
                .children(element)
                .iter()
                .copied()
                .filter(|&cell| tree.local(cell) == "c")
                .map(|cell| {
                    column = tree
                        .attr(cell, "r")
                        .and_then(|value| parse_coordinate(&value))
                        .map(|(column, _)| column)
                        .unwrap_or(column + 1);
                    GridCell {
                        column,
                        element: cell,
                    }
                })
                .collect();
            rows.push(GridRow {
                number: row_number,
                element,
                cells,
            });
        }
        let merges = (0..tree.nodes.len())
            .filter(|&index| tree.local(index) == "mergeCell")
            .filter_map(|index| tree.attr(index, "ref"))
            .filter_map(|area| Area::parse(&area))
            .collect();
        Self {
            tree,
            sheet_data,
            rows,
            merges,
        }
    }

    pub fn row(&self, number: u32) -> Option<&GridRow> {
        self.rows.iter().find(|row| row.number == number)
    }

    pub fn cell(&self, column: u32, row: u32) -> Option<usize> {
        self.row(row)?
            .cells
            .iter()
            .find(|cell| cell.column == column)
            .map(|cell| cell.element)
    }

    pub fn formula(&self, cell: usize) -> Option<Formula> {
        let element = self.tree.child(cell, "f")?;
        Some(Formula {
            text: self.tree.text(element),
            kind: self.tree.attr(element, "t").unwrap_or_default(),
            shared_index: self.tree.attr(element, "si"),
            area: self
                .tree
                .attr(element, "ref")
                .and_then(|area| Area::parse(&area)),
        })
    }

    /// The displayed value without formatting. Empty for a blank cell.
    pub fn value(&self, cell: usize, shared: &[String]) -> String {
        let kind = self.tree.attr(cell, "t").unwrap_or_default();
        if kind == "inlineStr" {
            return self
                .tree
                .child(cell, "is")
                .map(|item| rich_text(&self.tree, item))
                .unwrap_or_default();
        }
        let raw = self
            .tree
            .child(cell, "v")
            .map(|item| self.tree.text(item))
            .unwrap_or_default();
        match kind.as_str() {
            "s" => raw
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|index| shared.get(index).cloned())
                .unwrap_or_default(),
            "b" => match raw.trim() {
                "1" => "TRUE".into(),
                "0" => "FALSE".into(),
                _ => raw,
            },
            _ => raw,
        }
    }

    /// Cells holding a string, whether shared, inline, or a formula's text.
    pub fn is_text(&self, cell: usize) -> bool {
        matches!(
            self.tree.attr(cell, "t").as_deref(),
            Some("s" | "inlineStr" | "str")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_round_trip() {
        for (text, column, row) in [("A1", 1, 1), ("Z9", 26, 9), ("AA10", 27, 10)] {
            assert_eq!(parse_coordinate(text), Some((column, row)));
            assert_eq!(coordinate(column, row), text);
        }
        assert_eq!(parse_coordinate("$b$4"), Some((2, 4)));
        for bad in ["", "4", "B", "B0", "XFE1", "A1048577", "Ａ1", "A1B"] {
            assert_eq!(parse_coordinate(bad), None, "{bad}");
        }
    }
}
