//! Apply Word formatting onto an existing package without dropping unrelated markup.
//!
//! Text replacement still runs first. This pass only adds or replaces the properties
//! the tool was asked to change, and it keeps every other child of `pPr`, `rPr`,
//! and `sectPr`.

use super::xmlscan::decode_xml_bytes;
use super::{EditRequest, ParagraphEdit};
use crate::docx_fmt::{
    self, direct_children, finish_page, rfonts_xml, rpr_rank, run_rank, sect_rank,
    set_element_children, style_rank, transform_elements, FontChoice, LineSpacing, PageNumber,
    PageSpec, Paper, Piece, RunStyle,
};

pub(crate) fn apply(
    entries: &mut Vec<(String, Vec<u8>)>,
    req: &EditRequest,
    notes: &mut Vec<String>,
) -> Result<bool, String> {
    let mut changed = false;
    if req.word_format.font.is_some() || req.word_format.size_hp.is_some() {
        changed |= patch_typeface(
            entries,
            req.word_format.font.as_ref(),
            req.word_format.size_hp,
        )?;
        let mut bits = Vec::new();
        if let Some(font) = &req.word_format.font {
            bits.push(format!("フォントを{}", font.east_asia));
        }
        if let Some(hp) = req.word_format.size_hp {
            bits.push(format!("本文の文字サイズを{}pt", hp / 2));
            if hp % 2 == 1 {
                bits.pop();
                bits.push(format!("本文の文字サイズを{:.1}pt", hp as f64 / 2.0));
            }
        }
        if !bits.is_empty() {
            let mut note = format!("書式: {}にしました。", bits.join("、"));
            if req.word_format.font.is_some() {
                note.push_str("見出しの書体も変えています。記号フォント・コード用フォント・箇条書きの記号は残しています。");
            }
            if req.word_format.size_hp.is_some() {
                note.push_str(
                    "見出しとタイトル、本文より 4pt 以上大きい文字のサイズは残しています。",
                );
            }
            note.push('\n');
            notes.push(note);
        }
    }
    if req.word_format.page.touched() || req.word_format.page_number.is_some() {
        changed |= patch_page(entries, req, notes)?;
    }
    let heading_numbers = req.word_format.heading_numbers.as_deref();
    let assigns_legal = req
        .paragraphs
        .iter()
        .any(|item| item.patch.legal_level.is_some());
    let foreign_heading = heading_numbers.is_some()
        && !assigns_legal
        && !stories_use_argos_numbering(entries)?;
    if foreign_heading {
        notes.push(
            "見出し番号は変えていません。この文書の見出しは Argos の自動番号を使っていないため、形式の指定だけでは見た目は変わりません。番号を付けたい段落に legal_level を指定してください。\n"
                .into(),
        );
    }
    let legal_needed = !foreign_heading && (heading_numbers.is_some() || assigns_legal);
    let legal_num = if legal_needed {
        let font_pt_hp = req.word_format.size_hp.or_else(|| current_size_hp(entries));
        let (num_id, numbering_changed) = ensure_legal_numbering(
            entries,
            docx_fmt::em_twips(font_pt_hp),
            req.word_format.font.as_ref(),
            heading_numbers,
            &mut changed,
        )?;
        if numbering_changed && heading_numbers.is_some() {
            notes.push("書式: 見出し番号の形式を指定どおりにしました。\n".into());
        }
        Some(num_id)
    } else {
        None
    };
    let mut formatted = 0usize;
    for edit in &req.paragraphs {
        if !edit.patch.requested() {
            continue;
        }
        changed |= patch_paragraph(entries, edit, legal_num)?;
        formatted += 1;
    }
    if formatted > 0 {
        notes.push(format!("書式: 段落 {formatted} 件の見た目を変えました。\n"));
    }
    Ok(changed)
}

fn patch_typeface(
    entries: &mut Vec<(String, Vec<u8>)>,
    font: Option<&FontChoice>,
    size_hp: Option<u32>,
) -> Result<bool, String> {
    let mut changed = false;
    // Read this before styles are rewritten, or the baseline becomes the new size.
    let body_hp = current_size_hp(entries).unwrap_or(21);
    if let Some(index) = find_entry(entries, |name| file_name(name) == "styles.xml") {
        let xml = decode_owned(&entries[index].1, "styles.xml")?;
        let patched = patch_styles(&xml, font, size_hp);
        changed |= write_entry(entries, index, &patched);
    } else if font.is_some() || size_hp.is_some() {
        let xml = fresh_styles(font, size_hp);
        entries.push(("word/styles.xml".into(), xml.into_bytes()));
        changed = true;
        ensure_styles_part(entries);
    }
    if let Some(font) = font {
        let fonts = rfonts_xml(font);
        for index in story_indexes(entries) {
            let name = entries[index].0.clone();
            let xml = decode_owned(&entries[index].1, &name)?;
            let patched = rewrite_story_fonts(&xml, &fonts);
            changed |= write_entry(entries, index, &patched);
        }
        if let Some(index) = find_entry(entries, |name| file_name(name) == "numbering.xml") {
            let xml = decode_owned(&entries[index].1, "numbering.xml")?;
            let patched = rewrite_numbering_fonts(&xml, &fonts);
            changed |= write_entry(entries, index, &patched);
        }
    }
    if let Some(hp) = size_hp {
        let styles = styles_text(entries);
        for index in story_indexes(entries) {
            let name = entries[index].0.clone();
            let xml = decode_owned(&entries[index].1, &name)?;
            let patched = transform_elements(&xml, "p", &mut |paragraph| {
                if paragraph_keeps_size(paragraph, &styles) {
                    return None;
                }
                let next = resize_direct_runs(paragraph, hp, body_hp);
                if next == paragraph {
                    None
                } else {
                    Some(next)
                }
            });
            changed |= write_entry(entries, index, &patched);
        }
    }
    Ok(changed)
}

fn patch_styles(xml: &str, font: Option<&FontChoice>, size_hp: Option<u32>) -> String {
    let mut xml = if let Some(font) = font {
        let fonts = rfonts_xml(font);
        transform_elements(xml, "rFonts", &mut |el| {
            if docx_fmt::rfonts_is_preserved(el) {
                None
            } else {
                Some(fonts.clone())
            }
        })
    } else {
        xml.to_string()
    };
    if xml.contains("<w:docDefaults") || xml.contains(":docDefaults") {
        xml = transform_elements(&xml, "docDefaults", &mut |full| {
            Some(patch_defaults_element(full, font, size_hp))
        });
    } else if font.is_some() || size_hp.is_some() {
        xml = insert_after_root_open(&xml, &defaults_block(font, size_hp));
    }
    transform_elements(&xml, "style", &mut |full| {
        if !is_normal_style(full) {
            return None;
        }
        Some(patch_style_element(full, font, size_hp, true))
    })
}

