//! Position edits in `word/document.xml`. Runs keep their formatting; only the
//! text inside them changes.

use super::targets::WordSpot;
use super::tree::{splice, Splice, Tree};
use super::word::{self, Block, Body, Fields, Inline, VMerge};
use super::xmlscan::escape_text;

pub(crate) struct Written {
    pub xml: String,
    pub count: usize,
    pub notes: Vec<String>,
}

pub(crate) fn apply_targets(xml: &str, targets: &[(WordSpot, &str)]) -> Result<Written, String> {
    let tree = Tree::parse(xml);
    let body = word::body(&tree).ok_or("本文のない .docx です。")?;
    let fields = Fields::scan(&tree);
    let mut splices = Vec::new();
    let mut taken: Vec<usize> = Vec::new();
    let mut notes = Vec::new();
    for &(spot, text) in targets {
        let writes = resolve(&tree, &fields, &body, spot, text, &mut notes)?;
        for (element, text, place) in writes {
            if taken.contains(&element) {
                return Err(format!(
                    "targets が同じ段落に重なっています（{place}）。1か所にまとめてください。"
                ));
            }
            taken.push(element);
            splices.extend(write_paragraph(&tree, &fields, element, &text, &place)?);
        }
    }
    Ok(Written {
        xml: splice(xml, splices),
        count: targets.len(),
        notes,
    })
}

/// The paragraphs one target writes, with the text for each.
fn resolve(
    tree: &Tree,
    fields: &Fields,
    body: &Body,
    spot: WordSpot,
    text: &str,
    notes: &mut Vec<String>,
) -> Result<Vec<(usize, String, String)>, String> {
    match spot {
        WordSpot::Paragraph(index) => {
            let element = body_paragraph(body, index)?;
            Ok(vec![(element, text.to_string(), format!("段落 P{index}"))])
        }
        WordSpot::Cell {
            table,
            row,
            column,
            line,
        } => {
            let cell = table_cell(tree, body, table, row, column)?;
            let place = format!("表{table} の R{row} C{column}");
            if line.is_none() {
                let writes = cell_writes(tree, fields, cell, text, &place)?;
                if writes.len() > 1 {
                    notes.push(format!(
                        "{place} は複数の段落があったため、まとめて書き換えました（1段落だけなら line を指定）。"
                    ));
                }
                return Ok(writes);
            }
            let paragraphs = cell_paragraphs(tree, cell, &place)?;
            let element = line
                .and_then(|line| paragraphs.get(line - 1).copied())
                .ok_or_else(|| format!("{place} の段落は {} 個です。", paragraphs.len()))?;
            Ok(vec![(element, text.to_string(), place)])
        }
    }
}

fn cell_paragraphs(tree: &Tree, cell: usize, place: &str) -> Result<Vec<usize>, String> {
    let paragraphs: Vec<usize> = word::blocks(tree, cell)
        .into_iter()
        .filter_map(|block| match block {
            Block::Paragraph(element) => Some(element),
            Block::Table(_) => None,
        })
        .collect();
    if paragraphs.is_empty() {
        return Err(format!("{place} に書き込める段落がありません。"));
    }
    Ok(paragraphs)
}

/// The whole cell's new text: the first filled paragraph gets it and the other
/// filled paragraphs are emptied.
pub(crate) fn cell_writes(
    tree: &Tree,
    fields: &Fields,
    cell: usize,
    text: &str,
    place: &str,
) -> Result<Vec<(usize, String, String)>, String> {
    let paragraphs = cell_paragraphs(tree, cell, place)?;
    let filled: Vec<usize> = paragraphs
        .iter()
        .copied()
        .filter(|&element| {
            !word::paragraph(tree, fields, element)
                .marked(tree, fields)
                .trim()
                .is_empty()
        })
        .collect();
    let first = filled.first().copied().unwrap_or(paragraphs[0]);
    let mut writes = vec![(first, text.to_string(), place.to_string())];
    for &other in filled.iter().skip(1) {
        writes.push((other, String::new(), place.to_string()));
    }
    Ok(writes)
}

pub(crate) fn body_paragraph(body: &Body, index: usize) -> Result<usize, String> {
    body.paragraphs.get(index - 1).copied().ok_or_else(|| {
        format!(
            "段落 P{index} はありません。本文の段落は P1〜P{} です。",
            body.paragraphs.len()
        )
    })
}

pub(crate) fn body_table(body: &Body, table: usize) -> Result<usize, String> {
    body.tables.get(table - 1).copied().ok_or_else(|| {
        if body.tables.is_empty() {
            "本文に表はありません。".to_string()
        } else {
            format!(
                "表{table} はありません。本文の表は {} 個です。",
                body.tables.len()
            )
        }
    })
}

fn table_cell(
    tree: &Tree,
    body: &Body,
    table: usize,
    row: usize,
    column: usize,
) -> Result<usize, String> {
    let rows = word::rows(tree, body_table(body, table)?);
    let found = rows.get(row - 1).ok_or_else(|| {
        format!(
            "表{table} に R{row} はありません。行は {} 行です。",
            rows.len()
        )
    })?;
    let cell = found
        .cells
        .iter()
        .find(|cell| (cell.column..cell.column + cell.span).contains(&column))
        .ok_or_else(|| format!("表{table} の R{row} に C{column} はありません。"))?;
    if cell.vmerge == VMerge::Continue {
        let start = rows[..row - 1]
            .iter()
            .enumerate()
            .rev()
            .find(|(_, above)| {
                above
                    .cells
                    .iter()
                    .any(|other| other.column == cell.column && other.vmerge == VMerge::Start)
            })
            .map(|(index, _)| index + 1);
        return Err(match start {
            Some(start) => format!(
                "表{table} の R{row} C{column} は上の行と縦に結合されています。R{start} を指定してください。"
            ),
            None => format!(
                "表{table} の R{row} C{column} は縦に結合された続きのセルです。開始の行を指定してください。"
            ),
        });
    }
    Ok(cell.element)
}

