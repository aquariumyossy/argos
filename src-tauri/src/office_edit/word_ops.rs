//! `operations`: clone or delete one body paragraph or table row, such as an
//! invoice line. Positions refer to the document before any operation.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value};

use super::targets::{self, WordSpot};
use super::tree::{splice, Splice, Tree};
use super::word::{self, Block, Fields, VMerge};
use super::word_edit;

const MAX_OPERATIONS: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpPlace {
    Paragraph(usize),
    Row { table: usize, row: usize },
}

#[derive(Debug, Clone)]
pub(crate) struct Operation {
    delete: bool,
    place: OpPlace,
    /// Text for each cell of a cloned row, or the cloned paragraph. `None` keeps it.
    texts: Vec<Option<String>>,
}

#[derive(Default)]
pub(crate) struct Written {
    pub cloned: usize,
    pub deleted: usize,
    pub notes: Vec<String>,
}

pub(crate) fn parse(args: &Value) -> Result<Vec<Operation>, String> {
    let items = super::value_list(args.get("operations"));
    if items.len() > MAX_OPERATIONS {
        return Err(format!(
            "operations は1回の呼び出しで {MAX_OPERATIONS} 件までです。"
        ));
    }
    if items.is_empty()
        && args
            .get("operations")
            .is_some_and(|value| !targets::is_blank(value))
    {
        return Err(
            "operations は {op, table, row} や {op, index} の配列で指定してください。".into(),
        );
    }
    items.iter().map(parse_one).collect()
}

fn parse_one(item: &Value) -> Result<Operation, String> {
    let item = item
        .as_object()
        .ok_or("operations の各要素はオブジェクトにしてください。")?;
    let delete = match item
        .get("op")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
    {
        "clone" | "duplicate" | "copy" => false,
        "delete" | "remove" => true,
        other => {
            return Err(format!(
                "operations の op は clone か delete です（「{other}」は使えません）。"
            ))
        }
    };
    let index = targets::position(item, "index")?;
    let table = targets::position(item, "table")?;
    let row = targets::position(item, "row")?;
    if item.get("column").is_some_and(|value| !value.is_null()) {
        return Err("operations は行か段落の単位です。column は指定できません。".into());
    }
    let place = match (index, table, row) {
        (Some(index), None, None) => OpPlace::Paragraph(index),
        (None, Some(table), Some(row)) => OpPlace::Row { table, row },
        _ => return Err(
            "operations の位置は index（段落）だけか、table と row（表の行）で指定してください。"
                .into(),
        ),
    };
    let texts = clone_texts(item, place)?;
    if delete && !texts.is_empty() {
        return Err("delete には text を指定できません。".into());
    }
    Ok(Operation {
        delete,
        place,
        texts,
    })
}

fn clone_texts(item: &Map<String, Value>, place: OpPlace) -> Result<Vec<Option<String>>, String> {
    let one = targets::written_text(item, &["text"]);
    let many = match item.get("texts") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|value| match value {
                Value::Null => Ok(None),
                Value::String(text) => Ok(Some(text.clone())),
                Value::Number(number) => Ok(Some(number.to_string())),
                _ => Err("texts には文字列か null を並べてください。".to_string()),
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("texts は左の列からの配列で指定してください。".into()),
    };
    let texts = match (one, place) {
        (None, _) => many,
        (Some(text), OpPlace::Paragraph(_)) if many.is_empty() => vec![Some(text)],
        (Some(_), OpPlace::Paragraph(_)) => {
            return Err("段落の複製は text か texts のどちらかにしてください。".into())
        }
        (Some(_), OpPlace::Row { .. }) => {
            return Err("行の複製の文字は texts（左の列からの配列）で指定してください。".into())
        }
    };
    if matches!(place, OpPlace::Paragraph(_)) && texts.len() > 1 {
        return Err("段落の複製の文字は1つです。".into());
    }
    if texts
        .iter()
        .flatten()
        .any(|text| text.chars().count() > super::MAX_PARAGRAPH_CHARS)
    {
        return Err("operations の文字が長すぎます。".into());
    }
    Ok(texts)
}

fn place_name(place: OpPlace) -> String {
    match place {
        OpPlace::Paragraph(index) => format!("段落 P{index}"),
        OpPlace::Row { table, row } => format!("表{table} の R{row}"),
    }
}

