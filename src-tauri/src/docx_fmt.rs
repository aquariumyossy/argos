//! WordprocessingML formatting shared by `create_docx` and `edit_office`.
//!
//! Element order follows ECMA-376 transitional (`pPr`, `rPr`, `sectPr`, `lvl`).
//! A call that sets none of these options must not go through this module's
//! document builder; the legacy writer stays byte-for-byte as it was.

use serde_json::{Map, Value};

pub const LEGACY_SECT: &str = "<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr>";

pub const FOOTER_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer";
pub const NUMBERING_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering";
pub const FOOTER_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml";
pub const NUMBERING_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
const LEGAL_NSID: &str = "2C1D1E1F";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontChoice {
    pub latin: String,
    pub east_asia: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunStyle {
    pub font: Option<FontChoice>,
    pub size_hp: Option<u32>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
}

impl RunStyle {
    pub fn is_empty(&self) -> bool {
        self.font.is_none()
            && self.size_hp.is_none()
            && self.bold.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
    }

    /// Bold alone matches the historical table-header run (`<w:b/>` only).
    pub fn is_legacy_bold(&self) -> bool {
        self.bold == Some(true)
            && self.font.is_none()
            && self.size_hp.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Jc {
    Left,
    Center,
    Right,
    Both,
}

impl Jc {
    pub fn as_str(self) -> &'static str {
        match self {
            Jc::Left => "left",
            Jc::Center => "center",
            Jc::Right => "right",
            Jc::Both => "both",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LineSpacing {
    /// `w:line` in 240ths of a line, `lineRule="auto"`.
    Multiple(i32),
    /// `w:line` in twips, `lineRule="exact"`.
    Exact(i32),
}

impl LineSpacing {
    pub fn xml(&self) -> String {
        match self {
            LineSpacing::Multiple(line) => {
                format!("<w:spacing w:line=\"{line}\" w:lineRule=\"auto\"/>")
            }
            LineSpacing::Exact(twips) => {
                format!("<w:spacing w:line=\"{twips}\" w:lineRule=\"exact\"/>")
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Indents {
    pub left: Option<i32>,
    pub right: Option<i32>,
    pub first: Option<i32>,
    pub hanging: Option<i32>,
}

impl Indents {
    pub fn is_empty(&self) -> bool {
        self.left.is_none()
            && self.right.is_none()
            && self.first.is_none()
            && self.hanging.is_none()
    }

    pub fn xml(&self) -> String {
        let mut s = String::from("<w:ind");
        if let Some(v) = self.left {
            s.push_str(&format!(" w:left=\"{v}\""));
        }
        if let Some(v) = self.right {
            s.push_str(&format!(" w:right=\"{v}\""));
        }
        if let Some(v) = self.hanging {
            s.push_str(&format!(" w:hanging=\"{v}\""));
        } else if let Some(v) = self.first {
            s.push_str(&format!(" w:firstLine=\"{v}\""));
        }
        s.push_str("/>");
        s
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParaStyle {
    pub run: RunStyle,
    pub align: Option<Jc>,
    pub line: Option<LineSpacing>,
    pub indent: Option<Indents>,
    pub page_break_before: bool,
}

impl ParaStyle {
    pub fn is_empty(&self) -> bool {
        self.run.is_empty()
            && self.align.is_none()
            && self.line.is_none()
            && self.indent.is_none()
            && !self.page_break_before
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyledRun {
    pub text: String,
    pub style: RunStyle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paper {
    A4,
    A3,
    /// JIS B5 (182 mm × 257 mm). Word's paper code 13.
    B5,
    Letter,
}

impl Paper {
    pub fn portrait_twips(self) -> (i32, i32) {
        match self {
            Paper::A4 => (11_906, 16_838),
            Paper::A3 => (16_838, 23_811),
            Paper::B5 => (10_318, 14_570),
            Paper::Letter => (12_240, 15_840),
        }
    }

    pub fn code(self) -> u16 {
        match self {
            Paper::Letter => 1,
            Paper::A3 => 8,
            Paper::A4 => 9,
            Paper::B5 => 13,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageSpec {
    pub paper: Option<Paper>,
    pub landscape: Option<bool>,
    pub margin_top: Option<i32>,
    pub margin_right: Option<i32>,
    pub margin_bottom: Option<i32>,
    pub margin_left: Option<i32>,
    pub chars: Option<i32>,
    pub lines: Option<i32>,
}

impl PageSpec {
    pub fn touched(&self) -> bool {
        self.paper.is_some()
            || self.landscape.is_some()
            || self.margin_top.is_some()
            || self.margin_right.is_some()
            || self.margin_bottom.is_some()
            || self.margin_left.is_some()
            || self.chars.is_some()
            || self.lines.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPage {
    pub width: i32,
    pub height: i32,
    pub code: Option<u16>,
    pub landscape: bool,
    pub margin_top: i32,
    pub margin_right: i32,
    pub margin_bottom: i32,
    pub margin_left: i32,
    pub header: i32,
    pub footer: i32,
    /// `(linePitch twips, charSpace)`.
    pub grid: Option<(i32, i32)>,
    pub legacy: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FooterPiece {
    Text(String),
    Page,
    NumPages,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageNumber {
    pub align: Jc,
    pub pieces: Vec<FooterPiece>,
}

/// One heading level's automatic number. `level` is 1–5, the same scale as
/// `legal_level`. Word substitutes `%n` in the level text, so inserting or
/// deleting a heading renumbers the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadingNumberLevel {
    pub level: u8,
    pub num_fmt: String,
    pub prefix: String,
    pub suffix: String,
    /// When true, a full-width space follows the number unless `suffix` already
    /// ends with a space. `false` is the explicit opt-out.
    pub space: bool,
}

impl HeadingNumberLevel {
    pub fn lvl_text(&self) -> String {
        let mut text = format!("{}%{}{}", self.prefix, self.level, self.suffix);
        if self.space && !affix_ends_with_space(&self.suffix) {
            text.push('\u{3000}');
        }
        text
    }
}

fn affix_ends_with_space(text: &str) -> bool {
    matches!(text.chars().next_back(), Some('\u{3000}' | ' ' | '\t'))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentFormat {
    pub font: Option<FontChoice>,
    pub size_hp: Option<u32>,
    pub page: PageSpec,
    pub page_number: Option<PageNumber>,
    /// `None` keeps the built-in levels on a new file, and the file's own
    /// levels when editing. `Some` replaces only the levels it names.
    pub heading_numbers: Option<Vec<HeadingNumberLevel>>,
}

impl DocumentFormat {
    pub fn requested(&self) -> bool {
        self.font.is_some()
            || self.size_hp.is_some()
            || self.page.touched()
            || self.page_number.is_some()
            || self.heading_numbers.is_some()
    }

    /// Point size used for the document grid. Omitted size stays at the
    /// historical 10.5 pt body default.
    pub fn font_pt(&self) -> f64 {
        self.size_hp.map(|hp| hp as f64 / 2.0).unwrap_or(10.5)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParagraphPatch {
    pub style: ParaStyle,
    pub runs: Option<Vec<StyledRun>>,
    pub legal_level: Option<u8>,
}

impl ParagraphPatch {
    pub fn requested(&self) -> bool {
        !self.style.is_empty() || self.runs.is_some() || self.legal_level.is_some()
    }
}

pub struct PPrParts<'a> {
    pub style_id: Option<&'a str>,
    pub page_break_before: bool,
    pub num_ilvl: Option<u32>,
    pub num_id: Option<u32>,
    pub spacing: Option<&'a LineSpacing>,
    pub indent: Option<&'a Indents>,
    pub align: Option<Jc>,
    pub outline: Option<u8>,
    /// Paragraph-mark run properties. Word draws the numbering label from this,
    /// not from the text runs. Schema position is after `outlineLvl`.
    pub mark_rpr: Option<&'a str>,
}

pub fn ppr_xml(p: PPrParts<'_>) -> String {
    let mut inner = String::new();
    if let Some(id) = p.style_id {
        inner.push_str(&format!("<w:pStyle w:val=\"{}\"/>", escape_attr(id)));
    }
    if p.page_break_before {
        inner.push_str("<w:pageBreakBefore/>");
    }
    if let (Some(ilvl), Some(num_id)) = (p.num_ilvl, p.num_id) {
        inner.push_str(&format!(
            "<w:numPr><w:ilvl w:val=\"{ilvl}\"/><w:numId w:val=\"{num_id}\"/></w:numPr>"
        ));
    }
    if let Some(spacing) = p.spacing {
        inner.push_str(&spacing.xml());
    }
    if let Some(ind) = p.indent {
        if !ind.is_empty() {
            inner.push_str(&ind.xml());
        }
    }
    if let Some(align) = p.align {
        inner.push_str(&format!("<w:jc w:val=\"{}\"/>", align.as_str()));
    }
    if let Some(level) = p.outline {
        inner.push_str(&format!("<w:outlineLvl w:val=\"{level}\"/>"));
    }
    if let Some(rpr) = p.mark_rpr {
        if !rpr.is_empty() {
            inner.push_str(rpr);
        }
    }
    if inner.is_empty() {
        String::new()
    } else {
        format!("<w:pPr>{inner}</w:pPr>")
    }
}

pub fn rpr_xml(style: &RunStyle) -> String {
    if style.is_legacy_bold() {
        return "<w:rPr><w:b/></w:rPr>".into();
    }
    if style.is_empty() {
        return String::new();
    }
    let mut inner = String::new();
    if let Some(font) = &style.font {
        inner.push_str(&rfonts_xml(font));
    }
    match style.bold {
        Some(true) => inner.push_str("<w:b/><w:bCs/>"),
        Some(false) => inner.push_str("<w:b w:val=\"0\"/><w:bCs w:val=\"0\"/>"),
        None => {}
    }
    match style.italic {
        Some(true) => inner.push_str("<w:i/><w:iCs/>"),
        Some(false) => inner.push_str("<w:i w:val=\"0\"/><w:iCs w:val=\"0\"/>"),
        None => {}
    }
    if let Some(hp) = style.size_hp {
        inner.push_str(&format!("<w:sz w:val=\"{hp}\"/><w:szCs w:val=\"{hp}\"/>"));
    }
    match style.underline {
        Some(true) => inner.push_str("<w:u w:val=\"single\"/>"),
        Some(false) => inner.push_str("<w:u w:val=\"none\"/>"),
        None => {}
    }
    format!("<w:rPr>{inner}</w:rPr>")
}

pub fn rfonts_xml(font: &FontChoice) -> String {
    format!(
        "<w:rFonts w:ascii=\"{}\" w:hAnsi=\"{}\" w:eastAsia=\"{}\" w:cs=\"{}\" w:hint=\"eastAsia\"/>",
        escape_attr(&font.latin),
        escape_attr(&font.latin),
        escape_attr(&font.east_asia),
        escape_attr(&font.latin),
    )
}

pub fn render_runs(text: &str, runs: &[StyledRun], base: &RunStyle) -> String {
    if runs.is_empty() {
        return render_run_text(text, base);
    }
    let mut out = String::new();
    for run in runs {
        let style = merge_run(base, &run.style);
        out.push_str(&render_run_text(&run.text, &style));
    }
    out
}

fn merge_run(base: &RunStyle, over: &RunStyle) -> RunStyle {
    RunStyle {
        font: over.font.clone().or_else(|| base.font.clone()),
        size_hp: over.size_hp.or(base.size_hp),
        bold: over.bold.or(base.bold),
        italic: over.italic.or(base.italic),
        underline: over.underline.or(base.underline),
    }
}

fn render_run_text(text: &str, style: &RunStyle) -> String {
    let rpr = rpr_xml(style);
    if text.is_empty() {
        return format!("<w:r>{rpr}<w:t></w:t></w:r>");
    }
    let mut out = String::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push_str(&format!("<w:r>{rpr}<w:br/></w:r>"));
        }
        out.push_str(&format!(
            "<w:r>{rpr}<w:t xml:space=\"preserve\">{}</w:t></w:r>",
            escape_text(line)
        ));
    }
    out
}

pub fn page_break_paragraph() -> &'static str {
    "<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>"
}

/// `legacy` is the historical `styles.xml`. Font and size edits keep heading
/// sizes and only change the typeface there. Body size lives on docDefaults
/// and Normal.
pub fn customize_styles(
    legacy: &str,
    font: Option<&FontChoice>,
    size_hp: Option<u32>,
) -> Result<String, String> {
    if font.is_none() && size_hp.is_none() {
        return Ok(legacy.to_string());
    }
    let mut xml = legacy.to_string();
    if let Some(font) = font {
        let old = "<w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:eastAsia=\"游ゴシック\" w:cs=\"Calibri\"/>";
        let new = rfonts_xml(font);
        xml = replace_once(&xml, old, &new, "文書の既定フォント")?;
        xml = xml.replace("<w:rPr><w:b/>", &format!("<w:rPr>{new}<w:b/>"));
    }
    if let Some(hp) = size_hp {
        let new = format!("<w:sz w:val=\"{hp}\"/><w:szCs w:val=\"{hp}\"/>");
        xml = replace_once(
            &xml,
            "<w:sz w:val=\"21\"/><w:szCs w:val=\"21\"/>",
            &new,
            "文書の既定サイズ",
        )?;
    }
    let normal_old = "<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style>";
    let mut normal_inner = String::new();
    if let Some(font) = font {
        normal_inner.push_str(&rfonts_xml(font));
    }
    if let Some(hp) = size_hp {
        normal_inner.push_str(&format!("<w:sz w:val=\"{hp}\"/><w:szCs w:val=\"{hp}\"/>"));
    }
    let normal_new = format!(
        "<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/><w:rPr>{normal_inner}</w:rPr></w:style>"
    );
    xml = replace_once(&xml, normal_old, &normal_new, "Normal スタイル")?;
    Ok(xml)
}

fn replace_once(xml: &str, old: &str, new: &str, what: &str) -> Result<String, String> {
    let Some(at) = xml.find(old) else {
        return Err(format!("{what} を更新できません。"));
    };
    let mut out = String::with_capacity(xml.len() + new.len());
    out.push_str(&xml[..at]);
    out.push_str(new);
    out.push_str(&xml[at + old.len()..]);
    Ok(out)
}

pub fn resolve_created_page(spec: &PageSpec, font_pt: f64) -> Result<ResolvedPage, String> {
    let paper = spec.paper.unwrap_or(Paper::A4);
    let landscape = spec.landscape.unwrap_or(false);
    let (mut width, mut height) = paper.portrait_twips();
    if landscape {
        std::mem::swap(&mut width, &mut height);
    }
    let margin_top = spec.margin_top.unwrap_or(1440);
    let margin_right = spec.margin_right.unwrap_or(1440);
    let margin_bottom = spec.margin_bottom.unwrap_or(1440);
    let margin_left = spec.margin_left.unwrap_or(1440);
    finish_page(
        paper,
        landscape,
        width,
        height,
        margin_top,
        margin_right,
        margin_bottom,
        margin_left,
        margin_top.min(720).max(0),
        margin_bottom.min(720).max(0),
        spec.chars,
        spec.lines,
        font_pt,
    )
}

pub fn finish_page(
    paper: Paper,
    landscape: bool,
    width: i32,
    height: i32,
    margin_top: i32,
    margin_right: i32,
    margin_bottom: i32,
    margin_left: i32,
    header: i32,
    footer: i32,
    chars: Option<i32>,
    lines: Option<i32>,
    font_pt: f64,
) -> Result<ResolvedPage, String> {
    if margin_top < 0 || margin_right < 0 || margin_bottom < 0 || margin_left < 0 {
        return Err("余白が不正です。".into());
    }
    if width - margin_left - margin_right < 400 || height - margin_top - margin_bottom < 400 {
        return Err("余白が広すぎます。".into());
    }
    let grid = if chars.is_some() || lines.is_some() {
        Some(compute_grid(
            width,
            height,
            margin_top,
            margin_bottom,
            margin_left,
            margin_right,
            chars,
            lines,
            font_pt,
        )?)
    } else {
        None
    };
    let legacy = !landscape
        && paper == Paper::A4
        && width == 11_906
        && height == 16_838
        && margin_top == 1440
        && margin_right == 1440
        && margin_bottom == 1440
        && margin_left == 1440
        && header == 720
        && footer == 720
        && grid.is_none();
    Ok(ResolvedPage {
        width,
        height,
        code: if legacy { None } else { Some(paper.code()) },
        landscape,
        margin_top,
        margin_right,
        margin_bottom,
        margin_left,
        header,
        footer,
        grid,
        legacy,
    })
}

fn compute_grid(
    width: i32,
    height: i32,
    margin_top: i32,
    margin_bottom: i32,
    margin_left: i32,
    margin_right: i32,
    chars: Option<i32>,
    lines: Option<i32>,
    font_pt: f64,
) -> Result<(i32, i32), String> {
    let content_w = width - margin_left - margin_right;
    let content_h = height - margin_top - margin_bottom;
    let chars = match chars {
        Some(n) => n,
        None => natural_chars(content_w, font_pt)?,
    };
    let lines = match lines {
        Some(n) => n,
        None => natural_lines(content_h, font_pt)?,
    };
    let space = char_space_for(content_w, chars, font_pt)?;
    let pitch = line_pitch_for(content_h, lines)?;
    Ok((pitch, space))
}

fn natural_chars(content_w: i32, font_pt: f64) -> Result<i32, String> {
    let shown = shown_chars(content_w, 0, font_pt);
    if shown < 1 {
        return Err("この余白では文字数を計算できません。".into());
    }
    Ok(shown)
}

fn natural_lines(content_h: i32, font_pt: f64) -> Result<i32, String> {
    let pitch = (font_pt * 20.0 * 1.15).round().max(1.0) as i32;
    let shown = shown_lines(content_h, pitch);
    if shown < 1 {
        return Err("この余白では行数を計算できません。".into());
    }
    Ok(shown)
}

/// ECMA-376 17.6.5: `charSpace` is the gap, in 4096ths of a point, between the
/// desired pitch and the Normal font size. Fullwidth CJK pitch equals the
/// point size.
pub fn char_space_for(content_w: i32, chars: i32, font_pt: f64) -> Result<i32, String> {
    if chars <= 0 || content_w <= 0 || !(font_pt > 0.0) {
        return Err("文字数の指定が不正です。".into());
    }
    let width_pt = content_w as f64 / 20.0;
    let desired = width_pt / chars as f64;
    if !(1.0..=200.0).contains(&desired) {
        return Err(format!(
            "この用紙と余白では 1 行 {chars} 字になりません。余白か文字サイズを変えてください。"
        ));
    }
    let space = ((desired - font_pt) * 4096.0).round() as i32;
    if shown_chars(content_w, space, font_pt) == chars {
        return Ok(space);
    }
    for step in 1..8192 {
        for candidate in [space - step, space + step] {
            if shown_chars(content_w, candidate, font_pt) == chars {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "この用紙と余白では 1 行 {chars} 字になりません。余白か文字サイズを変えてください。"
    ))
}

pub fn shown_chars(content_w: i32, char_space: i32, font_pt: f64) -> i32 {
    let width_pt = content_w as f64 / 20.0;
    let pitch = font_pt + (char_space as f64) / 4096.0;
    if pitch <= 0.0 {
        return 0;
    }
    (width_pt / pitch).round() as i32
}

pub fn line_pitch_for(content_h: i32, lines: i32) -> Result<i32, String> {
    if lines <= 0 || content_h <= 0 {
        return Err("行数の指定が不正です。".into());
    }
    let target = (content_h as f64 / lines as f64).round() as i32;
    let mut fallback = None;
    for delta in 0..80 {
        for sign in [0, -1, 1] {
            if delta == 0 && sign != 0 {
                continue;
            }
            let pitch = target + sign * delta;
            if pitch <= 0 {
                continue;
            }
            let a = shown_lines(content_h, pitch);
            let b = shown_lines_alt(content_h, pitch);
            if a == lines && b == lines {
                return Ok(pitch);
            }
            if fallback.is_none() && a == lines {
                fallback = Some(pitch);
            }
        }
    }
    fallback.ok_or_else(|| {
        format!("この用紙と余白では 1 ページ {lines} 行になりません。余白を変えてください。")
    })
}

pub fn shown_lines(content_h: i32, pitch: i32) -> i32 {
    if pitch <= 0 {
        return 0;
    }
    (content_h as f64 / pitch as f64).round() as i32
}

/// Some Word builds count lines as `(content - pitch) / pitch + 1`.
fn shown_lines_alt(content_h: i32, pitch: i32) -> i32 {
    if pitch <= 0 {
        return 0;
    }
    ((content_h - pitch) as f64 / pitch as f64).round() as i32 + 1
}

pub fn sect_pr_xml(page: &ResolvedPage, footer_rid: Option<&str>) -> String {
    if page.legacy && footer_rid.is_none() {
        return LEGACY_SECT.to_string();
    }
    let mut inner = String::new();
    if let Some(rid) = footer_rid {
        inner.push_str(&format!(
            "<w:footerReference w:type=\"default\" r:id=\"{rid}\"/>"
        ));
    }
    inner.push_str(&pg_sz_xml(page));
    inner.push_str(&pg_mar_xml(page));
    if let Some((pitch, space)) = page.grid {
        inner.push_str(&doc_grid_xml(pitch, space));
    }
    format!("<w:sectPr>{inner}</w:sectPr>")
}

pub fn pg_sz_xml(page: &ResolvedPage) -> String {
    let mut s = format!("<w:pgSz w:w=\"{}\" w:h=\"{}\"", page.width, page.height);
    if page.landscape {
        s.push_str(" w:orient=\"landscape\"");
    }
    if let Some(code) = page.code {
        s.push_str(&format!(" w:code=\"{code}\""));
    }
    s.push_str("/>");
    s
}

pub fn pg_mar_xml(page: &ResolvedPage) -> String {
    format!(
        "<w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" w:header=\"{}\" w:footer=\"{}\" w:gutter=\"0\"/>",
        page.margin_top,
        page.margin_right,
        page.margin_bottom,
        page.margin_left,
        page.header,
        page.footer
    )
}

pub fn doc_grid_xml(line_pitch: i32, char_space: i32) -> String {
    format!(
        "<w:docGrid w:type=\"linesAndChars\" w:linePitch=\"{line_pitch}\" w:charSpace=\"{char_space}\"/>"
    )
}

pub fn footer_xml(number: &PageNumber, font: Option<&FontChoice>, size_hp: Option<u32>) -> String {
    let rpr = rpr_xml(&RunStyle {
        font: font.cloned(),
        size_hp,
        ..RunStyle::default()
    });
    let mut runs = String::new();
    for piece in &number.pieces {
        match piece {
            FooterPiece::Text(text) => runs.push_str(&footer_text(&rpr, text)),
            FooterPiece::Page => runs.push_str(&footer_field(&rpr, "PAGE", "1")),
            FooterPiece::NumPages => runs.push_str(&footer_field(&rpr, "NUMPAGES", "1")),
        }
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<w:ftr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
<w:p><w:pPr><w:jc w:val=\"{}\"/></w:pPr>{runs}</w:p></w:ftr>",
        number.align.as_str()
    )
}

fn footer_text(rpr: &str, text: &str) -> String {
    format!(
        "<w:r>{rpr}<w:t xml:space=\"preserve\">{}</w:t></w:r>",
        escape_text(text)
    )
}

fn footer_field(rpr: &str, instr: &str, cached: &str) -> String {
    format!(
        "<w:r>{rpr}<w:fldChar w:fldCharType=\"begin\"/></w:r>\
<w:r>{rpr}<w:instrText xml:space=\"preserve\"> {instr} </w:instrText></w:r>\
<w:r>{rpr}<w:fldChar w:fldCharType=\"separate\"/></w:r>\
<w:r>{rpr}<w:t>{cached}</w:t></w:r>\
<w:r>{rpr}<w:fldChar w:fldCharType=\"end\"/></w:r>"
    )
}

struct LegalLevelDefault {
    num_fmt: &'static str,
    text: &'static str,
    left_em: i32,
    hang_em: i32,
}

/// Built-in list used when the model names no format: 第1, 1, (1), ア, (ア).
fn legal_level_default(ilvl: u32) -> LegalLevelDefault {
    match ilvl {
        0 => LegalLevelDefault {
            num_fmt: "decimal",
            text: "第%1\u{3000}",
            left_em: 3,
            hang_em: 3,
        },
        1 => LegalLevelDefault {
            num_fmt: "decimal",
            text: "%2\u{3000}",
            left_em: 5,
            hang_em: 2,
        },
        2 => LegalLevelDefault {
            num_fmt: "decimal",
            text: "(%3)\u{3000}",
            left_em: 8,
            hang_em: 3,
        },
        3 => LegalLevelDefault {
            num_fmt: "aiueoFullWidth",
            text: "%4\u{3000}",
            left_em: 10,
            hang_em: 2,
        },
        _ => LegalLevelDefault {
            num_fmt: "aiueoFullWidth",
            text: "(%5)\u{3000}",
            left_em: 13,
            hang_em: 3,
        },
    }
}

fn lvl_definition(
    ilvl: u32,
    num_fmt: &str,
    text: &str,
    left: i32,
    hanging: i32,
    rpr: &str,
) -> String {
    format!(
        "<w:lvl w:ilvl=\"{ilvl}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{}\"/><w:suff w:val=\"nothing\"/><w:lvlText w:val=\"{}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{left}\" w:hanging=\"{hanging}\"/></w:pPr>{rpr}</w:lvl>",
        escape_attr(num_fmt),
        escape_attr(text)
    )
}

fn numbering_rpr(font: Option<&FontChoice>) -> String {
    match font {
        Some(font) => format!("<w:rPr>{}</w:rPr>", rfonts_xml(font)),
        None => String::new(),
    }
}

/// One abstract definition, real `numbering.xml` levels so Word renumbers on edit.
/// `levels` overrides only the levels it names. The rest stay on the built-in list.
pub fn legal_abstract_xml(
    id: u32,
    em: i32,
    font: Option<&FontChoice>,
    levels: Option<&[HeadingNumberLevel]>,
) -> String {
    let rpr = numbering_rpr(font);
    let mut body = format!(
        "<w:abstractNum w:abstractNumId=\"{id}\"><w:nsid w:val=\"{LEGAL_NSID}\"/><w:multiLevelType w:val=\"multilevel\"/>"
    );
    for ilvl in 0..5 {
        let fallback = legal_level_default(ilvl);
        let custom = levels.and_then(|levels| {
            levels
                .iter()
                .find(|level| u32::from(level.level.saturating_sub(1)) == ilvl)
        });
        let num_fmt = custom
            .map(|level| level.num_fmt.as_str())
            .unwrap_or(fallback.num_fmt);
        let text = custom
            .map(HeadingNumberLevel::lvl_text)
            .unwrap_or_else(|| fallback.text.to_string());
        body.push_str(&lvl_definition(
            ilvl,
            num_fmt,
            &text,
            fallback.left_em * em,
            fallback.hang_em * em,
            &rpr,
        ));
    }
    body.push_str("</w:abstractNum>");
    body
}

pub fn legal_num_xml(num_id: u32, abstract_id: u32) -> String {
    // A new `w:num` without startOverride keeps counting from the previous instance.
    let mut body =
        format!("<w:num w:numId=\"{num_id}\"><w:abstractNumId w:val=\"{abstract_id}\"/>");
    for ilvl in 0..5 {
        body.push_str(&format!(
            "<w:lvlOverride w:ilvl=\"{ilvl}\"><w:startOverride w:val=\"1\"/></w:lvlOverride>"
        ));
    }
    body.push_str("</w:num>");
    body
}

/// Single spacing and no space after a paragraph, so a document grid's line
/// count is the number of lines Word actually lays out.
pub const BODY_GRID_SPACING: &str =
    "<w:spacing w:before=\"0\" w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>";

/// `Normal` and `docDefaults` use one line and no space after the paragraph.
pub fn apply_grid_paragraph_spacing(xml: &str) -> String {
    let xml = if xml.contains("pPrDefault") {
        transform_elements(xml, "pPrDefault", &mut |full| {
            Some(fill_spacing_holder(full))
        })
    } else if xml.contains("docDefaults") {
        transform_elements(xml, "docDefaults", &mut |full| {
            Some(set_element_children(
                full,
                vec![Piece {
                    local: "pPrDefault".into(),
                    raw: format!("<w:pPrDefault><w:pPr>{BODY_GRID_SPACING}</w:pPr></w:pPrDefault>"),
                }],
                defaults_rank,
            ))
        })
    } else {
        xml.to_string()
    };
    transform_elements(&xml, "style", &mut |full| {
        if !style_element_is_normal(full) {
            return None;
        }
        Some(fill_style_spacing(full))
    })
}

fn defaults_rank(local: &str) -> i32 {
    match local {
        "rPrDefault" => 10,
        "pPrDefault" => 20,
        _ => 10_000,
    }
}

fn fill_spacing_holder(holder: &str) -> String {
    if holder.contains("<w:pPr") || holder.contains(":pPr") {
        return transform_elements(holder, "pPr", &mut |ppr| Some(set_single_spacing(ppr)));
    }
    let insert = format!("<w:pPr>{BODY_GRID_SPACING}</w:pPr>");
    insert_before_last_close_tag(holder, &insert)
}

fn fill_style_spacing(style: &str) -> String {
    if style.contains("<w:pPr") || style.contains(":pPr") {
        return transform_elements(style, "pPr", &mut |ppr| Some(set_single_spacing(ppr)));
    }
    set_element_children(
        style,
        vec![Piece {
            local: "pPr".into(),
            raw: format!("<w:pPr>{BODY_GRID_SPACING}</w:pPr>"),
        }],
        style_rank,
    )
}

fn set_single_spacing(ppr: &str) -> String {
    set_element_children(
        ppr,
        vec![Piece {
            local: "spacing".into(),
            raw: BODY_GRID_SPACING.into(),
        }],
        ppr_rank,
    )
}

fn style_element_is_normal(full: &str) -> bool {
    let open_end = full.find('>').unwrap_or(full.len());
    let open = &full[..open_end];
    if open.to_ascii_lowercase().contains("styleid=\"normal\"") {
        return true;
    }
    full.contains("<w:name w:val=\"Normal\"") || full.contains("<w:name w:val=\"normal\"")
}

fn insert_before_last_close_tag(full: &str, piece: &str) -> String {
    let Some(at) = full.rfind("</") else {
        return format!("{full}{piece}");
    };
    let mut out = String::with_capacity(full.len() + piece.len());
    out.push_str(&full[..at]);
    out.push_str(piece);
    out.push_str(&full[at..]);
    out
}

/// Symbol, dingbat, and monospace faces must stay, or bullets and code change typeface.
pub fn rfonts_is_preserved(el: &str) -> bool {
    for key in ["w:ascii", "w:hAnsi", "w:cs", "w:eastAsia"] {
        if let Some(name) = attr_raw(el, key) {
            if font_name_is_preserved(&name) {
                return true;
            }
        }
    }
    false
}

pub fn font_name_is_preserved(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    if n.is_empty() {
        return false;
    }
    if n.starts_with("wingdings") || n.starts_with("webdings") {
        return true;
    }
    if n.contains("symbol") || n.contains("dingbat") || n.contains("emoji") {
        return true;
    }
    matches!(
        n.as_str(),
        "ms outlook"
            | "marlett"
            | "mt extra"
            | "bookshelvesymbol7"
            | "monotype sorts"
            | "consolas"
            | "courier"
            | "courier new"
            | "lucida console"
            | "cascadia mono"
            | "cascadia code"
            | "source code pro"
            | "menlo"
            | "monaco"
            | "dejavu sans mono"
            | "liberation mono"
            | "inconsolata"
            | "fira code"
            | "fira mono"
            | "jetbrains mono"
    ) || n.contains(" mono")
        || n.contains("monospace")
        || n.contains("courier")
}

pub fn is_bullet_level(lvl: &str) -> bool {
    let Some(at) = lvl.find("numFmt") else {
        return false;
    };
    let start = lvl[..at].rfind('<').unwrap_or(at);
    let end = lvl[at..].find('>').map(|i| at + i).unwrap_or(lvl.len());
    attr_raw(&lvl[start..end], "w:val").as_deref() == Some("bullet")
}

pub fn em_twips(size_hp: Option<u32>) -> i32 {
    size_hp.unwrap_or(21) as i32 * 10
}

/// Find the legal abstract (by nsid) or append one. Returns the numId to use.
/// `levels` is `None` when the file's existing formats must stay. A list
/// rewrites only those levels' number kind and the text around the number.
pub fn ensure_legal_num(
    numbering_xml: &str,
    em: i32,
    font: Option<&FontChoice>,
    levels: Option<&[HeadingNumberLevel]>,
) -> Result<(String, u32), String> {
    if let Some(abstract_id) = abstract_id_for_nsid(numbering_xml, LEGAL_NSID) {
        let xml = if let Some(levels) = levels {
            patch_legal_levels(numbering_xml, levels, em, font)?
        } else {
            numbering_xml.to_string()
        };
        if let Some(num_id) = num_id_for_abstract(&xml, abstract_id) {
            return Ok((xml, num_id));
        }
        let num_id = next_numeric_attr(&xml, "numId").max(1);
        let num = legal_num_xml(num_id, abstract_id);
        return Ok((insert_before_close(&xml, "</w:numbering>", &num)?, num_id));
    }
    let abstract_id = next_numeric_attr(numbering_xml, "abstractNumId");
    let num_id = next_numeric_attr(numbering_xml, "numId").max(1);
    let abs = legal_abstract_xml(abstract_id, em, font, levels);
    let num = legal_num_xml(num_id, abstract_id);
    let with_abs = insert_abstract(numbering_xml, &abs)?;
    Ok((
        insert_before_close(&with_abs, "</w:numbering>", &num)?,
        num_id,
    ))
}

pub fn fresh_numbering(
    em: i32,
    font: Option<&FontChoice>,
    levels: Option<&[HeadingNumberLevel]>,
) -> (String, u32) {
    let abs = legal_abstract_xml(0, em, font, levels);
    let num = legal_num_xml(1, 0);
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<w:numbering xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">{abs}{num}</w:numbering>"
    );
    (xml, 1)
}

/// Rewrite `numFmt` and `lvlText` on the named levels of the legal abstract.
/// Other levels, indents, and unrelated numbering definitions stay as they are.
fn patch_legal_levels(
    xml: &str,
    levels: &[HeadingNumberLevel],
    em: i32,
    font: Option<&FontChoice>,
) -> Result<String, String> {
    let (start, end) =
        legal_abstract_span(xml).ok_or_else(|| "見出し番号の定義を更新できません。".to_string())?;
    let rewritten = rewrite_abstract_levels(&xml[start..end], levels, em, font)?;
    let mut out = String::with_capacity(xml.len() + rewritten.len());
    out.push_str(&xml[..start]);
    out.push_str(&rewritten);
    out.push_str(&xml[end..]);
    Ok(out)
}

fn legal_abstract_span(xml: &str) -> Option<(usize, usize)> {
    let needle = format!("w:val=\"{LEGAL_NSID}\"");
    let at = xml.find(&needle)?;
    let head = xml[..at].rfind("<w:abstractNum")?;
    let el = take_element(xml, head)?;
    Some((el.start, el.end))
}

fn rewrite_abstract_levels(
    abstract_xml: &str,
    levels: &[HeadingNumberLevel],
    em: i32,
    font: Option<&FontChoice>,
) -> Result<String, String> {
    let mut abs = abstract_xml.to_string();
    for level in levels {
        abs = rewrite_one_level(&abs, level, em, font)?;
    }
    Ok(abs)
}

fn rewrite_one_level(
    abs: &str,
    level: &HeadingNumberLevel,
    em: i32,
    font: Option<&FontChoice>,
) -> Result<String, String> {
    let ilvl = u32::from(level.level.saturating_sub(1));
    let needle = format!("w:ilvl=\"{ilvl}\"");
    if let Some(rel) = abs.find(&needle) {
        let start = abs[..rel]
            .rfind("<w:lvl")
            .ok_or_else(|| "見出し番号の定義を更新できません。".to_string())?;
        let el = take_element(abs, start)
            .ok_or_else(|| "見出し番号の定義を更新できません。".to_string())?;
        let updated = set_element_children(
            &abs[el.start..el.end],
            vec![
                Piece {
                    local: "numFmt".into(),
                    raw: format!("<w:numFmt w:val=\"{}\"/>", escape_attr(&level.num_fmt)),
                },
                Piece {
                    local: "lvlText".into(),
                    raw: format!("<w:lvlText w:val=\"{}\"/>", escape_attr(&level.lvl_text())),
                },
            ],
            lvl_child_rank,
        );
        let mut out = String::with_capacity(abs.len() + updated.len());
        out.push_str(&abs[..el.start]);
        out.push_str(&updated);
        out.push_str(&abs[el.end..]);
        return Ok(out);
    }
    let fallback = legal_level_default(ilvl);
    let fresh = lvl_definition(
        ilvl,
        &level.num_fmt,
        &level.lvl_text(),
        fallback.left_em * em,
        fallback.hang_em * em,
        &numbering_rpr(font),
    );
    insert_before_close(abs, "</w:abstractNum>", &fresh)
}

fn lvl_child_rank(local: &str) -> i32 {
    match local {
        "start" => 10,
        "numFmt" => 20,
        "lvlRestart" => 30,
        "pStyle" => 40,
        "isLgl" => 50,
        "suff" => 60,
        "lvlText" => 70,
        "lvlPicBulletId" => 80,
        "legacy" => 90,
        "lvlJc" => 100,
        "pPr" => 110,
        "rPr" => 120,
        _ => 10_000,
    }
}

fn insert_abstract(xml: &str, abs: &str) -> Result<String, String> {
    if let Some(at) = xml.find("<w:num ") {
        let mut out = String::with_capacity(xml.len() + abs.len());
        out.push_str(&xml[..at]);
        out.push_str(abs);
        out.push_str(&xml[at..]);
        return Ok(out);
    }
    insert_before_close(xml, "</w:numbering>", abs)
}

fn insert_before_close(xml: &str, close: &str, piece: &str) -> Result<String, String> {
    let Some(at) = xml.rfind(close) else {
        return Err("numbering.xml を更新できません。".into());
    };
    let mut out = String::with_capacity(xml.len() + piece.len());
    out.push_str(&xml[..at]);
    out.push_str(piece);
    out.push_str(&xml[at..]);
    Ok(out)
}

fn abstract_id_for_nsid(xml: &str, nsid: &str) -> Option<u32> {
    let needle = format!("w:val=\"{nsid}\"");
    let at = xml.find(&needle)?;
    let head = xml[..at].rfind("<w:abstractNum")?;
    attr_u32(&xml[head..at + needle.len()], "abstractNumId")
}

fn num_id_for_abstract(xml: &str, abstract_id: u32) -> Option<u32> {
    num_ids_for_abstract(xml, abstract_id).into_iter().next()
}

fn num_ids_for_abstract(xml: &str, abstract_id: u32) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find("<w:abstractNumId") {
        let tail = &rest[at..];
        let end = tail.find('>').unwrap_or(tail.len());
        if attr_u32(&tail[..end], "val") == Some(abstract_id) {
            let abs = xml.len() - rest.len() + at;
            if let Some(head) = xml[..abs].rfind("<w:num ") {
                if let Some(id) = attr_u32(&xml[head..abs], "numId") {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
        }
        rest = &tail[1..];
    }
    ids
}

fn story_uses_num_id(story: &str, id: u32) -> bool {
    let mut rest = story;
    while let Some(at) = rest.find("<w:numId") {
        let tail = &rest[at..];
        let end = tail.find('>').unwrap_or(tail.len());
        if attr_u32(&tail[..end], "val") == Some(id) {
            return true;
        }
        rest = &tail[1..];
    }
    false
}

/// True when a story paragraph uses a numId that points at Argos's legal abstract.
pub fn stories_reference_legal_numbering(numbering_xml: &str, stories: &[String]) -> bool {
    let Some(abstract_id) = abstract_id_for_nsid(numbering_xml, LEGAL_NSID) else {
        return false;
    };
    let ids = num_ids_for_abstract(numbering_xml, abstract_id);
    !ids.is_empty()
        && stories
            .iter()
            .any(|story| ids.iter().any(|id| story_uses_num_id(story, *id)))
}

fn next_numeric_attr(xml: &str, name: &str) -> u32 {
    let mut max = 0u32;
    let key = format!("w:{name}=\"");
    let mut rest = xml;
    while let Some(at) = rest.find(&key) {
        let tail = &rest[at + key.len()..];
        let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u32>() {
            max = max.max(n);
        }
        rest = &rest[at + key.len()..];
    }
    max.saturating_add(1)
}

fn attr_u32(tag: &str, name: &str) -> Option<u32> {
    let key = format!("w:{name}=\"");
    let at = tag.find(&key)?;
    let tail = &tag[at + key.len()..];
    let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

pub fn add_override(content_types: &str, part: &str, content_type: &str) -> String {
    let marker = format!("PartName=\"{part}\"");
    if content_types.contains(&marker) {
        return content_types.to_string();
    }
    let element = format!("<Override PartName=\"{part}\" ContentType=\"{content_type}\"/>");
    if let Some(at) = content_types.rfind("</Types>") {
        let mut out = String::with_capacity(content_types.len() + element.len());
        out.push_str(&content_types[..at]);
        out.push_str(&element);
        out.push_str(&content_types[at..]);
        out
    } else {
        format!("{content_types}{element}")
    }
}

/// Append a relationship. Returns `(rels xml, relationship id)`.
pub fn add_relationship(rels: &str, rel_type: &str, target: &str) -> (String, String) {
    if let Some(id) = existing_rel_id(rels, rel_type, target) {
        return (rels.to_string(), id);
    }
    let id = next_rel_id(rels);
    let element = format!("<Relationship Id=\"{id}\" Type=\"{rel_type}\" Target=\"{target}\"/>");
    let xml = if let Some(at) = rels.rfind("</Relationships>") {
        let mut out = String::with_capacity(rels.len() + element.len());
        out.push_str(&rels[..at]);
        out.push_str(&element);
        out.push_str(&rels[at..]);
        out
    } else {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{element}</Relationships>"
        )
    };
    (xml, id)
}

pub fn footer_relationship(rels: &str, target: &str) -> (String, String) {
    add_relationship(rels, FOOTER_REL, target)
}

fn existing_rel_id(rels: &str, rel_type: &str, target: &str) -> Option<String> {
    let mut rest = rels;
    while let Some(at) = rest.find("<Relationship ") {
        let tail = &rest[at..];
        let end = tail.find("/>").unwrap_or(tail.len());
        let tag = &tail[..end];
        if tag.contains(rel_type) && tag.contains(&format!("Target=\"{target}\"")) {
            return attr_raw(tag, "Id");
        }
        rest = &tail[end..];
    }
    None
}

fn attr_raw(tag: &str, name: &str) -> Option<String> {
    let key = format!("{name}=\"");
    let at = tag.find(&key)?;
    let tail = &tag[at + key.len()..];
    let end = tail.find('"')?;
    Some(tail[..end].to_string())
}

fn next_rel_id(rels: &str) -> String {
    let mut max = 0u32;
    let mut rest = rels;
    while let Some(at) = rest.find("Id=\"rId") {
        let tail = &rest[at + "Id=\"rId".len()..];
        let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u32>() {
            max = max.max(n);
        }
        rest = &rest[at + 4..];
    }
    format!("rId{}", max.saturating_add(1))
}

pub fn parse_document_format(value: &Value) -> Result<DocumentFormat, String> {
    let Some(obj) = value.as_object() else {
        return Err("引数が不正です。".into());
    };
    let font = font_from_object(obj)?;
    let size_hp = optional_points(obj, &["size", "font_size", "fontSize"])?;
    let page = match obj.get("page") {
        None | Some(Value::Null) => PageSpec::default(),
        Some(other) => parse_page(other)?,
    };
    let page_number = match obj.get("page_number").or_else(|| obj.get("pageNumber")) {
        None | Some(Value::Null) => None,
        Some(other) => Some(parse_page_number(other)?),
    };
    let heading_numbers = parse_heading_numbers(obj)?;
    Ok(DocumentFormat {
        font,
        size_hp,
        page,
        page_number,
        heading_numbers,
    })
}

const HEADING_NUMBER_KEYS: &[&str] =
    &["level", "format", "num_fmt", "numFmt", "prefix", "suffix", "space"];

/// Document-wide heading numbers. Absent or null keeps the current formats.
pub fn parse_heading_numbers(
    obj: &Map<String, Value>,
) -> Result<Option<Vec<HeadingNumberLevel>>, String> {
    let Some(value) = obj
        .get("heading_numbers")
        .or_else(|| obj.get("headingNumbers"))
    else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(items) = value.as_array() else {
        return Err("見出し番号は配列にしてください。".into());
    };
    if items.is_empty() {
        return Err("見出し番号の指定が空です。形式を書くか、項目ごと省略してください。".into());
    }
    if items.len() > 5 {
        return Err("見出し番号は階層 1〜5 の5件までです。".into());
    }
    let mut seen = [false; 5];
    let mut levels = Vec::with_capacity(items.len());
    for item in items {
        let Some(row) = item.as_object() else {
            return Err("見出し番号の各項目はオブジェクトにしてください。".into());
        };
        if let Some(key) = row
            .keys()
            .find(|key| !HEADING_NUMBER_KEYS.contains(&key.as_str()))
        {
            return Err(format!(
                "見出し番号の項目に使えない名前があります: {key}。level、format、prefix、suffix、space を使ってください。"
            ));
        }
        let level_value = row.get("level").ok_or_else(|| {
            "見出し番号の level がありません。1〜5 を指定してください。".to_string()
        })?;
        let level = parse_heading_level(level_value)?;
        if seen[usize::from(level - 1)] {
            return Err(format!("見出し番号の level {level} が重複しています。"));
        }
        seen[usize::from(level - 1)] = true;
        if row.get("format").is_some()
            && (row.get("num_fmt").is_some() || row.get("numFmt").is_some())
        {
            return Err("見出し番号の format は一つだけにしてください。".into());
        }
        let format_value = row
            .get("format")
            .or_else(|| row.get("num_fmt"))
            .or_else(|| row.get("numFmt"))
            .ok_or_else(|| {
                "見出し番号の format がありません。番号の種類を指定してください。".to_string()
            })?;
        let num_fmt = parse_heading_num_fmt(format_value)?;
        let prefix = parse_heading_affix(row.get("prefix"), "prefix")?;
        let suffix = parse_heading_affix(row.get("suffix"), "suffix")?;
        let space = parse_heading_space(row.get("space"))?;
        levels.push(HeadingNumberLevel {
            level,
            num_fmt,
            prefix,
            suffix,
            space,
        });
    }
    Ok(Some(levels))
}

fn parse_heading_level(value: &Value) -> Result<u8, String> {
    let n = match value {
        Value::Number(n) => n
            .as_u64()
            .ok_or_else(|| "見出し番号の level は 1〜5 の整数にしてください。".to_string())?,
        Value::String(text) => fold_width(text)
            .trim()
            .parse::<u64>()
            .map_err(|_| "見出し番号の level は 1〜5 の整数にしてください。".to_string())?,
        _ => return Err("見出し番号の level は 1〜5 の整数にしてください。".into()),
    };
    if (1..=5).contains(&n) {
        Ok(n as u8)
    } else {
        Err("見出し番号の level は 1〜5 の整数にしてください。".into())
    }
}

fn parse_heading_num_fmt(value: &Value) -> Result<String, String> {
    let Some(text) = value.as_str() else {
        return Err("見出し番号の format は文字列にしてください。".into());
    };
    let folded = fold_width(text).trim().to_ascii_lowercase();
    let key: String = folded
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .collect();
    let canonical = match key.as_str() {
        "decimal" | "半角" | "半角数字" => "decimal",
        "decimalfullwidth" | "fullwidth" | "fullwidthdecimal" | "全角" | "全角数字" => {
            "decimalFullWidth"
        }
        "aiueo" | "あいうえお" => "aiueo",
        "aiueofullwidth" | "アイウエオ" => "aiueoFullWidth",
        "iroha" | "いろは" => "iroha",
        "irohafullwidth" | "イロハ" => "irohaFullWidth",
        "japanesecounting" | "漢数字" => "japaneseCounting",
        "japaneselegal" => "japaneseLegal",
        "japanesedigitaltenthousand" => "japaneseDigitalTenThousand",
        "ideographdigital" => "ideographDigital",
        "upperroman" => "upperRoman",
        "lowerroman" => "lowerRoman",
        "upperletter" => "upperLetter",
        "lowerletter" => "lowerLetter",
        "decimalenclosedparen" => "decimalEnclosedParen",
        "decimalenclosedcircle" => "decimalEnclosedCircle",
        "decimalenclosedfullstop" => "decimalEnclosedFullstop",
        "decimalzero" => "decimalZero",
        _ => {
            let shown = clip_heading_token(text);
            return Err(format!(
                "見出し番号の format「{shown}」は使えません。decimal、decimalFullWidth、aiueo、aiueoFullWidth、iroha、irohaFullWidth、japaneseCounting、japaneseLegal、upperLetter、lowerLetter、upperRoman、lowerRoman、decimalEnclosedParen、decimalEnclosedCircle のいずれかを指定してください。"
            ));
        }
    };
    Ok(canonical.to_string())
}

fn parse_heading_affix(value: Option<&Value>, name: &str) -> Result<String, String> {
    let Some(value) = value else {
        return Ok(String::new());
    };
    let Some(text) = value.as_str() else {
        return Err(format!("見出し番号の {name} は文字列にしてください。"));
    };
    if text.chars().count() > 12 {
        return Err(format!(
            "見出し番号の {name} が長すぎます。12文字以内にしてください。"
        ));
    }
    if text.chars().any(|c| c.is_control()) {
        return Err(format!("見出し番号の {name} に制御文字は使えません。"));
    }
    if text.contains('%') {
        return Err(format!(
            "見出し番号の {name} に % は使えません。番号そのものは format が付けます。"
        ));
    }
    Ok(text.to_string())
}

fn parse_heading_space(value: Option<&Value>) -> Result<bool, String> {
    let Some(value) = value else {
        return Ok(true);
    };
    match value {
        Value::Bool(flag) => Ok(*flag),
        Value::String(text) => match fold_width(text).trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err("見出し番号の space は true か false にしてください。".into()),
        },
        _ => Err("見出し番号の space は true か false にしてください。".into()),
    }
}

fn clip_heading_token(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(40).collect()
}

pub fn parse_paragraph_patch(
    obj: &Map<String, Value>,
    fallback_hp: u32,
) -> Result<ParagraphPatch, String> {
    let run = run_style_from_object(obj)?;
    let em_hp = run.size_hp.unwrap_or(fallback_hp);
    let align = optional_align(obj)?;
    let line = optional_line(obj)?;
    let indent = optional_indent(obj, em_hp)?;
    let page_break_before =
        optional_bool(obj, &["page_break_before", "pageBreakBefore"])?.unwrap_or(false);
    let legal_level = optional_legal_level(obj)?;
    let runs = optional_runs(obj)?;
    Ok(ParagraphPatch {
        style: ParaStyle {
            run,
            align,
            line,
            indent,
            page_break_before,
        },
        runs,
        legal_level,
    })
}

fn font_from_object(obj: &Map<String, Value>) -> Result<Option<FontChoice>, String> {
    let latin = optional_font(obj, &["font", "font_family", "font_name", "fontFamily"])?;
    let east = optional_font(obj, &["east_asia_font", "eastAsiaFont", "east_asia"])?;
    match (latin, east) {
        (None, None) => Ok(None),
        (Some(name), None) | (None, Some(name)) => Ok(Some(FontChoice {
            latin: name.clone(),
            east_asia: name,
        })),
        (Some(latin), Some(east_asia)) => Ok(Some(FontChoice { latin, east_asia })),
    }
}

fn run_style_from_object(obj: &Map<String, Value>) -> Result<RunStyle, String> {
    Ok(RunStyle {
        font: font_from_object(obj)?,
        size_hp: optional_points(obj, &["size", "font_size", "fontSize"])?,
        bold: optional_bool(obj, &["bold"])?,
        italic: optional_bool(obj, &["italic"])?,
        underline: optional_bool(obj, &["underline"])?,
    })
}

fn optional_font(obj: &Map<String, Value>, keys: &[&str]) -> Result<Option<String>, String> {
    let Some(value) = first(obj, keys) else {
        return Ok(None);
    };
    let Some(text) = value.as_str() else {
        return Err("フォント名は文字列にしてください。".into());
    };
    Ok(Some(parse_font_name(text)?))
}

pub fn parse_font_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err("フォント名が無効です。".into());
    }
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | '&' | '"' | '\'' | '\\' | '/'))
    {
        return Err("フォント名が無効です。".into());
    }
    Ok(name.to_string())
}

fn optional_points(obj: &Map<String, Value>, keys: &[&str]) -> Result<Option<u32>, String> {
    let Some(value) = first(obj, keys) else {
        return Ok(None);
    };
    Ok(Some(parse_points(value)?))
}

pub fn parse_points(value: &Value) -> Result<u32, String> {
    let pt = match value {
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| "文字サイズが不正です。".to_string())?,
        Value::String(s) => parse_point_string(s)?,
        _ => return Err("文字サイズはポイントの数値にしてください。".into()),
    };
    if !pt.is_finite() {
        return Err("文字サイズが不正です。".into());
    }
    let hp = (pt * 2.0).round() as i64;
    if !(2..=192).contains(&hp) {
        return Err("文字サイズは 1〜96 ポイントにしてください。".into());
    }
    Ok(hp as u32)
}

fn parse_point_string(raw: &str) -> Result<f64, String> {
    let folded = fold_width(raw).trim().to_ascii_lowercase();
    let folded = folded.strip_suffix("pt").unwrap_or(&folded).trim();
    folded
        .parse::<f64>()
        .map_err(|_| "文字サイズはポイントの数値にしてください。".to_string())
}

fn optional_bool(obj: &Map<String, Value>, keys: &[&str]) -> Result<Option<bool>, String> {
    let Some(value) = first(obj, keys) else {
        return Ok(None);
    };
    match value {
        Value::Bool(flag) => Ok(Some(*flag)),
        Value::Number(n) => Ok(Some(n.as_i64() == Some(1))),
        Value::String(s) => match fold_width(s).trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(Some(true)),
            "0" | "false" | "no" | "off" => Ok(Some(false)),
            _ => Err("真偽の指定が不正です。".into()),
        },
        _ => Err("真偽の指定が不正です。".into()),
    }
}

fn optional_align(obj: &Map<String, Value>) -> Result<Option<Jc>, String> {
    let Some(value) = first(obj, &["align", "alignment", "jc"]) else {
        return Ok(None);
    };
    let Some(text) = value.as_str() else {
        return Err("配置は left, center, right, justify のいずれかにしてください。".into());
    };
    Ok(Some(parse_jc(text)?))
}

pub fn parse_jc(raw: &str) -> Result<Jc, String> {
    let key = fold_width(raw).trim().to_ascii_lowercase();
    match key.as_str() {
        "left" | "start" | "左" => Ok(Jc::Left),
        "center" | "middle" | "中央" | "中" => Ok(Jc::Center),
        "right" | "end" | "右" => Ok(Jc::Right),
        "justify" | "both" | "両端" | "両端揃え" => Ok(Jc::Both),
        _ => Err("配置は left, center, right, justify のいずれかにしてください。".into()),
    }
}

fn optional_line(obj: &Map<String, Value>) -> Result<Option<LineSpacing>, String> {
    let multiple = first(obj, &["line_spacing", "lineSpacing"]);
    let exact = first(obj, &["line_spacing_pt", "lineSpacingPt"]);
    if multiple.is_some() && exact.is_some() {
        return Err("行間は line_spacing か line_spacing_pt のどちらかにしてください。".into());
    }
    if let Some(value) = exact {
        let pt = json_f64(value)?;
        if !(4.0..=72.0).contains(&pt) {
            return Err("固定行間は 4〜72 ポイントにしてください。".into());
        }
        return Ok(Some(LineSpacing::Exact((pt * 20.0).round() as i32)));
    }
    if let Some(value) = multiple {
        let n = json_f64(value)?;
        if !(0.5..=5.0).contains(&n) {
            return Err("行間の倍率は 0.5〜5 にしてください。".into());
        }
        return Ok(Some(LineSpacing::Multiple((n * 240.0).round() as i32)));
    }
    Ok(None)
}

fn optional_indent(obj: &Map<String, Value>, em_hp: u32) -> Result<Option<Indents>, String> {
    let left = one_indent(
        obj,
        &["indent_left_mm"],
        &["indent_left_chars"],
        em_hp,
        "左インデント",
    )?;
    let right = one_indent(
        obj,
        &["indent_right_mm"],
        &["indent_right_chars"],
        em_hp,
        "右インデント",
    )?;
    let first = one_indent(
        obj,
        &["first_line_mm"],
        &["first_line_chars"],
        em_hp,
        "最初の行",
    )?;
    let hanging = one_indent(obj, &["hanging_mm"], &["hanging_chars"], em_hp, "ぶら下げ")?;
    if first.is_some() && hanging.is_some() {
        return Err("最初の行とぶら下げは同時に指定できません。".into());
    }
    let indent = Indents {
        left,
        right,
        first,
        hanging,
    };
    if indent.is_empty() {
        Ok(None)
    } else {
        Ok(Some(indent))
    }
}

fn one_indent(
    obj: &Map<String, Value>,
    mm_keys: &[&str],
    char_keys: &[&str],
    em_hp: u32,
    what: &str,
) -> Result<Option<i32>, String> {
    let mm = first(obj, mm_keys);
    let chars = first(obj, char_keys);
    if mm.is_some() && chars.is_some() {
        return Err(format!("{what} は mm か文字数のどちらかにしてください。"));
    }
    if let Some(value) = mm {
        let n = json_f64(value)?;
        if !(-50.0..=150.0).contains(&n) {
            return Err(format!("{what} は -50〜150 mm にしてください。"));
        }
        return Ok(Some(mm_to_twips(n)));
    }
    if let Some(value) = chars {
        let n = json_f64(value)?;
        if !(-20.0..=40.0).contains(&n) {
            return Err(format!("{what} は -20〜40 字にしてください。"));
        }
        let twips = (n * f64::from(em_hp) * 10.0).round() as i32;
        return Ok(Some(twips));
    }
    Ok(None)
}

fn optional_legal_level(obj: &Map<String, Value>) -> Result<Option<u8>, String> {
    let Some(value) = first(obj, &["legal_level", "legalLevel"]) else {
        return Ok(None);
    };
    Ok(Some(parse_legal_level(value)?))
}

pub fn parse_legal_level(value: &Value) -> Result<u8, String> {
    let n = match value {
        Value::Number(n) => n.as_u64().ok_or_else(|| legal_level_error())?,
        Value::String(s) => match fold_width(s).trim() {
            "1" | "第1" | "第" => 1,
            "2" => 2,
            "3" | "(1)" => 3,
            "4" | "ア" => 4,
            "5" | "(ア)" => 5,
            _ => return Err(legal_level_error()),
        },
        _ => return Err(legal_level_error()),
    };
    if (1..=5).contains(&n) {
        Ok(n as u8)
    } else {
        Err(legal_level_error())
    }
}

fn legal_level_error() -> String {
    "番号の階層は 1〜5 にしてください。".into()
}

pub fn optional_runs(obj: &Map<String, Value>) -> Result<Option<Vec<StyledRun>>, String> {
    let Some(value) = obj.get("runs") else {
        return Ok(None);
    };
    let Some(items) = value.as_array() else {
        return Err("runs は配列にしてください。".into());
    };
    if items.is_empty() {
        return Err("runs が空です。".into());
    }
    if items.len() > 40 {
        return Err("runs が多すぎます。分けてください。".into());
    }
    let mut runs = Vec::new();
    for item in items {
        match item {
            Value::String(text) => runs.push(StyledRun {
                text: text.clone(),
                style: RunStyle::default(),
            }),
            Value::Object(map) => {
                let text = map
                    .get("text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "run の text がありません。".to_string())?;
                runs.push(StyledRun {
                    text: text.to_string(),
                    style: run_style_from_object(map)?,
                });
            }
            _ => return Err("run は文字列かオブジェクトにしてください。".into()),
        }
    }
    Ok(Some(runs))
}

fn parse_page(value: &Value) -> Result<PageSpec, String> {
    let Some(obj) = value.as_object() else {
        return Err("page はオブジェクトにしてください。".into());
    };
    let paper = match first(obj, &["paper", "size"]) {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err("用紙は A4, A3, B5, Letter のいずれかにしてください。".into());
            };
            Some(parse_paper(text)?)
        }
    };
    let landscape = match first(obj, &["orientation", "orient"]) {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err("向きは portrait か landscape にしてください。".into());
            };
            Some(parse_landscape(text)?)
        }
    };
    let all = match first(obj, &["margin_mm", "margin"]) {
        None => None,
        Some(value) => Some(parse_margin_mm(value)?),
    };
    let margin_top = margin_side(obj, &["margin_top_mm", "top_mm"], all)?;
    let margin_bottom = margin_side(obj, &["margin_bottom_mm", "bottom_mm"], all)?;
    let margin_left = margin_side(obj, &["margin_left_mm", "left_mm"], all)?;
    let margin_right = margin_side(obj, &["margin_right_mm", "right_mm"], all)?;
    let chars = optional_count(obj, &["chars_per_line", "chars"], "字数")?;
    let lines = optional_count(obj, &["lines_per_page", "lines"], "行数")?;
    Ok(PageSpec {
        paper,
        landscape,
        margin_top,
        margin_right,
        margin_bottom,
        margin_left,
        chars,
        lines,
    })
}

fn margin_side(
    obj: &Map<String, Value>,
    keys: &[&str],
    all: Option<i32>,
) -> Result<Option<i32>, String> {
    if let Some(value) = first(obj, keys) {
        return Ok(Some(parse_margin_mm(value)?));
    }
    Ok(all)
}

fn parse_margin_mm(value: &Value) -> Result<i32, String> {
    let mm = json_f64(value)?;
    if !(0.0..=150.0).contains(&mm) {
        return Err("余白は 0〜150 mm にしてください。".into());
    }
    Ok(mm_to_twips(mm))
}

fn optional_count(
    obj: &Map<String, Value>,
    keys: &[&str],
    what: &str,
) -> Result<Option<i32>, String> {
    let Some(value) = first(obj, keys) else {
        return Ok(None);
    };
    let n = match value {
        Value::Number(n) => n.as_i64().ok_or_else(|| format!("{what} が不正です。"))?,
        Value::String(s) => fold_width(s)
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("{what} が不正です。"))?,
        _ => return Err(format!("{what} は整数にしてください。")),
    };
    if !(1..=200).contains(&n) {
        return Err(format!("{what} は 1〜200 にしてください。"));
    }
    Ok(Some(n as i32))
}

pub fn parse_paper(raw: &str) -> Result<Paper, String> {
    let key = fold_width(raw)
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '_', '-'], "");
    match key.as_str() {
        "a4" => Ok(Paper::A4),
        "a3" => Ok(Paper::A3),
        "b5" | "jisb5" => Ok(Paper::B5),
        "letter" | "usletter" => Ok(Paper::Letter),
        _ => Err("用紙は A4, A3, B5, Letter のいずれかにしてください。".into()),
    }
}

fn parse_landscape(raw: &str) -> Result<bool, String> {
    let key = fold_width(raw).trim().to_ascii_lowercase();
    match key.as_str() {
        "portrait" | "vertical" | "p" | "縦" => Ok(false),
        "landscape" | "horizontal" | "l" | "横" => Ok(true),
        _ => Err("向きは portrait か landscape にしてください。".into()),
    }
}

fn parse_page_number(value: &Value) -> Result<PageNumber, String> {
    match value {
        Value::String(s) => parse_page_number_string(s, None),
        Value::Object(map) => {
            let align = match first(map, &["position", "align"]) {
                None => Jc::Center,
                Some(v) => {
                    let Some(text) = v.as_str() else {
                        return Err(
                            "ページ番号の位置は center、right、left のいずれかにしてください。"
                                .into(),
                        );
                    };
                    parse_jc(text)?
                }
            };
            if !matches!(align, Jc::Center | Jc::Right | Jc::Left) {
                return Err(
                    "ページ番号の位置は center、right、left のいずれかにしてください。".into(),
                );
            }
            let format = match first(map, &["format"]) {
                None => "{page}",
                Some(v) => v
                    .as_str()
                    .ok_or_else(|| "ページ番号の format は文字列にしてください。".to_string())?,
            };
            parse_page_number_string(format, Some(align))
        }
        _ => Err("ページ番号の指定が不正です。".into()),
    }
}

fn parse_page_number_string(raw: &str, align: Option<Jc>) -> Result<PageNumber, String> {
    let folded = fold_width(raw).trim().to_string();
    let key = folded.to_ascii_lowercase();
    if align.is_none() {
        if let Ok(jc) = parse_jc(&key) {
            if matches!(jc, Jc::Center | Jc::Right | Jc::Left) && !key.contains('{') {
                if matches!(
                    key.as_str(),
                    "center" | "right" | "left" | "中央" | "右" | "左"
                ) {
                    return Ok(PageNumber {
                        align: jc,
                        pieces: vec![FooterPiece::Page],
                    });
                }
            }
        }
    }
    let align = align.unwrap_or(Jc::Center);
    let pieces = match key.as_str() {
        "plain" | "page" | "{page}" | "1" => vec![FooterPiece::Page],
        "dash" | "- 1 -" | "-1-" | "- {page} -" => vec![
            FooterPiece::Text("- ".into()),
            FooterPiece::Page,
            FooterPiece::Text(" -".into()),
        ],
        "fraction" | "1 / n" | "1/n" | "{page} / {pages}" | "{page}/{pages}" => vec![
            FooterPiece::Page,
            FooterPiece::Text(" / ".into()),
            FooterPiece::NumPages,
        ],
        _ => tokenize_page_format(&folded)?,
    };
    if pieces.is_empty() {
        return Err("ページ番号の format が空です。".into());
    }
    Ok(PageNumber { align, pieces })
}

fn tokenize_page_format(fmt: &str) -> Result<Vec<FooterPiece>, String> {
    if fmt.chars().count() > 40 {
        return Err("ページ番号の format が長すぎます。".into());
    }
    if !fmt.contains("{page}") && !fmt.contains("{pages}") {
        return Err(
            "ページ番号の format は plain、dash、fraction、または {page} と {pages} を使ってください。"
                .into(),
        );
    }
    let mut pieces = Vec::new();
    let mut rest = fmt;
    while !rest.is_empty() {
        if let Some(tail) = rest.strip_prefix("{pages}") {
            pieces.push(FooterPiece::NumPages);
            rest = tail;
            continue;
        }
        if let Some(tail) = rest.strip_prefix("{page}") {
            pieces.push(FooterPiece::Page);
            rest = tail;
            continue;
        }
        let next = rest.find("{page").unwrap_or(rest.len());
        if next == 0 {
            return Err("ページ番号の format が不正です。".into());
        }
        pieces.push(FooterPiece::Text(rest[..next].to_string()));
        rest = &rest[next..];
    }
    Ok(pieces)
}

pub fn mm_to_twips(mm: f64) -> i32 {
    (mm * 1440.0 / 25.4).round() as i32
}

fn json_f64(value: &Value) -> Result<f64, String> {
    match value {
        Value::Number(n) => n
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| "数値が不正です。".to_string()),
        Value::String(s) => fold_width(s)
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| "数値が不正です。".to_string()),
        _ => Err("数値が不正です。".into()),
    }
}

fn first<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| obj.get(*key))
}

fn fold_width(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{3000}' => ' ',
            c if ('\u{FF01}'..='\u{FF5E}').contains(&c) => {
                char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
            }
            c => c,
        })
        .collect()
}

pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() && c != '\t' && c != '\n' && c != '\r' => {}
            c => out.push(c),
        }
    }
    out
}