fn patch_defaults_element(full: &str, font: Option<&FontChoice>, size_hp: Option<u32>) -> String {
    if !full.contains("rPr") {
        return insert_after_root_open(full, &defaults_inner(font, size_hp));
    }
    transform_elements(full, "rPr", &mut |rpr| {
        Some(merge_rpr(rpr, &run_from(font, size_hp), true))
    })
}

fn defaults_block(font: Option<&FontChoice>, size_hp: Option<u32>) -> String {
    format!(
        "<w:docDefaults><w:rPrDefault>{}</w:rPrDefault></w:docDefaults>",
        defaults_inner(font, size_hp)
    )
}

fn defaults_inner(font: Option<&FontChoice>, size_hp: Option<u32>) -> String {
    merge_rpr("<w:rPr></w:rPr>", &run_from(font, size_hp), true)
}

fn patch_style_element(
    full: &str,
    font: Option<&FontChoice>,
    size_hp: Option<u32>,
    with_size: bool,
) -> String {
    let style = run_from(font, size_hp.filter(|_| with_size));
    if !full.contains("rPr") {
        let rpr = merge_rpr("<w:rPr></w:rPr>", &style, with_size);
        return set_element_children(
            full,
            vec![Piece {
                local: "rPr".into(),
                raw: rpr,
            }],
            style_rank,
        );
    }
    transform_elements(full, "rPr", &mut |rpr| {
        Some(merge_rpr(rpr, &style, with_size))
    })
}

fn run_from(font: Option<&FontChoice>, size_hp: Option<u32>) -> RunStyle {
    RunStyle {
        font: font.cloned(),
        size_hp,
        ..RunStyle::default()
    }
}

fn is_normal_style(full: &str) -> bool {
    let open_end = full.find('>').unwrap_or(full.len());
    let open = &full[..open_end];
    if open.to_ascii_lowercase().contains("styleid=\"normal\"") {
        return true;
    }
    full.contains("<w:name w:val=\"Normal\"") || full.contains("<w:name w:val=\"normal\"")
}

fn resize_direct_runs(paragraph: &str, hp: u32, body_hp: u32) -> String {
    let with_runs = transform_elements(paragraph, "r", &mut |run| {
        if run_is_symbol_or_code(run) {
            return None;
        }
        let next = resize_size_elements(run, hp, body_hp);
        if next == run {
            None
        } else {
            Some(next)
        }
    });
    transform_elements(&with_runs, "pPr", &mut |ppr| {
        let next = resize_size_elements(ppr, hp, body_hp);
        if next == ppr {
            None
        } else {
            Some(next)
        }
    })
}

fn resize_size_elements(xml: &str, hp: u32, body_hp: u32) -> String {
    let sized = transform_elements(xml, "sz", &mut |el| resize_one_size(el, hp, body_hp));
    transform_elements(&sized, "szCs", &mut |el| resize_one_size(el, hp, body_hp))
}

/// Body text moves to `hp`. A run 4pt or more above the document's current body
/// size stays. Comparing with the requested size would keep a 16pt body when
/// the request is 12pt.
fn resize_one_size(el: &str, hp: u32, body_hp: u32) -> Option<String> {
    let current = attr_u32_local(el, "val")?;
    if current == hp || current >= body_hp.saturating_add(8) {
        return None;
    }
    Some(set_val(el, hp))
}

fn attr_u32_local(tag: &str, local: &str) -> Option<u32> {
    attr_raw(tag, &format!("w:{local}"))?.parse().ok()
}

fn set_val(el: &str, hp: u32) -> String {
    const KEY: &str = "w:val=\"";
    let Some(at) = el.find(KEY) else {
        return el.to_string();
    };
    let tail = &el[at + KEY.len()..];
    let Some(end) = tail.find('"') else {
        return el.to_string();
    };
    let mut out = String::new();
    out.push_str(&el[..at]);
    out.push_str(&format!("w:val=\"{hp}\""));
    out.push_str(&tail[end + 1..]);
    out
}

fn patch_page(
    entries: &mut Vec<(String, Vec<u8>)>,
    req: &EditRequest,
    notes: &mut Vec<String>,
) -> Result<bool, String> {
    let Some(index) = find_entry(entries, |name| file_name(name) == "document.xml") else {
        return Err("Word の本文がありません。".into());
    };
    let font_pt = req
        .word_format
        .size_hp
        .or_else(|| current_size_hp(entries))
        .map(|hp| hp as f64 / 2.0)
        .unwrap_or(10.5);
    let spec = req.word_format.page.clone();
    let xml = decode_owned(&entries[index].1, "document.xml")?;
    if !xml.contains("<w:body") && !xml.contains(":body") {
        return Err("Word の本文がありません。".into());
    }
    let reference = if spec.chars.is_some() || spec.lines.is_some() {
        Some(docx_fmt::resolve_created_page(&spec, font_pt)?)
    } else {
        None
    };
    let footer_rid = if let Some(number) = &req.word_format.page_number {
        Some(install_page_number(
            entries,
            number,
            req.word_format.font.as_ref(),
            req.word_format.size_hp,
        )?)
    } else {
        None
    };
    let mut page_changed = false;
    let mut failure = None;
    let mut saw_sect = false;
    let mut grid_applied = false;
    let patched = transform_elements(&xml, "sectPr", &mut |sect| {
        saw_sect = true;
        if failure.is_some() {
            return None;
        }
        match patch_sect(
            sect,
            &spec,
            font_pt,
            footer_rid.as_deref(),
            reference.as_ref(),
        ) {
            Ok((next, gridded)) => {
                if next != sect {
                    page_changed = true;
                }
                grid_applied |= gridded;
                Some(next)
            }
            Err(message) => {
                failure = Some(message);
                None
            }
        }
    });
    if let Some(message) = failure {
        return Err(message);
    }
    let mut patched = patched;
    if !saw_sect {
        let page = docx_fmt::resolve_created_page(&spec, font_pt)?;
        if page.grid.is_some() {
            grid_applied = true;
        }
        let sect = docx_fmt::sect_pr_xml(&page, footer_rid.as_deref());
        patched = insert_before_body_close(&patched, &sect);
        page_changed = true;
    }
    if footer_rid.is_some() {
        patched = ensure_xmlns_r(&patched);
    }
    let wrote = write_entry(entries, index, &patched);
    if spec.lines.is_some() && grid_applied {
        page_changed |= apply_body_grid_spacing(entries)?;
    }
    if spec.chars.is_some() || spec.lines.is_some() {
        if grid_applied {
            notes.push(
                "書式: 字数と行数は、指定した用紙のセクションに、そのセクションの幅で入れました。用紙が違うセクションはそのままです。行数を指定したときは本文を1行送り、段落後を0にしました。\n"
                    .into(),
            );
        } else {
            return Err(
                "字数と行数を入れられるセクションがありません。指定した用紙（縦でも横でも）のセクションだけが対象です。"
                    .into(),
            );
        }
    }
    if req.word_format.page.touched()
        && (spec.paper.is_some()
            || spec.landscape.is_some()
            || spec.margin_top.is_some()
            || spec.margin_right.is_some()
            || spec.margin_bottom.is_some()
            || spec.margin_left.is_some())
    {
        notes.push("書式: 用紙または余白を更新しました。\n".into());
    } else if req.word_format.page.touched()
        && !grid_applied
        && spec.chars.is_none()
        && spec.lines.is_none()
    {
        notes.push("書式: 用紙、余白、または行数・字数を更新しました。\n".into());
    }
    if req.word_format.page_number.is_some() {
        notes.push("書式: フッターにページ番号を付けました。\n".into());
    }
    Ok(wrote || page_changed || footer_rid.is_some())
}

