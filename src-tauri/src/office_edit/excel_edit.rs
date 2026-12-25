//! Cell-address edits. A written cell holds its own value (`inlineStr` for
//! text), so editing it never changes another cell that shared a string.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::cells::{self, Area, Formula, Grid, SheetRef};
use super::targets::{CellTarget, CellValue};
use super::tree::{splice, Splice, Tree};
use super::xlsx::{file_name, format_plain_number, normalize_number, rewrite_sheet_refs};
use super::xmlscan::{decode_xml_bytes, escape_attr, escape_text};

/// A target resolved to its worksheet before any sheet is renamed.
pub(crate) struct Placed {
    entry: usize,
    sheet: String,
    target: CellTarget,
}

pub(crate) struct Written {
    pub count: usize,
    pub notes: Vec<String>,
}

/// Match each target's sheet name. Without one, the workbook's only or active sheet.
pub(crate) fn resolve(
    entries: &[(String, Vec<u8>)],
    targets: &[&CellTarget],
) -> Result<Vec<Placed>, String> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let (sheets, active) = cells::sheets(entries);
    if sheets.is_empty() {
        return Err("セルのない .xlsx です。".into());
    }
    let mut seen = HashSet::new();
    let mut placed = Vec::new();
    for &target in targets {
        let sheet = sheet_named(&sheets, active, target.sheet.as_deref())?;
        if !seen.insert((sheet.entry, target.column, target.row)) {
            return Err(format!(
                "targets に シート「{}」の {} が2回あります。",
                sheet.name,
                cells::coordinate(target.column, target.row)
            ));
        }
        let mut target = target.clone();
        if let CellValue::Formula(body) = &mut target.value {
            let names: Vec<&str> = sheets.iter().map(|sheet| sheet.name.as_str()).collect();
            *body = crate::llm::create_office::normalize_formula_for(body, &names)?;
        }
        placed.push(Placed {
            entry: sheet.entry,
            sheet: sheet.name.clone(),
            target,
        });
    }
    Ok(placed)
}

fn sheet_named<'a>(
    sheets: &'a [SheetRef],
    active: usize,
    wanted: Option<&str>,
) -> Result<&'a SheetRef, String> {
    let Some(wanted) = wanted else {
        return Ok(&sheets[active.min(sheets.len() - 1)]);
    };
    sheets
        .iter()
        .find(|sheet| sheet.name == wanted)
        .or_else(|| {
            sheets
                .iter()
                .find(|sheet| sheet.name.eq_ignore_ascii_case(wanted))
        })
        .ok_or_else(|| {
            let names = sheets
                .iter()
                .map(|sheet| sheet.name.as_str())
                .collect::<Vec<_>>()
                .join("、");
            format!("シート「{wanted}」はありません（{names}）。")
        })
}

/// `renames` are this call's sheet renames, applied to new formulas too.
pub(crate) fn apply(
    entries: &mut Vec<(String, Vec<u8>)>,
    placed: &[Placed],
    renames: &[(String, String)],
) -> Result<Written, String> {
    let mut by_sheet: BTreeMap<usize, Vec<&Placed>> = BTreeMap::new();
    for item in placed {
        by_sheet.entry(item.entry).or_default().push(item);
    }
    let shared = cells::shared_strings(entries);
    let mut dropped = BTreeSet::new();
    let mut notes = Vec::new();
    let mut removed_formula = false;
    for (entry, items) in by_sheet {
        let xml = decode_xml_bytes(&entries[entry].1)
            .ok_or_else(|| "シートを文字列として読めません。".to_string())?;
        let mut sheet = SheetWrite {
            shared: &shared,
            renames,
            dropped: &mut dropped,
            notes: &mut notes,
            removed_formula: &mut removed_formula,
        };
        let next = sheet.write(&xml, &items)?;
        entries[entry].1 = next.into_bytes();
    }
    blank_unused_strings(entries, &dropped);
    if removed_formula {
        drop_calc_chain(entries);
    }
    Ok(Written {
        count: placed.len(),
        notes,
    })
}

struct SheetWrite<'a> {
    shared: &'a [String],
    renames: &'a [(String, String)],
    /// Shared-string indexes whose cell was overwritten.
    dropped: &'a mut BTreeSet<usize>,
    notes: &'a mut Vec<String>,
    removed_formula: &'a mut bool,
}

