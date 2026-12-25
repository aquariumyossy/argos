//! Word structure that position edits and the outline share: body paragraphs,
//! table grid positions, and fields. Positions count every body paragraph and
//! table, empty ones included, so an empty slot can be addressed.

use std::collections::HashMap;

use super::tree::Tree;

/// `m:t` and `a:t` share local names with Word text but are not Word runs.
pub(crate) fn is_word(tree: &Tree, index: usize) -> bool {
    let qname = &tree.node(index).qname;
    !qname.starts_with("m:") && !qname.starts_with("a:")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Block {
    Paragraph(usize),
    Table(usize),
}

/// Paragraphs and tables directly in a body or cell, seen through content controls.
pub(crate) fn blocks(tree: &Tree, container: usize) -> Vec<Block> {
    let mut out = Vec::new();
    for &child in tree.children(container) {
        match tree.local(child) {
            "p" if is_word(tree, child) => out.push(Block::Paragraph(child)),
            "tbl" if is_word(tree, child) => out.push(Block::Table(child)),
            "sdt" | "sdtContent" | "customXml" | "smartTag" | "ins" | "moveTo" => {
                out.extend(blocks(tree, child));
            }
            _ => {}
        }
    }
    out
}

pub(crate) struct Body {
    pub paragraphs: Vec<usize>,
    pub tables: Vec<usize>,
    pub blocks: Vec<Block>,
}

pub(crate) fn body(tree: &Tree) -> Option<Body> {
    let body = tree.first("body")?;
    let blocks = blocks(tree, body);
    let mut paragraphs = Vec::new();
    let mut tables = Vec::new();
    for block in &blocks {
        match *block {
            Block::Paragraph(index) => paragraphs.push(index),
            Block::Table(index) => tables.push(index),
        }
    }
    Some(Body {
        paragraphs,
        tables,
        blocks,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VMerge {
    No,
    Start,
    Continue,
}

pub(crate) struct Cell {
    pub element: usize,
    /// 1-based grid column, counting `gridBefore` and earlier spans.
    pub column: usize,
    pub span: usize,
    pub vmerge: VMerge,
}

pub(crate) struct Row {
    pub element: usize,
    pub cells: Vec<Cell>,
}

fn wrapped_children(tree: &Tree, container: usize, local: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for &child in tree.children(container) {
        match tree.local(child) {
            name if name == local => out.push(child),
            "sdt" | "sdtContent" | "customXml" | "ins" | "moveTo" => {
                out.extend(wrapped_children(tree, child, local));
            }
            _ => {}
        }
    }
    out
}

fn property_number(tree: &Tree, owner: usize, properties: &str, name: &str) -> Option<usize> {
    let properties = tree.child(owner, properties)?;
    let item = tree.child(properties, name)?;
    tree.attr(item, "val")?.trim().parse().ok()
}

pub(crate) fn rows(tree: &Tree, table: usize) -> Vec<Row> {
    wrapped_children(tree, table, "tr")
        .into_iter()
        .map(|element| {
            let mut column = 1 + property_number(tree, element, "trPr", "gridBefore").unwrap_or(0);
            let cells = wrapped_children(tree, element, "tc")
                .into_iter()
                .map(|cell| {
                    let span = property_number(tree, cell, "tcPr", "gridSpan")
                        .unwrap_or(1)
                        .max(1);
                    let vmerge = tree
                        .child(cell, "tcPr")
                        .and_then(|properties| tree.child(properties, "vMerge"))
                        .map(|item| match tree.attr(item, "val").as_deref() {
                            Some("restart") => VMerge::Start,
                            _ => VMerge::Continue,
                        })
                        .unwrap_or(VMerge::No);
                    let found = Cell {
                        element: cell,
                        column,
                        span,
                        vmerge,
                    };
                    column += span;
                    found
                })
                .collect();
            Row { element, cells }
        })
        .collect()
}

/// `=` fields compute a value. Other fields (page numbers, dates, references)
/// are left alone.
pub(crate) fn is_formula_instruction(instruction: &str) -> bool {
    instruction.trim_start().starts_with('=')
}

pub(crate) struct Field {
    pub instruction: String,
    /// `fldChar begin`, or the `fldSimple` element.
    pub begin: usize,
    pub separate: Option<usize>,
    /// `fldChar end`, or the `fldSimple` element. `None` when unterminated.
    pub end: Option<usize>,
    pub simple: bool,
    /// Written inside another field's instruction, so it has no visible result.
    pub in_instruction: bool,
    /// Visible `t` elements of the cached result.
    pub result: Vec<usize>,
}

impl Field {
    pub fn is_formula(&self) -> bool {
        is_formula_instruction(&self.instruction)
    }

    /// Byte range from the first to the last element of the field.
    pub fn range(&self, tree: &Tree) -> (usize, usize) {
        let start = tree.node(self.begin).start;
        let end = self
            .end
            .map(|end| tree.node(end).end)
            .unwrap_or(tree.xml.len());
        (start, end)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextRole {
    Instruction,
    /// Result of this field. A formula field wins over one nested in its result.
    Result(usize),
}

pub(crate) struct Fields {
    pub list: Vec<Field>,
    pub roles: HashMap<usize, TextRole>,
}

impl Fields {
    pub fn scan(tree: &Tree) -> Self {
        let mut list: Vec<Field> = Vec::new();
        let mut roles = HashMap::new();
        // (field, still reading its instruction)
        let mut open: Vec<(usize, bool)> = Vec::new();
        let mut simple: Vec<usize> = Vec::new();
        for index in 0..tree.nodes.len() {
            let start = tree.node(index).start;
            simple.retain(|&field| start < tree.node(list[field].begin).end);
            if !is_word(tree, index) {
                continue;
            }
            match tree.local(index) {
                "fldSimple" => {
                    let in_instruction = open.iter().any(|(_, instruction)| *instruction);
                    simple.push(list.len());
                    list.push(Field {
                        instruction: tree.attr(index, "instr").unwrap_or_default(),
                        begin: index,
                        separate: None,
                        end: Some(index),
                        simple: true,
                        in_instruction,
                        result: Vec::new(),
                    });
                }
                "fldChar" => match tree.attr(index, "fldCharType").as_deref() {
                    Some("begin") => {
                        let in_instruction = open.iter().any(|(_, instruction)| *instruction);
                        open.push((list.len(), true));
                        list.push(Field {
                            instruction: String::new(),
                            begin: index,
                            separate: None,
                            end: None,
                            simple: false,
                            in_instruction,
                            result: Vec::new(),
                        });
                    }
                    Some("separate") => {
                        if let Some(top) = open.last_mut() {
                            top.1 = false;
                            list[top.0].separate = Some(index);
                        }
                    }
                    Some("end") => {
                        if let Some((field, _)) = open.pop() {
                            list[field].end = Some(index);
                        }
                    }
                    _ => {}
                },
                "instrText" => {
                    if let Some(&(field, true)) = open.last() {
                        list[field].instruction.push_str(&tree.text(index));
                    }
                }
                "t" => {
                    if open.iter().any(|(_, instruction)| *instruction) {
                        roles.insert(index, TextRole::Instruction);
                        continue;
                    }
                    let chain = open
                        .iter()
                        .map(|(field, _)| *field)
                        .chain(simple.iter().copied())
                        .collect::<Vec<_>>();
                    let owner = chain
                        .iter()
                        .copied()
                        .find(|&field| list[field].is_formula())
                        .or_else(|| chain.last().copied());
                    if let Some(field) = owner {
                        roles.insert(index, TextRole::Result(field));
                        list[field].result.push(index);
                    }
                }
                _ => {}
            }
        }
        Self { list, roles }
    }

    pub fn result_text(&self, tree: &Tree, field: usize) -> String {
        self.list[field]
            .result
            .iter()
            .map(|&index| tree.text(index))
            .collect()
    }

    /// A field that starts or ends on the other side of this element's boundary.
    pub fn crosses(&self, tree: &Tree, element: usize) -> bool {
        let node = tree.node(element);
        self.list.iter().any(|field| {
            let (start, end) = field.range(tree);
            start < node.end && end > node.start && !(start >= node.start && end <= node.end)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Inline {
    Text(usize),
    Tab(usize),
    Break(usize),
    Formula(usize),
    Math(usize),
    TextBox,
    Picture,
}

#[derive(Default)]
pub(crate) struct Paragraph {
    pub items: Vec<Inline>,
    /// A formula field starts here or its result is here.
    pub has_formula: bool,
    /// Any other field, which a position write would break.
    pub has_field: bool,
}

pub(crate) fn paragraph(tree: &Tree, fields: &Fields, element: usize) -> Paragraph {
    let mut out = Paragraph::default();
    walk_inline(tree, fields, element, &mut out);
    let node = tree.node(element);
    for field in &fields.list {
        let (start, end) = field.range(tree);
        if start < node.end && end > node.start {
            if field.is_formula() {
                out.has_formula = true;
            } else {
                out.has_field = true;
            }
        }
    }
    out
}

fn walk_inline(tree: &Tree, fields: &Fields, element: usize, out: &mut Paragraph) {
    for &child in tree.children(element) {
        match tree.local(child) {
            "oMath" | "oMathPara" => out.items.push(Inline::Math(child)),
            _ if !is_word(tree, child) => {}
            "pPr" | "rPr" | "del" | "moveFrom" | "delText" | "instrText" => {}
            "t" => match fields.roles.get(&child) {
                Some(TextRole::Instruction) => {}
                Some(TextRole::Result(field)) if fields.list[*field].is_formula() => {}
                _ => out.items.push(Inline::Text(child)),
            },
            "tab" => out.items.push(Inline::Tab(child)),
            "br" | "cr" => out.items.push(Inline::Break(child)),
            "fldSimple" => match fields.list.iter().position(|field| field.begin == child) {
                Some(index) if fields.list[index].is_formula() => {
                    out.items.push(Inline::Formula(index));
                }
                _ => walk_inline(tree, fields, child, out),
            },
            "fldChar" => {
                let formula = fields.list.iter().position(|field| {
                    field.begin == child && field.is_formula() && !field.in_instruction
                });
                if let Some(index) = formula {
                    out.items.push(Inline::Formula(index));
                }
            }
            "drawing" | "pict" | "object" | "AlternateContent" => {
                out.items
                    .push(if tree.has_descendant(child, &["txbxContent"]) {
                        Inline::TextBox
                    } else {
                        Inline::Picture
                    });
            }
            _ => walk_inline(tree, fields, child, out),
        }
    }
}

impl Paragraph {
    /// Visible text, with tabs and breaks, without markers.
    pub fn plain(&self, tree: &Tree) -> String {
        let mut out = String::new();
        for item in &self.items {
            match *item {
                Inline::Text(index) => out.push_str(&tree.text(index)),
                Inline::Tab(_) => out.push('\t'),
                Inline::Break(_) => out.push('\n'),
                _ => {}
            }
        }
        out
    }

    /// Visible text with formula, equation, and drawing markers.
    pub fn marked(&self, tree: &Tree, fields: &Fields) -> String {
        let mut out = String::new();
        for item in &self.items {
            match *item {
                Inline::Text(index) => out.push_str(&tree.text(index)),
                Inline::Tab(_) => out.push('\t'),
                Inline::Break(_) => out.push('\n'),
                Inline::Formula(field) => {
                    let shown = fields.result_text(tree, field);
                    let shown = if shown.is_empty() {
                        "表示なし".to_string()
                    } else {
                        format!("表示 {shown}")
                    };
                    out.push_str(&format!(
                        "［数式: {}（{shown}）］",
                        fields.list[field].instruction.trim()
                    ));
                }
                Inline::Math(index) => {
                    let text: String = tree
                        .descendants(index)
                        .filter(|&item| tree.local(item) == "t")
                        .map(|item| tree.text(item))
                        .collect();
                    out.push_str(&format!("［数式オブジェクト: {text}］"));
                }
                Inline::TextBox => out.push_str("［図形内の文字あり］"),
                Inline::Picture => out.push_str("［図］"),
            }
        }
        out
    }
}