fn apply_body_grid_spacing(entries: &mut Vec<(String, Vec<u8>)>) -> Result<bool, String> {
    if let Some(index) = find_entry(entries, |name| file_name(name) == "styles.xml") {
        let xml = decode_owned(&entries[index].1, "styles.xml")?;
        let patched = docx_fmt::apply_grid_paragraph_spacing(&xml);
        return Ok(write_entry(entries, index, &patched));
    }
    let xml = docx_fmt::apply_grid_paragraph_spacing(&fresh_styles(None, None));
    entries.push(("word/styles.xml".into(), xml.into_bytes()));
    ensure_styles_part(entries);
    Ok(true)
}

fn patch_sect(
    sect: &str,
    spec: &PageSpec,
    font_pt: f64,
    footer_rid: Option<&str>,
    reference: Option<&docx_fmt::ResolvedPage>,
) -> Result<(String, bool), String> {
    let inner = inner_of(sect);
    let children = direct_children(inner);
    let sz = children.iter().find(|piece| piece.local == "pgSz");
    let mar = children.iter().find(|piece| piece.local == "pgMar");
    let (width, height, landscape, paper) = overlay_paper(sz.map(|piece| piece.raw.as_str()), spec);
    let (top, right, bottom, left, header, footer) =
        overlay_margins(mar.map(|piece| piece.raw.as_str()), spec, width, height);
    let resolved = finish_page(
        paper, landscape, width, height, top, right, bottom, left, header, footer, None, None,
        font_pt,
    )?;
    let grid = match reference {
        Some(reference) if same_paper(width, height, reference.width, reference.height) => {
            finish_page(
                paper, landscape, width, height, top, right, bottom, left, header, footer,
                spec.chars, spec.lines, font_pt,
            )?
            .grid
        }
        _ => None,
    };
    let mut updates = Vec::new();
    if spec.paper.is_some() || spec.landscape.is_some() {
        updates.push(Piece {
            local: "pgSz".into(),
            raw: docx_fmt::pg_sz_xml(&resolved),
        });
    }
    if spec.margin_top.is_some()
        || spec.margin_right.is_some()
        || spec.margin_bottom.is_some()
        || spec.margin_left.is_some()
    {
        updates.push(Piece {
            local: "pgMar".into(),
            raw: docx_fmt::pg_mar_xml(&resolved),
        });
    }
    let gridded = grid.is_some();
    if let Some((pitch, space)) = grid {
        updates.push(Piece {
            local: "docGrid".into(),
            raw: docx_fmt::doc_grid_xml(pitch, space),
        });
    }
    let mut next = if updates.is_empty() {
        sect.to_string()
    } else {
        set_element_children(sect, updates, sect_rank)
    };
    if let Some(rid) = footer_rid {
        if default_footer_id(&next).is_none() {
            next = insert_child(
                &next,
                Piece {
                    local: "footerReference".into(),
                    raw: format!("<w:footerReference w:type=\"default\" r:id=\"{rid}\"/>"),
                },
                sect_rank,
            );
        }
    }
    Ok((next, gridded))
}

fn insert_before_body_close(xml: &str, sect: &str) -> String {
    if let Some(at) = xml.rfind("</w:body>") {
        let mut out = String::with_capacity(xml.len() + sect.len());
        out.push_str(&xml[..at]);
        out.push_str(sect);
        out.push_str(&xml[at..]);
        return out;
    }
    format!("{xml}{sect}")
}

fn ensure_xmlns_r(xml: &str) -> String {
    if xml.contains("xmlns:r=") {
        return xml.to_string();
    }
    let Some(start) = xml.find("<w:document") else {
        return xml.to_string();
    };
    let Some(rel) = xml[start..].find('>') else {
        return xml.to_string();
    };
    let gt = start + rel;
    let mut out = String::with_capacity(xml.len() + 80);
    out.push_str(&xml[..gt]);
    out.push_str(
        " xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"",
    );
    out.push_str(&xml[gt..]);
    out
}

fn overlay_paper(existing: Option<&str>, spec: &PageSpec) -> (i32, i32, bool, Paper) {
    let existing_w = existing
        .and_then(|tag| attr_i32(tag, "w"))
        .unwrap_or(11_906);
    let existing_h = existing
        .and_then(|tag| attr_i32(tag, "h"))
        .unwrap_or(16_838);
    let existing_landscape = existing
        .and_then(|tag| attr_raw(tag, "w:orient"))
        .is_some_and(|value| value == "landscape");
    let paper = spec
        .paper
        .unwrap_or_else(|| paper_from_size(existing_w, existing_h));
    let landscape = spec.landscape.unwrap_or(existing_landscape);
    if spec.paper.is_some() || spec.landscape.is_some() {
        let (mut width, mut height) = paper.portrait_twips();
        if landscape {
            std::mem::swap(&mut width, &mut height);
        }
        (width, height, landscape, paper)
    } else {
        (existing_w, existing_h, existing_landscape, paper)
    }
}

/// A4 landscape is the same paper as A4 portrait. The grid then uses this
/// section's own width, so a wide page is not given the portrait pitch.
fn same_paper(width: i32, height: i32, other_w: i32, other_h: i32) -> bool {
    let (a, b) = ordered_pair(width, height);
    let (c, d) = ordered_pair(other_w, other_h);
    a == c && b == d
}

fn ordered_pair(width: i32, height: i32) -> (i32, i32) {
    if width <= height {
        (width, height)
    } else {
        (height, width)
    }
}

fn paper_from_size(width: i32, height: i32) -> Paper {
    let (w, h) = if width > height {
        (height, width)
    } else {
        (width, height)
    };
    for paper in [Paper::A4, Paper::A3, Paper::B5, Paper::Letter] {
        if paper.portrait_twips() == (w, h) {
            return paper;
        }
    }
    Paper::A4
}