impl SheetWrite<'_> {
    fn write(&mut self, xml: &str, items: &[&Placed]) -> Result<String, String> {
        let grid = Grid::parse(xml);
        let tree = &grid.tree;
        let Some(sheet_data) = grid.sheet_data else {
            return Err("セルのないシートです。".into());
        };
        let unaddressed = grid.rows.iter().any(|row| {
            tree.attr(row.element, "r").is_none()
                || row
                    .cells
                    .iter()
                    .any(|cell| tree.attr(cell.element, "r").is_none())
        });
        if unaddressed {
            return Err(
                "番地の書かれていないセルがあるシートは、位置指定で編集できません。".into(),
            );
        }
        let prefix = tree
            .node(sheet_data)
            .qname
            .strip_suffix("sheetData")
            .unwrap_or("")
            .to_string();
        let mut wanted: BTreeMap<u32, BTreeMap<u32, &Placed>> = BTreeMap::new();
        let positions: HashSet<(u32, u32)> = items
            .iter()
            .map(|item| (item.target.column, item.target.row))
            .collect();
        for &item in items {
            check_target(&grid, item, &positions)?;
            wanted
                .entry(item.target.row)
                .or_default()
                .insert(item.target.column, item);
        }
        let mut splices = Vec::new();
        let mut new_rows: Vec<(u32, String)> = Vec::new();
        for (&number, columns) in &wanted {
            let row = grid.row(number);
            let mut appended = String::new();
            for (&column, item) in columns {
                let existing = grid.cell(column, number);
                let style = match existing {
                    Some(cell) => tree.attr(cell, "s"),
                    None => inherited_style(tree, row.map(|row| row.element), column),
                };
                if let Some(cell) = existing {
                    if tree.attr(cell, "t").as_deref() == Some("s") {
                        if let Some(index) = tree
                            .child(cell, "v")
                            .and_then(|value| tree.text(value).trim().parse().ok())
                        {
                            self.dropped.insert(index);
                        }
                    }
                }
                if let Some(formula) = existing.and_then(|cell| grid.formula(cell)) {
                    let label = formula_label(&grid, &formula);
                    let place = location(item);
                    if let CellValue::Formula(body) = &item.target.value {
                        self.notes.push(format!(
                            "{place} の計算式 {label} を ={body} に置き換えました。"
                        ));
                    } else {
                        self.notes
                            .push(format!("{place} の計算式 {label} を値に置き換えました。"));
                        *self.removed_formula = true;
                    }
                }
                let written = self.cell_xml(&grid, &prefix, item, existing, style);
                match (existing, row) {
                    (Some(cell), _) => {
                        let node = tree.node(cell);
                        splices.push(Splice {
                            start: node.start,
                            end: node.end,
                            text: written,
                        });
                    }
                    (None, Some(row)) if !tree.node(row.element).self_closing => {
                        let at = row
                            .cells
                            .iter()
                            .find(|cell| cell.column > column)
                            .map(|cell| tree.node(cell.element).start)
                            .unwrap_or(tree.node(row.element).close_start);
                        splices.push(Splice {
                            start: at,
                            end: at,
                            text: written,
                        });
                    }
                    _ => appended.push_str(&written),
                }
            }
            match row {
                Some(row) if !appended.is_empty() => {
                    let node = tree.node(row.element);
                    let open = tree
                        .open_tag(row.element)
                        .trim_end_matches('>')
                        .trim_end_matches('/');
                    splices.push(Splice {
                        start: node.start,
                        end: node.end,
                        text: format!("{open}>{appended}</{}>", node.qname),
                    });
                }
                None => new_rows.push((
                    number,
                    format!("<{prefix}row r=\"{number}\">{appended}</{prefix}row>"),
                )),
                _ => {}
            }
        }
        let data = tree.node(sheet_data);
        if data.self_closing {
            let rows: String = new_rows.into_iter().map(|(_, row)| row).collect();
            if !rows.is_empty() {
                splices.push(Splice {
                    start: data.start,
                    end: data.end,
                    text: format!("<{}>{rows}</{}>", data.qname, data.qname),
                });
            }
        } else {
            for (number, row) in new_rows {
                let at = grid
                    .rows
                    .iter()
                    .find(|other| other.number > number)
                    .map(|other| tree.node(other.element).start)
                    .unwrap_or(data.close_start);
                splices.push(Splice {
                    start: at,
                    end: at,
                    text: row,
                });
            }
        }
        widen_dimension(tree, items, &mut splices);
        Ok(splice(xml, splices))
    }
}

fn location(item: &Placed) -> String {
    format!(
        "シート「{}」セル {}",
        item.sheet,
        cells::coordinate(item.target.column, item.target.row)
    )
}