/// `targets` positions are refused on anything this call also deletes.
pub(crate) fn check_targets(
    operations: &[Operation],
    targets: &[(WordSpot, &str)],
) -> Result<(), String> {
    for operation in operations.iter().filter(|operation| operation.delete) {
        let written = targets
            .iter()
            .any(|(spot, _)| match (operation.place, *spot) {
                (OpPlace::Paragraph(index), WordSpot::Paragraph(other)) => index == other,
                (
                    OpPlace::Row { table, row },
                    WordSpot::Cell {
                        table: other_table,
                        row: other_row,
                        ..
                    },
                ) => (table, row) == (other_table, other_row),
                _ => false,
            });
        if written {
            return Err(format!(
                "{} は targets で書き換えながら削除できません。",
                place_name(operation.place)
            ));
        }
    }
    Ok(())
}

pub(crate) fn apply(xml: &str, operations: &[Operation]) -> Result<(String, Written), String> {
    let tree = Tree::parse(xml);
    let body = word::body(&tree).ok_or("本文のない .docx です。")?;
    let fields = Fields::scan(&tree);
    let mut written = Written::default();
    // Element → (delete, clones to insert after it).
    let mut plan: BTreeMap<usize, (bool, String)> = BTreeMap::new();
    let mut deleted_rows: HashMap<usize, (usize, usize)> = HashMap::new();
    for operation in operations {
        let name = place_name(operation.place);
        let (element, cells) = match operation.place {
            OpPlace::Paragraph(index) => (word_edit::body_paragraph(&body, index)?, None),
            OpPlace::Row { table, row } => {
                let element = word_edit::body_table(&body, table)?;
                let rows = word::rows(&tree, element);
                let found = rows.get(row - 1).ok_or_else(|| {
                    format!(
                        "表{table} に R{row} はありません。行は {} 行です。",
                        rows.len()
                    )
                })?;
                if operation.delete {
                    deleted_rows.entry(table).or_insert((0, rows.len())).0 += 1;
                }
                let merged = found
                    .cells
                    .iter()
                    .any(|cell| cell.span > 1 || cell.vmerge != VMerge::No)
                    || tree.has_descendant(found.element, &["hMerge"]);
                if merged {
                    return Err(format!(
                        "{name} は結合セルを含むので、行の{}はできません。",
                        verb(operation.delete)
                    ));
                }
                (found.element, Some(found.cells.len()))
            }
        };
        check_element(&tree, &fields, element, operation.delete, &name)?;
        let entry = plan.entry(element).or_default();
        if operation.delete {
            if entry.0 || !entry.1.is_empty() {
                return Err(format!("{name} への削除がほかの操作と重なっています。"));
            }
            entry.0 = true;
            written.deleted += 1;
        } else {
            if entry.0 {
                return Err(format!("{name} への削除がほかの操作と重なっています。"));
            }
            if let Some(cells) = cells {
                if operation.texts.len() > cells {
                    return Err(format!(
                        "{name} のセルは {cells} 個ですが、texts が {} 個あります。",
                        operation.texts.len()
                    ));
                }
            }
            if tree.has_descendant(element, &["fldSimple", "fldChar"])
                && fields.list.iter().any(|field| {
                    let (start, end) = field.range(&tree);
                    field.is_formula()
                        && start >= tree.node(element).start
                        && end <= tree.node(element).end
                })
            {
                written.notes.push(format!(
                    "{name} の複製に数式フィールドがあります。参照先は元のままなので、値を確かめてください。"
                ));
            }
            entry.1.push_str(&clone_of(
                &tree,
                element,
                cells.is_some(),
                operation,
                &name,
            )?);
            written.cloned += 1;
        }
    }
    for (table, (gone, total)) in deleted_rows {
        if gone >= total {
            return Err(format!("表{table} のすべての行は削除できません。"));
        }
    }
    check_blocks(&body.blocks, &plan)?;
    let mut splices = Vec::new();
    for (element, (delete, clones)) in plan {
        let node = tree.node(element);
        if delete {
            splices.push(Splice {
                start: node.start,
                end: node.end,
                text: unpaired_markers(&tree, element),
            });
        } else {
            splices.push(Splice {
                start: node.end,
                end: node.end,
                text: clones,
            });
        }
    }
    Ok((splice(xml, splices), written))
}

