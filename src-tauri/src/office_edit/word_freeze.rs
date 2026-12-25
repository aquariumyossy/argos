//! Word `=` fields: freezing them to their shown value, and noticing edits that
//! only touch that shown value.

use std::collections::HashSet;

use super::docx::is_word_story;
use super::tree::{splice, Splice, Tree};
use super::word::{is_word, Field, Fields, TextRole};
use super::xmlscan::decode_xml_bytes;
use super::EditRequest;

#[derive(Default)]
pub(crate) struct Frozen {
    pub count: usize,
    pub notes: Vec<String>,
}

/// Turn every `=` field into its shown text, keeping the run formatting. Other
/// fields, such as page numbers and references, stay fields.
pub(crate) fn freeze(entries: &mut [(String, Vec<u8>)]) -> Frozen {
    let mut frozen = Frozen::default();
    let (mut without_value, mut paged) = (0usize, 0usize);
    for (name, bytes) in entries.iter_mut() {
        if !is_word_story(name) {
            continue;
        }
        let Some(xml) = decode_xml_bytes(bytes) else {
            continue;
        };
        let tree = Tree::parse(&xml);
        let fields = Fields::scan(&tree);
        let mut removed = HashSet::new();
        let mut splices = Vec::new();
        for field in &fields.list {
            if !field.is_formula() || field.in_instruction || is_deleted(&tree, field.begin) {
                continue;
            }
            if !has_shown_value(&tree, field) {
                without_value += 1;
                continue;
            }
            if uses_page_number(&tree, &fields, field) {
                paged += 1;
                continue;
            }
            if field.simple {
                unwrap_simple(&tree, field.begin, &mut splices);
            } else {
                mark_field_marks(&tree, field, &mut removed);
            }
            frozen.count += 1;
        }
        remove_nodes(&tree, &removed, &mut splices);
        if !splices.is_empty() {
            *bytes = splice(&xml, splices).into_bytes();
        }
    }
    if without_value > 0 {
        frozen.notes.push(format!(
            "表示値のない数式 {without_value} 個は固定できないので残しました。"
        ));
    }
    if paged > 0 {
        frozen.notes.push(format!(
            "ページ番号を使う数式 {paged} 個はページごとに値が変わるので残しました。"
        ));
    }
    frozen
}

fn is_deleted(tree: &Tree, element: usize) -> bool {
    let mut at = tree.node(element).parent;
    while let Some(parent) = at {
        if matches!(tree.local(parent), "del" | "moveFrom") {
            return true;
        }
        at = tree.node(parent).parent;
    }
    false
}

fn has_shown_value(tree: &Tree, field: &Field) -> bool {
    let shown = |index: usize| tree.local(index) == "t" && !tree.text(index).is_empty();
    if field.simple {
        return tree.descendants(field.begin).any(shown);
    }
    let (Some(separate), Some(end)) = (field.separate, field.end) else {
        return false;
    };
    let (from, to) = (tree.node(separate).end, tree.node(end).start);
    (separate..end).any(|index| {
        let node = tree.node(index);
        node.start >= from && node.end <= to && shown(index)
    })
}

fn uses_page_number(tree: &Tree, fields: &Fields, field: &Field) -> bool {
    let (start, end) = field.range(tree);
    fields.list.iter().any(|other| {
        let at = tree.node(other.begin).start;
        at > start
            && at < end
            && other
                .instruction
                .split_whitespace()
                .next()
                .is_some_and(|word| {
                    ["PAGE", "NUMPAGES", "SECTIONPAGES", "SECTION"]
                        .iter()
                        .any(|page| word.eq_ignore_ascii_case(page))
                })
    })
}

/// Keep the runs inside `fldSimple`, drop the element around them.
fn unwrap_simple(tree: &Tree, element: usize, splices: &mut Vec<Splice>) {
    let node = tree.node(element);
    let empty = |start, end| Splice {
        start,
        end,
        text: String::new(),
    };
    splices.push(empty(node.start, node.open_end));
    splices.push(empty(node.close_start, node.end));
    for &child in tree.children(element) {
        if tree.local(child) == "fldData" {
            splices.push(empty(tree.node(child).start, tree.node(child).end));
        }
    }
}