fn overlay_margins(
    existing: Option<&str>,
    spec: &PageSpec,
    _width: i32,
    _height: i32,
) -> (i32, i32, i32, i32, i32, i32) {
    let top = spec
        .margin_top
        .or_else(|| existing.and_then(|tag| attr_i32(tag, "top")))
        .unwrap_or(1440);
    let right = spec
        .margin_right
        .or_else(|| existing.and_then(|tag| attr_i32(tag, "right")))
        .unwrap_or(1440);
    let bottom = spec
        .margin_bottom
        .or_else(|| existing.and_then(|tag| attr_i32(tag, "bottom")))
        .unwrap_or(1440);
    let left = spec
        .margin_left
        .or_else(|| existing.and_then(|tag| attr_i32(tag, "left")))
        .unwrap_or(1440);
    let header = existing
        .and_then(|tag| attr_i32(tag, "header"))
        .unwrap_or_else(|| top.min(720).max(0));
    let footer = existing
        .and_then(|tag| attr_i32(tag, "footer"))
        .unwrap_or_else(|| bottom.min(720).max(0));
    (top, right, bottom, left, header, footer)
}

fn install_page_number(
    entries: &mut Vec<(String, Vec<u8>)>,
    number: &PageNumber,
    font: Option<&FontChoice>,
    size_hp: Option<u32>,
) -> Result<String, String> {
    let document = find_entry(entries, |name| file_name(name) == "document.xml")
        .ok_or_else(|| "Word の本文がありません。".to_string())?;
    let document_xml = decode_owned(&entries[document].1, "document.xml")?;
    if let Some(target) = existing_default_footer(entries, &document_xml) {
        if let Some(index) = find_entry(entries, |name| same_part(name, &target)) {
            let xml = decode_owned(&entries[index].1, &target)?;
            let patched = upsert_page_paragraph(&xml, number, font, size_hp);
            let _ = write_entry(entries, index, &patched);
            if let Some(rid) = footer_rid_for_target(entries, &target) {
                refresh_extra_page_footers(entries, &document_xml, number, font, size_hp);
                return Ok(rid);
            }
        }
    }
    let part = next_footer_part(entries);
    let xml = docx_fmt::footer_xml(number, font, size_hp);
    entries.push((part.clone(), xml.into_bytes()));
    let target = file_name(&part).to_string();
    ensure_content_override(
        entries,
        &format!("/word/{target}"),
        docx_fmt::FOOTER_CONTENT_TYPE,
    );
    let rid = ensure_document_rel(entries, docx_fmt::FOOTER_REL, &target);
    refresh_extra_page_footers(entries, &document_xml, number, font, size_hp);
    Ok(rid)
}

fn refresh_extra_page_footers(
    entries: &mut Vec<(String, Vec<u8>)>,
    document: &str,
    number: &PageNumber,
    font: Option<&FontChoice>,
    size_hp: Option<u32>,
) {
    for kind in ["first", "even"] {
        let Some(target) = footer_target_of_type(entries, document, kind) else {
            continue;
        };
        let Some(index) = find_entry(entries, |name| same_part(name, &target)) else {
            continue;
        };
        let Ok(xml) = decode_owned(&entries[index].1, &target) else {
            continue;
        };
        if !has_page_field(&xml) {
            continue;
        }
        let patched = upsert_page_paragraph(&xml, number, font, size_hp);
        let _ = write_entry(entries, index, &patched);
    }
}

fn footer_target_of_type(
    entries: &[(String, Vec<u8>)],
    document: &str,
    kind: &str,
) -> Option<String> {
    let rid = footer_id_of_type(document, kind)?;
    let rels = document_rels(entries)?;
    rel_target(&rels, &rid)
}

fn footer_id_of_type(xml: &str, kind: &str) -> Option<String> {
    let mut rest = xml;
    while let Some(at) = rest.find("<w:footerReference") {
        let tail = &rest[at..];
        let end = tail
            .find("/>")
            .or_else(|| tail.find('>'))
            .unwrap_or(tail.len());
        let tag = &tail[..end];
        if attr_raw(tag, "w:type").as_deref() == Some(kind) {
            return attr_raw(tag, "r:id");
        }
        rest = &tail[end..];
    }
    None
}

fn upsert_page_paragraph(
    footer: &str,
    number: &PageNumber,
    font: Option<&FontChoice>,
    size_hp: Option<u32>,
) -> String {
    let paragraph = page_paragraph(number, font, size_hp);
    let mut replaced = false;
    let out = transform_elements(footer, "p", &mut |paragraph_xml| {
        if replaced || !has_page_field(paragraph_xml) {
            return None;
        }
        replaced = true;
        Some(paragraph.clone())
    });
    if replaced {
        out
    } else {
        insert_before_last_close(&out, &paragraph)
    }
}

fn page_paragraph(number: &PageNumber, font: Option<&FontChoice>, size_hp: Option<u32>) -> String {
    let full = docx_fmt::footer_xml(number, font, size_hp);
    let start = full.find("<w:p").unwrap_or(0);
    let end = full
        .rfind("</w:p>")
        .map(|at| at + "</w:p>".len())
        .unwrap_or(full.len());
    full[start..end].to_string()
}

fn has_page_field(paragraph: &str) -> bool {
    let mut rest = paragraph;
    while let Some(at) = rest.find("<w:instrText") {
        let tail = &rest[at..];
        let Some(gt) = tail.find('>') else { break };
        let Some(end) = tail[gt + 1..].find("</w:instrText") else {
            break;
        };
        let text = tail[gt + 1..gt + 1 + end].trim();
        if text.eq_ignore_ascii_case("PAGE") {
            return true;
        }
        rest = &tail[gt + 1 + end..];
    }
    false
}

fn ensure_legal_numbering(
    entries: &mut Vec<(String, Vec<u8>)>,
    em: i32,
    font: Option<&FontChoice>,
    levels: Option<&[docx_fmt::HeadingNumberLevel]>,
    changed: &mut bool,
) -> Result<(u32, bool), String> {
    if let Some(index) = find_entry(entries, |name| file_name(name) == "numbering.xml") {
        let xml = decode_owned(&entries[index].1, "numbering.xml")?;
        let (patched, num_id) = docx_fmt::ensure_legal_num(&xml, em, font, levels)?;
        let wrote = write_entry(entries, index, &patched);
        *changed |= wrote;
        ensure_content_override(
            entries,
            "/word/numbering.xml",
            docx_fmt::NUMBERING_CONTENT_TYPE,
        );
        let _ = ensure_document_rel(entries, docx_fmt::NUMBERING_REL, "numbering.xml");
        return Ok((num_id, wrote));
    }
    let (xml, num_id) = docx_fmt::fresh_numbering(em, font, levels);
    entries.push(("word/numbering.xml".into(), xml.into_bytes()));
    *changed = true;
    ensure_content_override(
        entries,
        "/word/numbering.xml",
        docx_fmt::NUMBERING_CONTENT_TYPE,
    );
    let _ = ensure_document_rel(entries, docx_fmt::NUMBERING_REL, "numbering.xml");
    Ok((num_id, true))
}

