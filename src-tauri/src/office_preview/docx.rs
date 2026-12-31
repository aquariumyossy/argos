//! WordprocessingML → paragraphs, headings, runs, and tables.
//!
//! Not reproduced (the preview then says so): track-change chrome, comments,
//! shapes, charts, and headers/footers. Inserted text stays as ordinary text.
//! Deleted text is left out.

use std::collections::HashMap;
use std::fs::File;
use std::path::Path;

use zip::ZipArchive;

use super::docx_page::{self, SectionProps, SectionStart};
use super::xmlutil::{attr, Ev, XmlReader};
use super::{
    file_too_large, finish, read_zip_string, zip_names, Align, DocBlock, OfficePreview, TextRun,
};

const MAX_BLOCKS: usize = 4_000;
const MAX_DEPTH: u32 = 48;

#[derive(Clone, Default)]
struct RunLook {
    bold: bool,
    italic: bool,
    underline: bool,
    size: Option<f32>,
    font: Option<String>,
}

#[derive(Default)]
struct RunPatch {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    size: Option<f32>,
    size_from_sz: bool,
    font: Option<String>,
}

#[derive(Clone)]
struct RawStyle {
    based_on: Option<String>,
    heading: Option<u8>,
    align: Option<Align>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    size: Option<f32>,
    font: Option<String>,
    numbered: bool,
    num_id: Option<u32>,
    num_ilvl: Option<u32>,
    indent: IndentSpec,
}

const DEFAULT_PARAGRAPH_STYLE: &str = "\0defaultParagraph";

/// Paragraph indent from `w:ind`. Character counts are hundredths of a character.
#[derive(Clone, Default)]
struct IndentSpec {
    left: Option<i32>,
    right: Option<i32>,
    left_chars: Option<i32>,
    right_chars: Option<i32>,
    first_line: Option<i32>,
    first_line_chars: Option<i32>,
    hanging: Option<i32>,
    hanging_chars: Option<i32>,
}

#[derive(Clone, Copy, Default)]
struct IndentPx {
    left: i32,
    right: i32,
    text: i32,
}

enum Piece {
    Text(TextRun),
    Break,
}

struct RawCell {
    blocks: Vec<DocBlock>,
    colspan: u32,
    rowspan: u32,
    col: u32,
    restart: bool,
    cont: bool,
    skip: bool,
}

struct PProps {
    heading: u8,
    align: Option<Align>,
    look: RunLook,
    numbered: bool,
    num_id: u32,
    num_ilvl: u32,
    page_break_before: bool,
    closes_section: Option<SectionProps>,
    indent: IndentSpec,
}

#[derive(Default)]
struct TableMeta {
    widths: Vec<u32>,
    borders: Option<bool>,
}

struct NumLevel {
    start: i64,
    format: String,
    text: String,
    suff: String,
    indent: IndentSpec,
}

struct NumDef {
    levels: Vec<NumLevel>,
}

struct NumState {
    abstracts: HashMap<u32, NumDef>,
    nums: HashMap<u32, u32>,
    starts: HashMap<(u32, u32), i64>,
    counters: HashMap<u32, Vec<i64>>,
    unresolved: bool,
}

struct ParsedParagraph {
    blocks: Vec<DocBlock>,
    closes_section: Option<SectionProps>,
}

struct Flow {
    sections: Vec<docx_page::SectionIn>,
    current: Vec<DocBlock>,
}

impl Flow {
    fn push_block(&mut self, block: DocBlock) {
        if matches!(block, DocBlock::PageBreak) {
            push_break(&mut self.current);
        } else {
            self.current.push(block);
        }
    }

    fn push_blocks(&mut self, blocks: Vec<DocBlock>) {
        for block in blocks {
            self.push_block(block);
        }
    }

    fn len(&self) -> usize {
        self.sections
            .iter()
            .map(|section| section.blocks.len())
            .sum::<usize>()
            + self.current.len()
    }

    fn close(&mut self, props: SectionProps) {
        self.sections.push(docx_page::SectionIn {
            start: props.start,
            page: props.page,
            blocks: std::mem::take(&mut self.current),
        });
    }

    fn finish(mut self) -> Vec<docx_page::SectionIn> {
        if !self.current.is_empty() || self.sections.is_empty() {
            self.sections.push(docx_page::SectionIn {
                start: SectionStart::NextPage,
                page: docx_page::PageBox::a4(),
                blocks: std::mem::take(&mut self.current),
            });
        }
        self.sections
    }
}

pub(crate) fn load(path: &Path) -> Result<OfficePreview, String> {
    file_too_large(path)?;
    let file = File::open(path).map_err(|_| "ファイルを読めません。".to_string())?;
    let mut archive =
        ZipArchive::new(file).map_err(|_| "Word のファイルを読めません。".to_string())?;
    let names = zip_names(&mut archive);
    let document = read_zip_string(&mut archive, "word/document.xml")?
        .ok_or_else(|| "Word の本文がありません。".to_string())?;
    let styles_xml = read_zip_string(&mut archive, "word/styles.xml")?.unwrap_or_default();
    let numbering_xml = read_zip_string(&mut archive, "word/numbering.xml")?.unwrap_or_default();
    let mut numbering = parse_numbering(&numbering_xml);
    let styles = parse_styles(&styles_xml);
    let mut partial = package_partial(&mut archive, &names)?;
    let mut truncated = false;
    let (mut blocks, pages) = parse_document(
        &document,
        &styles,
        &mut numbering,
        &mut partial,
        &mut truncated,
    )?;
    if numbering.unresolved {
        partial = true;
    }
    if blocks.len() > MAX_BLOCKS {
        blocks.truncate(MAX_BLOCKS);
        truncated = true;
    }
    let limit_notice = truncated.then(|| format!("先頭の{MAX_BLOCKS}ブロックのみ表示しています"));
    let mut preview = finish("docx", partial, limit_notice, blocks, Vec::new());
    preview.pages = pages;
    Ok(preview)
}

fn package_partial(archive: &mut ZipArchive<File>, names: &[String]) -> Result<bool, String> {
    let mut partial = false;
    for name in names {
        let lower = name.to_ascii_lowercase();
        if lower.contains("/charts/")
            || lower.contains("word/media/")
            || lower.contains("word/diagrams/")
        {
            partial = true;
            continue;
        }
        let story = lower.contains("word/header")
            || lower.contains("word/footer")
            || lower.contains("word/comments");
        if !story {
            continue;
        }
        if let Some(xml) = read_zip_string(archive, name)? {
            if xml_has_visible_text(&xml) && !page_number_only(&xml) {
                partial = true;
            }
        }
    }
    Ok(partial)
}

fn xml_has_visible_text(xml: &str) -> bool {
    let mut rest = xml;
    while let Some(i) = rest.find("<w:t") {
        let after = &rest[i..];
        let Some(gt) = after.find('>') else { break };
        let content = &after[gt + 1..];
        let Some(end) = content.find("</w:t") else {
            break;
        };
        if content[..end].chars().any(|c| !c.is_whitespace()) {
            return true;
        }
        rest = &content[end..];
    }
    false
}

fn parse_document(
    xml: &str,
    styles: &HashMap<String, RawStyle>,
    numbering: &mut NumState,
    partial: &mut bool,
    truncated: &mut bool,
) -> Result<(Vec<DocBlock>, Vec<super::DocPage>), String> {
    let mut reader = XmlReader::new(xml);
    loop {
        match reader.next()? {
            Ev::Start(name, _) if name == "body" => {
                let mut flow = Flow {
                    sections: Vec::new(),
                    current: Vec::new(),
                };
                parse_body(
                    &mut reader,
                    styles,
                    numbering,
                    partial,
                    truncated,
                    0,
                    &mut flow,
                )?;
                return Ok(docx_page::layout_sections(flow.finish()));
            }
            // `w:document` wraps `w:body`. Skip other parts (background, footnotes).
            Ev::Start(name, _) if name != "document" => reader.skip_rest()?,
            Ev::Eof => return Ok((Vec::new(), Vec::new())),
            _ => {}
        }
    }
}

fn parse_blocks(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    numbering: &mut NumState,
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
) -> Result<Vec<DocBlock>, String> {
    if depth > MAX_DEPTH {
        *partial = true;
        reader.skip_rest()?;
        return Ok(Vec::new());
    }
    let mut blocks = Vec::new();
    loop {
        if blocks.len() >= MAX_BLOCKS {
            *truncated = true;
            reader.skip_rest()?;
            return Ok(blocks);
        }
        match reader.next()? {
            Ev::Start(name, _) => match name.as_str() {
                "p" => {
                    let parsed = parse_paragraph(reader, styles, numbering, partial, depth + 1)?;
                    blocks.extend(parsed.blocks);
                }
                "tbl" => blocks.push(parse_table(
                    reader,
                    styles,
                    numbering,
                    partial,
                    truncated,
                    depth + 1,
                )?),
                "ins" | "moveTo" => {
                    *partial = true;
                    blocks.extend(parse_blocks(
                        reader,
                        styles,
                        numbering,
                        partial,
                        truncated,
                        depth + 1,
                    )?);
                }
                "sdt" | "sdtContent" | "customXml" | "smartTag" | "hyperlink" => {
                    blocks.extend(parse_blocks(
                        reader,
                        styles,
                        numbering,
                        partial,
                        truncated,
                        depth + 1,
                    )?);
                }
                "del" | "moveFrom" => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ if skipped_shape(&name) || is_comment(&name) => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ => reader.skip_rest()?,
            },
            Ev::Empty(name, attrs) => {
                if page_break(&name, &attrs) {
                    push_break(&mut blocks);
                } else if skipped_shape(&name) || is_comment(&name) {
                    *partial = true;
                }
            }
            Ev::End(_) | Ev::Eof => return Ok(blocks),
            Ev::Text(_) => {}
        }
    }
}

fn parse_body(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    numbering: &mut NumState,
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
    flow: &mut Flow,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        *partial = true;
        reader.skip_rest()?;
        return Ok(());
    }
    loop {
        if flow.len() >= MAX_BLOCKS {
            *truncated = true;
            reader.skip_rest()?;
            return Ok(());
        }
        match reader.next()? {
            Ev::Start(name, _) => match name.as_str() {
                "p" => {
                    let parsed = parse_paragraph(reader, styles, numbering, partial, depth + 1)?;
                    // sectPr lives on the last paragraph of the section it describes.
                    flow.push_blocks(parsed.blocks);
                    if let Some(props) = parsed.closes_section {
                        flow.close(props);
                    }
                }
                "tbl" => flow.push_block(parse_table(
                    reader,
                    styles,
                    numbering,
                    partial,
                    truncated,
                    depth + 1,
                )?),
                "sectPr" => flow.close(read_sect_pr(reader)?),
                "ins" | "moveTo" => {
                    *partial = true;
                    parse_body(
                        reader,
                        styles,
                        numbering,
                        partial,
                        truncated,
                        depth + 1,
                        flow,
                    )?;
                }
                "sdt" | "sdtContent" | "customXml" | "smartTag" | "hyperlink" => {
                    parse_body(
                        reader,
                        styles,
                        numbering,
                        partial,
                        truncated,
                        depth + 1,
                        flow,
                    )?;
                }
                "del" | "moveFrom" => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ if skipped_shape(&name) || is_comment(&name) => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ => reader.skip_rest()?,
            },
            Ev::Empty(name, attrs) => {
                if name == "sectPr" {
                    flow.close(SectionProps::defaults());
                } else if page_break(&name, &attrs) {
                    flow.push_block(DocBlock::PageBreak);
                } else if skipped_shape(&name) || is_comment(&name) {
                    *partial = true;
                }
            }
            Ev::End(_) | Ev::Eof => return Ok(()),
            Ev::Text(_) => {}
        }
    }
}