fn check_target(grid: &Grid, item: &Placed, positions: &HashSet<(u32, u32)>) -> Result<(), String> {
    let (column, row) = (item.target.column, item.target.row);
    let place = location(item);
    if let Some(area) = grid
        .merges
        .iter()
        .find(|area| area.contains(column, row) && (area.left, area.top) != (column, row))
    {
        return Err(format!(
            "{place} は結合セル {}:{} の一部です。左上の {} を指定してください。",
            cells::coordinate(area.left, area.top),
            cells::coordinate(area.right, area.bottom),
            cells::coordinate(area.left, area.top)
        ));
    }
    let spans =
        |area: &Option<Area>| area.is_some_and(|area| !area.single() && area.contains(column, row));
    let in_array = grid.rows.iter().flat_map(|row| &row.cells).any(|cell| {
        grid.formula(cell.element).is_some_and(|formula| {
            matches!(formula.kind.as_str(), "array" | "dataTable") && spans(&formula.area)
        })
    });
    if in_array {
        return Err(format!(
            "{place} は配列数式かデータテーブルの範囲なので、書き換えられません。"
        ));
    }
    let Some(formula) = grid.cell(column, row).and_then(|cell| grid.formula(cell)) else {
        return Ok(());
    };
    if !item.target.replace_formula {
        return Err(format!(
            "{place} は計算式のセルです（{}）。置き換えるときは targets のその要素に replace_formula: true を付けてください。",
            formula_label(grid, &formula)
        ));
    }
    if formula.kind == "shared" && formula.area.is_some() {
        let left_behind = grid.rows.iter().any(|other| {
            other.cells.iter().any(|cell| {
                (cell.column, other.number) != (column, row)
                    && !positions.contains(&(cell.column, other.number))
                    && grid.formula(cell.element).is_some_and(|dependent| {
                        dependent.kind == "shared" && dependent.shared_index == formula.shared_index
                    })
            })
        });
        if left_behind {
            let range = formula.area.map(|area| {
                format!(
                    "{}:{}",
                    cells::coordinate(area.left, area.top),
                    cells::coordinate(area.right, area.bottom)
                )
            });
            return Err(format!(
                "{place} は共有数式（{}）の元のセルです。範囲のほかのセルも同じ呼び出しで置き換えてください。",
                range.unwrap_or_default()
            ));
        }
    }
    Ok(())
}

/// `=A1*2`, or the master's formula for a cell that only points at it.
fn formula_label(grid: &Grid, formula: &Formula) -> String {
    if !formula.text.is_empty() {
        return format!("={}", formula.text);
    }
    grid.rows
        .iter()
        .flat_map(|row| &row.cells)
        .filter_map(|cell| grid.formula(cell.element))
        .find(|master| !master.text.is_empty() && master.shared_index == formula.shared_index)
        .map(|master| format!("={} の共有数式", master.text))
        .unwrap_or_else(|| "共有数式".into())
}

/// The row's own format, else the column's, so a new cell looks like its place.
fn inherited_style(tree: &Tree, row: Option<usize>, column: u32) -> Option<String> {
    let from_row = row
        .filter(|&row| {
            matches!(
                tree.attr(row, "customFormat").as_deref(),
                Some("1" | "true")
            )
        })
        .and_then(|row| tree.attr(row, "s"));
    from_row.or_else(|| {
        (0..tree.nodes.len())
            .filter(|&index| tree.local(index) == "col")
            .find(|&index| {
                let bound = |name: &str| tree.attr(index, name)?.parse::<u32>().ok();
                matches!((bound("min"), bound("max")), (Some(min), Some(max)) if (min..=max).contains(&column))
            })
            .and_then(|index| tree.attr(index, "style"))
    })
}

impl SheetWrite<'_> {
    fn cell_xml(
        &mut self,
        grid: &Grid,
        prefix: &str,
        item: &Placed,
        existing: Option<usize>,
        style: Option<String>,
    ) -> String {
        let mut attrs = format!(
            " r=\"{}\"",
            cells::coordinate(item.target.column, item.target.row)
        );
        if let Some(style) = style {
            attrs.push_str(&format!(" s=\"{}\"", escape_attr(&style)));
        }
        let numeric =
            |value: &str| format!("<{prefix}c{attrs}><{prefix}v>{value}</{prefix}v></{prefix}c>");
        match &item.target.value {
            CellValue::Number(number) => numeric(number),
            CellValue::Bool(flag) => format!(
                "<{prefix}c{attrs} t=\"b\"><{prefix}v>{}</{prefix}v></{prefix}c>",
                u8::from(*flag)
            ),
            CellValue::Formula(body) => format!(
                "<{prefix}c{attrs}><{prefix}f>{}</{prefix}f></{prefix}c>",
                escape_text(&rewrite_sheet_refs(body, self.renames))
            ),
            CellValue::Text(text) if text.is_empty() => format!("<{prefix}c{attrs}/>"),
            CellValue::Text(text) => {
                let was_number = existing.is_some_and(|cell| {
                    matches!(grid.tree.attr(cell, "t").as_deref(), None | Some("n"))
                        && !grid.value(cell, self.shared).is_empty()
                });
                let was_empty =
                    existing.is_none_or(|cell| grid.value(cell, self.shared).is_empty());
                let parsed = normalize_number(text);
                if was_number {
                    if let Some(value) = parsed {
                        return numeric(&format_plain_number(value));
                    }
                    self.notes.push(format!(
                        "{} は数値のセルでしたが、文字を書きました。",
                        location(item)
                    ));
                } else if was_empty
                    && parsed.is_some_and(|value| format_plain_number(value) == *text)
                {
                    return numeric(text);
                }
                format!(
                "<{prefix}c{attrs} t=\"inlineStr\"><{prefix}is><{prefix}t xml:space=\"preserve\">{}</{prefix}t></{prefix}is></{prefix}c>",
                escape_text(&text.replace("\r\n", "\n"))
            )
            }
        }
    }
}