fn verb(delete: bool) -> &'static str {
    if delete {
        "削除"
    } else {
        "複製"
    }
}

const TRACKED: &[&str] = &[
    "ins",
    "del",
    "moveFrom",
    "moveTo",
    "moveFromRangeStart",
    "moveFromRangeEnd",
    "moveToRangeStart",
    "moveToRangeEnd",
    "cellIns",
    "cellDel",
    "cellMerge",
    "rPrChange",
    "pPrChange",
    "trPrChange",
    "tcPrChange",
    "tblPrExChange",
    "numberingChange",
];

fn check_element(
    tree: &Tree,
    fields: &Fields,
    element: usize,
    delete: bool,
    name: &str,
) -> Result<(), String> {
    let verb = verb(delete);
    if fields.crosses(tree, element) {
        return Err(format!(
            "{name} は複数の段落や行にまたがるフィールドの一部なので、{verb}できません。"
        ));
    }
    let mut wrapped = false;
    let mut at = tree.node(element).parent;
    while let Some(parent) = at {
        wrapped |= TRACKED.contains(&tree.local(parent));
        at = tree.node(parent).parent;
    }
    if wrapped || tree.has_descendant(element, TRACKED) {
        return Err(format!(
            "{name} には変更履歴があるので、{verb}できません。変更履歴を反映してから指定してください。"
        ));
    }
    if tree.has_descendant(element, &["sectPr"]) {
        return Err(format!(
            "{name} はセクション区切りを含むので、{verb}できません。"
        ));
    }
    if tree.has_descendant(element, &["footnoteReference", "endnoteReference"]) {
        return Err(format!("{name} には脚注があるので、{verb}できません。"));
    }
    if delete {
        if tree.has_descendant(
            element,
            &["commentRangeStart", "commentRangeEnd", "commentReference"],
        ) {
            return Err(format!("{name} にはコメントがあるので、削除できません。"));
        }
    } else if tree.has_descendant(element, &["drawing", "pict", "object", "AlternateContent"]) {
        return Err(format!("{name} には図や図形があるので、複製できません。"));
    }
    Ok(())
}

/// Deleting must leave a paragraph in the body, keep two tables apart, and keep
/// a paragraph after a closing table.
fn check_blocks(blocks: &[Block], plan: &BTreeMap<usize, (bool, String)>) -> Result<(), String> {
    let deleted = |block: &Block| matches!(block, Block::Paragraph(p) if plan.get(p).is_some_and(|item| item.0));
    if !blocks.iter().any(|block| deleted(block)) {
        return Ok(());
    }
    let kept: Vec<(usize, &Block)> = blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| !deleted(block))
        .collect();
    if !kept
        .iter()
        .any(|(_, block)| matches!(block, Block::Paragraph(_)))
    {
        return Err("本文の段落をすべて削除することはできません。".into());
    }
    let joins_tables = kept.windows(2).any(|pair| {
        pair[1].0 > pair[0].0 + 1
            && matches!(pair[0].1, Block::Table(_))
            && matches!(pair[1].1, Block::Table(_))
    });
    if joins_tables {
        return Err("2つの表の間の段落は、表がつながるので削除できません。".into());
    }
    let ends_in_table = kept
        .last()
        .is_some_and(|(at, block)| *at + 1 < blocks.len() && matches!(block, Block::Table(_)));
    if ends_in_table {
        return Err("表の直後の最後の段落は削除できません。".into());
    }
    Ok(())
}

/// Bookmark and permission markers whose partner stays in the document.
fn unpaired_markers(tree: &Tree, element: usize) -> String {
    let kind = |index: usize| match tree.local(index) {
        "bookmarkStart" | "bookmarkEnd" => Some("bookmark"),
        "permStart" | "permEnd" => Some("perm"),
        _ => None,
    };
    let markers: Vec<usize> = tree
        .descendants(element)
        .filter(|&index| kind(index).is_some())
        .collect();
    let mut seen: HashMap<(&str, String), usize> = HashMap::new();
    for &index in &markers {
        let key = (
            kind(index).unwrap_or_default(),
            tree.attr(index, "id").unwrap_or_default(),
        );
        *seen.entry(key).or_default() += 1;
    }
    markers
        .into_iter()
        .filter(|&index| {
            let key = (
                kind(index).unwrap_or_default(),
                tree.attr(index, "id").unwrap_or_default(),
            );
            seen.get(&key) == Some(&1)
        })
        .map(|index| tree.outer(index))
        .collect()
}