fn parse_paragraph(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    numbering: &mut NumState,
    partial: &mut bool,
    depth: u32,
) -> Result<ParsedParagraph, String> {
    let defaults = paragraph_defaults(styles);
    let mut heading = 0u8;
    let mut align = Align::Left;
    let mut look = defaults.look;
    let style_indent = defaults.indent.clone();
    let mut indent = defaults.indent;
    if defaults.numbered {
        if let Some(num_id) = defaults.num_id {
            indent = merge_paragraph_indent(
                indent,
                numbering,
                true,
                true,
                num_id,
                defaults.num_ilvl.unwrap_or(0),
                &IndentSpec::default(),
            );
        }
    }
    let mut page_break_before = false;
    let mut closes_section = None;
    let mut pieces = Vec::new();
    loop {
        match reader.next()? {
            Ev::Start(name, _) => match name.as_str() {
                "pPr" => {
                    let props = parse_ppr(
                        reader,
                        styles,
                        numbering,
                        look.clone(),
                        style_indent.clone(),
                        defaults.numbered,
                        defaults.num_id.unwrap_or(0),
                        defaults.num_ilvl.unwrap_or(0),
                    )?;
                    heading = props.heading;
                    if let Some(value) = props.align {
                        align = value;
                    }
                    look = props.look;
                    indent = props.indent;
                    if props.numbered {
                        if let Some(label) = numbering.label(props.num_id, props.num_ilvl) {
                            pieces.insert(
                                0,
                                Piece::Text(make_run(&look, &RunPatch::default(), label)),
                            );
                        } else {
                            numbering.unresolved = true;
                        }
                    }
                    page_break_before = props.page_break_before;
                    closes_section = props.closes_section;
                }
                "r" => pieces.extend(parse_run(reader, &look, partial)?),
                "ins" | "moveTo" => {
                    *partial = true;
                    parse_inline(reader, &look, partial, &mut pieces, depth + 1)?;
                }
                "hyperlink" | "smartTag" | "sdt" | "sdtContent" | "customXml" | "fldSimple" => {
                    parse_inline(reader, &look, partial, &mut pieces, depth + 1)?;
                }
                "del" | "moveFrom" => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ if skipped_shape(&name) || is_comment(&name) || is_note_ref(&name) => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ => reader.skip_rest()?,
            },
            Ev::Empty(name, attrs) => {
                note_empty(&name, &attrs, &look, partial, &mut pieces);
            }
            Ev::End(_) | Ev::Eof => break,
            Ev::Text(_) => {}
        }
    }
    let indent_px = resolve_indent_px(&indent, look.size);
    let mut blocks = pieces_to_blocks(pieces, heading, align, indent_px);
    if page_break_before {
        if let Some(DocBlock::Paragraph {
            page_break_before: flag,
            ..
        }) = blocks
            .iter_mut()
            .find(|block| matches!(block, DocBlock::Paragraph { .. }))
        {
            *flag = true;
        }
    }
    Ok(ParsedParagraph {
        blocks,
        closes_section,
    })
}

fn parse_inline(
    reader: &mut XmlReader<'_>,
    look: &RunLook,
    partial: &mut bool,
    pieces: &mut Vec<Piece>,
    depth: u32,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        *partial = true;
        reader.skip_rest()?;
        return Ok(());
    }
    loop {
        match reader.next()? {
            Ev::Start(name, _) => match name.as_str() {
                "r" => pieces.extend(parse_run(reader, look, partial)?),
                "ins" | "moveTo" => {
                    *partial = true;
                    parse_inline(reader, look, partial, pieces, depth + 1)?;
                }
                "hyperlink" | "smartTag" | "sdt" | "sdtContent" | "customXml" | "fldSimple" => {
                    parse_inline(reader, look, partial, pieces, depth + 1)?;
                }
                "del" | "moveFrom" => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ if skipped_shape(&name) || is_comment(&name) || is_note_ref(&name) => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ => reader.skip_rest()?,
            },
            Ev::Empty(name, attrs) => note_empty(&name, &attrs, look, partial, pieces),
            Ev::End(_) | Ev::Eof => return Ok(()),
            Ev::Text(_) => {}
        }
    }
}

fn parse_ppr(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    numbering: &NumState,
    base: RunLook,
    base_indent: IndentSpec,
    base_numbered: bool,
    base_num_id: u32,
    base_num_ilvl: u32,
) -> Result<PProps, String> {
    let mut heading = 0u8;
    let mut align = None;
    let mut look = base;
    let mut indent = base_indent;
    let mut direct_indent = IndentSpec::default();
    let mut from_style = false;
    let mut numbered = base_numbered && base_num_id > 0;
    let mut numbered_from_style = numbered;
    let mut num_id = 0u32;
    let mut num_ilvl = 0u32;
    let mut direct_num = false;
    let mut direct_ilvl = false;
    let mut style_num_id = if numbered { base_num_id } else { 0 };
    let mut style_num_ilvl = if numbered { base_num_ilvl } else { 0 };
    let mut page_break_before = false;
    let mut closes_section = None;
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                if name == "pageBreakBefore" {
                    page_break_before = flag(&attrs);
                }
                apply_ppr_tag(
                    &name,
                    &attrs,
                    styles,
                    &mut heading,
                    &mut align,
                    &mut look,
                    &mut indent,
                    &mut direct_indent,
                    &mut from_style,
                    &mut numbered,
                    &mut numbered_from_style,
                    &mut style_num_id,
                    &mut style_num_ilvl,
                );
                if name == "rPr" {
                    let patch = parse_rpr(reader)?;
                    apply_patch(&mut look, &patch);
                } else if name == "sectPr" {
                    closes_section = Some(read_sect_pr(reader)?);
                } else if name == "numPr" {
                    let (id, level, saw_id, saw_ilvl) = read_num_pr(reader)?;
                    if saw_id {
                        direct_num = true;
                        numbered_from_style = false;
                        if id == 0 {
                            numbered = false;
                            num_id = 0;
                        } else {
                            numbered = true;
                            num_id = id;
                        }
                    }
                    if saw_ilvl {
                        direct_ilvl = true;
                        num_ilvl = level;
                    } else if saw_id {
                        num_ilvl = level;
                    }
                } else {
                    reader.skip_rest()?;
                }
            }
            Ev::Empty(name, attrs) => {
                if name == "numPr" {
                    numbered = true;
                    numbered_from_style = false;
                }
                if name == "pageBreakBefore" {
                    page_break_before = flag(&attrs);
                }
                if name == "sectPr" {
                    closes_section = Some(SectionProps::defaults());
                }
                apply_ppr_tag(
                    &name,
                    &attrs,
                    styles,
                    &mut heading,
                    &mut align,
                    &mut look,
                    &mut indent,
                    &mut direct_indent,
                    &mut from_style,
                    &mut numbered,
                    &mut numbered_from_style,
                    &mut style_num_id,
                    &mut style_num_ilvl,
                );
            }
            Ev::End(_) | Ev::Eof => {
                let effective_id = if direct_num { num_id } else { style_num_id };
                let effective_ilvl = if direct_ilvl || direct_num {
                    num_ilvl
                } else {
                    style_num_ilvl
                };
                let numbered = numbered && effective_id > 0;
                indent = merge_paragraph_indent(
                    indent,
                    numbering,
                    numbered,
                    numbered_from_style,
                    effective_id,
                    effective_ilvl,
                    &direct_indent,
                );
                return Ok(PProps {
                    heading,
                    align,
                    look,
                    numbered,
                    num_id: effective_id,
                    num_ilvl: effective_ilvl,
                    page_break_before,
                    closes_section,
                    indent,
                });
            }
            Ev::Text(_) => {}
        }
    }
}

fn apply_ppr_tag(
    name: &str,
    attrs: &[(String, String)],
    styles: &HashMap<String, RawStyle>,
    heading: &mut u8,
    align: &mut Option<Align>,
    look: &mut RunLook,
    indent: &mut IndentSpec,
    direct_indent: &mut IndentSpec,
    from_style: &mut bool,
    numbered: &mut bool,
    numbered_from_style: &mut bool,
    style_num_id: &mut u32,
    style_num_ilvl: &mut u32,
) {
    match name {
        "pStyle" => {
            if let Some(id) = attr(attrs, "val") {
                let resolved = resolve_style(styles, id, 0);
                if *heading == 0 {
                    *heading = resolved.heading;
                }
                if align.is_none() {
                    *align = resolved.align;
                }
                if !*from_style {
                    *look = resolved.look;
                    *indent = resolved.indent;
                    *from_style = true;
                }
                if resolved.num_id == Some(0) {
                    *numbered = false;
                    *numbered_from_style = false;
                    *style_num_id = 0;
                    *style_num_ilvl = 0;
                } else if resolved.numbered {
                    *numbered = true;
                    *numbered_from_style = true;
                    if let Some(id) = resolved.num_id {
                        *style_num_id = id;
                    }
                    if let Some(level) = resolved.num_ilvl {
                        *style_num_ilvl = level;
                    }
                }
                if *heading == 0 {
                    if let Some(level) = heading_level(id) {
                        *heading = level;
                    }
                }
            }
        }
        "outlineLvl" => {
            if let Some(level) = attr(attrs, "val").and_then(outline_heading) {
                *heading = level;
            }
        }
        "jc" => {
            if let Some(value) = attr(attrs, "val").and_then(parse_align) {
                *align = Some(value);
            }
        }
        "ind" => direct_indent.merge(&indent_from_attrs(attrs)),
        _ => {}
    }
}

fn parse_run(
    reader: &mut XmlReader<'_>,
    look: &RunLook,
    partial: &mut bool,
) -> Result<Vec<Piece>, String> {
    let mut patch = RunPatch::default();
    let mut pieces = Vec::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, pieces: &mut Vec<Piece>, look: &RunLook, patch: &RunPatch| {
        if buf.is_empty() {
            return;
        }
        pieces.push(Piece::Text(make_run(look, patch, std::mem::take(buf))));
    };
    loop {
        match reader.next()? {
            Ev::Start(name, _attrs) => match name.as_str() {
                "rPr" => patch = parse_rpr(reader)?,
                "t" => buf.push_str(&read_text(reader)?),
                "delText" | "instrText" => {
                    if name == "delText" {
                        *partial = true;
                    }
                    reader.skip_rest()?;
                }
                _ if skipped_shape(&name) || is_comment(&name) || is_note_ref(&name) => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ => reader.skip_rest()?,
            },
            Ev::Empty(name, attrs) => match name.as_str() {
                "tab" => buf.push('\t'),
                "br" => {
                    if attr(&attrs, "type") == Some("page") {
                        flush(&mut buf, &mut pieces, look, &patch);
                        pieces.push(Piece::Break);
                    } else {
                        buf.push('\n');
                    }
                }
                "cr" => buf.push('\n'),
                "lastRenderedPageBreak" => {}
                "noBreakHyphen" => buf.push('-'),
                _ if skipped_shape(&name) || is_comment(&name) || is_note_ref(&name) => {
                    *partial = true;
                }
                _ => {}
            },
            // Whitespace between `w:r` children is not document text. Only `w:t` is.
            Ev::Text(_) => {}
            Ev::End(_) | Ev::Eof => {
                flush(&mut buf, &mut pieces, look, &patch);
                return Ok(pieces);
            }
        }
    }
}

fn read_text(reader: &mut XmlReader<'_>) -> Result<String, String> {
    let mut text = String::new();
    loop {
        match reader.next()? {
            Ev::Text(value) => text.push_str(&value),
            Ev::End(_) | Ev::Eof => return Ok(text),
            Ev::Start(_, _) => reader.skip_rest()?,
            Ev::Empty(_, _) => {}
        }
    }
}

fn parse_rpr(reader: &mut XmlReader<'_>) -> Result<RunPatch, String> {
    let mut patch = RunPatch::default();
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                note_rpr(&name, &attrs, &mut patch);
                reader.skip_rest()?;
            }
            Ev::Empty(name, attrs) => note_rpr(&name, &attrs, &mut patch),
            Ev::End(_) | Ev::Eof => return Ok(patch),
            Ev::Text(_) => {}
        }
    }
}

fn note_rpr(name: &str, attrs: &[(String, String)], patch: &mut RunPatch) {
    match name {
        "b" | "bCs" => note_bool(&mut patch.bold, flag(attrs)),
        "i" | "iCs" => note_bool(&mut patch.italic, flag(attrs)),
        "sz" | "szCs" => {
            if let Some(size) = attr(attrs, "val").and_then(half_points) {
                if name == "sz" || !patch.size_from_sz {
                    patch.size = Some(size);
                    patch.size_from_sz = name == "sz";
                }
            }
        }
        "u" => patch.underline = Some(underline_on(attrs)),
        "rFonts" => {
            if let Some(name) = east_asian_font(attrs) {
                patch.font = Some(name);
            }
        }
        _ => {}
    }
}

fn underline_on(attrs: &[(String, String)]) -> bool {
    match attr(attrs, "val") {
        None => true,
        Some("none") | Some("0") | Some("false") => false,
        _ => true,
    }
}