/// `begin`, the instruction up to `separate`, and `end`. The result stays.
fn mark_field_marks(tree: &Tree, field: &Field, removed: &mut HashSet<usize>) {
    let (Some(separate), Some(end)) = (field.separate, field.end) else {
        return;
    };
    let from = tree.node(field.begin).start;
    let to = tree.node(separate).end;
    for index in 0..tree.nodes.len() {
        let node = tree.node(index);
        if node.start < from || node.end > to || !is_word(tree, index) {
            continue;
        }
        let in_run = node
            .parent
            .is_some_and(|parent| tree.local(parent) == "r" && is_word(tree, parent));
        if (in_run && tree.local(index) != "rPr") || tree.local(index) == "fldSimple" {
            removed.insert(index);
        }
    }
    removed.insert(end);
}

/// Remove the marked run content, and a whole run when nothing but `rPr` is left.
fn remove_nodes(tree: &Tree, removed: &HashSet<usize>, splices: &mut Vec<Splice>) {
    let mut gone = removed.clone();
    for &index in removed {
        let Some(run) = tree
            .node(index)
            .parent
            .filter(|&run| tree.local(run) == "r")
        else {
            continue;
        };
        if tree
            .children(run)
            .iter()
            .all(|child| tree.local(*child) == "rPr" || removed.contains(child))
        {
            gone.insert(run);
        }
    }
    splices.extend(gone.into_iter().map(|index| Splice {
        start: tree.node(index).start,
        end: tree.node(index).end,
        text: String::new(),
    }));
}

/// Notes for text edits that change what a `=` field shows but not the field.
pub(crate) fn result_edit_notes(entries: &[(String, Vec<u8>)], req: &EditRequest) -> Vec<String> {
    let mut finds: Vec<&str> = req
        .replacements
        .iter()
        .filter(|item| item.find != item.replace)
        .map(|item| item.find.as_str())
        .collect();
    let paragraphs: Vec<&str> = req
        .paragraphs
        .iter()
        .filter(|item| !item.keep_text)
        .map(|item| item.match_text.as_str())
        .collect();
    let mut hit: Vec<&str> = Vec::new();
    let mut rewritten: Vec<&str> = Vec::new();
    for (name, bytes) in entries {
        if finds.is_empty() && paragraphs.is_empty() || !is_word_story(name) {
            continue;
        }
        let Some(xml) = decode_xml_bytes(bytes) else {
            continue;
        };
        let tree = Tree::parse(&xml);
        let fields = Fields::scan(&tree);
        for paragraph in 0..tree.nodes.len() {
            if tree.local(paragraph) != "p" || !is_word(&tree, paragraph) {
                continue;
            }
            let mut text = String::new();
            let mut shown = Vec::new();
            for index in tree.descendants(paragraph) {
                if tree.local(index) != "t" || !is_word(&tree, index) {
                    continue;
                }
                let start = text.len();
                match fields.roles.get(&index) {
                    Some(TextRole::Instruction) => continue,
                    Some(TextRole::Result(field)) if fields.list[*field].is_formula() => {
                        text.push_str(&tree.text(index));
                        shown.push(start..text.len());
                    }
                    _ => text.push_str(&tree.text(index)),
                }
            }
            if shown.is_empty() {
                continue;
            }
            finds.retain(|find| {
                let overlaps = super::text::flex_spans(&text, find).iter().any(|span| {
                    shown
                        .iter()
                        .any(|range| span.start < range.end && span.end > range.start)
                });
                if overlaps {
                    hit.push(find);
                }
                !overlaps
            });
            rewritten.extend(
                paragraphs
                    .iter()
                    .filter(|find| super::text::contains_match(&text, find))
                    .copied(),
            );
        }
    }
    rewritten.dedup();
    let warning = |what: String| {
        format!(
            "注意: {what}は数式フィールドの表示値を含みます。数式は残るので、フィールドを更新すると元の値に戻ります。固定値にするには freeze_formulas: true を指定してください。"
        )
    };
    hit.into_iter()
        .map(|find| warning(format!("置換した「{find}」")))
        .chain(
            rewritten
                .into_iter()
                .map(|find| warning(format!("書き換えた段落「{find}」"))),
        )
        .collect()
}