/// A copy of the element without ids that must stay unique, then the new text.
fn clone_of(
    tree: &Tree,
    element: usize,
    is_row: bool,
    operation: &Operation,
    name: &str,
) -> Result<String, String> {
    let copy = without_unique_ids(tree.outer(element));
    if operation.texts.iter().all(Option::is_none) {
        return Ok(copy);
    }
    // A row is wrapped so its cells are found the same way as in a table.
    let prefix = tree
        .node(element)
        .qname
        .rfind(':')
        .map_or("", |at| &tree.node(element).qname[..=at]);
    let (open, close) = if is_row {
        (format!("<{prefix}tbl>"), format!("</{prefix}tbl>"))
    } else {
        (String::new(), String::new())
    };
    let wrapped = format!("{open}{copy}{close}");
    let fragment = Tree::parse(&wrapped);
    let fields = Fields::scan(&fragment);
    let place = format!("複製した{name}");
    let mut writes: Vec<(usize, String, String)> = Vec::new();
    if is_row {
        let rows = word::rows(&fragment, 0);
        let cells = rows.first().map(|row| row.cells.as_slice()).unwrap_or(&[]);
        for (cell, text) in cells.iter().zip(&operation.texts) {
            let Some(text) = text else {
                continue;
            };
            let column = cell.column;
            writes.extend(word_edit::cell_writes(
                &fragment,
                &fields,
                cell.element,
                text,
                &format!("{place} C{column}"),
            )?);
        }
    } else if let Some(text) = operation.texts.first().and_then(Option::as_ref) {
        writes.push((0, text.clone(), place));
    }
    let mut splices = Vec::new();
    for (target, text, place) in writes {
        splices.extend(word_edit::write_paragraph(
            &fragment, &fields, target, &text, &place,
        )?);
    }
    let next = splice(&wrapped, splices);
    Ok(next[open.len()..next.len() - close.len()].to_string())
}

fn without_unique_ids(xml: &str) -> String {
    let tree = Tree::parse(xml);
    let mut splices = Vec::new();
    let mut dropped = HashSet::new();
    for index in 0..tree.nodes.len() {
        let node = tree.node(index);
        let marker = matches!(
            tree.local(index),
            "bookmarkStart"
                | "bookmarkEnd"
                | "commentRangeStart"
                | "commentRangeEnd"
                | "permStart"
                | "permEnd"
        );
        let comment_run =
            tree.local(index) == "r" && tree.has_descendant(index, &["commentReference"]);
        let control_id = tree.local(index) == "id"
            && node
                .parent
                .is_some_and(|parent| tree.local(parent) == "sdtPr");
        if marker || comment_run || control_id {
            dropped.insert(index);
            splices.push(Splice {
                start: node.start,
                end: node.end,
                text: String::new(),
            });
        }
    }
    for index in 0..tree.nodes.len() {
        if dropped.contains(&index) || !matches!(tree.local(index), "p" | "tr") {
            continue;
        }
        let open = tree.open_tag(index);
        let cleaned = strip_attr(&strip_attr(open, "paraId"), "textId");
        if cleaned != open {
            let start = tree.node(index).start;
            splices.push(Splice {
                start,
                end: start + open.len(),
                text: cleaned,
            });
        }
    }
    splice(xml, splices)
}

/// Remove one attribute, whatever its prefix, from an opening tag.
fn strip_attr(tag: &str, local: &str) -> String {
    let needle = format!(":{local}=");
    let Some(found) = tag.find(&needle) else {
        return tag.to_string();
    };
    let Some(start) = tag[..found].rfind(char::is_whitespace) else {
        return tag.to_string();
    };
    let value = found + needle.len();
    let Some(quote) = tag[value..].chars().next() else {
        return tag.to_string();
    };
    let Some(end) = tag[value + 1..].find(quote) else {
        return tag.to_string();
    };
    format!("{}{}", &tag[..start], &tag[value + 1 + end + 1..])
}