fn east_asian_font(attrs: &[(String, String)]) -> Option<String> {
    for key in ["eastAsia", "hAnsi", "ascii"] {
        if let Some(name) = attr(attrs, key) {
            let name = name.trim();
            if !name.is_empty() && name != "minorHAnsi" && name != "minorEastAsia" {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn note_bool(slot: &mut Option<bool>, value: bool) {
    *slot = Some(slot.unwrap_or(false) || value);
}

fn make_run(look: &RunLook, patch: &RunPatch, text: String) -> TextRun {
    TextRun {
        text,
        bold: patch.bold.unwrap_or(look.bold),
        italic: patch.italic.unwrap_or(look.italic),
        font_size_pt: patch.size.or(look.size),
        font_family: patch.font.clone().or_else(|| look.font.clone()),
        underline: patch.underline.unwrap_or(look.underline),
    }
}

fn note_empty(
    name: &str,
    attrs: &[(String, String)],
    look: &RunLook,
    partial: &mut bool,
    pieces: &mut Vec<Piece>,
) {
    match name {
        "tab" => pieces.push(Piece::Text(make_run(
            look,
            &RunPatch::default(),
            "\t".into(),
        ))),
        "br" if attr(attrs, "type") == Some("page") => pieces.push(Piece::Break),
        "br" | "cr" => pieces.push(Piece::Text(make_run(
            look,
            &RunPatch::default(),
            "\n".into(),
        ))),
        "lastRenderedPageBreak" => {}
        _ if skipped_shape(name) || is_comment(name) || is_note_ref(name) => *partial = true,
        _ => {}
    }
}

fn pieces_to_blocks(
    pieces: Vec<Piece>,
    heading: u8,
    align: Align,
    indent: IndentPx,
) -> Vec<DocBlock> {
    let mut blocks = Vec::new();
    let mut runs = Vec::new();
    let mut emitted = false;
    let mut continuation = false;
    for piece in pieces {
        match piece {
            Piece::Break => {
                if !runs.is_empty() {
                    blocks.push(paragraph(
                        heading,
                        align,
                        std::mem::take(&mut runs),
                        paragraph_indent(indent, continuation),
                    ));
                }
                push_break(&mut blocks);
                emitted = true;
                continuation = true;
            }
            Piece::Text(run) => {
                if !run.text.is_empty() {
                    runs.push(run);
                }
            }
        }
    }
    if !runs.is_empty() {
        blocks.push(paragraph(
            heading,
            align,
            runs,
            paragraph_indent(indent, continuation),
        ));
    } else if !emitted {
        blocks.push(paragraph(heading, align, Vec::new(), indent));
    }
    blocks
}

fn paragraph_indent(indent: IndentPx, continuation: bool) -> IndentPx {
    if continuation {
        IndentPx { text: 0, ..indent }
    } else {
        indent
    }
}

fn paragraph(heading: u8, align: Align, runs: Vec<TextRun>, indent: IndentPx) -> DocBlock {
    DocBlock::Paragraph {
        heading,
        align,
        runs,
        page_break_before: false,
        indent_left_px: indent.left,
        indent_right_px: indent.right,
        text_indent_px: indent.text,
    }
}

fn push_break(blocks: &mut Vec<DocBlock>) {
    if !matches!(blocks.last(), Some(DocBlock::PageBreak)) {
        blocks.push(DocBlock::PageBreak);
    }
}

fn parse_table(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    numbering: &mut NumState,
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
) -> Result<DocBlock, String> {
    if depth > MAX_DEPTH {
        *partial = true;
        reader.skip_rest()?;
        return Ok(DocBlock::Table {
            rows: Vec::new(),
            col_widths_px: Vec::new(),
            borders: None,
        });
    }
    let mut meta = TableMeta::default();
    let rows = parse_row_list(
        reader, styles, numbering, partial, truncated, depth, &mut meta,
    )?;
    Ok(DocBlock::Table {
        rows: resolve_merges(rows),
        col_widths_px: meta.widths,
        borders: meta.borders,
    })
}

fn parse_row_list(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    numbering: &mut NumState,
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
    meta: &mut TableMeta,
) -> Result<Vec<Vec<RawCell>>, String> {
    if depth > MAX_DEPTH {
        *partial = true;
        reader.skip_rest()?;
        return Ok(Vec::new());
    }
    let mut rows = Vec::new();
    loop {
        match reader.next()? {
            Ev::Start(name, _) => match name.as_str() {
                "tblGrid" => meta.widths = read_grid_widths(reader)?,
                "tblPr" => {
                    if let Some(borders) = read_table_borders(reader)? {
                        meta.borders = Some(borders);
                    }
                }
                "tr" => rows.push(parse_row(
                    reader,
                    styles,
                    numbering,
                    partial,
                    truncated,
                    depth + 1,
                    meta,
                )?),
                "ins" | "moveTo" | "sdt" | "sdtContent" | "customXml" => {
                    if name == "ins" || name == "moveTo" {
                        *partial = true;
                    }
                    rows.extend(parse_row_list(
                        reader,
                        styles,
                        numbering,
                        partial,
                        truncated,
                        depth + 1,
                        meta,
                    )?);
                }
                "del" | "moveFrom" => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ if skipped_shape(&name) || is_comment(&name) => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ => reader.skip_rest()?,
            },
            Ev::Empty(name, _) if skipped_shape(&name) || is_comment(&name) => *partial = true,
            Ev::End(_) | Ev::Eof => return Ok(rows),
            _ => {}
        }
    }
}

fn parse_row(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    numbering: &mut NumState,
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
    meta: &mut TableMeta,
) -> Result<Vec<RawCell>, String> {
    if depth > MAX_DEPTH {
        *partial = true;
        reader.skip_rest()?;
        return Ok(Vec::new());
    }
    let mut cells = Vec::new();
    loop {
        match reader.next()? {
            Ev::Start(name, _) => match name.as_str() {
                "tc" => cells.push(parse_cell(
                    reader,
                    styles,
                    numbering,
                    partial,
                    truncated,
                    depth + 1,
                    meta,
                )?),
                "sdt" | "sdtContent" | "ins" | "customXml" => {
                    if name == "ins" {
                        *partial = true;
                    }
                    cells.extend(parse_row(
                        reader,
                        styles,
                        numbering,
                        partial,
                        truncated,
                        depth + 1,
                        meta,
                    )?);
                }
                _ if skipped_shape(&name) || is_comment(&name) => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ => reader.skip_rest()?,
            },
            Ev::End(_) | Ev::Eof => return Ok(cells),
            _ => {}
        }
    }
}

fn parse_cell(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    numbering: &mut NumState,
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
    _meta: &mut TableMeta,
) -> Result<RawCell, String> {
    let mut cell = RawCell {
        blocks: Vec::new(),
        colspan: 1,
        rowspan: 1,
        col: 0,
        restart: false,
        cont: false,
        skip: false,
    };
    if depth > MAX_DEPTH {
        *partial = true;
        reader.skip_rest()?;
        return Ok(cell);
    }
    loop {
        match reader.next()? {
            Ev::Start(name, _) => match name.as_str() {
                "tcPr" => {
                    let (span, restart, cont) = parse_tcpr(reader)?;
                    cell.colspan = span;
                    cell.restart = restart;
                    cell.cont = cont;
                }
                "p" => {
                    let parsed = parse_paragraph(reader, styles, numbering, partial, depth + 1)?;
                    cell.blocks.extend(parsed.blocks);
                }
                "tbl" => cell.blocks.push(parse_table(
                    reader,
                    styles,
                    numbering,
                    partial,
                    truncated,
                    depth + 1,
                )?),
                "ins" | "moveTo" | "sdt" | "sdtContent" | "customXml" | "smartTag" => {
                    if name == "ins" || name == "moveTo" {
                        *partial = true;
                    }
                    cell.blocks.extend(parse_blocks(
                        reader,
                        styles,
                        numbering,
                        partial,
                        truncated,
                        depth + 1,
                    )?);
                }
                "del" | "moveFrom" => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ if skipped_shape(&name) || is_comment(&name) => {
                    *partial = true;
                    reader.skip_rest()?;
                }
                _ => reader.skip_rest()?,
            },
            Ev::Empty(name, _) if skipped_shape(&name) || is_comment(&name) => *partial = true,
            Ev::End(_) | Ev::Eof => return Ok(cell),
            _ => {}
        }
    }
}

fn parse_tcpr(reader: &mut XmlReader<'_>) -> Result<(u32, bool, bool), String> {
    let mut span = 1u32;
    let mut restart = false;
    let mut cont = false;
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                note_tcpr(&name, &attrs, &mut span, &mut restart, &mut cont);
                reader.skip_rest()?;
            }
            Ev::Empty(name, attrs) => note_tcpr(&name, &attrs, &mut span, &mut restart, &mut cont),
            Ev::End(_) | Ev::Eof => return Ok((span, restart, cont)),
            Ev::Text(_) => {}
        }
    }
}

fn note_tcpr(
    name: &str,
    attrs: &[(String, String)],
    span: &mut u32,
    restart: &mut bool,
    cont: &mut bool,
) {
    match name {
        "gridSpan" => {
            if let Some(n) = attr(attrs, "val").and_then(|v| v.parse::<u32>().ok()) {
                if n >= 1 {
                    *span = n.min(64);
                }
            }
        }
        "vMerge" => match attr(attrs, "val") {
            Some("restart") => *restart = true,
            Some("continue") | None => *cont = true,
            _ => *cont = true,
        },
        _ => {}
    }
}

fn resolve_merges(mut rows: Vec<Vec<RawCell>>) -> Vec<super::TableRow> {
    for row in &mut rows {
        let mut col = 0u32;
        for cell in row.iter_mut() {
            cell.col = col;
            col = col.saturating_add(cell.colspan.max(1));
        }
    }
    for r in 0..rows.len() {
        for c in 0..rows[r].len() {
            if !rows[r][c].cont || rows[r][c].restart {
                continue;
            }
            let col = rows[r][c].col;
            let mut found = false;
            for prev in (0..r).rev() {
                if let Some(origin) = rows[prev]
                    .iter_mut()
                    .find(|cell| cell.col == col && !cell.skip)
                {
                    origin.rowspan = origin.rowspan.saturating_add(1).min(500);
                    found = true;
                    break;
                }
            }
            if found {
                rows[r][c].skip = true;
            }
        }
    }
    rows.into_iter()
        .map(|row| super::TableRow {
            cells: row
                .into_iter()
                .filter(|cell| !cell.skip)
                .map(|cell| super::TableCell {
                    blocks: cell.blocks,
                    colspan: cell.colspan.max(1),
                    rowspan: cell.rowspan.max(1),
                })
                .collect(),
        })
        .filter(|row| !row.cells.is_empty())
        .collect()
}

fn parse_styles(xml: &str) -> HashMap<String, RawStyle> {
    let mut reader = XmlReader::new(xml);
    let mut map = HashMap::new();
    loop {
        match reader.next() {
            Ok(Ev::Start(name, _)) if name == "docDefaults" => {
                map.insert(String::new(), read_doc_defaults(&mut reader));
            }
            Ok(Ev::Start(name, attrs)) if name == "style" => {
                let id = attr(&attrs, "styleId").unwrap_or("").to_string();
                let paragraph = attr(&attrs, "type").unwrap_or("paragraph") == "paragraph";
                let is_default = matches!(attr(&attrs, "default"), Some("1" | "true" | "on"));
                match parse_one_style(&mut reader) {
                    Ok(style) if !id.is_empty() => {
                        if paragraph && is_default {
                            map.insert(
                                DEFAULT_PARAGRAPH_STYLE.to_string(),
                                RawStyle {
                                    based_on: Some(id.clone()),
                                    heading: None,
                                    align: None,
                                    bold: None,
                                    italic: None,
                                    underline: None,
                                    size: None,
                                    font: None,
                                    numbered: false,
                                    num_id: None,
                                    num_ilvl: None,
                                    indent: IndentSpec::default(),
                                },
                            );
                        }
                        map.insert(id, style);
                    }
                    _ => {}
                }
            }
            Ok(Ev::Eof) | Err(_) => break,
            _ => {}
        }
    }
    map
}

fn read_doc_defaults(reader: &mut XmlReader<'_>) -> RawStyle {
    let mut style = RawStyle {
        based_on: None,
        heading: None,
        align: None,
        bold: None,
        italic: None,
        underline: None,
        size: None,
        font: None,
        numbered: false,
        num_id: None,
        num_ilvl: None,
        indent: IndentSpec::default(),
    };
    let mut depth = 1i32;
    loop {
        match reader.next() {
            Ok(Ev::Start(name, attrs)) => {
                note_style_tag(&name, &attrs, &mut style);
                depth += 1;
            }
            Ok(Ev::Empty(name, attrs)) => note_style_tag(&name, &attrs, &mut style),
            Ok(Ev::End(_)) => {
                depth -= 1;
                if depth <= 0 {
                    break;
                }
            }
            Ok(Ev::Eof) | Err(_) => break,
            Ok(Ev::Text(_)) => {}
        }
    }
    style
}

fn parse_one_style(reader: &mut XmlReader<'_>) -> Result<RawStyle, String> {
    let mut style = RawStyle {
        based_on: None,
        heading: None,
        align: None,
        bold: None,
        italic: None,
        underline: None,
        size: None,
        font: None,
        numbered: false,
        num_id: None,
        num_ilvl: None,
        indent: IndentSpec::default(),
    };
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                note_style_tag(&name, &attrs, &mut style);
                if name == "pPr" || name == "rPr" || name == "numPr" {
                    // Children carry outline, alignment, font, and numbering. Read them, don't skip.
                    continue;
                }
                reader.skip_rest()?;
            }
            Ev::Empty(name, attrs) => note_style_tag(&name, &attrs, &mut style),
            Ev::End(name) if name == "style" => return Ok(style),
            Ev::End(_) => {}
            Ev::Eof => return Ok(style),
            Ev::Text(_) => {}
        }
    }
}