/// Replace a paragraph's visible text. The first run that had text keeps its
/// formatting; an empty paragraph gets one run with the paragraph mark's look.
pub(crate) fn write_paragraph(
    tree: &Tree,
    fields: &Fields,
    element: usize,
    text: &str,
    place: &str,
) -> Result<Vec<Splice>, String> {
    let found = word::paragraph(tree, fields, element);
    if found.has_formula {
        return Err(format!(
            "{place} には数式フィールドがあるため、位置指定では書き換えません。固定値にしてから書き換えるなら、同じ呼び出しで freeze_formulas: true も指定してください。"
        ));
    }
    if found.has_ruby {
        return Err(format!(
            "{place} にはふりがな（ルビ）があるため、位置指定では書き換えません。本文とふりがながずれないように、Word で直してください。"
        ));
    }
    if found.has_field {
        return Err(format!(
            "{place} にはフィールド（ページ番号や参照など）があるため、位置指定では書き換えません。replacements で文字を置き換えてください。"
        ));
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let slots: Vec<usize> = found
        .items
        .iter()
        .filter_map(|item| match *item {
            Inline::Text(index) => Some(index),
            _ => None,
        })
        .collect();
    if slots.is_empty() {
        return Ok(append_run(tree, element, &text));
    }
    let primary = slots
        .iter()
        .copied()
        .find(|&slot| !inside(tree, slot, element, "hyperlink"))
        .unwrap_or(slots[0]);
    let mut splices = Vec::new();
    for &slot in &slots {
        let node = tree.node(slot);
        let prefix = prefix_of(&node.qname);
        let next = if slot == primary {
            text_elements(prefix, &text)
        } else {
            format!("<{prefix}t></{prefix}t>")
        };
        splices.push(Splice {
            start: node.start,
            end: node.end,
            text: next,
        });
    }
    // Tabs and line breaks between the old pieces belong to the old wording.
    let first = tree.node(slots[0]).start;
    let last = tree.node(slots[slots.len() - 1]).start;
    for item in &found.items {
        let (Inline::Tab(index) | Inline::Break(index)) = *item else {
            continue;
        };
        let node = tree.node(index);
        let layout_break = matches!(tree.attr(index, "type").as_deref(), Some("page" | "column"));
        if node.start > first && node.start < last && !layout_break {
            splices.push(Splice {
                start: node.start,
                end: node.end,
                text: String::new(),
            });
        }
    }
    Ok(splices)
}

fn inside(tree: &Tree, element: usize, stop: usize, local: &str) -> bool {
    let mut at = tree.node(element).parent;
    while let Some(index) = at {
        if index == stop {
            return false;
        }
        if tree.local(index) == local {
            return true;
        }
        at = tree.node(index).parent;
    }
    false
}

fn prefix_of(qname: &str) -> &str {
    qname.find(':').map_or("", |at| &qname[..=at])
}

/// `w:t`, `w:br`, and `w:tab` for the text, keeping one `w:t` when empty.
fn text_elements(prefix: &str, text: &str) -> String {
    let mut out = String::new();
    for (line_index, line) in text.split('\n').enumerate() {
        if line_index > 0 {
            out.push_str(&format!("<{prefix}br/>"));
        }
        for (part_index, part) in line.split('\t').enumerate() {
            if part_index > 0 {
                out.push_str(&format!("<{prefix}tab/>"));
            }
            if !part.is_empty() {
                out.push_str(&format!(
                    "<{prefix}t xml:space=\"preserve\">{}</{prefix}t>",
                    escape_text(part)
                ));
            }
        }
    }
    if !out.contains(&format!("<{prefix}t ")) {
        out.push_str(&format!("<{prefix}t></{prefix}t>"));
    }
    out
}

fn append_run(tree: &Tree, element: usize, text: &str) -> Vec<Splice> {
    if text.is_empty() {
        return Vec::new();
    }
    let node = tree.node(element);
    let prefix = prefix_of(&node.qname);
    let run = format!(
        "<{prefix}r>{}{}</{prefix}r>",
        new_run_properties(tree, element),
        text_elements(prefix, text)
    );
    if node.self_closing {
        let open = tree
            .open_tag(element)
            .trim_end_matches('>')
            .trim_end_matches('/');
        return vec![Splice {
            start: node.start,
            end: node.end,
            text: format!("{open}>{run}</{}>", node.qname),
        }];
    }
    vec![Splice {
        start: node.close_start,
        end: node.close_start,
        text: run,
    }]
}

/// The paragraph mark's run properties without revision markers, else the
/// first run's properties.
fn new_run_properties(tree: &Tree, element: usize) -> String {
    let mark = tree
        .child(element, "pPr")
        .and_then(|properties| tree.child(properties, "rPr"));
    if let Some(mark) = mark {
        let kept: String = tree
            .children(mark)
            .iter()
            .filter(|&&child| {
                !matches!(
                    tree.local(child),
                    "ins" | "del" | "moveFrom" | "moveTo" | "rPrChange"
                )
            })
            .map(|&child| tree.outer(child))
            .collect();
        if !kept.is_empty() {
            let prefix = prefix_of(&tree.node(mark).qname);
            return format!("<{prefix}rPr>{kept}</{prefix}rPr>");
        }
    }
    tree.descendants(element)
        .find(|&index| tree.local(index) == "r" && word::is_word(tree, index))
        .and_then(|run| tree.child(run, "rPr"))
        .map(|properties| tree.outer(properties).to_string())
        .unwrap_or_default()
}