/// The calculation chain lists formula cells; a listed cell that no longer
/// holds one makes Excel offer to repair the file. Excel rebuilds it.
fn drop_calc_chain(entries: &mut Vec<(String, Vec<u8>)>) {
    entries.retain(|(name, _)| file_name(name) != "calcchain.xml");
    for (name, bytes) in entries.iter_mut() {
        let (element, attr) = match file_name(name).as_str() {
            "workbook.xml.rels" => ("Relationship", "Target"),
            "[content_types].xml" => ("Override", "PartName"),
            _ => continue,
        };
        let Some(xml) = decode_xml_bytes(bytes) else {
            continue;
        };
        let tree = Tree::parse(&xml);
        let splices: Vec<Splice> = (0..tree.nodes.len())
            .filter(|&index| tree.local(index) == element)
            .filter(|&index| {
                tree.attr(index, attr)
                    .is_some_and(|part| file_name(&part) == "calcchain.xml")
            })
            .map(|index| Splice {
                start: tree.node(index).start,
                end: tree.node(index).end,
                text: String::new(),
            })
            .collect();
        if !splices.is_empty() {
            *bytes = splice(&xml, splices).into_bytes();
        }
    }
}

fn widen_dimension(tree: &Tree, items: &[&Placed], splices: &mut Vec<Splice>) {
    let Some(dimension) = tree.first("dimension") else {
        return;
    };
    let Some(area) = tree
        .attr(dimension, "ref")
        .and_then(|area| Area::parse(&area))
    else {
        return;
    };
    let mut wide = area;
    for item in items {
        wide.left = wide.left.min(item.target.column);
        wide.right = wide.right.max(item.target.column);
        wide.top = wide.top.min(item.target.row);
        wide.bottom = wide.bottom.max(item.target.row);
    }
    if wide == area {
        return;
    }
    let node = tree.node(dimension);
    splices.push(Splice {
        start: node.start,
        end: node.end,
        text: format!(
            "<{} ref=\"{}:{}\"/>",
            node.qname,
            cells::coordinate(wide.left, wide.top),
            cells::coordinate(wide.right, wide.bottom)
        ),
    });
}

/// A shared string no cell points at any more would still carry the old text in
/// the file. Empty it in place; removing it would shift later indexes.
fn blank_unused_strings(entries: &mut [(String, Vec<u8>)], dropped: &BTreeSet<usize>) {
    if dropped.is_empty() {
        return;
    }
    let (sheets, _) = cells::sheets(entries);
    let mut used = HashSet::new();
    for sheet in sheets {
        let Some(xml) = decode_xml_bytes(&entries[sheet.entry].1) else {
            return;
        };
        let grid = Grid::parse(&xml);
        for cell in grid.rows.iter().flat_map(|row| &row.cells) {
            if grid.tree.attr(cell.element, "t").as_deref() == Some("s") {
                if let Some(index) = grid
                    .tree
                    .child(cell.element, "v")
                    .and_then(|value| grid.tree.text(value).trim().parse::<usize>().ok())
                {
                    used.insert(index);
                }
            }
        }
    }
    let Some(entry) = entries
        .iter()
        .position(|(name, _)| file_name(name) == "sharedstrings.xml")
    else {
        return;
    };
    let Some(xml) = decode_xml_bytes(&entries[entry].1) else {
        return;
    };
    let tree = Tree::parse(&xml);
    let Some(root) = tree.first("sst") else {
        return;
    };
    let splices = tree
        .children(root)
        .iter()
        .copied()
        .filter(|&item| tree.local(item) == "si")
        .enumerate()
        .filter(|(index, _)| dropped.contains(index) && !used.contains(index))
        .map(|(_, item)| {
            let node = tree.node(item);
            let prefix = node.qname.strip_suffix("si").unwrap_or("");
            Splice {
                start: node.start,
                end: node.end,
                text: format!("<{prefix}si><{prefix}t/></{prefix}si>"),
            }
        })
        .collect();
    entries[entry].1 = splice(&xml, splices).into_bytes();
}