fn note_style_tag(name: &str, attrs: &[(String, String)], style: &mut RawStyle) {
    match name {
        "basedOn" => style.based_on = attr(attrs, "val").map(|v| v.to_string()),
        "name" => {
            if style.heading.is_none() {
                style.heading = attr(attrs, "val").and_then(heading_level);
            }
        }
        "outlineLvl" => {
            if let Some(level) = attr(attrs, "val").and_then(outline_heading) {
                style.heading = Some(level);
            }
        }
        "jc" => style.align = attr(attrs, "val").and_then(parse_align),
        "b" | "bCs" => note_bool(&mut style.bold, flag(attrs)),
        "i" | "iCs" => note_bool(&mut style.italic, flag(attrs)),
        "u" => style.underline = Some(underline_on(attrs)),
        "rFonts" => {
            if style.font.is_none() {
                style.font = east_asian_font(attrs);
            }
        }
        "numPr" => style.numbered = true,
        "numId" => {
            if let Some(id) = attr(attrs, "val").and_then(|v| v.parse().ok()) {
                style.num_id = Some(id);
                style.numbered = id > 0;
            }
        }
        "ilvl" => {
            if let Some(level) = attr(attrs, "val").and_then(|v| v.parse().ok()) {
                style.num_ilvl = Some(level);
            }
        }
        "sz" | "szCs" => {
            if style.size.is_none() || name == "sz" {
                if let Some(size) = attr(attrs, "val").and_then(half_points) {
                    style.size = Some(size);
                }
            }
        }
        "ind" => style.indent.merge(&indent_from_attrs(attrs)),
        _ => {}
    }
}

struct Resolved {
    heading: u8,
    align: Option<Align>,
    look: RunLook,
    numbered: bool,
    num_id: Option<u32>,
    num_ilvl: Option<u32>,
    indent: IndentSpec,
}

fn resolve_style(styles: &HashMap<String, RawStyle>, id: &str, depth: u8) -> Resolved {
    if depth > 16 {
        return Resolved {
            heading: 0,
            align: None,
            look: RunLook::default(),
            numbered: false,
            num_id: None,
            num_ilvl: None,
            indent: IndentSpec::default(),
        };
    }
    let Some(style) = styles.get(id).cloned() else {
        if !id.is_empty() {
            if let Some(defaults) = styles.get("").cloned() {
                return resolve_style_from(styles, &defaults, "", depth + 1);
            }
        }
        return Resolved {
            heading: heading_level(id).unwrap_or(0),
            align: None,
            look: RunLook::default(),
            numbered: false,
            num_id: None,
            num_ilvl: None,
            indent: IndentSpec::default(),
        };
    };
    resolve_style_from(styles, &style, id, depth)
}

fn resolve_style_from(
    styles: &HashMap<String, RawStyle>,
    style: &RawStyle,
    id: &str,
    depth: u8,
) -> Resolved {
    let mut resolved = if let Some(base) = style.based_on.as_deref() {
        resolve_style(styles, base, depth + 1)
    } else if !id.is_empty() {
        resolve_style(styles, "", depth + 1)
    } else {
        Resolved {
            heading: 0,
            align: None,
            look: RunLook::default(),
            numbered: false,
            num_id: None,
            num_ilvl: None,
            indent: IndentSpec::default(),
        }
    };
    if let Some(level) = style.heading {
        resolved.heading = level;
    }
    if let Some(align) = style.align {
        resolved.align = Some(align);
    }
    if style.num_id == Some(0) {
        resolved.numbered = false;
        resolved.num_id = Some(0);
        resolved.num_ilvl = None;
    } else if style.numbered {
        resolved.numbered = true;
        if style.num_id.is_some() {
            resolved.num_id = style.num_id;
        }
    }
    if style.num_ilvl.is_some() && resolved.num_id != Some(0) {
        resolved.num_ilvl = style.num_ilvl;
    }
    resolved.indent.merge(&style.indent);
    if let Some(bold) = style.bold {
        resolved.look.bold = bold;
    }
    if let Some(italic) = style.italic {
        resolved.look.italic = italic;
    }
    if let Some(underline) = style.underline {
        resolved.look.underline = underline;
    }
    if let Some(size) = style.size {
        resolved.look.size = Some(size);
    }
    if let Some(font) = &style.font {
        resolved.look.font = Some(font.clone());
    }
    resolved
}

fn apply_patch(look: &mut RunLook, patch: &RunPatch) {
    if let Some(bold) = patch.bold {
        look.bold = bold;
    }
    if let Some(italic) = patch.italic {
        look.italic = italic;
    }
    if let Some(underline) = patch.underline {
        look.underline = underline;
    }
    if let Some(size) = patch.size {
        look.size = Some(size);
    }
    if let Some(font) = &patch.font {
        look.font = Some(font.clone());
    }
}

fn flag(attrs: &[(String, String)]) -> bool {
    match attr(attrs, "val") {
        None => true,
        Some("0") | Some("false") | Some("off") | Some("none") => false,
        _ => true,
    }
}

fn half_points(val: &str) -> Option<f32> {
    let n: f32 = val.parse().ok()?;
    if n <= 0.0 || n > 400.0 {
        return None;
    }
    Some(n / 2.0)
}

fn parse_align(val: &str) -> Option<Align> {
    match val {
        "center" => Some(Align::Center),
        "right" | "end" => Some(Align::Right),
        "both" | "justify" | "distribute" => Some(Align::Justify),
        "left" | "start" => Some(Align::Left),
        _ => None,
    }
}

impl IndentSpec {
    fn merge(&mut self, other: &IndentSpec) {
        merge_side(
            &mut self.left,
            &mut self.left_chars,
            other.left,
            other.left_chars,
        );
        merge_side(
            &mut self.right,
            &mut self.right_chars,
            other.right,
            other.right_chars,
        );
        let sets_first = other.first_line.is_some() || other.first_line_chars.is_some();
        let sets_hanging = other.hanging.is_some() || other.hanging_chars.is_some();
        let hanging_nonzero = nonzero(other.hanging) || nonzero(other.hanging_chars);
        if sets_first {
            merge_side(
                &mut self.first_line,
                &mut self.first_line_chars,
                other.first_line,
                other.first_line_chars,
            );
            if !sets_hanging {
                self.hanging = None;
                self.hanging_chars = None;
            }
        }
        if sets_hanging {
            merge_side(
                &mut self.hanging,
                &mut self.hanging_chars,
                other.hanging,
                other.hanging_chars,
            );
            if hanging_nonzero {
                self.first_line = None;
                self.first_line_chars = None;
            }
        }
    }
}

fn merge_side(
    twips: &mut Option<i32>,
    chars: &mut Option<i32>,
    next_twips: Option<i32>,
    next_chars: Option<i32>,
) {
    if next_twips.is_none() && next_chars.is_none() {
        return;
    }
    if next_twips.is_some() {
        *twips = next_twips;
        if next_chars.is_none() {
            *chars = None;
        }
    }
    if next_chars.is_some() {
        *chars = next_chars;
        // `leftChars="0"` cancels a character indent and falls back to twips.
        if next_twips.is_none() && next_chars != Some(0) {
            *twips = None;
        }
    }
}

fn nonzero(value: Option<i32>) -> bool {
    value.is_some_and(|n| n != 0)
}

fn indent_from_attrs(attrs: &[(String, String)]) -> IndentSpec {
    IndentSpec {
        left: twips_attr(attrs, "left").or_else(|| twips_attr(attrs, "start")),
        right: twips_attr(attrs, "right").or_else(|| twips_attr(attrs, "end")),
        left_chars: chars_attr(attrs, "leftChars").or_else(|| chars_attr(attrs, "startChars")),
        right_chars: chars_attr(attrs, "rightChars").or_else(|| chars_attr(attrs, "endChars")),
        first_line: nonneg_twips_attr(attrs, "firstLine"),
        first_line_chars: chars_attr(attrs, "firstLineChars"),
        hanging: nonneg_twips_attr(attrs, "hanging"),
        hanging_chars: chars_attr(attrs, "hangingChars"),
    }
}

fn twips_attr(attrs: &[(String, String)], key: &str) -> Option<i32> {
    let n: i32 = attr(attrs, key)?.parse().ok()?;
    if n.unsigned_abs() > 31_680 {
        return None;
    }
    Some(n)
}

fn nonneg_twips_attr(attrs: &[(String, String)], key: &str) -> Option<i32> {
    let n = twips_attr(attrs, key)?;
    (n >= 0).then_some(n)
}

fn chars_attr(attrs: &[(String, String)], key: &str) -> Option<i32> {
    let n: i32 = attr(attrs, key)?.parse().ok()?;
    if n < 0 || n.unsigned_abs() > 10_000 {
        return None;
    }
    Some(n)
}

fn resolve_indent_px(spec: &IndentSpec, font_pt: Option<f32>) -> IndentPx {
    let char_twips = font_pt.unwrap_or(10.5) * 20.0;
    let left = chars_or_twips(spec.left_chars, spec.left, char_twips);
    let right = chars_or_twips(spec.right_chars, spec.right, char_twips);
    let hanging = chars_or_twips(spec.hanging_chars, spec.hanging, char_twips);
    let first = chars_or_twips(spec.first_line_chars, spec.first_line, char_twips);
    let text = if hanging != 0.0 { -hanging } else { first };
    IndentPx {
        left: twips_to_indent_px(left),
        right: twips_to_indent_px(right),
        text: twips_to_indent_px(text),
    }
}

fn chars_or_twips(chars: Option<i32>, twips: Option<i32>, char_twips: f32) -> f32 {
    if let Some(count) = chars {
        if count != 0 {
            return (count as f32 / 100.0) * char_twips;
        }
    }
    twips.unwrap_or(0) as f32
}

fn twips_to_indent_px(twips: f32) -> i32 {
    (twips * 96.0 / 1440.0).round().clamp(-794.0, 794.0) as i32
}

fn paragraph_defaults(styles: &HashMap<String, RawStyle>) -> Resolved {
    if styles.contains_key(DEFAULT_PARAGRAPH_STYLE) {
        resolve_style(styles, DEFAULT_PARAGRAPH_STYLE, 0)
    } else {
        resolve_style(styles, "", 0)
    }
}

fn merge_paragraph_indent(
    mut style_indent: IndentSpec,
    numbering: &NumState,
    numbered: bool,
    numbered_from_style: bool,
    num_id: u32,
    num_ilvl: u32,
    direct: &IndentSpec,
) -> IndentSpec {
    if numbered {
        if let Some(level) = numbering.level_indent(num_id, num_ilvl) {
            if numbered_from_style {
                let mut merged = level;
                merged.merge(&style_indent);
                style_indent = merged;
            } else {
                style_indent.merge(&level);
            }
        }
    }
    style_indent.merge(direct);
    style_indent
}

fn heading_level(label: &str) -> Option<u8> {
    let trimmed = label.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "title" || trimmed == "タイトル" {
        return Some(1);
    }
    if lower == "subtitle" || trimmed == "サブタイトル" {
        return Some(2);
    }
    let rest = if let Some(rest) = lower.strip_prefix("heading") {
        rest.trim()
    } else if let Some(rest) = trimmed.strip_prefix("見出し") {
        rest.trim()
    } else {
        return None;
    };
    let n: u8 = rest.parse().ok()?;
    if (1..=9).contains(&n) {
        Some(n.min(6))
    } else {
        None
    }
}

fn outline_heading(val: &str) -> Option<u8> {
    let n: u8 = val.parse().ok()?;
    if n <= 8 {
        Some((n + 1).min(6))
    } else {
        None
    }
}