fn patch_paragraph(
    entries: &mut Vec<(String, Vec<u8>)>,
    edit: &ParagraphEdit,
    legal_num: Option<u32>,
) -> Result<bool, String> {
    let exact = !edit.keep_text && edit.patch.runs.is_none();
    let needle = if exact {
        edit.text.clone()
    } else {
        edit.match_text.clone()
    };
    let mut hits = Vec::new();
    for index in story_indexes(entries) {
        let xml = decode_owned(&entries[index].1, &entries[index].0)?;
        let count = count_paragraphs(&xml, &needle, exact);
        if count > 0 {
            hits.push((index, count));
        }
    }
    let total: usize = hits.iter().map(|(_, count)| *count).sum();
    if total == 0 {
        return Err(format!(
            "段落の指定「{}」に書式を付けられません。その段落だけに含まれる文字列を指定してください。",
            clip(&edit.match_text)
        ));
    }
    if total > 1 {
        return Err(format!(
            "段落の指定「{}」が {} 件あります。その段落だけの文字列を指定してください。",
            clip(&edit.match_text),
            total
        ));
    }
    let index = hits[0].0;
    let xml = decode_owned(&entries[index].1, &entries[index].0)?;
    let mut applied = false;
    let mut error = None;
    let patched = transform_elements(&xml, "p", &mut |paragraph| {
        if applied || !paragraph_matches(paragraph, &needle, exact) {
            return None;
        }
        match rewrite_paragraph(paragraph, edit, legal_num) {
            Ok(next) => {
                applied = true;
                Some(next)
            }
            Err(message) => {
                error = Some(message);
                None
            }
        }
    });
    if let Some(message) = error {
        return Err(message);
    }
    if !applied {
        return Err(format!(
            "段落の指定「{}」に書式を付けられません。",
            clip(&edit.match_text)
        ));
    }
    Ok(write_entry(entries, index, &patched))
}

fn rewrite_paragraph(
    paragraph: &str,
    edit: &ParagraphEdit,
    legal_num: Option<u32>,
) -> Result<String, String> {
    let mut paragraph = paragraph.to_string();
    if let Some(runs) = &edit.patch.runs {
        if complex_paragraph(&paragraph) {
            return Err(
                "この段落には図、欄、ハイパーリンク、または変更履歴があるため、run の置き換えはできません。書式だけを指定してください。"
                    .into(),
            );
        }
        paragraph = replace_runs(&paragraph, runs, &edit.patch.style.run);
    }
    if edit.patch.style.page_break_before
        || edit.patch.style.align.is_some()
        || edit.patch.style.line.is_some()
        || edit.patch.style.indent.is_some()
        || edit.patch.legal_level.is_some()
    {
        paragraph = merge_ppr(&paragraph, edit, legal_num);
    }
    if !edit.patch.style.run.is_empty() {
        paragraph = merge_runs(&paragraph, &edit.patch.style.run);
    }
    Ok(paragraph)
}

fn replace_runs(paragraph: &str, runs: &[docx_fmt::StyledRun], base: &RunStyle) -> String {
    let open_end = paragraph.find('>').map(|at| at + 1).unwrap_or(0);
    let open = &paragraph[..open_end];
    if open.trim_end().ends_with("/>") {
        let body = open.trim_end().trim_end_matches("/>").trim_end();
        let inner = docx_fmt::render_runs("", runs, base);
        return format!("{body}>{inner}</w:p>");
    }
    let inner = inner_of(paragraph);
    let ppr = direct_children(inner)
        .into_iter()
        .find(|piece| piece.local == "pPr")
        .map(|piece| piece.raw)
        .unwrap_or_default();
    let rendered = docx_fmt::render_runs("", runs, base);
    let qname = open[1..].split_whitespace().next().unwrap_or("w:p");
    let qname = qname.trim_end_matches('>').trim_end_matches('/');
    format!("{open}{ppr}{rendered}</{qname}>")
}

fn merge_ppr(paragraph: &str, edit: &ParagraphEdit, legal_num: Option<u32>) -> String {
    let mut updates = Vec::new();
    if edit.patch.style.page_break_before {
        updates.push(Piece {
            local: "pageBreakBefore".into(),
            raw: "<w:pageBreakBefore/>".into(),
        });
    }
    if let Some(level) = edit.patch.legal_level {
        let num_id = legal_num.unwrap_or(1);
        let ilvl = u32::from(level.saturating_sub(1));
        updates.push(Piece {
            local: "numPr".into(),
            raw: format!(
                "<w:numPr><w:ilvl w:val=\"{ilvl}\"/><w:numId w:val=\"{num_id}\"/></w:numPr>"
            ),
        });
    }
    if let Some(line) = &edit.patch.style.line {
        let existing = ppr_child(paragraph, "spacing");
        updates.push(Piece {
            local: "spacing".into(),
            raw: merge_spacing(existing.as_deref(), line),
        });
    }
    if let Some(indent) = &edit.patch.style.indent {
        let existing = ppr_child(paragraph, "ind");
        updates.push(Piece {
            local: "ind".into(),
            raw: merge_ind(existing.as_deref(), indent),
        });
    }
    if let Some(align) = edit.patch.style.align {
        updates.push(Piece {
            local: "jc".into(),
            raw: format!("<w:jc w:val=\"{}\"/>", align.as_str()),
        });
    }
    if updates.is_empty() {
        return paragraph.to_string();
    }
    if ppr_child(paragraph, "pPr").is_some() || paragraph.contains("<w:pPr") {
        return transform_elements(paragraph, "pPr", &mut |ppr| {
            Some(set_element_children(
                ppr,
                updates.clone(),
                docx_fmt::ppr_rank,
            ))
        });
    }
    let ppr = set_element_children("<w:pPr></w:pPr>", updates, docx_fmt::ppr_rank);
    insert_after_root_open(paragraph, &ppr)
}

fn ppr_child(paragraph: &str, local: &str) -> Option<String> {
    let inner = inner_of(paragraph);
    direct_children(inner)
        .into_iter()
        .find(|piece| piece.local == "pPr")
        .and_then(|ppr| {
            direct_children(inner_of(&ppr.raw))
                .into_iter()
                .find(|piece| piece.local == local)
                .map(|piece| piece.raw)
        })
}