fn escape_attr(s: &str) -> String {
    escape_text(s)
}

pub fn plain_text(xml: &str) -> String {
    let mut out = String::new();
    collect_text(xml, false, &mut out);
    out
}

fn collect_text(xml: &str, in_del: bool, out: &mut String) {
    let mut pos = 0;
    while pos < xml.len() {
        let Some(rel) = xml[pos..].find('<') else {
            break;
        };
        let start = pos + rel;
        if is_skippable_tag(&xml[start..]) {
            pos = skip_skippable(xml, start);
            continue;
        }
        let Some(el) = take_element(xml, start) else {
            break;
        };
        if el.local == "del" || el.local == "moveFrom" {
            pos = el.end;
            continue;
        }
        if el.local == "t" && !in_del && !el.empty {
            out.push_str(&decode_xml(&xml[el.gt + 1..el.inner_end]));
        } else if !el.empty {
            collect_text(&xml[el.gt + 1..el.inner_end], in_del, out);
        }
        pos = el.end;
    }
}

fn decode_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(tail) = rest.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("&quot;") {
            out.push('"');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("&apos;") {
            out.push('\'');
            rest = tail;
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

struct El {
    local: String,
    qname: String,
    start: usize,
    gt: usize,
    inner_end: usize,
    end: usize,
    empty: bool,
}

/// Rewrite every element whose local name is `local`.
/// The closure sees the element after descendants have been rewritten.
/// `None` keeps it. `Some` replaces the whole element.
pub fn transform_elements(
    xml: &str,
    local: &str,
    f: &mut dyn FnMut(&str) -> Option<String>,
) -> String {
    let mut out = String::new();
    let mut pos = 0;
    while pos < xml.len() {
        let Some(rel) = xml[pos..].find('<') else {
            out.push_str(&xml[pos..]);
            break;
        };
        let start = pos + rel;
        out.push_str(&xml[pos..start]);
        if is_skippable_tag(&xml[start..]) {
            let end = skip_skippable(xml, start);
            out.push_str(&xml[start..end]);
            pos = end;
            continue;
        }
        let Some(el) = take_element(xml, start) else {
            out.push_str(&xml[start..]);
            break;
        };
        if el.local == local {
            let rebuilt = if el.empty {
                xml[el.start..el.end].to_string()
            } else {
                let new_inner = transform_elements(&xml[el.gt + 1..el.inner_end], local, f);
                format!(
                    "{}{}{}",
                    &xml[el.start..el.gt + 1],
                    new_inner,
                    &xml[el.inner_end..el.end]
                )
            };
            if let Some(repl) = f(&rebuilt) {
                out.push_str(&repl);
            } else {
                out.push_str(&rebuilt);
            }
        } else if el.empty {
            out.push_str(&xml[el.start..el.end]);
        } else {
            let new_inner = transform_elements(&xml[el.gt + 1..el.inner_end], local, f);
            out.push_str(&xml[el.start..el.gt + 1]);
            out.push_str(&new_inner);
            out.push_str(&xml[el.inner_end..el.end]);
        }
        pos = el.end;
    }
    out
}

#[derive(Clone)]
pub struct Piece {
    pub local: String,
    pub raw: String,
}

pub fn direct_children(xml: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < xml.len() {
        let Some(rel) = xml[pos..].find('<') else {
            break;
        };
        let start = pos + rel;
        if is_skippable_tag(&xml[start..]) {
            pos = skip_skippable(xml, start);
            continue;
        }
        if xml[start + 1..].starts_with('/') {
            break;
        }
        let Some(el) = take_element(xml, start) else {
            break;
        };
        out.push(Piece {
            local: el.local,
            raw: xml[el.start..el.end].to_string(),
        });
        pos = el.end;
    }
    out
}

/// Replace elements with these local names, then insert each at the canonical rank.
/// Unknown siblings stay in place and are not used as rank boundaries.
pub fn upsert_children(existing: Vec<Piece>, updates: Vec<Piece>, rank: fn(&str) -> i32) -> String {
    let mut items = existing;
    for update in updates {
        items.retain(|piece| piece.local != update.local);
        let new_rank = rank(&update.local);
        let idx = items
            .iter()
            .position(|piece| {
                let r = rank(&piece.local);
                r < 10_000 && r > new_rank
            })
            .unwrap_or(items.len());
        items.insert(idx, update);
    }
    items.into_iter().map(|piece| piece.raw).collect()
}

pub fn set_element_children(full: &str, updates: Vec<Piece>, rank: fn(&str) -> i32) -> String {
    let Some(el) = take_element(full, 0) else {
        return full.to_string();
    };
    let inner = if el.empty {
        String::new()
    } else {
        full[el.gt + 1..el.inner_end].to_string()
    };
    let children = direct_children(&inner);
    let new_inner = upsert_children(children, updates, rank);
    let open = open_tag_body(full, &el);
    format!("{open}{new_inner}</{}>", el.qname)
}

fn open_tag_body(full: &str, el: &El) -> String {
    if !el.empty {
        return full[el.start..el.gt + 1].to_string();
    }
    let body = &full[el.start + 1..el.gt];
    let body = body.trim_end().trim_end_matches('/').trim_end();
    format!("<{body}>")
}

pub fn ppr_rank(local: &str) -> i32 {
    match local {
        "pStyle" => 10,
        "keepNext" => 20,
        "keepLines" => 30,
        "pageBreakBefore" => 40,
        "framePr" => 50,
        "widowControl" => 60,
        "numPr" => 70,
        "suppressLineNumbers" => 80,
        "pBdr" => 90,
        "shd" => 100,
        "tabs" => 110,
        "suppressAutoHyphens" => 120,
        "kinsoku" => 130,
        "wordWrap" => 140,
        "overflowPunct" => 150,
        "topLinePunct" => 160,
        "autoSpaceDE" => 170,
        "autoSpaceDN" => 180,
        "bidi" => 190,
        "adjustRightInd" => 200,
        "snapToGrid" => 210,
        "spacing" => 220,
        "ind" => 230,
        "contextualSpacing" => 240,
        "mirrorIndents" => 250,
        "suppressOverlap" => 260,
        "jc" => 270,
        "textDirection" => 280,
        "textAlignment" => 290,
        "textboxTightWrap" => 300,
        "outlineLvl" => 310,
        "divId" => 320,
        "cnfStyle" => 330,
        "rPr" => 340,
        "sectPr" => 350,
        "pPrChange" => 360,
        _ => 10_000,
    }
}

pub fn rpr_rank(local: &str) -> i32 {
    match local {
        "rStyle" => 10,
        "rFonts" => 20,
        "b" => 30,
        "bCs" => 40,
        "i" => 50,
        "iCs" => 60,
        "caps" => 70,
        "smallCaps" => 80,
        "strike" => 90,
        "dstrike" => 100,
        "outline" => 110,
        "shadow" => 120,
        "emboss" => 130,
        "imprint" => 140,
        "noProof" => 150,
        "snapToGrid" => 160,
        "vanish" => 170,
        "webHidden" => 180,
        "color" => 190,
        "spacing" => 200,
        "w" => 210,
        "kern" => 220,
        "position" => 230,
        "sz" => 240,
        "szCs" => 250,
        "highlight" => 260,
        "u" => 270,
        "effect" => 280,
        "bdr" => 290,
        "shd" => 300,
        "fitText" => 310,
        "vertAlign" => 320,
        "rtl" => 330,
        "cs" => 340,
        "em" => 350,
        "lang" => 360,
        "eastAsianLayout" => 370,
        "specVanish" => 380,
        "oMath" => 390,
        _ => 10_000,
    }
}

pub fn style_rank(local: &str) -> i32 {
    match local {
        "name" => 10,
        "basedOn" => 20,
        "next" => 30,
        "link" => 40,
        "uiPriority" => 70,
        "qFormat" => 100,
        "pPr" => 160,
        "rPr" => 170,
        _ => 10_000,
    }
}

pub fn run_rank(local: &str) -> i32 {
    match local {
        "rPr" => 10,
        _ => 20,
    }
}

pub fn sect_rank(local: &str) -> i32 {
    match local {
        "headerReference" => 10,
        "footerReference" => 20,
        "footnotePr" => 30,
        "endnotePr" => 40,
        "type" => 50,
        "pgSz" => 60,
        "pgMar" => 70,
        "paperSrc" => 80,
        "pgBorders" => 90,
        "lnNumType" => 100,
        "pgNumType" => 110,
        "cols" => 120,
        "formProt" => 130,
        "vAlign" => 140,
        "noEndnote" => 150,
        "titlePg" => 160,
        "textDirection" => 170,
        "bidi" => 180,
        "rtlGutter" => 190,
        "docGrid" => 200,
        "printerSettings" => 210,
        "sectPrChange" => 220,
        _ => 10_000,
    }
}

fn child_rank(parent: &str, child: &str) -> Option<i32> {
    let rank = match parent {
        "pPr" => ppr_rank(child),
        "rPr" => rpr_rank(child),
        "sectPr" => sect_rank(child),
        "lvl" => match child {
            "start" => 10,
            "numFmt" => 20,
            "lvlRestart" => 30,
            "pStyle" => 40,
            "isLgl" => 50,
            "suff" => 60,
            "lvlText" => 70,
            "lvlPicBulletId" => 80,
            "legacy" => 90,
            "lvlJc" => 100,
            "pPr" => 110,
            "rPr" => 120,
            _ => 10_000,
        },
        "numPr" => match child {
            "ilvl" => 10,
            "numId" => 20,
            "numberingChange" => 30,
            _ => 10_000,
        },
        "tblPr" => match child {
            "tblStyle" => 10,
            "tblW" => 70,
            "jc" => 80,
            "tblBorders" => 110,
            "shd" => 120,
            "tblLayout" => 130,
            _ => 10_000,
        },
        "tcPr" => match child {
            "cnfStyle" => 10,
            "tcW" => 20,
            "gridSpan" => 30,
            "vMerge" => 50,
            "tcBorders" => 60,
            "shd" => 70,
            "vAlign" => 120,
            _ => 10_000,
        },
        "tblBorders" => match child {
            "top" => 10,
            "left" => 20,
            "bottom" => 30,
            "right" => 40,
            "insideH" => 50,
            "insideV" => 60,
            _ => 10_000,
        },
        "abstractNum" => match child {
            "nsid" => 10,
            "multiLevelType" => 20,
            "tmpl" => 30,
            "lvl" => 70,
            _ => 10_000,
        },
        "num" => match child {
            "abstractNumId" => 10,
            "lvlOverride" => 20,
            _ => 10_000,
        },
        "numbering" => match child {
            "numPicBullet" => 10,
            "abstractNum" => 20,
            "num" => 30,
            _ => 10_000,
        },
        "style" => match child {
            "name" => 10,
            "basedOn" => 20,
            "next" => 30,
            "link" => 40,
            "uiPriority" => 70,
            "qFormat" => 100,
            "pPr" => 160,
            "rPr" => 170,
            _ => 10_000,
        },
        "docDefaults" => match child {
            "rPrDefault" => 10,
            "pPrDefault" => 20,
            _ => 10_000,
        },
        "rPrDefault" | "pPrDefault" => match child {
            "rPr" | "pPr" => 10,
            _ => 10_000,
        },
        _ => return None,
    };
    if rank >= 10_000 {
        None
    } else {
        Some(rank)
    }
}

pub fn check_element_order(xml: &str) -> Result<(), String> {
    check_scope(xml, None)
}

fn check_scope(xml: &str, parent: Option<&str>) -> Result<(), String> {
    let children = direct_children(xml);
    if let Some(parent) = parent {
        let mut prev = i32::MIN;
        for child in &children {
            if let Some(rank) = child_rank(parent, &child.local) {
                if rank < prev {
                    return Err(format!("{parent} の中で {} の順序が不正です", child.local));
                }
                prev = rank;
            }
        }
    }
    for child in &children {
        if let Some(el) = take_element(&child.raw, 0) {
            if !el.empty {
                check_scope(&child.raw[el.gt + 1..el.inner_end], Some(&child.local))?;
            }
        }
    }
    Ok(())
}

fn is_skippable_tag(at_lt: &str) -> bool {
    at_lt.starts_with("</") || at_lt.starts_with("<?") || at_lt.starts_with("<!")
}

fn skip_skippable(xml: &str, start: usize) -> usize {
    if xml[start..].starts_with("<!--") {
        return xml[start..]
            .find("-->")
            .map(|i| start + i + 3)
            .unwrap_or(xml.len());
    }
    end_of_start_tag(xml, start)
        .map(|gt| gt + 1)
        .unwrap_or(xml.len())
}

fn take_element(xml: &str, start: usize) -> Option<El> {
    if !xml[start..].starts_with('<') || is_skippable_tag(&xml[start..]) {
        return None;
    }
    let gt = end_of_start_tag(xml, start)?;
    let body = &xml[start + 1..gt];
    let empty = body.trim_end().ends_with('/');
    let name_src = body.trim_end().trim_end_matches('/').trim();
    let qname = name_src.split_whitespace().next()?.to_string();
    if qname.is_empty() {
        return None;
    }
    let local = qname.rsplit(':').next().unwrap_or(&qname).to_string();
    if empty {
        return Some(El {
            local,
            qname,
            start,
            gt,
            inner_end: gt,
            end: gt + 1,
            empty: true,
        });
    }
    let mut pos = gt + 1;
    loop {
        let rel = xml[pos..].find('<')?;
        let at = pos + rel;
        if xml[at..].starts_with("</") {
            let gt2 = end_of_start_tag(xml, at)?;
            return Some(El {
                local,
                qname,
                start,
                gt,
                inner_end: at,
                end: gt2 + 1,
                empty: false,
            });
        }
        if is_skippable_tag(&xml[at..]) {
            pos = skip_skippable(xml, at);
            continue;
        }
        let child = take_element(xml, at)?;
        pos = child.end;
    }
}

fn end_of_start_tag(xml: &str, start: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut i = start + 1;
    let mut quote = None;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == b'"' || c == b'\'' {
            quote = Some(c);
        } else if c == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn char_space_matches_the_spec_example() {
        // 11 pt Normal, desired pitch 21 pt, 10 characters → (21 - 11) * 4096.
        let width = 21 * 10 * 20;
        assert_eq!(char_space_for(width, 10, 11.0).unwrap(), 40_960);
        assert_eq!(shown_chars(width, 40_960, 11.0), 10);
    }

    #[test]
    fn a4_37_by_26_round_trips_at_12pt() {
        let content_w = 11_906 - 1_440 - 1_440;
        let content_h = 16_838 - 1_440 - 1_440;
        let space = char_space_for(content_w, 37, 12.0).unwrap();
        let pitch = line_pitch_for(content_h, 26).unwrap();
        assert_eq!(shown_chars(content_w, space, 12.0), 37);
        assert_eq!(shown_lines(content_h, pitch), 26);
        assert_eq!(shown_lines_alt(content_h, pitch), 26);
        let page = resolve_created_page(
            &PageSpec {
                chars: Some(37),
                lines: Some(26),
                ..PageSpec::default()
            },
            12.0,
        )
        .unwrap();
        let grid = page.grid.unwrap();
        assert_eq!(grid, (pitch, space));
        assert!(!page.legacy);
        let sect = sect_pr_xml(&page, None);
        assert!(sect.contains("w:type=\"linesAndChars\""));
        assert!(sect.contains(&format!("w:linePitch=\"{pitch}\"")));
        assert!(sect.contains(&format!("w:charSpace=\"{space}\"")));
        assert!(sect.find("w:pgSz").unwrap() < sect.find("w:pgMar").unwrap());
        assert!(sect.find("w:pgMar").unwrap() < sect.find("w:docGrid").unwrap());
        check_element_order(&format!("<w:body>{sect}</w:body>")).unwrap();
    }

    #[test]
    fn legacy_page_string_is_unchanged() {
        let page = resolve_created_page(&PageSpec::default(), 10.5).unwrap();
        assert!(page.legacy);
        assert_eq!(sect_pr_xml(&page, None), LEGACY_SECT);
    }

    #[test]
    fn run_properties_follow_the_schema_order() {
        let xml = rpr_xml(&RunStyle {
            font: Some(FontChoice {
                latin: "游明朝".into(),
                east_asia: "游明朝".into(),
            }),
            size_hp: Some(24),
            bold: Some(true),
            italic: Some(true),
            underline: Some(true),
        });
        assert!(xml.contains("w:eastAsia=\"游明朝\""));
        assert!(xml.contains("w:hint=\"eastAsia\""));
        let fonts = xml.find("w:rFonts").unwrap();
        let bold = xml.find("<w:b/>").unwrap();
        let italic = xml.find("<w:i/>").unwrap();
        let size = xml.find("<w:sz ").unwrap();
        let under = xml.find("<w:u ").unwrap();
        assert!(fonts < bold && bold < italic && italic < size && size < under);
        check_element_order(&format!("<w:r>{xml}</w:r>")).unwrap();
    }

    #[test]
    fn paragraph_properties_follow_the_schema_order() {
        let spacing = LineSpacing::Multiple(360);
        let indent = Indents {
            left: Some(240),
            right: Some(120),
            first: Some(240),
            hanging: None,
        };
        let xml = ppr_xml(PPrParts {
            style_id: Some("Heading1"),
            page_break_before: true,
            num_ilvl: Some(0),
            num_id: Some(1),
            spacing: Some(&spacing),
            indent: Some(&indent),
            align: Some(Jc::Both),
            outline: Some(0),
            mark_rpr: Some("<w:rPr><w:sz w:val=\"24\"/><w:szCs w:val=\"24\"/></w:rPr>"),
        });
        for (earlier, later) in [
            ("w:pStyle", "w:pageBreakBefore"),
            ("w:pageBreakBefore", "w:numPr"),
            ("w:numPr", "w:spacing"),
            ("w:spacing", "w:ind"),
            ("w:ind", "w:jc"),
            ("w:jc", "w:outlineLvl"),
            ("w:outlineLvl", "<w:rPr>"),
        ] {
            assert!(
                xml.find(earlier).unwrap() < xml.find(later).unwrap(),
                "{earlier} before {later} in {xml}"
            );
        }
        check_element_order(&format!("<w:p>{xml}</w:p>")).unwrap();
    }

    #[test]
    fn legal_numbering_levels_are_in_schema_order() {
        let font = FontChoice {
            latin: "游明朝".into(),
            east_asia: "游明朝".into(),
        };
        let abs = legal_abstract_xml(2, 240, Some(&font), None);
        assert!(abs.contains("第%1\u{3000}"));
        assert!(abs.contains("(%3)\u{3000}"));
        assert!(abs.contains("w:val=\"aiueoFullWidth\""));
        assert!(!abs.contains("w:val=\"aiueo\""));
        let num = legal_num_xml(1, 2);
        assert_eq!(num.matches("startOverride").count(), 5);
        assert!(num.contains("w:ilvl=\"4\""));
        assert!(abs.contains("w:eastAsia=\"游明朝\""));
        let numbering = format!(
            "<w:numbering xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">{abs}{}</w:numbering>",
            legal_num_xml(1, 2)
        );
        check_element_order(&numbering).unwrap();
        let (updated, num_id) = ensure_legal_num(&numbering, 240, Some(&font), None).unwrap();
        assert_eq!(num_id, 1);
        assert_eq!(updated.matches(LEGAL_NSID).count(), 1);
    }

    #[test]
    fn page_number_formats_and_footer_field_order() {
        let dash = parse_page_number(&json!({"position": "right", "format": "dash"})).unwrap();
        assert_eq!(dash.align, Jc::Right);
        assert!(matches!(dash.pieces[0], FooterPiece::Text(_)));
        assert!(matches!(dash.pieces[1], FooterPiece::Page));
        let fraction = parse_page_number(&json!("fraction")).unwrap();
        assert!(fraction
            .pieces
            .iter()
            .any(|piece| matches!(piece, FooterPiece::NumPages)));
        let xml = footer_xml(&dash, None, Some(24));
        assert!(xml.contains("w:val=\"right\""));
        assert!(xml.contains("> PAGE <"));
        assert!(xml.find("fldCharType=\"begin\"").unwrap() < xml.find("instrText").unwrap());
        assert!(xml.find("instrText").unwrap() < xml.find("fldCharType=\"separate\"").unwrap());
        check_element_order(&xml).unwrap();
    }

    #[test]
    fn upsert_inserts_jc_after_spacing_and_keeps_unknowns() {
        let existing = direct_children(
            "<w:pStyle w:val=\"Normal\"/><w:spacing w:line=\"240\" w:lineRule=\"auto\"/><w:mystery/>",
        );
        let merged = upsert_children(
            existing,
            vec![Piece {
                local: "jc".into(),
                raw: "<w:jc w:val=\"center\"/>".into(),
            }],
            ppr_rank,
        );
        assert!(merged.find("w:pStyle").unwrap() < merged.find("w:spacing").unwrap());
        assert!(merged.find("w:spacing").unwrap() < merged.find("w:jc").unwrap());
        let rpr = set_element_children(
            "<w:rPr><w:b/><w:sz w:val=\"21\"/></w:rPr>",
            vec![Piece {
                local: "rFonts".into(),
                raw: "<w:rFonts w:eastAsia=\"游明朝\"/>".into(),
            }],
            rpr_rank,
        );
        assert!(rpr.starts_with("<w:rPr><w:rFonts"));
        assert!(rpr.find("w:rFonts").unwrap() < rpr.find("<w:b/>").unwrap());
        check_element_order(&rpr).unwrap();
    }

    #[test]
    fn heading_numbers_write_article_text_and_keep_the_other_levels() {
        let spec = parse_heading_numbers(
            json!({
                "heading_numbers": [
                    {"level": 1, "format": "decimal", "prefix": "第", "suffix": "条"}
                ]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap()
        .unwrap();
        let abs = legal_abstract_xml(2, 240, None, Some(&spec));
        assert!(abs.contains("第%1条\u{3000}"), "{abs}");
        assert!(!abs.contains("第%1\u{3000}"), "{abs}");
        assert!(abs.contains("%2\u{3000}"), "{abs}");
        assert!(abs.contains("(%5)\u{3000}"), "{abs}");
        assert!(abs.contains("w:val=\"aiueoFullWidth\""));
        check_element_order(&format!(
            "<w:numbering xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">{abs}</w:numbering>"
        ))
        .unwrap();
        let numbering = format!(
            "<w:numbering xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">{abs}{}</w:numbering>",
            legal_num_xml(1, 2)
        );
        let (kept, _) = ensure_legal_num(&numbering, 240, None, None).unwrap();
        assert!(kept.contains("第%1条"), "{kept}");
        let changed = parse_heading_numbers(
            json!({
                "heading_numbers": [
                    {"level": 2, "format": "decimalFullWidth", "prefix": "（", "suffix": "）"}
                ]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap()
        .unwrap();
        let (patched, _) = ensure_legal_num(&numbering, 240, None, Some(&changed)).unwrap();
        assert!(patched.contains("第%1条"), "{patched}");
        assert!(patched.contains("（%2）\u{3000}"), "{patched}");
        assert!(patched.contains("w:val=\"decimalFullWidth\""));
        assert!(!patched.contains("%2\u{3000}"), "{patched}");
        check_element_order(&patched).unwrap();
        let tight = parse_heading_numbers(
            json!({
                "heading_numbers": [
                    {"level": 1, "format": "decimal", "prefix": "第", "suffix": "条", "space": false},
                    {"level": 3, "format": "decimal", "suffix": " "}
                ]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(tight[0].lvl_text(), "第%1条");
        assert_eq!(tight[1].lvl_text(), "%3 ");
        let already = parse_heading_numbers(
            json!({
                "heading_numbers": [
                    {"level": 1, "format": "decimal", "prefix": "第", "suffix": "条\u{3000}"}
                ]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(already[0].lvl_text(), "第%1条\u{3000}");
        assert!(!already[0].lvl_text().ends_with("\u{3000}\u{3000}"));
    }

    #[test]
    fn heading_number_specs_are_rejected_in_japanese() {
        let cases = [
            (json!({"heading_numbers": "第1条"}), "配列"),
            (json!({"heading_numbers": []}), "空です"),
            (
                json!({"heading_numbers": [{"level": 6, "format": "decimal"}]}),
                "1〜5",
            ),
            (
                json!({"heading_numbers": [
                    {"level": 1, "format": "decimal"},
                    {"level": 1, "format": "decimal"}
                ]}),
                "重複",
            ),
            (
                json!({"heading_numbers": [{"level": 1, "format": "bullet", "prefix": "第"}]}),
                "使えません",
            ),
            (
                json!({"heading_numbers": [{"level": 1, "format": "decimal", "prefix": "第%"}]}),
                "%",
            ),
            (
                json!({"heading_numbers": [{"level": 1, "format": "decimal", "text": "第1条"}]}),
                "使えない名前",
            ),
            (
                json!({"heading_numbers": [{"level": 1, "format": "decimal", "space": "maybe"}]}),
                "space",
            ),
        ];
        for (value, needle) in cases {
            let err = parse_heading_numbers(value.as_object().unwrap()).unwrap_err();
            assert!(err.contains(needle), "{err}");
            assert!(!err.contains("Yoshida") && !err.contains("吉田"), "{err}");
        }
        assert!(parse_heading_numbers(json!({}).as_object().unwrap())
            .unwrap()
            .is_none());
    }
}