struct SectAcc {
    width: Option<f64>,
    height: Option<f64>,
    landscape: bool,
    top: Option<f64>,
    right: Option<f64>,
    bottom: Option<f64>,
    left: Option<f64>,
    start: Option<SectionStart>,
}

fn read_sect_pr(reader: &mut XmlReader<'_>) -> Result<SectionProps, String> {
    let mut sect = SectAcc {
        width: None,
        height: None,
        landscape: false,
        top: None,
        right: None,
        bottom: None,
        left: None,
        start: None,
    };
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                sect.note(&name, &attrs);
                reader.skip_rest()?;
            }
            Ev::Empty(name, attrs) => sect.note(&name, &attrs),
            Ev::End(name) if name == "sectPr" => break,
            Ev::End(_) => {}
            Ev::Eof => break,
            Ev::Text(_) => {}
        }
    }
    Ok(SectionProps {
        start: sect.start.unwrap_or(SectionStart::NextPage),
        page: docx_page::PageBox::from_parts(
            sect.width,
            sect.height,
            sect.landscape,
            sect.top,
            sect.right,
            sect.bottom,
            sect.left,
        ),
    })
}

impl SectAcc {
    fn note(&mut self, name: &str, attrs: &[(String, String)]) {
        match name {
            "pgSz" => {
                self.width = attr(attrs, "w").and_then(|value| value.parse().ok());
                self.height = attr(attrs, "h").and_then(|value| value.parse().ok());
                self.landscape = attr(attrs, "orient") == Some("landscape");
            }
            "pgMar" => {
                self.top = attr(attrs, "top").and_then(|value| value.parse().ok());
                self.right = attr(attrs, "right").and_then(|value| value.parse().ok());
                self.bottom = attr(attrs, "bottom").and_then(|value| value.parse().ok());
                self.left = attr(attrs, "left").and_then(|value| value.parse().ok());
            }
            "type" => {
                if let Some(value) = attr(attrs, "val") {
                    self.start = Some(SectionStart::parse(value));
                }
            }
            _ => {}
        }
    }
}

fn page_break(name: &str, attrs: &[(String, String)]) -> bool {
    // Word's saved pagination hints are not author breaks. Height estimates
    // already split long stories; treating both would leave near-empty sheets.
    name == "br" && attr(attrs, "type") == Some("page")
}

fn skipped_shape(name: &str) -> bool {
    matches!(
        name,
        "drawing" | "pict" | "object" | "txbxContent" | "chart" | "wsp" | "AlternateContent"
    )
}

fn is_comment(name: &str) -> bool {
    matches!(
        name,
        "commentRangeStart" | "commentRangeEnd" | "commentReference" | "comment"
    )
}

fn is_note_ref(name: &str) -> bool {
    matches!(name, "footnoteReference" | "endnoteReference")
}

fn page_number_only(xml: &str) -> bool {
    let mut text = String::new();
    let mut rest = xml;
    while let Some(at) = rest.find("<w:t") {
        let after = &rest[at..];
        let Some(gt) = after.find('>') else { break };
        let content = &after[gt + 1..];
        let Some(end) = content.find("</w:t") else {
            break;
        };
        text.push_str(&content[..end]);
        rest = &content[end..];
    }
    let trimmed = text.trim();
    !trimmed.is_empty()
        && trimmed.chars().all(|c| {
            c.is_ascii_digit()
                || c.is_whitespace()
                || matches!(c, '-' | '/' | '－' | '‐' | '\u{3000}')
        })
}

fn read_num_pr(reader: &mut XmlReader<'_>) -> Result<(u32, u32, bool, bool), String> {
    let mut num_id = 0u32;
    let mut ilvl = 0u32;
    let mut saw_id = false;
    let mut saw_ilvl = false;
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                saw_id |= name == "numId";
                saw_ilvl |= name == "ilvl";
                note_num_attr(&name, &attrs, &mut num_id, &mut ilvl);
                reader.skip_rest()?;
            }
            Ev::Empty(name, attrs) => {
                saw_id |= name == "numId";
                saw_ilvl |= name == "ilvl";
                note_num_attr(&name, &attrs, &mut num_id, &mut ilvl);
            }
            Ev::End(_) | Ev::Eof => return Ok((num_id, ilvl, saw_id, saw_ilvl)),
            Ev::Text(_) => {}
        }
    }
}

fn note_num_attr(name: &str, attrs: &[(String, String)], num_id: &mut u32, ilvl: &mut u32) {
    let Some(value) = attr(attrs, "val").and_then(|text| text.parse().ok()) else {
        return;
    };
    match name {
        "numId" => *num_id = value,
        "ilvl" => *ilvl = value,
        _ => {}
    }
}

fn read_grid_widths(reader: &mut XmlReader<'_>) -> Result<Vec<u32>, String> {
    let mut widths = Vec::new();
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                if name == "gridCol" {
                    if let Some(px) = grid_col_px(&attrs) {
                        widths.push(px);
                    }
                }
                reader.skip_rest()?;
            }
            Ev::Empty(name, attrs) if name == "gridCol" => {
                if let Some(px) = grid_col_px(&attrs) {
                    widths.push(px);
                }
            }
            Ev::End(_) | Ev::Eof => return Ok(widths),
            _ => {}
        }
    }
}

fn grid_col_px(attrs: &[(String, String)]) -> Option<u32> {
    let twips: f64 = attr(attrs, "w")?.parse().ok()?;
    if twips <= 0.0 {
        return None;
    }
    Some((twips * 96.0 / 1440.0).round().clamp(1.0, 4_000.0) as u32)
}

fn read_table_borders(reader: &mut XmlReader<'_>) -> Result<Option<bool>, String> {
    let mut saw = false;
    let mut ink = false;
    // The `tblPr` start tag is already consumed. Nested `tblBorders` has its own end.
    let mut depth = 1i32;
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                note_border(&name, &attrs, &mut saw, &mut ink);
                depth += 1;
            }
            Ev::Empty(name, attrs) => note_border(&name, &attrs, &mut saw, &mut ink),
            Ev::End(_) => {
                depth -= 1;
                if depth <= 0 {
                    return Ok(saw.then_some(ink));
                }
            }
            Ev::Eof => return Ok(saw.then_some(ink)),
            Ev::Text(_) => {}
        }
    }
}

fn note_border(name: &str, attrs: &[(String, String)], saw: &mut bool, ink: &mut bool) {
    if !matches!(
        name,
        "top" | "left" | "bottom" | "right" | "insideH" | "insideV"
    ) {
        return;
    }
    *saw = true;
    let val = attr(attrs, "val").unwrap_or("single");
    if val != "nil" && val != "none" {
        *ink = true;
    }
}

impl NumState {
    fn label(&mut self, num_id: u32, ilvl: u32) -> Option<String> {
        if num_id == 0 {
            return None;
        }
        let abstract_id = *self.nums.get(&num_id)?;
        let index = ilvl as usize;
        let (start_default, text, suff) = {
            let def = self.abstracts.get(&abstract_id)?;
            let level = def.levels.get(index)?;
            (level.start, level.text.clone(), level.suff.clone())
        };
        let start = self
            .starts
            .get(&(num_id, ilvl))
            .copied()
            .unwrap_or(start_default)
            .max(1);
        let counters = self.counters.entry(num_id).or_default();
        while counters.len() <= index {
            counters.push(0);
        }
        if counters[index] == 0 {
            counters[index] = start;
        } else {
            counters[index] += 1;
        }
        for deeper in index + 1..counters.len() {
            counters[deeper] = 0;
        }
        let values = counters.clone();
        let def = self.abstracts.get(&abstract_id)?;
        let mut label = render_lvl_text(&text, def, &values);
        match suff.as_str() {
            "space" => label.push(' '),
            "tab" => label.push('\t'),
            _ => {}
        }
        Some(label)
    }

    fn level_indent(&self, num_id: u32, ilvl: u32) -> Option<IndentSpec> {
        if num_id == 0 {
            return None;
        }
        let abstract_id = *self.nums.get(&num_id)?;
        let def = self.abstracts.get(&abstract_id)?;
        def.levels
            .get(ilvl as usize)
            .map(|level| level.indent.clone())
    }
}

fn render_lvl_text(text: &str, def: &NumDef, values: &[i64]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit() {
            let n = chars[i + 1].to_digit(10).unwrap_or(0) as usize;
            if (1..=9).contains(&n) && n <= values.len() && n <= def.levels.len() {
                out.push_str(&format_num(&def.levels[n - 1].format, values[n - 1]));
            }
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn format_num(format: &str, value: i64) -> String {
    let n = value.max(1);
    match format {
        "bullet" | "none" => String::new(),
        "aiueo" => aiueo_half(n),
        "aiueoFullWidth" => aiueo(n),
        "japaneseCounting" | "japaneseLegal" | "ideographTraditional" => kanji_count(n),
        _ => n.to_string(),
    }
}

fn aiueo_half(n: i64) -> String {
    const MARKS: &[&str] = &[
        "ｱ", "ｲ", "ｳ", "ｴ", "ｵ", "ｶ", "ｷ", "ｸ", "ｹ", "ｺ", "ｻ", "ｼ", "ｽ", "ｾ", "ｿ", "ﾀ", "ﾁ", "ﾂ",
        "ﾃ", "ﾄ", "ﾅ", "ﾆ", "ﾇ", "ﾈ", "ﾉ", "ﾊ", "ﾋ", "ﾌ", "ﾍ", "ﾎ", "ﾏ", "ﾐ", "ﾑ", "ﾒ", "ﾓ", "ﾔ",
        "ﾕ", "ﾖ", "ﾗ", "ﾘ", "ﾙ", "ﾚ", "ﾛ", "ﾜ", "ｦ", "ﾝ",
    ];
    let index = (n as usize).saturating_sub(1);
    MARKS.get(index).copied().unwrap_or("ﾝ").to_string()
}

fn aiueo(n: i64) -> String {
    const MARKS: &[&str] = &[
        "ア", "イ", "ウ", "エ", "オ", "カ", "キ", "ク", "ケ", "コ", "サ", "シ", "ス", "セ", "ソ",
        "タ", "チ", "ツ", "テ", "ト", "ナ", "ニ", "ヌ", "ネ", "ノ", "ハ", "ヒ", "フ", "ヘ", "ホ",
        "マ", "ミ", "ム", "メ", "モ", "ヤ", "ユ", "ヨ", "ラ", "リ", "ル", "レ", "ロ", "ワ", "ヲ",
        "ン",
    ];
    let index = (n as usize).saturating_sub(1);
    MARKS.get(index).copied().unwrap_or("ン").to_string()
}

fn kanji_count(n: i64) -> String {
    let n = n.max(1);
    if n > 9_999 {
        return n.to_string();
    }
    let digits = ["", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    let units = [(1_000, "千"), (100, "百"), (10, "十")];
    let mut rest = n;
    let mut out = String::new();
    for (unit, label) in units {
        let count = rest / unit;
        rest %= unit;
        if count == 0 {
            continue;
        }
        if count > 1 {
            out.push_str(digits[count as usize]);
        }
        out.push_str(label);
    }
    if rest > 0 {
        out.push_str(digits[rest as usize]);
    }
    out
}

fn parse_numbering(xml: &str) -> NumState {
    let mut state = NumState {
        abstracts: HashMap::new(),
        nums: HashMap::new(),
        starts: HashMap::new(),
        counters: HashMap::new(),
        unresolved: false,
    };
    if xml.is_empty() {
        return state;
    }
    let mut reader = XmlReader::new(xml);
    while let Ok(ev) = reader.next() {
        match ev {
            Ev::Start(name, attrs) if name == "abstractNum" => {
                let id = attr(&attrs, "abstractNumId")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                if let Ok(def) = read_abstract(&mut reader) {
                    state.abstracts.insert(id, def);
                }
            }
            Ev::Start(name, attrs) if name == "num" => {
                let id = attr(&attrs, "numId")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                if let Ok((abstract_id, starts)) = read_num_instance(&mut reader) {
                    state.nums.insert(id, abstract_id);
                    for (level, start) in starts {
                        state.starts.insert((id, level), start);
                    }
                }
            }
            Ev::Eof => break,
            _ => {}
        }
    }
    state
}

fn read_abstract(reader: &mut XmlReader<'_>) -> Result<NumDef, String> {
    let mut levels = Vec::new();
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) if name == "lvl" => {
                let index = attr(&attrs, "ilvl")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(levels.len());
                let level = read_level(reader)?;
                while levels.len() <= index {
                    levels.push(NumLevel {
                        start: 1,
                        format: "decimal".into(),
                        text: String::new(),
                        suff: "tab".into(),
                        indent: IndentSpec::default(),
                    });
                }
                levels[index] = level;
            }
            Ev::Start(_, _) => reader.skip_rest()?,
            Ev::End(name) if name == "abstractNum" => return Ok(NumDef { levels }),
            Ev::Eof => return Ok(NumDef { levels }),
            _ => {}
        }
    }
}