fn merge_spacing(existing: Option<&str>, line: &LineSpacing) -> String {
    let (value, rule) = match line {
        LineSpacing::Multiple(line) => (*line, "auto"),
        LineSpacing::Exact(twips) => (*twips, "exact"),
    };
    let mut attrs = vec![
        ("before", attr_raw(existing.unwrap_or(""), "w:before")),
        (
            "beforeLines",
            attr_raw(existing.unwrap_or(""), "w:beforeLines"),
        ),
        (
            "beforeAutospacing",
            attr_raw(existing.unwrap_or(""), "w:beforeAutospacing"),
        ),
        ("after", attr_raw(existing.unwrap_or(""), "w:after")),
        (
            "afterLines",
            attr_raw(existing.unwrap_or(""), "w:afterLines"),
        ),
        (
            "afterAutospacing",
            attr_raw(existing.unwrap_or(""), "w:afterAutospacing"),
        ),
    ];
    let mut out = String::from("<w:spacing");
    for (name, value) in attrs.drain(..) {
        if let Some(value) = value {
            out.push_str(&format!(" w:{name}=\"{value}\""));
        }
    }
    out.push_str(&format!(" w:line=\"{value}\" w:lineRule=\"{rule}\"/>"));
    out
}

fn merge_ind(existing: Option<&str>, indent: &docx_fmt::Indents) -> String {
    let left = indent
        .left
        .map(|n| n.to_string())
        .or_else(|| attr_raw(existing.unwrap_or(""), "w:left"));
    let right = indent
        .right
        .map(|n| n.to_string())
        .or_else(|| attr_raw(existing.unwrap_or(""), "w:right"));
    let first = if indent.hanging.is_some() {
        None
    } else {
        indent
            .first
            .map(|n| n.to_string())
            .or_else(|| attr_raw(existing.unwrap_or(""), "w:firstLine"))
    };
    let hanging = if indent.first.is_some() {
        None
    } else {
        indent
            .hanging
            .map(|n| n.to_string())
            .or_else(|| attr_raw(existing.unwrap_or(""), "w:hanging"))
    };
    let mut out = String::from("<w:ind");
    if let Some(value) = left {
        out.push_str(&format!(" w:left=\"{value}\""));
    }
    if let Some(value) = right {
        out.push_str(&format!(" w:right=\"{value}\""));
    }
    if let Some(value) = hanging {
        out.push_str(&format!(" w:hanging=\"{value}\""));
    } else if let Some(value) = first {
        out.push_str(&format!(" w:firstLine=\"{value}\""));
    }
    out.push_str("/>");
    out
}

fn merge_runs(paragraph: &str, style: &RunStyle) -> String {
    transform_elements(paragraph, "r", &mut |run| Some(merge_run(run, style)))
}

fn merge_run(run: &str, style: &RunStyle) -> String {
    if run.contains("<w:rPr") || run.contains(":rPr") {
        return transform_elements(run, "rPr", &mut |rpr| {
            Some(merge_rpr(rpr, style, style.size_hp.is_some()))
        });
    }
    let rpr = merge_rpr("<w:rPr></w:rPr>", style, style.size_hp.is_some());
    set_element_children(
        run,
        vec![Piece {
            local: "rPr".into(),
            raw: rpr,
        }],
        run_rank,
    )
}

fn merge_rpr(rpr: &str, style: &RunStyle, with_size: bool) -> String {
    let mut updates = Vec::new();
    if let Some(font) = &style.font {
        updates.push(Piece {
            local: "rFonts".into(),
            raw: rfonts_xml(font),
        });
    }
    if let Some(bold) = style.bold {
        updates.push(Piece {
            local: "b".into(),
            raw: if bold {
                "<w:b/>".into()
            } else {
                "<w:b w:val=\"0\"/>".into()
            },
        });
        updates.push(Piece {
            local: "bCs".into(),
            raw: if bold {
                "<w:bCs/>".into()
            } else {
                "<w:bCs w:val=\"0\"/>".into()
            },
        });
    }
    if let Some(italic) = style.italic {
        updates.push(Piece {
            local: "i".into(),
            raw: if italic {
                "<w:i/>".into()
            } else {
                "<w:i w:val=\"0\"/>".into()
            },
        });
        updates.push(Piece {
            local: "iCs".into(),
            raw: if italic {
                "<w:iCs/>".into()
            } else {
                "<w:iCs w:val=\"0\"/>".into()
            },
        });
    }
    if with_size {
        if let Some(hp) = style.size_hp {
            updates.push(Piece {
                local: "sz".into(),
                raw: format!("<w:sz w:val=\"{hp}\"/>"),
            });
            updates.push(Piece {
                local: "szCs".into(),
                raw: format!("<w:szCs w:val=\"{hp}\"/>"),
            });
        }
    }
    if let Some(underline) = style.underline {
        updates.push(Piece {
            local: "u".into(),
            raw: if underline {
                "<w:u w:val=\"single\"/>".into()
            } else {
                "<w:u w:val=\"none\"/>".into()
            },
        });
    }
    if updates.is_empty() {
        return rpr.to_string();
    }
    set_element_children(rpr, updates, rpr_rank)
}

fn rewrite_story_fonts(xml: &str, fonts: &str) -> String {
    transform_elements(xml, "r", &mut |run| {
        if run_is_symbol_or_code(run) {
            return None;
        }
        let next = replace_plain_rfonts(run, fonts);
        if next == run {
            None
        } else {
            Some(next)
        }
    })
}

fn rewrite_numbering_fonts(xml: &str, fonts: &str) -> String {
    transform_elements(xml, "lvl", &mut |lvl| {
        if docx_fmt::is_bullet_level(lvl) {
            return None;
        }
        let next = replace_plain_rfonts(lvl, fonts);
        if next == lvl {
            None
        } else {
            Some(next)
        }
    })
}

fn replace_plain_rfonts(xml: &str, fonts: &str) -> String {
    transform_elements(xml, "rFonts", &mut |el| {
        if docx_fmt::rfonts_is_preserved(el) {
            None
        } else {
            Some(fonts.to_string())
        }
    })
}

fn run_is_symbol_or_code(run: &str) -> bool {
    run.contains("<w:sym") || run.contains(":sym ") || transform_has_preserved_font(run)
}

fn transform_has_preserved_font(xml: &str) -> bool {
    let mut found = false;
    let _ = transform_elements(xml, "rFonts", &mut |el| {
        if docx_fmt::rfonts_is_preserved(el) {
            found = true;
        }
        None
    });
    found
}

fn paragraph_keeps_size(paragraph: &str, styles: &str) -> bool {
    if paragraph_is_heading(paragraph, styles) {
        return true;
    }
    if let Some(id) = pstyle_of(paragraph) {
        if style_is_title(styles, &id, 0) {
            return true;
        }
    }
    false
}

fn paragraph_is_heading(paragraph: &str, styles: &str) -> bool {
    if let Some(id) = pstyle_of(paragraph) {
        if style_is_heading(styles, &id, 0) {
            return true;
        }
    }
    ppr_child(paragraph, "outlineLvl").is_some()
}

