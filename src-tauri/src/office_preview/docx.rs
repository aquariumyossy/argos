//! WordprocessingML → paragraphs, headings, runs, and tables.
//!
//! Not reproduced (the preview then says so): track-change chrome, comments,
//! shapes, charts, and headers/footers. Inserted text stays as ordinary text.
//! Deleted text is left out.

use std::collections::HashMap;
use std::fs::File;
use std::path::Path;

use zip::ZipArchive;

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
    size: Option<f32>,
}

#[derive(Default)]
struct RunPatch {
    bold: Option<bool>,
    italic: Option<bool>,
    size: Option<f32>,
    size_from_sz: bool,
}

struct RawStyle {
    based_on: Option<String>,
    heading: Option<u8>,
    align: Option<Align>,
    bold: Option<bool>,
    italic: Option<bool>,
    size: Option<f32>,
    numbered: bool,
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
    let styles = parse_styles(&styles_xml);
    let mut partial = package_partial(&mut archive, &names)?;
    let mut truncated = false;
    let mut blocks = parse_document(&document, &styles, &mut partial, &mut truncated)?;
    if blocks.len() > MAX_BLOCKS {
        blocks.truncate(MAX_BLOCKS);
        truncated = true;
    }
    let limit_notice = truncated.then(|| format!("先頭の{MAX_BLOCKS}ブロックのみ表示しています"));
    Ok(finish("docx", partial, limit_notice, blocks, Vec::new()))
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
            if xml_has_visible_text(&xml) {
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
    partial: &mut bool,
    truncated: &mut bool,
) -> Result<Vec<DocBlock>, String> {
    let mut reader = XmlReader::new(xml);
    loop {
        match reader.next()? {
            Ev::Start(name, _) if name == "body" => {
                return parse_blocks(&mut reader, styles, partial, truncated, 0);
            }
            // `w:document` wraps `w:body`. Skip other parts (background, footnotes).
            Ev::Start(name, _) if name != "document" => reader.skip_rest()?,
            Ev::Eof => return Ok(Vec::new()),
            _ => {}
        }
    }
}

fn parse_blocks(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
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
                "p" => blocks.extend(parse_paragraph(reader, styles, partial, depth + 1)?),
                "tbl" => blocks.push(parse_table(reader, styles, partial, truncated, depth + 1)?),
                "ins" | "moveTo" => {
                    *partial = true;
                    blocks.extend(parse_blocks(reader, styles, partial, truncated, depth + 1)?);
                }
                "sdt" | "sdtContent" | "customXml" | "smartTag" | "hyperlink" => {
                    blocks.extend(parse_blocks(reader, styles, partial, truncated, depth + 1)?);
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

fn parse_paragraph(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    partial: &mut bool,
    depth: u32,
) -> Result<Vec<DocBlock>, String> {
    let mut heading = 0u8;
    let mut align = Align::Left;
    let mut look = RunLook::default();
    let mut pieces = Vec::new();
    loop {
        match reader.next()? {
            Ev::Start(name, _) => match name.as_str() {
                "pPr" => {
                    let props = parse_ppr(reader, styles)?;
                    heading = props.heading;
                    if let Some(value) = props.align {
                        align = value;
                    }
                    look = props.look;
                    if props.numbered {
                        *partial = true;
                    }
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
    Ok(pieces_to_blocks(pieces, heading, align))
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
) -> Result<PProps, String> {
    let mut heading = 0u8;
    let mut align = None;
    let mut look = RunLook::default();
    let mut from_style = false;
    let mut numbered = false;
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                if name == "numPr" {
                    numbered = true;
                }
                apply_ppr_tag(
                    &name,
                    &attrs,
                    styles,
                    &mut heading,
                    &mut align,
                    &mut look,
                    &mut from_style,
                    &mut numbered,
                );
                if name == "rPr" {
                    let patch = parse_rpr(reader)?;
                    apply_patch(&mut look, &patch);
                } else {
                    reader.skip_rest()?;
                }
            }
            Ev::Empty(name, attrs) => {
                if name == "numPr" {
                    numbered = true;
                }
                apply_ppr_tag(
                    &name,
                    &attrs,
                    styles,
                    &mut heading,
                    &mut align,
                    &mut look,
                    &mut from_style,
                    &mut numbered,
                );
            }
            Ev::End(_) | Ev::Eof => {
                return Ok(PProps {
                    heading,
                    align,
                    look,
                    numbered,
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
    from_style: &mut bool,
    numbered: &mut bool,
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
                    *from_style = true;
                }
                if resolved.numbered {
                    *numbered = true;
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
                "lastRenderedPageBreak" => {
                    flush(&mut buf, &mut pieces, look, &patch);
                    pieces.push(Piece::Break);
                }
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
        _ => {}
    }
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
        "lastRenderedPageBreak" => pieces.push(Piece::Break),
        _ if skipped_shape(name) || is_comment(name) || is_note_ref(name) => *partial = true,
        _ => {}
    }
}

fn pieces_to_blocks(pieces: Vec<Piece>, heading: u8, align: Align) -> Vec<DocBlock> {
    let mut blocks = Vec::new();
    let mut runs = Vec::new();
    let mut emitted = false;
    for piece in pieces {
        match piece {
            Piece::Break => {
                if !runs.is_empty() {
                    blocks.push(paragraph(heading, align, std::mem::take(&mut runs)));
                }
                push_break(&mut blocks);
                emitted = true;
            }
            Piece::Text(run) => {
                if !run.text.is_empty() {
                    runs.push(run);
                }
            }
        }
    }
    if !runs.is_empty() {
        blocks.push(paragraph(heading, align, runs));
    } else if !emitted {
        blocks.push(paragraph(heading, align, Vec::new()));
    }
    blocks
}

fn paragraph(heading: u8, align: Align, runs: Vec<TextRun>) -> DocBlock {
    DocBlock::Paragraph {
        heading,
        align,
        runs,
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
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
) -> Result<DocBlock, String> {
    if depth > MAX_DEPTH {
        *partial = true;
        reader.skip_rest()?;
        return Ok(DocBlock::Table { rows: Vec::new() });
    }
    let rows = parse_row_list(reader, styles, partial, truncated, depth)?;
    Ok(DocBlock::Table {
        rows: resolve_merges(rows),
    })
}

fn parse_row_list(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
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
                "tr" => rows.push(parse_row(reader, styles, partial, truncated, depth + 1)?),
                "ins" | "moveTo" | "sdt" | "sdtContent" | "customXml" => {
                    if name == "ins" || name == "moveTo" {
                        *partial = true;
                    }
                    rows.extend(parse_row_list(
                        reader,
                        styles,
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
            Ev::End(_) | Ev::Eof => return Ok(rows),
            _ => {}
        }
    }
}

fn parse_row(
    reader: &mut XmlReader<'_>,
    styles: &HashMap<String, RawStyle>,
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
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
                "tc" => cells.push(parse_cell(reader, styles, partial, truncated, depth + 1)?),
                "sdt" | "sdtContent" | "ins" | "customXml" => {
                    if name == "ins" {
                        *partial = true;
                    }
                    cells.extend(parse_row(reader, styles, partial, truncated, depth + 1)?);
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
    partial: &mut bool,
    truncated: &mut bool,
    depth: u32,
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
                "p" => cell
                    .blocks
                    .extend(parse_paragraph(reader, styles, partial, depth + 1)?),
                "tbl" => {
                    cell.blocks
                        .push(parse_table(reader, styles, partial, truncated, depth + 1)?)
                }
                "ins" | "moveTo" | "sdt" | "sdtContent" | "customXml" | "smartTag" => {
                    if name == "ins" || name == "moveTo" {
                        *partial = true;
                    }
                    cell.blocks.extend(parse_blocks(
                        reader,
                        styles,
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
            Ok(Ev::Start(name, attrs)) if name == "style" => {
                let id = attr(&attrs, "styleId").unwrap_or("").to_string();
                match parse_one_style(&mut reader) {
                    Ok(style) if !id.is_empty() => {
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

fn parse_one_style(reader: &mut XmlReader<'_>) -> Result<RawStyle, String> {
    let mut style = RawStyle {
        based_on: None,
        heading: None,
        align: None,
        bold: None,
        italic: None,
        size: None,
        numbered: false,
    };
    loop {
        match reader.next()? {
            Ev::Start(name, attrs) => {
                note_style_tag(&name, &attrs, &mut style);
                if name == "pPr" || name == "rPr" {
                    // Children carry outline, alignment, and font. Read them, don't skip.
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
        "numPr" => style.numbered = true,
        "sz" | "szCs" => {
            if style.size.is_none() || name == "sz" {
                if let Some(size) = attr(attrs, "val").and_then(half_points) {
                    style.size = Some(size);
                }
            }
        }
        _ => {}
    }
}

struct Resolved {
    heading: u8,
    align: Option<Align>,
    look: RunLook,
    numbered: bool,
}

fn resolve_style(styles: &HashMap<String, RawStyle>, id: &str, depth: u8) -> Resolved {
    if depth > 16 {
        return Resolved {
            heading: 0,
            align: None,
            look: RunLook::default(),
            numbered: false,
        };
    }
    let Some(style) = styles.get(id) else {
        return Resolved {
            heading: heading_level(id).unwrap_or(0),
            align: None,
            look: RunLook::default(),
            numbered: false,
        };
    };
    let mut resolved = style
        .based_on
        .as_deref()
        .map(|base| resolve_style(styles, base, depth + 1))
        .unwrap_or(Resolved {
            heading: 0,
            align: None,
            look: RunLook::default(),
            numbered: false,
        });
    if let Some(level) = style.heading {
        resolved.heading = level;
    }
    if let Some(align) = style.align {
        resolved.align = Some(align);
    }
    if style.numbered {
        resolved.numbered = true;
    }
    if let Some(bold) = style.bold {
        resolved.look.bold = bold;
    }
    if let Some(italic) = style.italic {
        resolved.look.italic = italic;
    }
    if let Some(size) = style.size {
        resolved.look.size = Some(size);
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
    if let Some(size) = patch.size {
        look.size = Some(size);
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

fn page_break(name: &str, attrs: &[(String, String)]) -> bool {
    (name == "br" && attr(attrs, "type") == Some("page")) || name == "lastRenderedPageBreak"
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
        let DocBlock::Table { rows } = &doc.blocks[6] else {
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
        assert!(doc.blocks.iter().any(|b| matches!(b, DocBlock::PageBreak)));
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
}