fn read_level(reader: &mut XmlReader<'_>) -> Result<NumLevel, String> {
    let mut level = NumLevel {
        start: 1,
        format: "decimal".into(),
        text: String::new(),
        suff: "tab".into(),
        indent: IndentSpec::default(),
    };
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                note_level(&name, &attrs, &mut level);
                if name == "pPr" {
                    continue;
                }
                reader.skip_rest()?;
            }
            Ev::Empty(name, attrs) => note_level(&name, &attrs, &mut level),
            Ev::End(name) if name == "lvl" => return Ok(level),
            Ev::Eof => return Ok(level),
            _ => {}
        }
    }
}

fn note_level(name: &str, attrs: &[(String, String)], level: &mut NumLevel) {
    match name {
        "start" => {
            if let Some(n) = attr(attrs, "val").and_then(|v| v.parse().ok()) {
                level.start = n;
            }
        }
        "numFmt" => {
            if let Some(fmt) = attr(attrs, "val") {
                level.format = fmt.to_string();
            }
        }
        "lvlText" => {
            if let Some(text) = attr(attrs, "val") {
                level.text = text.to_string();
            }
        }
        "suff" => {
            if let Some(suff) = attr(attrs, "val") {
                level.suff = suff.to_string();
            }
        }
        "ind" => level.indent.merge(&indent_from_attrs(attrs)),
        _ => {}
    }
}

fn read_num_instance(reader: &mut XmlReader<'_>) -> Result<(u32, Vec<(u32, i64)>), String> {
    let mut abstract_id = 0u32;
    let mut starts = Vec::new();
    let mut override_level = 0u32;
    // The `num` start tag is already consumed. `lvlOverride` has its own end.
    let mut depth = 1i32;
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                depth += 1;
                note_num_child(
                    &name,
                    &attrs,
                    &mut abstract_id,
                    &mut override_level,
                    &mut starts,
                );
            }
            Ev::Empty(name, attrs) => {
                note_num_child(
                    &name,
                    &attrs,
                    &mut abstract_id,
                    &mut override_level,
                    &mut starts,
                );
            }
            Ev::End(_) => {
                depth -= 1;
                if depth <= 0 {
                    return Ok((abstract_id, starts));
                }
            }
            Ev::Eof => return Ok((abstract_id, starts)),
            _ => {}
        }
    }
}