fn style_is_title(styles: &str, id: &str, depth: u8) -> bool {
    if depth > 8 {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "title" | "subtitle" | "タイトル" | "サブタイトル" | "表題" | "副題"
    ) {
        return true;
    }
    let needle = format!("w:styleId=\"{id}\"");
    let Some(at) = styles.find(&needle) else {
        return false;
    };
    let end = styles[at..]
        .find("</w:style>")
        .map(|i| at + i)
        .unwrap_or(styles.len());
    let body = &styles[at..end];
    if style_name_is_title(body) {
        return true;
    }
    if let Some(based) = attr_after(body, "<w:basedOn", "w:val") {
        return style_is_title(styles, &based, depth + 1);
    }
    false
}

fn style_name_is_title(style_xml: &str) -> bool {
    for name in [
        "Title",
        "Subtitle",
        "title",
        "subtitle",
        "表題",
        "副題",
        "タイトル",
        "サブタイトル",
    ] {
        if style_xml.contains(&format!("<w:name w:val=\"{name}\"")) {
            return true;
        }
    }
    false
}

fn pstyle_of(paragraph: &str) -> Option<String> {
    let ppr = ppr_child(paragraph, "pStyle")?;
    attr_raw(&ppr, "w:val")
}

fn style_is_heading(styles: &str, id: &str, depth: u8) -> bool {
    if depth > 8 {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    if lower.starts_with("heading") || lower.starts_with("見出し") {
        return true;
    }
    let needle = format!("w:styleId=\"{id}\"");
    let Some(at) = styles.find(&needle) else {
        return false;
    };
    let end = styles[at..]
        .find("</w:style>")
        .map(|i| at + i)
        .unwrap_or(styles.len());
    let body = &styles[at..end];
    if body.contains("w:val=\"heading") || body.contains("<w:outlineLvl") {
        return true;
    }
    if let Some(based) = attr_after(body, "<w:basedOn", "w:val") {
        return style_is_heading(styles, &based, depth + 1);
    }
    false
}

fn paragraph_matches(paragraph: &str, needle: &str, exact: bool) -> bool {
    let text = body_text(paragraph);
    if exact {
        text == needle
    } else {
        !needle.is_empty() && text.contains(needle)
    }
}

fn count_paragraphs(xml: &str, needle: &str, exact: bool) -> usize {
    let mut count = 0usize;
    let _ = transform_elements(xml, "p", &mut |paragraph| {
        if paragraph_matches(paragraph, needle, exact) {
            count += 1;
        }
        None
    });
    count
}

fn body_text(paragraph: &str) -> String {
    fn walk(xml: &str, out: &mut String) {
        for child in direct_children(xml) {
            if child.local == "p" || child.local == "del" || child.local == "moveFrom" {
                continue;
            }
            if child.local == "t" {
                out.push_str(&docx_fmt::plain_text(&child.raw));
            } else {
                walk(inner_of(&child.raw), out);
            }
        }
    }
    let mut out = String::new();
    walk(inner_of(paragraph), &mut out);
    out
}

fn complex_paragraph(paragraph: &str) -> bool {
    [
        "<w:drawing",
        "<w:pict",
        "<w:object",
        "<w:fldChar",
        "<w:hyperlink",
        "<w:del",
        "<w:ins",
        "<w:sdt",
        "<w:tbl",
        "<w:comment",
        "AlternateContent",
    ]
    .iter()
    .any(|marker| paragraph.contains(marker))
}

fn current_size_hp(entries: &[(String, Vec<u8>)]) -> Option<u32> {
    let styles = styles_text(entries);
    if styles.is_empty() {
        return None;
    }
    if let Some(style) = normal_style_slice(&styles) {
        if let Some(hp) = first_sz(style) {
            return Some(hp);
        }
    }
    first_sz(&styles)
}

fn normal_style_slice(styles: &str) -> Option<&str> {
    let at = styles
        .find("w:styleId=\"Normal\"")
        .or_else(|| styles.find("w:styleId=\"normal\""))?;
    let start = styles[..at].rfind("<w:style").unwrap_or(at);
    let end = styles[at..].find("</w:style>").map(|i| at + i)?;
    Some(&styles[start..end])
}

fn first_sz(xml: &str) -> Option<u32> {
    let at = xml.find("<w:sz ")?;
    let tag = &xml[at..];
    let end = tag.find('>').unwrap_or(tag.len());
    attr_raw(&tag[..end], "w:val")?.parse().ok()
}

fn styles_text(entries: &[(String, Vec<u8>)]) -> String {
    find_entry(entries, |name| file_name(name) == "styles.xml")
        .and_then(|index| decode_xml_bytes(&entries[index].1))
        .unwrap_or_default()
}

fn fresh_styles(font: Option<&FontChoice>, size_hp: Option<u32>) -> String {
    let rpr = defaults_inner(font, size_hp);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
<w:docDefaults><w:rPrDefault>{rpr}</w:rPrDefault></w:docDefaults>\
<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/>{rpr}</w:style>\
</w:styles>"
    )
}

fn ensure_styles_part(entries: &mut Vec<(String, Vec<u8>)>) {
    ensure_content_override(
        entries,
        "/word/styles.xml",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
    );
    let _ = ensure_document_rel(
        entries,
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles",
        "styles.xml",
    );
}

fn existing_default_footer(entries: &[(String, Vec<u8>)], document: &str) -> Option<String> {
    let rid = default_footer_id(document)?;
    let rels = document_rels(entries)?;
    rel_target(&rels, &rid)
}

fn footer_rid_for_target(entries: &[(String, Vec<u8>)], target: &str) -> Option<String> {
    let rels = document_rels(entries)?;
    let file = file_name(target);
    let mut rest = rels.as_str();
    while let Some(at) = rest.find("<Relationship ") {
        let tail = &rest[at..];
        let end = tail.find("/>").unwrap_or(tail.len());
        let tag = &tail[..end];
        if tag.contains(file) {
            if let Some(id) = attr_raw(tag, "Id") {
                return Some(id);
            }
        }
        rest = &tail[end..];
    }
    None
}

fn default_footer_id(xml: &str) -> Option<String> {
    let mut rest = xml;
    while let Some(at) = rest.find("<w:footerReference") {
        let tail = &rest[at..];
        let end = tail
            .find("/>")
            .or_else(|| tail.find('>'))
            .unwrap_or(tail.len());
        let tag = &tail[..end];
        let kind = attr_raw(tag, "w:type").unwrap_or_else(|| "default".into());
        if kind == "default" {
            return attr_raw(tag, "r:id");
        }
        rest = &tail[end..];
    }
    None
}

