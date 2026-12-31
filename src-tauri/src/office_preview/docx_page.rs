//! Split a Word story into sheets from `sectPr` and explicit breaks.
//!
//! Heights are estimated from font size and the CSS line box. They are not
//! Word's line metrics, so a long page can break a few lines away from Word.
//! An explicit break still starts a new sheet.

#[cfg(test)]
use super::Align;
use super::{DocBlock, DocPage, TableRow, TextRun};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SectionStart {
    NextPage,
    OddPage,
    EvenPage,
    Continuous,
    Other,
}

impl SectionStart {
    pub(super) fn parse(value: &str) -> Self {
        match value {
            "nextPage" => Self::NextPage,
            "oddPage" => Self::OddPage,
            "evenPage" => Self::EvenPage,
            "continuous" => Self::Continuous,
            _ => Self::Other,
        }
    }

    pub(super) fn starts_new_page(self) -> bool {
        matches!(self, Self::NextPage | Self::OddPage | Self::EvenPage)
    }
}

#[derive(Clone, Debug)]
pub(super) struct SectionProps {
    pub start: SectionStart,
    pub page: PageBox,
}

impl SectionProps {
    pub(super) fn defaults() -> Self {
        Self {
            start: SectionStart::NextPage,
            page: PageBox::a4(),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct PageBox {
    pub width_px: u32,
    pub height_px: u32,
    pub margin_top_px: u32,
    pub margin_right_px: u32,
    pub margin_bottom_px: u32,
    pub margin_left_px: u32,
}

impl PageBox {
    pub(super) fn a4() -> Self {
        Self::from_parts(None, None, false, None, None, None, None)
    }

    pub(super) fn from_parts(
        width_twips: Option<f64>,
        height_twips: Option<f64>,
        landscape: bool,
        top: Option<f64>,
        right: Option<f64>,
        bottom: Option<f64>,
        left: Option<f64>,
    ) -> Self {
        let (width, height) = if width_twips.is_some_and(|value| !sane_page_twips(value))
            || height_twips.is_some_and(|value| !sane_page_twips(value))
        {
            (11_906.0, 16_838.0)
        } else {
            let mut width = positive_or(width_twips, 11_906.0);
            let mut height = positive_or(height_twips, 16_838.0);
            if landscape && width < height {
                std::mem::swap(&mut width, &mut height);
            }
            (width, height)
        };
        Self {
            width_px: twips_to_px(width),
            height_px: twips_to_px(height),
            margin_top_px: twips_to_px(non_negative_or(top, 1_440.0)),
            margin_right_px: twips_to_px(non_negative_or(right, 1_440.0)),
            margin_bottom_px: twips_to_px(non_negative_or(bottom, 1_440.0)),
            margin_left_px: twips_to_px(non_negative_or(left, 1_440.0)),
        }
    }

    fn to_page(&self, block_indices: Vec<u32>) -> DocPage {
        DocPage {
            width_px: self.width_px,
            height_px: self.height_px,
            margin_top_px: self.margin_top_px,
            margin_right_px: self.margin_right_px,
            margin_bottom_px: self.margin_bottom_px,
            margin_left_px: self.margin_left_px,
            block_indices,
        }
    }
}

fn sane_page_twips(value: f64) -> bool {
    value.is_finite() && value > 0.0 && value * 96.0 / 1440.0 <= 8_000.0
}

pub(super) struct SectionIn {
    pub start: SectionStart,
    pub page: PageBox,
    pub blocks: Vec<DocBlock>,
}

pub(super) fn layout_sections(sections: Vec<SectionIn>) -> (Vec<DocBlock>, Vec<DocPage>) {
    let mut flat = Vec::new();
    let mut pages = Vec::new();
    let mut indices = Vec::new();
    let mut used = 0.0f32;
    let mut geom = sections
        .first()
        .map(|section| section.page.clone())
        .unwrap_or_else(PageBox::a4);
    let mut trailing_break = false;

    for (index, section) in sections.into_iter().enumerate() {
        if index > 0 && section.start.starts_new_page() && !indices.is_empty() {
            pages.push(geom.to_page(std::mem::take(&mut indices)));
            push_break(&mut flat);
            used = 0.0;
            trailing_break = false;
            geom = section.page.clone();
        } else if index == 0 || section.start.starts_new_page() {
            geom = section.page.clone();
        }
        let next_geom = section.page.clone();
        for block in section.blocks {
            if matches!(block, DocBlock::PageBreak) {
                push_break(&mut flat);
                pages.push(geom.to_page(std::mem::take(&mut indices)));
                used = 0.0;
                geom = next_geom.clone();
                trailing_break = true;
                continue;
            }
            if paragraph_break_before(&block) && !indices.is_empty() {
                pages.push(geom.to_page(std::mem::take(&mut indices)));
                push_break(&mut flat);
                used = 0.0;
                geom = next_geom.clone();
            }
            let (content_w, limit) = content_box(&geom);
            let mut block = block;
            clamp_block_indent(&mut block, content_w);
            let height = block_height(&block, content_w);
            if !indices.is_empty() && used + height > limit {
                pages.push(geom.to_page(std::mem::take(&mut indices)));
                used = 0.0;
                geom = next_geom.clone();
            }
            indices.push(flat.len() as u32);
            flat.push(block);
            used += height;
            trailing_break = false;
        }
    }
    if !indices.is_empty() || trailing_break || pages.is_empty() {
        pages.push(geom.to_page(indices));
    }
    (flat, pages)
}

fn paragraph_break_before(block: &DocBlock) -> bool {
    matches!(
        block,
        DocBlock::Paragraph {
            page_break_before: true,
            ..
        }
    )
}

fn push_break(blocks: &mut Vec<DocBlock>) {
    if !matches!(blocks.last(), Some(DocBlock::PageBreak)) {
        blocks.push(DocBlock::PageBreak);
    }
}

fn content_box(page: &PageBox) -> (f32, f32) {
    let width = (page.width_px as i32 - page.margin_left_px as i32 - page.margin_right_px as i32)
        .max(48) as f32;
    let height = (page.height_px as i32 - page.margin_top_px as i32 - page.margin_bottom_px as i32)
        .max(24) as f32;
    (width, height)
}

fn clamp_block_indent(block: &mut DocBlock, content_width: f32) {
    match block {
        DocBlock::Paragraph {
            indent_left_px,
            indent_right_px,
            text_indent_px,
            ..
        } => {
            let max = content_width.max(0.0).round() as i32;
            *indent_left_px = (*indent_left_px).clamp(-max, max);
            *indent_right_px = (*indent_right_px).clamp(-max, max);
            *text_indent_px = (*text_indent_px).clamp(-max, max);
        }
        DocBlock::Table {
            rows,
            col_widths_px,
            ..
        } => {
            let span_fallback = content_width;
            for row in rows {
                let span: u32 = row.cells.iter().map(|cell| cell.colspan.max(1)).sum();
                let even = (span_fallback / span.max(1) as f32).max(24.0);
                let mut col = 0usize;
                for cell in &mut row.cells {
                    let width = cell_width(col_widths_px, col, cell.colspan.max(1), even);
                    for child in &mut cell.blocks {
                        clamp_block_indent(child, width);
                    }
                    col += cell.colspan.max(1) as usize;
                }
            }
        }
        DocBlock::PageBreak => {}
    }
}

fn cell_width(widths: &[u32], start: usize, span: u32, fallback: f32) -> f32 {
    if widths.is_empty() {
        return fallback;
    }
    let mut sum = 0u32;
    for offset in 0..span as usize {
        if let Some(width) = widths.get(start + offset) {
            sum = sum.saturating_add(*width);
        }
    }
    if sum == 0 {
        fallback
    } else {
        sum as f32
    }
}

fn block_height(block: &DocBlock, content_width: f32) -> f32 {
    match block {
        DocBlock::PageBreak => 0.0,
        DocBlock::Paragraph {
            heading,
            runs,
            indent_left_px,
            indent_right_px,
            ..
        } => {
            let width =
                (content_width - *indent_left_px as f32 - *indent_right_px as f32).max(24.0);
            paragraph_height(*heading, runs, width)
        }
        DocBlock::Table { rows, .. } => table_height(rows, content_width),
    }
}

fn paragraph_height(heading: u8, runs: &[TextRun], content_width: f32) -> f32 {
    let pt = paragraph_pt(heading, runs);
    let font_px = pt * 96.0 / 72.0;
    let text: String = runs.iter().map(|run| run.text.as_str()).collect();
    let lines = line_count(&text, font_px, content_width).max(1);
    font_px * 1.55 * lines as f32 + font_px * 0.45
}

fn paragraph_pt(heading: u8, runs: &[TextRun]) -> f32 {
    let from_runs = runs
        .iter()
        .filter_map(|run| run.font_size_pt)
        .fold(0.0f32, f32::max);
    if from_runs > 0.0 {
        return from_runs;
    }
    match heading {
        1 => 20.0,
        2 => 16.0,
        3 => 14.0,
        4..=6 => 12.0,
        _ => 11.0,
    }
}

fn table_height(rows: &[TableRow], content_width: f32) -> f32 {
    let mut height = 11.0 * 96.0 / 72.0 * 0.6;
    for row in rows {
        let span: u32 = row.cells.iter().map(|cell| cell.colspan.max(1)).sum();
        let cell_width = (content_width / span.max(1) as f32).max(24.0);
        let mut row_height: f32 = 11.0 * 96.0 / 72.0 * 1.55;
        for cell in &row.cells {
            let mut cell_height = 0.0f32;
            for block in &cell.blocks {
                cell_height += block_height(block, cell_width);
            }
            row_height = row_height.max(cell_height + 8.0);
        }
        height += row_height;
    }
    height
}

fn line_count(text: &str, font_px: f32, content_width: f32) -> u32 {
    if text.is_empty() {
        return 1;
    }
    let width_em = (content_width / font_px.max(1.0)).max(1.0);
    let mut lines = 1u32;
    let mut used = 0.0f32;
    for ch in text.chars() {
        if ch == '\n' {
            lines = lines.saturating_add(1);
            used = 0.0;
            continue;
        }
        let width = char_units(ch);
        if used > 0.0 && used + width > width_em + 0.01 {
            lines = lines.saturating_add(1);
            used = width;
        } else {
            used += width;
        }
    }
    lines
}

fn char_units(ch: char) -> f32 {
    if ch == '\t' {
        return 4.0;
    }
    match ch {
        '\u{1100}'..='\u{115F}'
        | '\u{2329}'..='\u{232A}'
        | '\u{2E80}'..='\u{A4CF}'
        | '\u{AC00}'..='\u{D7A3}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FE10}'..='\u{FE19}'
        | '\u{FE30}'..='\u{FE6F}'
        | '\u{FF00}'..='\u{FF60}'
        | '\u{FFE0}'..='\u{FFE6}' => 1.0,
        _ => 0.5,
    }
}

fn positive_or(value: Option<f64>, fallback: f64) -> f64 {
    match value {
        Some(value) if value.is_finite() && value > 0.0 => value,
        _ => fallback,
    }
}

fn non_negative_or(value: Option<f64>, fallback: f64) -> f64 {
    match value {
        Some(value) if value.is_finite() && value >= 0.0 => value,
        _ => fallback,
    }
}

fn twips_to_px(twips: f64) -> u32 {
    (twips * 96.0 / 1440.0).round().clamp(0.0, 8_000.0) as u32
}

#[cfg(test)]
fn plain_paragraph(text: &str) -> DocBlock {
    DocBlock::Paragraph {
        heading: 0,
        align: Align::Left,
        runs: vec![TextRun {
            text: text.to_string(),
            bold: false,
            italic: false,
            font_size_pt: None,
            font_family: None,
            underline: false,
        }],
        page_break_before: false,
        indent_left_px: 0,
        indent_right_px: 0,
        text_indent_px: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn short_page() -> PageBox {
        PageBox::from_parts(
            Some(11_906.0),
            Some(300.0),
            false,
            Some(0.0),
            Some(0.0),
            Some(0.0),
            Some(0.0),
        )
    }

    fn tall_page() -> PageBox {
        PageBox::from_parts(
            Some(11_906.0),
            Some(16_838.0),
            false,
            Some(720.0),
            Some(720.0),
            Some(720.0),
            Some(720.0),
        )
    }

    #[test]
    fn a4_twips_become_css_pixels() {
        let page = PageBox::a4();
        assert_eq!(page.width_px, 794);
        assert_eq!(page.height_px, 1123);
        assert_eq!(page.margin_top_px, 96);
    }

    #[test]
    fn explicit_break_splits_even_when_the_text_would_fit() {
        let mut second = plain_paragraph("後");
        if let DocBlock::Paragraph {
            page_break_before, ..
        } = &mut second
        {
            *page_break_before = true;
        }
        let sections = vec![SectionIn {
            start: SectionStart::NextPage,
            page: tall_page(),
            blocks: vec![plain_paragraph("前"), second],
        }];
        let (flat, pages) = layout_sections(sections);
        assert!(matches!(flat[1], DocBlock::PageBreak));
        assert_eq!(pages.len(), 2);
        assert!(page_text(&flat, &pages[0]).contains("前"));
        assert!(!page_text(&flat, &pages[0]).contains("後"));
        assert!(page_text(&flat, &pages[1]).contains("後"));
    }

    #[test]
    fn indented_paragraphs_wrap_sooner_when_estimating_page_height() {
        let text = "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわをん";
        let plain = plain_paragraph(text);
        let mut indented = plain_paragraph(text);
        if let DocBlock::Paragraph {
            indent_left_px,
            indent_right_px,
            ..
        } = &mut indented
        {
            *indent_left_px = 280;
            *indent_right_px = 40;
        }
        let width = 220.0;
        let plain_h = block_height(&plain, width);
        let indented_h = block_height(&indented, width);
        assert!(
            indented_h > plain_h,
            "indent should narrow the line and add wraps: {indented_h} vs {plain_h}"
        );
    }

    #[test]
    fn absurd_page_size_falls_back_to_a4() {
        let negative = PageBox::from_parts(
            Some(-100.0),
            Some(16_838.0),
            false,
            Some(720.0),
            Some(720.0),
            Some(720.0),
            Some(720.0),
        );
        assert_eq!(negative.width_px, 794);
        assert_eq!(negative.height_px, 1123);
        let huge = PageBox::from_parts(
            Some(9_999_999.0),
            Some(16_838.0),
            true,
            Some(720.0),
            Some(720.0),
            Some(720.0),
            Some(720.0),
        );
        assert_eq!(huge.width_px, 794);
        assert_eq!(huge.height_px, 1123);
        assert!(huge.width_px < 8_000);
    }

    #[test]
    fn section_break_starts_a_sheet_and_a_continuous_break_does_not() {
        let wide = PageBox::from_parts(
            Some(15_840.0),
            Some(12_240.0),
            false,
            Some(720.0),
            Some(720.0),
            Some(720.0),
            Some(720.0),
        );
        let sections = vec![
            SectionIn {
                start: SectionStart::NextPage,
                page: tall_page(),
                blocks: vec![plain_paragraph("前")],
            },
            SectionIn {
                start: SectionStart::OddPage,
                page: wide.clone(),
                blocks: vec![plain_paragraph("後")],
            },
        ];
        let (flat, pages) = layout_sections(sections);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].width_px, 794);
        assert_eq!(pages[1].width_px, 1056);
        assert!(page_text(&flat, &pages[1]).contains("後"));

        let continuous = vec![
            SectionIn {
                start: SectionStart::Continuous,
                page: tall_page(),
                blocks: vec![plain_paragraph("前")],
            },
            SectionIn {
                start: SectionStart::Continuous,
                page: wide,
                blocks: vec![plain_paragraph("続き")],
            },
        ];
        let (flat, pages) = layout_sections(continuous);
        assert_eq!(pages.len(), 1);
        assert!(page_text(&flat, &pages[0]).contains("前"));
        assert!(page_text(&flat, &pages[0]).contains("続き"));
    }

    #[test]
    fn long_text_flows_when_the_sheet_is_full() {
        let blocks = vec![
            plain_paragraph("一"),
            plain_paragraph("二"),
            plain_paragraph("三"),
            plain_paragraph("四"),
        ];
        let sections = vec![SectionIn {
            start: SectionStart::NextPage,
            page: short_page(),
            blocks,
        }];
        let (flat, pages) = layout_sections(sections);
        assert_eq!(pages.len(), 4, "each line is taller than the short sheet");
        assert!(page_text(&flat, &pages[0]).contains('一'));
        assert!(page_text(&flat, &pages[3]).contains('四'));
        assert!(!page_text(&flat, &pages[0]).contains('二'));
    }

    fn page_text(flat: &[DocBlock], page: &DocPage) -> String {
        page.block_indices
            .iter()
            .filter_map(|index| flat.get(*index as usize))
            .filter_map(|block| match block {
                DocBlock::Paragraph { runs, .. } => {
                    Some(runs.iter().map(|run| run.text.as_str()).collect::<String>())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