fn note_num_child(
    name: &str,
    attrs: &[(String, String)],
    abstract_id: &mut u32,
    override_level: &mut u32,
    starts: &mut Vec<(u32, i64)>,
) {
    if name == "lvlOverride" {
        *override_level = attr(attrs, "ilvl")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
    }
    if name == "abstractNumId" {
        *abstract_id = attr(attrs, "val").and_then(|v| v.parse().ok()).unwrap_or(0);
    }
    if name == "startOverride" {
        if let Some(start) = attr(attrs, "val").and_then(|v| v.parse().ok()) {
            starts.push((*override_level, start));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn write_zip(files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("argos-office-docx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.docx");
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

    fn paragraph_text(block: &DocBlock) -> String {
        let DocBlock::Paragraph { runs, .. } = block else {
            return String::new();
        };
        runs.iter().map(|run| run.text.as_str()).collect()
    }

    #[test]
    fn docx_preview_keeps_heading_runs_alignment_table_and_page_break() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="H1"/><w:jc w:val="center"/></w:pPr>
      <w:r>
        <w:rPr><w:b/><w:i/><w:sz w:val="28"/></w:rPr>
        <w:t>表題</w:t>
      </w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="H2"/></w:pPr>
      <w:r><w:t>節</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:jc w:val="right"/></w:pPr>
      <w:r><w:t xml:space="preserve">右寄せ</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><w:t>前</w:t></w:r>
      <w:r><w:br w:type="page"/></w:r>
      <w:r><w:t>後</w:t></w:r>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc>
          <w:tcPr><w:vMerge w:val="restart"/></w:tcPr>
          <w:p><w:r><w:t>縦</w:t></w:r></w:p>
        </w:tc>
        <w:tc>
          <w:tcPr><w:gridSpan w:val="2"/></w:tcPr>
          <w:p><w:r><w:t>横</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
      <w:tr>
        <w:tc>
          <w:tcPr><w:vMerge/></w:tcPr>
          <w:p><w:r><w:t></w:t></w:r></w:p>
        </w:tc>
        <w:tc><w:p><w:r><w:t>右下</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>端</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="H1">
    <w:name w:val="heading 1"/>
    <w:pPr><w:outlineLvl w:val="0"/></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="H2">
    <w:name w:val="heading 2"/>
    <w:basedOn w:val="H1"/>
    <w:pPr><w:outlineLvl w:val="1"/></w:pPr>
  </w:style>
</w:styles>"#;
        let path = write_zip(&[("word/document.xml", document), ("word/styles.xml", styles)]);
        let doc = load(&path).unwrap();
        assert_eq!(doc.kind, "docx");
        assert!(!doc.partial, "plain document should be complete");
        assert!(doc.notice.is_none());
        let DocBlock::Paragraph {
            heading,
            align,
            runs,
            ..
        } = &doc.blocks[0]
        else {
            panic!("heading paragraph");
        };
        assert_eq!(*heading, 1);
        assert_eq!(*align, Align::Center);
        assert_eq!(runs[0].text, "表題");
        assert!(runs[0].bold && runs[0].italic);
        assert_eq!(runs[0].font_size_pt, Some(14.0));
        let DocBlock::Paragraph { heading, align, .. } = &doc.blocks[1] else {
            panic!("second heading");
        };
        assert_eq!(*heading, 2);
        assert_eq!(*align, Align::Left);
        assert_eq!(paragraph_text(&doc.blocks[1]), "節");
        let DocBlock::Paragraph { align, .. } = &doc.blocks[2] else {
            panic!("right paragraph");
        };
        assert_eq!(*align, Align::Right);
        assert_eq!(paragraph_text(&doc.blocks[2]), "右寄せ");
        assert_eq!(paragraph_text(&doc.blocks[3]), "前");
        assert!(matches!(doc.blocks[4], DocBlock::PageBreak));
        assert_eq!(paragraph_text(&doc.blocks[5]), "後");
        let DocBlock::Table { rows, .. } = &doc.blocks[6] else {
            panic!("table");
        };
        assert_eq!(rows[0].cells[0].rowspan, 2);
        assert_eq!(rows[0].cells[1].colspan, 2);
        assert_eq!(paragraph_text(&rows[0].cells[0].blocks[0]), "縦");
        assert_eq!(paragraph_text(&rows[0].cells[1].blocks[0]), "横");
        assert_eq!(rows[1].cells.len(), 2);
        assert_eq!(paragraph_text(&rows[1].cells[0].blocks[0]), "右下");
        assert_eq!(paragraph_text(&rows[1].cells[1].blocks[0]), "端");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_drops_unshown_parts_and_says_so() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:lastRenderedPageBreak/></w:r>
      <w:r><w:t>本文</w:t></w:r>
      <w:del><w:r><w:delText>削除文</w:delText></w:r></w:del>
      <w:ins><w:r><w:t>挿入文</w:t></w:r></w:ins>
      <w:commentRangeStart w:id="1"/>
      <w:r><w:drawing><w:t>図の中</w:t></w:drawing></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let header = r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>ヘッダー文言</w:t></w:r></w:p></w:hdr>"#;
        let path = write_zip(&[
            ("word/document.xml", document),
            ("word/header1.xml", header),
        ]);
        let doc = load(&path).unwrap();
        assert!(doc.partial);
        assert_eq!(doc.notice.as_deref(), Some(super::super::PARTIAL_NOTICE));
        let text: String = doc
            .blocks
            .iter()
            .map(paragraph_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("本文"), "{text}");
        assert!(text.contains("挿入文"), "{text}");
        assert!(!text.contains("削除文"), "{text}");
        assert!(!text.contains("図の中"), "{text}");
        assert!(!text.contains("ヘッダー文言"), "{text}");
        assert!(
            !doc.blocks.iter().any(|b| matches!(b, DocBlock::PageBreak)),
            "a saved pagination hint is not an author break"
        );
        assert_eq!(doc.pages.len(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_numbering_and_text_boxes_are_partial() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
  <w:body>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:t>項目</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><mc:AlternateContent><mc:Choice><w:drawing><w:t>図</w:t></w:drawing></mc:Choice></mc:AlternateContent></w:r>
      <w:r><w:t>本文</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let path = write_zip(&[("word/document.xml", document)]);
        let doc = load(&path).unwrap();
        assert!(doc.partial);
        assert_eq!(doc.notice.as_deref(), Some(super::super::PARTIAL_NOTICE));
        let text: String = doc
            .blocks
            .iter()
            .map(paragraph_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("項目"), "{text}");
        assert!(text.contains("本文"), "{text}");
        assert!(!text.contains("図"), "{text}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_shows_font_numbering_table_width_and_page_size() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:jc w:val="both"/><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:rPr><w:rFonts w:ascii="游明朝" w:eastAsia="游明朝"/><w:sz w:val="24"/><w:u w:val="single"/></w:rPr><w:t>当事者</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="3"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:t>内訳</w:t></w:r>
    </w:p>
    <w:tbl>
      <w:tblPr><w:tblBorders>
        <w:top w:val="single" w:sz="4"/><w:left w:val="single" w:sz="4"/>
        <w:bottom w:val="single" w:sz="4"/><w:right w:val="single" w:sz="4"/>
        <w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/>
      </w:tblBorders></w:tblPr>
      <w:tblGrid><w:gridCol w:w="2268"/><w:gridCol w:w="4536"/></w:tblGrid>
      <w:tr><w:tc><w:p><w:r><w:t>品目</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>金額</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>
    <w:sectPr>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/>
    </w:sectPr>
  </w:body>
</w:document>"#;
        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="2">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:suff w:val="nothing"/><w:lvlText w:val="第%1　"/></w:lvl>
    <w:lvl w:ilvl="3"><w:start w:val="1"/><w:numFmt w:val="aiueoFullWidth"/><w:suff w:val="nothing"/><w:lvlText w:val="%4　"/></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="2"/></w:num>
</w:numbering>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="游明朝" w:eastAsia="游明朝"/><w:sz w:val="24"/>
  </w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#;
        let path = write_zip(&[
            ("word/document.xml", document),
            ("word/numbering.xml", numbering),
            ("word/styles.xml", styles),
        ]);
        let doc = load(&path).unwrap();
        assert!(
            !doc.partial,
            "numbering we understand is not a missing part"
        );
        let DocBlock::Paragraph { align, runs, .. } = &doc.blocks[0] else {
            panic!("numbered paragraph");
        };
        assert_eq!(*align, Align::Justify);
        assert!(runs[0].text.starts_with("第1"), "{}", runs[0].text);
        assert!(runs.iter().any(|run| run.text.contains("当事者")));
        assert_eq!(runs.last().unwrap().font_family.as_deref(), Some("游明朝"));
        assert_eq!(runs.last().unwrap().font_size_pt, Some(12.0));
        assert!(runs.last().unwrap().underline);
        let DocBlock::Paragraph { runs, .. } = &doc.blocks[1] else {
            panic!("kana level");
        };
        assert!(runs[0].text.starts_with("ア"), "{}", runs[0].text);
        let DocBlock::Table {
            rows,
            col_widths_px,
            borders,
        } = &doc.blocks[2]
        else {
            panic!("table");
        };
        assert_eq!(borders, &Some(true));
        assert_eq!(col_widths_px.len(), 2);
        assert!(col_widths_px[1] > col_widths_px[0]);
        assert_eq!(paragraph_text(&rows[0].cells[0].blocks[0]), "品目");
        assert_eq!(doc.pages[0].width_px, 794);
        assert_eq!(doc.pages[0].height_px, 1123);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_uses_halfwidth_kana_for_aiueo() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>項目</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="aiueo"/><w:lvlText w:val="%1"/></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;
        let path = write_zip(&[
            ("word/document.xml", document),
            ("word/numbering.xml", numbering),
        ]);
        let doc = load(&path).unwrap();
        let DocBlock::Paragraph { runs, .. } = &doc.blocks[0] else {
            panic!("paragraph");
        };
        assert!(runs[0].text.starts_with("ｱ"), "{}", runs[0].text);
        assert!(!runs[0].text.starts_with("ア"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    fn page_text(doc: &super::super::OfficePreview, page: &super::super::DocPage) -> String {
        page.block_indices
            .iter()
            .filter_map(|index| doc.blocks.get(*index as usize))
            .map(paragraph_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn document_with(body: &str) -> std::path::PathBuf {
        let document = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    {body}
  </w:body>
</w:document>"#
        );
        write_zip(&[("word/document.xml", &document)])
    }

    #[test]
    fn docx_splits_on_an_explicit_page_break_and_a_section_break() {
        let broken = document_with(
            r#"<w:p><w:r><w:t>前</w:t></w:r></w:p>
    <w:p>
      <w:r><w:br w:type="page"/></w:r>
      <w:r><w:t>後</w:t></w:r>
    </w:p>
    <w:sectPr>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720"/>
    </w:sectPr>"#,
        );
        let doc = load(&broken).unwrap();
        assert_eq!(doc.pages.len(), 2, "an explicit break starts a new sheet");
        assert!(page_text(&doc, &doc.pages[0]).contains("前"));
        assert!(!page_text(&doc, &doc.pages[0]).contains("後"));
        assert!(page_text(&doc, &doc.pages[1]).contains("後"));
        assert_eq!(doc.pages[0].width_px, 794);
        assert_eq!(doc.pages[0].margin_left_px, 48);
        let _ = std::fs::remove_dir_all(broken.parent().unwrap());

        let before = document_with(
            r#"<w:p><w:r><w:t>前</w:t></w:r></w:p>
    <w:p>
      <w:pPr><w:pageBreakBefore/></w:pPr>
      <w:r><w:t>次</w:t></w:r>
    </w:p>
    <w:sectPr>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720"/>
    </w:sectPr>"#,
        );
        let doc = load(&before).unwrap();
        assert_eq!(doc.pages.len(), 2);
        assert!(page_text(&doc, &doc.pages[1]).contains("次"));
        let _ = std::fs::remove_dir_all(before.parent().unwrap());

        let sections = document_with(
            r#"<w:p><w:r><w:t>前</w:t></w:r></w:p>
    <w:p>
      <w:pPr>
        <w:sectPr>
          <w:type w:val="nextPage"/>
          <w:pgSz w:w="11906" w:h="16838"/>
          <w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720"/>
        </w:sectPr>
      </w:pPr>
      <w:r><w:t>節末</w:t></w:r>
    </w:p>
    <w:p><w:r><w:t>次節</w:t></w:r></w:p>
    <w:sectPr>
      <w:type w:val="evenPage"/>
      <w:pgSz w:w="15840" w:h="12240"/>
      <w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720"/>
    </w:sectPr>"#,
        );
        let doc = load(&sections).unwrap();
        assert_eq!(doc.pages.len(), 2);
        assert_eq!(doc.pages[0].width_px, 794);
        let first = page_text(&doc, &doc.pages[0]);
        assert!(first.contains("前") && first.contains("節末"), "{first}");
        assert!(!first.contains("次節"), "{first}");
        assert_eq!(doc.pages[1].width_px, 1056);
        assert_eq!(page_text(&doc, &doc.pages[1]), "次節");
        let _ = std::fs::remove_dir_all(sections.parent().unwrap());

        let continuous = document_with(
            r#"<w:p><w:r><w:t>前</w:t></w:r></w:p>
    <w:p>
      <w:pPr>
        <w:sectPr>
          <w:type w:val="continuous"/>
          <w:pgSz w:w="11906" w:h="16838"/>
          <w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720"/>
        </w:sectPr>
      </w:pPr>
      <w:r><w:t>続き</w:t></w:r>
    </w:p>
    <w:sectPr>
      <w:type w:val="continuous"/>
      <w:pgSz w:w="15840" w:h="12240"/>
      <w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720"/>
    </w:sectPr>"#,
        );
        let doc = load(&continuous).unwrap();
        assert_eq!(doc.pages.len(), 1);
        let text = page_text(&doc, &doc.pages[0]);
        assert!(text.contains("前") && text.contains("続き"), "{text}");
        let _ = std::fs::remove_dir_all(continuous.parent().unwrap());

        let flowing = document_with(
            r#"<w:p><w:r><w:t>一</w:t></w:r></w:p>
    <w:p><w:r><w:t>二</w:t></w:r></w:p>
    <w:p><w:r><w:t>三</w:t></w:r></w:p>
    <w:p><w:r><w:t>四</w:t></w:r></w:p>
    <w:sectPr>
      <w:pgSz w:w="11906" w:h="300"/>
      <w:pgMar w:top="0" w:right="0" w:bottom="0" w:left="0"/>
    </w:sectPr>"#,
        );
        let doc = load(&flowing).unwrap();
        assert_eq!(doc.pages.len(), 4, "short sheets flow one paragraph each");
        assert!(page_text(&doc, &doc.pages[0]).contains('一'));
        assert!(page_text(&doc, &doc.pages[3]).contains('四'));
        assert!(!page_text(&doc, &doc.pages[0]).contains('二'));
        let _ = std::fs::remove_dir_all(flowing.parent().unwrap());

        let hinted = document_with(
            r#"<w:p><w:r><w:t>一</w:t></w:r></w:p>
    <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>二</w:t></w:r></w:p>
    <w:p><w:r><w:t>三</w:t></w:r></w:p>
    <w:p><w:r><w:t>四</w:t></w:r></w:p>
    <w:sectPr>
      <w:pgSz w:w="11906" w:h="300"/>
      <w:pgMar w:top="0" w:right="0" w:bottom="0" w:left="0"/>
    </w:sectPr>"#,
        );
        let doc = load(&hinted).unwrap();
        assert_eq!(
            doc.pages.len(),
            4,
            "a saved page hint must not add sheets on top of the height split"
        );
        let _ = std::fs::remove_dir_all(hinted.parent().unwrap());

        let hinted_short = document_with(
            r#"<w:p><w:r><w:t>前</w:t></w:r></w:p>
    <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>後</w:t></w:r></w:p>
    <w:sectPr>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720"/>
    </w:sectPr>"#,
        );
        let doc = load(&hinted_short).unwrap();
        assert_eq!(doc.pages.len(), 1);
        let text = page_text(&doc, &doc.pages[0]);
        assert!(text.contains("前") && text.contains("後"), "{text}");
        let _ = std::fs::remove_dir_all(hinted_short.parent().unwrap());
    }

    fn paragraph_indent(block: &DocBlock) -> (i32, i32, i32) {
        let DocBlock::Paragraph {
            indent_left_px,
            indent_right_px,
            text_indent_px,
            align,
            ..
        } = block
        else {
            panic!("paragraph");
        };
        assert_eq!(*align, Align::Left);
        (*indent_left_px, *indent_right_px, *text_indent_px)
    }

    #[test]
    fn docx_preview_keeps_left_aligned_sender_indent() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>本文の段落です。</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:left="4200"/></w:pPr>
      <w:r><w:t>〒000-0000</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:start="4200"/></w:pPr>
      <w:r><w:t>東京都〇〇区</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:left="4200"/></w:pPr>
      <w:r><w:t>弁護士 甲</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:left="4200"/></w:pPr>
      <w:r><w:t>TEL 00-0000-0000　FAX 00-0000-0001</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let path = write_zip(&[("word/document.xml", document)]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_text(&doc.blocks[0]), "本文の段落です。");
        assert_eq!(paragraph_indent(&doc.blocks[0]), (0, 0, 0));
        assert_eq!(paragraph_text(&doc.blocks[1]), "〒000-0000");
        assert_eq!(paragraph_indent(&doc.blocks[1]), (280, 0, 0));
        assert_eq!(paragraph_text(&doc.blocks[2]), "東京都〇〇区");
        assert_eq!(paragraph_indent(&doc.blocks[2]), (280, 0, 0));
        assert_eq!(paragraph_text(&doc.blocks[3]), "弁護士 甲");
        assert_eq!(paragraph_indent(&doc.blocks[3]), (280, 0, 0));
        assert_eq!(
            paragraph_text(&doc.blocks[4]),
            "TEL 00-0000-0000　FAX 00-0000-0001"
        );
        assert_eq!(paragraph_indent(&doc.blocks[4]), (280, 0, 0));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_reads_char_first_line_hanging_and_right_indent() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:ind w:leftChars="2000" w:left="0"/></w:pPr>
      <w:r><w:t>字下げ</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:startChars="1000"/></w:pPr>
      <w:r><w:t>開始字下げ</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:left="420" w:firstLine="210"/></w:pPr>
      <w:r><w:t>一字下げ</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:left="420" w:firstLineChars="100"/></w:pPr>
      <w:r><w:t>字単位の一字下げ</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:left="420" w:hanging="210"/></w:pPr>
      <w:r><w:t>ぶら下げ</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:right="720" w:end="360"/></w:pPr>
      <w:r><w:t>右インデント</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:end="720"/></w:pPr>
      <w:r><w:t>終端インデント</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:sz w:val="21"/>
  </w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#;
        let path = write_zip(&[("word/document.xml", document), ("word/styles.xml", styles)]);
        let doc = load(&path).unwrap();
        // 20 characters at 10.5pt is 4200 twips, 280 CSS pixels.
        assert_eq!(paragraph_indent(&doc.blocks[0]), (280, 0, 0));
        assert_eq!(paragraph_indent(&doc.blocks[1]), (140, 0, 0));
        assert_eq!(paragraph_indent(&doc.blocks[2]), (28, 0, 14));
        // firstLineChars=100 is one character, 10.5pt = 14px.
        assert_eq!(paragraph_indent(&doc.blocks[3]), (28, 0, 14));
        assert_eq!(paragraph_indent(&doc.blocks[4]), (28, 0, -14));
        // right wins over end when both are present.
        assert_eq!(paragraph_indent(&doc.blocks[5]), (0, 48, 0));
        assert_eq!(paragraph_indent(&doc.blocks[6]), (0, 48, 0));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_inherits_indent_from_style_and_doc_defaults() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>既定の字下げ</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="Sender"/></w:pPr>
      <w:r><w:t>東京都〇〇区</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="Sender"/><w:ind w:left="2100"/></w:pPr>
      <w:r><w:t>弁護士 甲</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:pPrDefault><w:pPr><w:ind w:left="210"/></w:pPr></w:pPrDefault>
    <w:rPrDefault><w:rPr><w:sz w:val="21"/></w:rPr></w:rPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:styleId="SenderBase">
    <w:name w:val="Sender Base"/>
    <w:pPr><w:ind w:left="4200" w:right="360"/></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Sender">
    <w:name w:val="Sender"/>
    <w:basedOn w:val="SenderBase"/>
    <w:pPr><w:ind w:firstLine="210"/></w:pPr>
  </w:style>
</w:styles>"#;
        let path = write_zip(&[("word/document.xml", document), ("word/styles.xml", styles)]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_text(&doc.blocks[0]), "既定の字下げ");
        assert_eq!(paragraph_indent(&doc.blocks[0]), (14, 0, 0));
        assert_eq!(paragraph_text(&doc.blocks[1]), "東京都〇〇区");
        assert_eq!(paragraph_indent(&doc.blocks[1]), (280, 24, 14));
        assert_eq!(paragraph_text(&doc.blocks[2]), "弁護士 甲");
        assert_eq!(paragraph_indent(&doc.blocks[2]), (140, 24, 14));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_serializes_indent_keys_the_frontend_reads() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:ind w:left="4200" w:right="360" w:hanging="210"/></w:pPr>
      <w:r><w:t>東京都〇〇区</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let path = write_zip(&[("word/document.xml", document)]);
        let doc = load(&path).unwrap();
        let value = serde_json::to_value(&doc.blocks[0]).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(
            object.get("indentLeftPx").and_then(|v| v.as_i64()),
            Some(280)
        );
        assert_eq!(
            object.get("indentRightPx").and_then(|v| v.as_i64()),
            Some(24)
        );
        assert_eq!(
            object.get("textIndentPx").and_then(|v| v.as_i64()),
            Some(-14)
        );
        assert!(!object.contains_key("indent_left_px"));
        assert!(!object.contains_key("indent_right_px"));
        assert!(!object.contains_key("text_indent_px"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_lets_twips_and_chars_override_each_other() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Wide"/><w:ind w:left="0"/></w:pPr>
      <w:r><w:t>ゼロ</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="Wide"/><w:ind w:left="2100"/></w:pPr>
      <w:r><w:t>半分</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="Wide"/><w:ind w:firstLine="0"/></w:pPr>
      <w:r><w:t>先頭なし</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="Child"/><w:ind w:leftChars="0"/></w:pPr>
      <w:r><w:t>字下げ解除</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="21"/></w:rPr></w:rPrDefault></w:docDefaults>
  <w:style w:type="paragraph" w:styleId="Wide">
    <w:pPr><w:ind w:left="4200" w:leftChars="2000" w:firstLine="210" w:firstLineChars="100"/></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Base">
    <w:pPr><w:ind w:left="4200"/></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Child">
    <w:basedOn w:val="Base"/>
    <w:pPr><w:ind w:leftChars="500"/></w:pPr>
  </w:style>
</w:styles>"#;
        let path = write_zip(&[("word/document.xml", document), ("word/styles.xml", styles)]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_indent(&doc.blocks[0]), (0, 0, 14));
        assert_eq!(paragraph_indent(&doc.blocks[1]), (140, 0, 14));
        assert_eq!(paragraph_indent(&doc.blocks[2]), (280, 0, 0));
        assert_eq!(paragraph_indent(&doc.blocks[3]), (0, 0, 0));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_keeps_first_line_when_hanging_is_zero() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:ind w:firstLine="210" w:hanging="0"/></w:pPr>
      <w:r><w:t>一字下げ</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:firstLineChars="100" w:hangingChars="0"/></w:pPr>
      <w:r><w:t>字単位</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:left="420" w:hangingChars="0" w:firstLine="210"/></w:pPr>
      <w:r><w:t>ぶら下げなし</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="21"/></w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#;
        let path = write_zip(&[("word/document.xml", document), ("word/styles.xml", styles)]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_indent(&doc.blocks[0]), (0, 0, 14));
        assert_eq!(paragraph_indent(&doc.blocks[1]), (0, 0, 14));
        assert_eq!(paragraph_indent(&doc.blocks[2]), (28, 0, 14));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_reads_numbering_level_indent() {
        let japanese = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr>
        <w:pStyle w:val="ListParagraph"/>
        <w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>
        <w:ind w:leftChars="0"/>
      </w:pPr>
      <w:r><w:t>項目</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="ListParagraph">
    <w:name w:val="List Paragraph"/>
    <w:pPr><w:ind w:leftChars="0"/></w:pPr>
  </w:style>
</w:styles>"#;
        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1"/>
      <w:pPr><w:ind w:left="440" w:hanging="440"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;
        let path = write_zip(&[
            ("word/document.xml", japanese),
            ("word/styles.xml", styles),
            ("word/numbering.xml", numbering),
        ]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_indent(&doc.blocks[0]), (29, 0, -29));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        let generated = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:t>第1項</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let generated_numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="2">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:suff w:val="nothing"/><w:lvlText w:val="第%1　"/>
      <w:lvlJc w:val="left"/>
      <w:pPr><w:ind w:left="630" w:hanging="630"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="2"/></w:num>
</w:numbering>"#;
        let path = write_zip(&[
            ("word/document.xml", generated),
            ("word/numbering.xml", generated_numbering),
        ]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_indent(&doc.blocks[0]), (42, 0, -42));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_lets_style_indent_win_when_numbering_comes_from_the_style() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="StyledList"/></w:pPr>
      <w:r><w:t>スタイル番号</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="StyledList">
    <w:pPr>
      <w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>
      <w:ind w:left="840"/>
    </w:pPr>
  </w:style>
</w:styles>"#;
        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1"/>
      <w:pPr><w:ind w:left="440" w:hanging="440"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;
        let path = write_zip(&[
            ("word/document.xml", document),
            ("word/styles.xml", styles),
            ("word/numbering.xml", numbering),
        ]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_indent(&doc.blocks[0]), (56, 0, -29));
        assert!(!doc.partial);
        assert!(
            paragraph_text(&doc.blocks[0]).starts_with('1'),
            "{}",
            paragraph_text(&doc.blocks[0])
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_keeps_labels_and_indent_on_later_numbering_levels() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:t>第一</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:t>第二</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="2"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:t>第三</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="2">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:suff w:val="nothing"/><w:lvlText w:val="第%1　"/>
      <w:pPr><w:ind w:left="630" w:hanging="630"/></w:pPr>
    </w:lvl>
    <w:lvl w:ilvl="1">
      <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:suff w:val="nothing"/><w:lvlText w:val="%2　"/>
      <w:pPr><w:ind w:left="1050" w:hanging="420"/></w:pPr>
    </w:lvl>
    <w:lvl w:ilvl="2">
      <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:suff w:val="nothing"/><w:lvlText w:val="(%3)"/>
      <w:pPr><w:ind w:left="1680" w:hanging="630"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="2"/></w:num>
</w:numbering>"#;
        let path = write_zip(&[
            ("word/document.xml", document),
            ("word/numbering.xml", numbering),
        ]);
        let doc = load(&path).unwrap();
        assert!(!doc.partial, "later numbering levels should still resolve");
        assert!(
            paragraph_text(&doc.blocks[0]).starts_with("第1"),
            "{}",
            paragraph_text(&doc.blocks[0])
        );
        assert!(
            paragraph_text(&doc.blocks[1]).starts_with('1'),
            "{}",
            paragraph_text(&doc.blocks[1])
        );
        assert!(
            paragraph_text(&doc.blocks[2]).starts_with("(1)"),
            "{}",
            paragraph_text(&doc.blocks[2])
        );
        assert_eq!(paragraph_indent(&doc.blocks[0]), (42, 0, -42));
        assert_eq!(paragraph_indent(&doc.blocks[1]), (70, 0, -28));
        assert_eq!(paragraph_indent(&doc.blocks[2]), (112, 0, -42));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_turns_numbering_off_when_num_id_is_zero() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr>
        <w:pStyle w:val="StyledList"/>
        <w:numPr><w:ilvl w:val="0"/><w:numId w:val="0"/></w:numPr>
      </w:pPr>
      <w:r><w:t>直接解除</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="NoNumber"/></w:pPr>
      <w:r><w:t>スタイル解除</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="StyledList">
    <w:pPr>
      <w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>
      <w:ind w:left="840"/>
    </w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="NoNumber">
    <w:basedOn w:val="StyledList"/>
    <w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr>
  </w:style>
</w:styles>"#;
        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1"/>
      <w:pPr><w:ind w:left="440" w:hanging="440"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;
        let path = write_zip(&[
            ("word/document.xml", document),
            ("word/styles.xml", styles),
            ("word/numbering.xml", numbering),
        ]);
        let doc = load(&path).unwrap();
        assert!(!doc.partial);
        assert_eq!(paragraph_text(&doc.blocks[0]), "直接解除");
        assert_eq!(paragraph_indent(&doc.blocks[0]), (56, 0, 0));
        assert_eq!(paragraph_text(&doc.blocks[1]), "スタイル解除");
        assert_eq!(paragraph_indent(&doc.blocks[1]), (56, 0, 0));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_uses_the_default_paragraph_style() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>東京都〇〇区</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="21"/></w:rPr></w:rPrDefault></w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:pPr><w:ind w:leftChars="2000"/></w:pPr>
    <w:rPr><w:sz w:val="21"/></w:rPr>
  </w:style>
</w:styles>"#;
        let path = write_zip(&[("word/document.xml", document), ("word/styles.xml", styles)]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_indent(&doc.blocks[0]), (280, 0, 0));
        let DocBlock::Paragraph { runs, .. } = &doc.blocks[0] else {
            panic!("paragraph");
        };
        assert_eq!(runs[0].font_size_pt, Some(10.5));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_ignores_invalid_indent_values_and_survives_i32_min() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:ind w:left="-2147483648" w:firstLine="-210" w:hanging="-210" w:leftChars="-100"/></w:pPr>
      <w:r><w:t>不正値</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:ind w:left="4200"/></w:pPr>
      <w:r><w:t>東京都〇〇区</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let path = write_zip(&[("word/document.xml", document)]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_indent(&doc.blocks[0]), (0, 0, 0));
        assert_eq!(paragraph_indent(&doc.blocks[1]), (280, 0, 0));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_drops_first_line_indent_after_an_inner_page_break() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:ind w:left="420" w:firstLine="210"/></w:pPr>
      <w:r><w:t>前</w:t></w:r>
      <w:r><w:br w:type="page"/></w:r>
      <w:r><w:t>後</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let path = write_zip(&[("word/document.xml", document)]);
        let doc = load(&path).unwrap();
        assert_eq!(paragraph_text(&doc.blocks[0]), "前");
        assert_eq!(paragraph_indent(&doc.blocks[0]), (28, 0, 14));
        assert!(matches!(doc.blocks[1], DocBlock::PageBreak));
        assert_eq!(paragraph_text(&doc.blocks[2]), "後");
        assert_eq!(paragraph_indent(&doc.blocks[2]), (28, 0, 0));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_clamps_indent_to_the_page_text_width() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:ind w:left="31680"/></w:pPr>
      <w:r><w:t>はみ出し</w:t></w:r>
    </w:p>
    <w:tbl>
      <w:tblGrid><w:gridCol w:w="1440"/></w:tblGrid>
      <w:tr><w:tc>
        <w:p>
          <w:pPr><w:ind w:left="4200"/></w:pPr>
          <w:r><w:t>セル</w:t></w:r>
        </w:p>
      </w:tc></w:tr>
    </w:tbl>
    <w:sectPr>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/>
    </w:sectPr>
  </w:body>
</w:document>"#;
        let path = write_zip(&[("word/document.xml", document)]);
        let doc = load(&path).unwrap();
        let content =
            doc.pages[0].width_px - doc.pages[0].margin_left_px - doc.pages[0].margin_right_px;
        let DocBlock::Paragraph { indent_left_px, .. } = &doc.blocks[0] else {
            panic!("paragraph");
        };
        assert_eq!(*indent_left_px, content as i32);
        let DocBlock::Table {
            rows,
            col_widths_px,
            ..
        } = &doc.blocks[1]
        else {
            panic!("table");
        };
        let cell = paragraph_indent(&rows[0].cells[0].blocks[0]);
        assert!(
            cell.0 <= col_widths_px[0] as i32,
            "{cell:?} {:?}",
            col_widths_px
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_honors_ilvl_without_a_repeated_num_id() {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:r><w:t>目的</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading2"/></w:pPr>
      <w:r><w:t>範囲</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr>
        <w:pStyle w:val="Heading1"/>
        <w:numPr><w:ilvl w:val="1"/></w:numPr>
      </w:pPr>
      <w:r><w:t>直接の段</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:r><w:t>定義</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading2">
    <w:name w:val="heading 2"/>
    <w:basedOn w:val="Heading1"/>
    <w:pPr><w:numPr><w:ilvl w:val="1"/></w:numPr></w:pPr>
  </w:style>
</w:styles>"#;
        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:suff w:val="nothing"/><w:lvlText w:val="第%1条"/>
      <w:pPr><w:ind w:left="420" w:hanging="420"/></w:pPr>
    </w:lvl>
    <w:lvl w:ilvl="1">
      <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:suff w:val="nothing"/><w:lvlText w:val="%2."/>
      <w:pPr><w:ind w:left="840" w:hanging="420"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;
        let path = write_zip(&[
            ("word/document.xml", document),
            ("word/styles.xml", styles),
            ("word/numbering.xml", numbering),
        ]);
        let doc = load(&path).unwrap();
        assert!(!doc.partial);
        let labels: Vec<String> = doc.blocks.iter().map(paragraph_text).collect();
        assert!(labels[0].starts_with("第1条"), "{labels:?}");
        assert!(labels[1].starts_with("1."), "{labels:?}");
        assert!(labels[2].starts_with("2."), "{labels:?}");
        assert!(labels[3].starts_with("第2条"), "{labels:?}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn docx_preview_renders_kanji_article_numbers_past_ten() {
        let mut paragraphs = String::new();
        for _ in 0..101 {
            paragraphs.push_str(
                r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>本文</w:t></w:r></w:p>"#,
            );
        }
        let document = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>{paragraphs}</w:body>
</w:document>"#
        );
        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/><w:numFmt w:val="japaneseLegal"/><w:suff w:val="nothing"/><w:lvlText w:val="第%1条"/>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;
        let path = write_zip(&[
            ("word/document.xml", &document),
            ("word/numbering.xml", numbering),
        ]);
        let doc = load(&path).unwrap();
        let label = |index: usize| paragraph_text(&doc.blocks[index]);
        assert_eq!(label(0), "第一条本文");
        assert_eq!(label(9), "第十条本文");
        assert_eq!(label(10), "第十一条本文");
        assert_eq!(label(19), "第二十条本文");
        assert_eq!(label(20), "第二十一条本文");
        assert_eq!(label(98), "第九十九条本文");
        assert_eq!(label(99), "第百条本文");
        assert_eq!(label(100), "第百一条本文");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