fn document_rels(entries: &[(String, Vec<u8>)]) -> Option<String> {
    let index = find_entry(entries, |name| {
        let lower = name.replace('\\', "/").to_ascii_lowercase();
        lower.ends_with("word/_rels/document.xml.rels")
    })?;
    decode_xml_bytes(&entries[index].1)
}

fn rel_target(rels: &str, id: &str) -> Option<String> {
    let needle = format!("Id=\"{id}\"");
    let at = rels.find(&needle)?;
    let end = rels[at..].find("/>").map(|i| at + i).unwrap_or(rels.len());
    let target = attr_raw(&rels[at..end], "Target")?;
    let file = target.rsplit(['/', '\\']).next().unwrap_or(&target);
    Some(format!("word/{file}"))
}

fn next_footer_part(entries: &[(String, Vec<u8>)]) -> String {
    for n in 1..50 {
        let name = format!("word/footer{n}.xml");
        if !entries.iter().any(|(entry, _)| same_part(entry, &name)) {
            return name;
        }
    }
    "word/footer-argos.xml".into()
}

fn ensure_content_override(entries: &mut Vec<(String, Vec<u8>)>, part: &str, content_type: &str) {
    let Some(index) = find_entry(entries, |name| {
        file_name(name).eq_ignore_ascii_case("[Content_Types].xml")
    }) else {
        return;
    };
    let Ok(xml) = decode_owned(&entries[index].1, "[Content_Types].xml") else {
        return;
    };
    let patched = docx_fmt::add_override(&xml, part, content_type);
    let _ = write_entry(entries, index, &patched);
}

fn ensure_document_rel(
    entries: &mut Vec<(String, Vec<u8>)>,
    rel_type: &str,
    target: &str,
) -> String {
    let rels_name = "word/_rels/document.xml.rels";
    if let Some(index) = find_entry(entries, |name| same_part(name, rels_name)) {
        let xml = decode_owned(&entries[index].1, rels_name).unwrap_or_default();
        let (patched, id) = docx_fmt::add_relationship(&xml, rel_type, target);
        let _ = write_entry(entries, index, &patched);
        return id;
    }
    let (xml, id) = docx_fmt::add_relationship("", rel_type, target);
    entries.push((rels_name.into(), xml.into_bytes()));
    id
}

fn insert_child(full: &str, piece: Piece, rank: fn(&str) -> i32) -> String {
    let inner = inner_of(full);
    let mut children = direct_children(inner);
    let new_rank = rank(&piece.local);
    let idx = children
        .iter()
        .position(|child| {
            let child_rank = rank(&child.local);
            child_rank < 10_000 && child_rank > new_rank
        })
        .unwrap_or(children.len());
    children.insert(idx, piece);
    rebuild_element(
        full,
        &children
            .into_iter()
            .map(|child| child.raw)
            .collect::<String>(),
    )
}

fn insert_after_root_open(full: &str, piece: &str) -> String {
    let Some(gt) = full.find('>') else {
        return full.to_string();
    };
    let mut out = String::new();
    out.push_str(&full[..=gt]);
    out.push_str(piece);
    out.push_str(&full[gt + 1..]);
    out
}

fn insert_before_last_close(full: &str, piece: &str) -> String {
    let Some(at) = full.rfind("</") else {
        return format!("{full}{piece}");
    };
    let mut out = String::new();
    out.push_str(&full[..at]);
    out.push_str(piece);
    out.push_str(&full[at..]);
    out
}

fn rebuild_element(full: &str, inner: &str) -> String {
    let Some(gt) = full.find('>') else {
        return full.to_string();
    };
    let open = &full[..=gt];
    if open.trim_end().ends_with("/>") {
        let body = open.trim_end().trim_end_matches("/>").trim_end();
        let qname = body[1..].split_whitespace().next().unwrap_or("w:sectPr");
        return format!("{body}>{inner}</{qname}>");
    }
    let qname = full[1..gt].split_whitespace().next().unwrap_or("w:sectPr");
    format!("{open}{inner}</{qname}>")
}

fn inner_of(raw: &str) -> &str {
    let Some(gt) = raw.find('>') else {
        return "";
    };
    if raw[..gt].trim_end().ends_with('/') {
        return "";
    }
    let Some(end) = raw.rfind("</") else {
        return "";
    };
    if end <= gt {
        return "";
    }
    &raw[gt + 1..end]
}

fn attr_i32(tag: &str, local: &str) -> Option<i32> {
    attr_raw(tag, &format!("w:{local}")).and_then(|text| text.parse().ok())
}

fn attr_raw(tag: &str, name: &str) -> Option<String> {
    let key = format!("{name}=\"");
    let at = tag.find(&key)?;
    let tail = &tag[at + key.len()..];
    let end = tail.find('"')?;
    Some(tail[..end].to_string())
}

fn attr_after(xml: &str, start_marker: &str, name: &str) -> Option<String> {
    let at = xml.find(start_marker)?;
    let tail = &xml[at..];
    // The start tag only. A fixed window panics on a short style, and can split
    // a multibyte character such as a Japanese style name.
    let end = tail.find('>').unwrap_or(tail.len());
    attr_raw(&tail[..end], name)
}

fn stories_use_argos_numbering(entries: &[(String, Vec<u8>)]) -> Result<bool, String> {
    let Some(index) = find_entry(entries, |name| file_name(name) == "numbering.xml") else {
        return Ok(false);
    };
    let numbering = decode_owned(&entries[index].1, "numbering.xml")?;
    let mut stories = Vec::new();
    for index in story_indexes(entries) {
        stories.push(decode_owned(&entries[index].1, &entries[index].0)?);
    }
    Ok(docx_fmt::stories_reference_legal_numbering(
        &numbering,
        &stories,
    ))
}

fn story_indexes(entries: &[(String, Vec<u8>)]) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(index, (name, _))| super::docx::is_word_story(name).then_some(index))
        .collect()
}

fn find_entry(entries: &[(String, Vec<u8>)], pred: impl Fn(&str) -> bool) -> Option<usize> {
    entries.iter().position(|(name, _)| pred(name))
}

fn write_entry(entries: &mut [(String, Vec<u8>)], index: usize, xml: &str) -> bool {
    let bytes = xml.as_bytes();
    if entries[index].1 == bytes {
        return false;
    }
    entries[index].1 = bytes.to_vec();
    true
}

fn decode_owned(bytes: &[u8], name: &str) -> Result<String, String> {
    decode_xml_bytes(bytes).ok_or_else(|| format!("{name} を文字列として読めません。"))
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn same_part(path: &str, expected: &str) -> bool {
    path.replace('\\', "/").eq_ignore_ascii_case(expected)
}

fn clip(text: &str) -> String {
    let trimmed = text.replace(['\n', '\r', '\t'], " ");
    let count = trimmed.chars().count();
    if count <= 40 {
        trimmed
    } else {
        format!("{}…", trimmed.chars().take(40).collect::<String>())
    }
}
