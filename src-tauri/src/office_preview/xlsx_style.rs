//! Cell fills, fonts, and borders from `styles.xml` and the theme.
//!
//! Conditional formatting (`dxf`) is ignored. A color or border we cannot
//! read is left unset so the preview keeps the plain grid.

use super::xmlutil::{attr, Ev, XmlReader};
use super::{BorderEdge, CellBorder};

#[derive(Clone, Debug, Default)]
pub(super) struct CellLook {
    pub fill: Option<String>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub font_size_pt: Option<f32>,
    pub font_color: Option<String>,
    pub font_family: Option<String>,
    pub border: Option<CellBorder>,
}

impl CellLook {
    pub(super) fn has_box(&self) -> bool {
        self.fill.is_some() || self.border.is_some()
    }
}

pub(super) fn points_to_px(points: f64) -> u32 {
    if !points.is_finite() || points <= 0.0 {
        return 0;
    }
    (points * 96.0 / 72.0).round().clamp(0.0, 409.0) as u32
}

pub(super) fn parse_looks(styles_xml: &str, theme_xml: Option<&str>) -> Vec<CellLook> {
    let palette = Palette::parse(styles_xml, theme_xml);
    let book = read_style_parts(styles_xml);
    book.xfs
        .iter()
        .map(|xf| look_of(xf, &book, &palette))
        .collect()
}

struct StyleBook {
    fonts: Vec<FontAcc>,
    fills: Vec<FillAcc>,
    borders: Vec<BorderAcc>,
    xfs: Vec<XfIds>,
}

struct FontAcc {
    bold: bool,
    italic: bool,
    underline: bool,
    size: Option<f32>,
    color: Option<RawColor>,
    name: Option<String>,
}

struct FillAcc {
    solid: bool,
    fg: Option<RawColor>,
}

struct XfIds {
    font: usize,
    fill: usize,
    border: usize,
}

#[derive(Clone, Copy)]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone)]
struct PendingEdge {
    style: &'static str,
    weight: u8,
    color: Option<RawColor>,
}

#[derive(Clone, Default)]
struct BorderAcc {
    left: Option<PendingEdge>,
    right: Option<PendingEdge>,
    top: Option<PendingEdge>,
    bottom: Option<PendingEdge>,
    edge: Option<Side>,
}

struct StyleReader {
    in_fonts: bool,
    in_fills: bool,
    in_borders: bool,
    in_xfs: bool,
    open_font: Option<FontAcc>,
    open_fill: Option<FillAcc>,
    open_border: Option<BorderAcc>,
    open_xf: Option<XfIds>,
    book: StyleBook,
}

impl StyleReader {
    fn new() -> Self {
        Self {
            in_fonts: false,
            in_fills: false,
            in_borders: false,
            in_xfs: false,
            open_font: None,
            open_fill: None,
            open_border: None,
            open_xf: None,
            book: StyleBook {
                fonts: Vec::new(),
                fills: Vec::new(),
                borders: Vec::new(),
                xfs: Vec::new(),
            },
        }
    }

    fn on_tag(&mut self, name: &str, attrs: &[(String, String)], empty: bool) {
        match name {
            "fonts" => self.in_fonts = true,
            "fills" => self.in_fills = true,
            "borders" => self.in_borders = true,
            "cellXfs" => self.in_xfs = true,
            "font" if self.in_fonts => {
                let font = FontAcc {
                    bold: false,
                    italic: false,
                    underline: false,
                    size: None,
                    color: None,
                    name: None,
                };
                if empty {
                    self.book.fonts.push(font);
                } else {
                    self.open_font = Some(font);
                }
            }
            "fill" if self.in_fills => {
                let fill = FillAcc {
                    solid: false,
                    fg: None,
                };
                if empty {
                    self.book.fills.push(fill);
                } else {
                    self.open_fill = Some(fill);
                }
            }
            "border" if self.in_borders => {
                if empty {
                    self.book.borders.push(BorderAcc::default());
                } else {
                    self.open_border = Some(BorderAcc::default());
                }
            }
            "xf" if self.in_xfs => {
                let xf = XfIds {
                    font: attr(attrs, "fontId").and_then(parse_usize).unwrap_or(0),
                    fill: attr(attrs, "fillId").and_then(parse_usize).unwrap_or(0),
                    border: attr(attrs, "borderId").and_then(parse_usize).unwrap_or(0),
                };
                if empty {
                    self.book.xfs.push(xf);
                } else {
                    self.open_xf = Some(xf);
                }
            }
            "b" | "i" | "u" | "sz" | "color" | "name" => self.note_font_or_line(name, attrs),
            "patternFill" => {
                if let Some(fill) = self.open_fill.as_mut() {
                    fill.solid = attr(attrs, "patternType") == Some("solid");
                }
            }
            "fgColor" => {
                if let Some(fill) = self.open_fill.as_mut() {
                    fill.fg = raw_color(attrs);
                }
            }
            "left" | "right" | "top" | "bottom" => {
                if let Some(border) = self.open_border.as_mut() {
                    border.note_edge(name, attrs);
                    if empty {
                        border.edge = None;
                    }
                }
            }
            _ => {}
        }
    }

    fn note_font_or_line(&mut self, name: &str, attrs: &[(String, String)]) {
        if let Some(font) = self.open_font.as_mut() {
            match name {
                "b" => font.bold = flag_on(attrs),
                "i" => font.italic = flag_on(attrs),
                "u" => font.underline = underline_on(attrs),
                "sz" => font.size = attr(attrs, "val").and_then(parse_points),
                "color" => font.color = raw_color(attrs),
                "name" => font.name = attr(attrs, "val").map(|value| value.to_string()),
                _ => {}
            }
            return;
        }
        if name == "color" {
            if let Some(border) = self.open_border.as_mut() {
                border.note_color(attrs);
            }
        }
    }

    fn on_end(&mut self, name: &str) {
        match name {
            "font" => {
                if let Some(font) = self.open_font.take() {
                    self.book.fonts.push(font);
                }
            }
            "fill" => {
                if let Some(fill) = self.open_fill.take() {
                    self.book.fills.push(fill);
                }
            }
            "border" => {
                if let Some(border) = self.open_border.take() {
                    self.book.borders.push(border);
                }
            }
            "left" | "right" | "top" | "bottom" => {
                if let Some(border) = self.open_border.as_mut() {
                    border.edge = None;
                }
            }
            "xf" => {
                if let Some(xf) = self.open_xf.take() {
                    self.book.xfs.push(xf);
                }
            }
            "fonts" => self.in_fonts = false,
            "fills" => self.in_fills = false,
            "borders" => self.in_borders = false,
            "cellXfs" => self.in_xfs = false,
            _ => {}
        }
    }
}

impl BorderAcc {
    fn note_edge(&mut self, name: &str, attrs: &[(String, String)]) {
        let side = match name {
            "left" => Side::Left,
            "right" => Side::Right,
            "top" => Side::Top,
            "bottom" => Side::Bottom,
            _ => return,
        };
        self.edge = Some(side);
        let edge = attr(attrs, "style")
            .and_then(known_border)
            .map(|(style, weight)| PendingEdge {
                style,
                weight,
                color: None,
            });
        *self.slot(side) = edge;
    }

    fn note_color(&mut self, attrs: &[(String, String)]) {
        let Some(side) = self.edge else {
            return;
        };
        if let Some(edge) = self.slot(side).as_mut() {
            edge.color = raw_color(attrs);
        }
    }

    fn slot(&mut self, side: Side) -> &mut Option<PendingEdge> {
        match side {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
            Side::Top => &mut self.top,
            Side::Bottom => &mut self.bottom,
        }
    }

    fn into_border(self, palette: &Palette) -> Option<CellBorder> {
        let border = CellBorder {
            left: self.left.map(|edge| edge.paint(palette)),
            right: self.right.map(|edge| edge.paint(palette)),
            top: self.top.map(|edge| edge.paint(palette)),
            bottom: self.bottom.map(|edge| edge.paint(palette)),
        };
        if border.left.is_none()
            && border.right.is_none()
            && border.top.is_none()
            && border.bottom.is_none()
        {
            None
        } else {
            Some(border)
        }
    }
}

impl PendingEdge {
    fn paint(self, palette: &Palette) -> BorderEdge {
        BorderEdge {
            style: self.style.to_string(),
            weight: self.weight,
            color: Some(
                self.color
                    .as_ref()
                    .and_then(|color| palette.css(color))
                    .unwrap_or_else(|| "#000000".to_string()),
            ),
        }
    }
}

fn known_border(style: &str) -> Option<(&'static str, u8)> {
    Some(match style {
        "thin" => ("thin", 1),
        "medium" => ("medium", 2),
        "thick" => ("thick", 3),
        "dotted" => ("dotted", 1),
        "dashed" => ("dashed", 1),
        "double" => ("double", 3),
        _ => return None,
    })
}

fn read_style_parts(xml: &str) -> StyleBook {
    let mut reader = XmlReader::new(xml);
    let mut state = StyleReader::new();
    while let Ok(ev) = reader.next() {
        match ev {
            Ev::Start(name, attrs) => state.on_tag(&name, &attrs, false),
            Ev::Empty(name, attrs) => state.on_tag(&name, &attrs, true),
            Ev::End(name) => state.on_end(&name),
            Ev::Eof => break,
            Ev::Text(_) => {}
        }
    }
    state.book
}

fn look_of(xf: &XfIds, book: &StyleBook, palette: &Palette) -> CellLook {
    let mut look = CellLook::default();
    if let Some(font) = book.fonts.get(xf.font) {
        look.bold = font.bold;
        look.italic = font.italic;
        look.underline = font.underline;
        look.font_size_pt = font.size;
        look.font_family.clone_from(&font.name);
        look.font_color = font
            .color
            .as_ref()
            .and_then(|color| palette.css(color))
            .filter(|color| !color.eq_ignore_ascii_case("#000000"));
    }
    if let Some(fill) = book.fills.get(xf.fill) {
        if fill.solid {
            look.fill = fill.fg.as_ref().and_then(|color| palette.css(color));
        }
    }
    if let Some(border) = book.borders.get(xf.border) {
        look.border = border.clone().into_border(palette);
    }
    look
}

fn flag_on(attrs: &[(String, String)]) -> bool {
    match attr(attrs, "val") {
        None => true,
        Some("0") | Some("false") | Some("off") | Some("none") => false,
        _ => true,
    }
}

fn underline_on(attrs: &[(String, String)]) -> bool {
    !matches!(
        attr(attrs, "val"),
        Some("none") | Some("0") | Some("false") | Some("off")
    )
}

fn parse_usize(value: &str) -> Option<usize> {
    value.parse().ok()
}

fn parse_points(value: &str) -> Option<f32> {
    let size: f32 = value.parse().ok()?;
    (1.0..=409.0).contains(&size).then_some(size)
}

#[derive(Clone, Debug)]
enum RawColor {
    Rgb(u8, u8, u8),
    Theme { index: usize, tint: f64 },
    Indexed(u32),
    Auto,
}

fn raw_color(attrs: &[(String, String)]) -> Option<RawColor> {
    if let Some(rgb) = attr(attrs, "rgb").and_then(parse_rgb) {
        return Some(RawColor::Rgb(rgb.0, rgb.1, rgb.2));
    }
    if let Some(index) = attr(attrs, "theme").and_then(parse_usize) {
        let tint = attr(attrs, "tint")
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|n| n.is_finite())
            .unwrap_or(0.0);
        return Some(RawColor::Theme { index, tint });
    }
    if let Some(index) = attr(attrs, "indexed").and_then(|value| value.parse().ok()) {
        return Some(RawColor::Indexed(index));
    }
    match attr(attrs, "auto") {
        Some("1") | Some("true") => Some(RawColor::Auto),
        _ => None,
    }
}

fn parse_rgb(value: &str) -> Option<(u8, u8, u8)> {
    let hex = value.trim().trim_start_matches('#');
    let rgb = if hex.len() == 8 {
        &hex[2..]
    } else if hex.len() == 6 {
        hex
    } else {
        return None;
    };
    if !rgb.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(rgb, 16).ok()?;
    Some((
        ((n >> 16) & 0xff) as u8,
        ((n >> 8) & 0xff) as u8,
        (n & 0xff) as u8,
    ))
}

struct Palette {
    theme: [Option<(u8, u8, u8)>; 12],
    indexed: Vec<(u8, u8, u8)>,
}

impl Palette {
    fn parse(styles_xml: &str, theme_xml: Option<&str>) -> Self {
        let mut palette = Self {
            theme: default_theme(),
            indexed: default_indexed(),
        };
        if let Some(theme) = theme_xml {
            apply_theme(&mut palette, theme);
        }
        apply_indexed_override(&mut palette, styles_xml);
        palette
    }

    fn css(&self, color: &RawColor) -> Option<String> {
        let rgb = match color {
            RawColor::Auto => return None,
            RawColor::Rgb(r, g, b) => (*r, *g, *b),
            RawColor::Indexed(index) => *self.indexed.get(*index as usize)?,
            RawColor::Theme { index, tint } => {
                let base = self.theme.get(*index).copied().flatten()?;
                apply_tint(base, *tint)
            }
        };
        Some(format!("#{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2))
    }
}

fn default_theme() -> [Option<(u8, u8, u8)>; 12] {
    // Office 2007 scheme, in spreadsheet theme-index order (lt1, dk1, …).
    let colors = [
        "FFFFFF", "000000", "EEECE1", "1F497D", "4F81BD", "C0504D", "9BBB59", "8064A2", "4BACC6",
        "F79646", "0000FF", "800080",
    ];
    let mut out = [None; 12];
    for (slot, hex) in colors.iter().enumerate() {
        out[slot] = parse_rgb(hex);
    }
    out
}

fn default_indexed() -> Vec<(u8, u8, u8)> {
    const HEX: [&str; 66] = [
        "000000", "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF", "000000",
        "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF", "800000", "008000",
        "000080", "808000", "800080", "008080", "C0C0C0", "808080", "9999FF", "993366", "FFFFCC",
        "CCFFFF", "660066", "FF8080", "0066CC", "CCCCFF", "000080", "FF00FF", "FFFF00", "00FFFF",
        "800080", "800000", "008080", "0000FF", "00CCFF", "CCFFFF", "CCFFCC", "FFFF99", "99CCFF",
        "FF99CC", "CC99FF", "FFCC99", "3366FF", "33CCCC", "99CC00", "FFCC00", "FF9900", "FF6600",
        "666699", "969696", "003366", "339966", "003300", "333300", "993300", "993366", "333399",
        "333333", "000000", "FFFFFF",
    ];
    HEX.iter().filter_map(|hex| parse_rgb(hex)).collect()
}

fn theme_slot(name: &str) -> Option<usize> {
    Some(match name {
        "lt1" => 0,
        "dk1" => 1,
        "lt2" => 2,
        "dk2" => 3,
        "accent1" => 4,
        "accent2" => 5,
        "accent3" => 6,
        "accent4" => 7,
        "accent5" => 8,
        "accent6" => 9,
        "hlink" => 10,
        "folHlink" => 11,
        _ => return None,
    })
}

fn apply_theme(palette: &mut Palette, xml: &str) {
    let mut in_scheme = 0i32;
    let mut slot: Option<usize> = None;
    let mut reader = XmlReader::new(xml);
    while let Ok(ev) = reader.next() {
        match ev {
            Ev::Start(name, attrs) | Ev::Empty(name, attrs) => {
                if name == "clrScheme" {
                    in_scheme += 1;
                }
                if in_scheme > 0 {
                    if let Some(index) = theme_slot(&name) {
                        slot = Some(index);
                    }
                    if let Some(index) = slot {
                        if let Some(rgb) = scheme_color(&name, &attrs) {
                            palette.theme[index] = Some(rgb);
                        }
                    }
                }
            }
            Ev::End(name) => {
                if theme_slot(&name).is_some() {
                    slot = None;
                }
                if name == "clrScheme" {
                    in_scheme = in_scheme.saturating_sub(1);
                }
            }
            Ev::Eof => break,
            Ev::Text(_) => {}
        }
    }
}

fn scheme_color(name: &str, attrs: &[(String, String)]) -> Option<(u8, u8, u8)> {
    if name == "srgbClr" {
        return attr(attrs, "val").and_then(parse_rgb);
    }
    if name == "sysClr" {
        if let Some(rgb) = attr(attrs, "lastClr").and_then(parse_rgb) {
            return Some(rgb);
        }
        return match attr(attrs, "val") {
            Some("window") => parse_rgb("FFFFFF"),
            Some("windowText") => parse_rgb("000000"),
            _ => None,
        };
    }
    None
}

fn apply_indexed_override(palette: &mut Palette, xml: &str) {
    let mut in_indexed = false;
    let mut custom = Vec::new();
    let mut reader = XmlReader::new(xml);
    while let Ok(ev) = reader.next() {
        match ev {
            Ev::Start(name, _) | Ev::Empty(name, _) if name == "indexedColors" => {
                in_indexed = true;
            }
            Ev::Empty(name, attrs) | Ev::Start(name, attrs) if in_indexed && name == "rgbColor" => {
                if let Some(rgb) = attr(&attrs, "rgb").and_then(parse_rgb) {
                    custom.push(rgb);
                }
            }
            Ev::End(name) if name == "indexedColors" => in_indexed = false,
            Ev::Eof => break,
            _ => {}
        }
    }
    if custom.is_empty() {
        return;
    }
    if custom.len() > palette.indexed.len() {
        palette.indexed.resize(custom.len(), (0, 0, 0));
    }
    for (index, rgb) in custom.into_iter().enumerate() {
        palette.indexed[index] = rgb;
    }
}

/// Excel theme tint. Positive values lighten, negative values darken, in HSL.
fn apply_tint(rgb: (u8, u8, u8), tint: f64) -> (u8, u8, u8) {
    if !tint.is_finite() || tint.abs() < 1.0e-9 {
        return rgb;
    }
    let tint = tint.clamp(-1.0, 1.0);
    let (h, s, mut l) = rgb_to_hsl(rgb);
    if tint < 0.0 {
        l *= 1.0 + tint;
    } else {
        l = l * (1.0 - tint) + tint;
    }
    hsl_to_rgb(h, s, l.clamp(0.0, 1.0))
}

fn rgb_to_hsl((r, g, b): (u8, u8, u8)) -> (f64, f64, f64) {
    let r = f64::from(r) / 255.0;
    let g = f64::from(g) / 255.0;
    let b = f64::from(b) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if max == r {
        (g - b) / d
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    if h < 0.0 {
        h += 6.0;
    }
    (h / 6.0, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    if s == 0.0 {
        let value = channel(l);
        return (value, value, value);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    (
        channel(hue(p, q, h + 1.0 / 3.0)),
        channel(hue(p, q, h)),
        channel(hue(p, q, h - 1.0 / 3.0)),
    )
}

fn hue(p: f64, q: f64, mut t: f64) -> f64 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 0.5 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}

fn channel(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_tint_matches_excel_accent_shades() {
        let base = parse_rgb("5B9BD5").unwrap();
        assert_eq!(
            hex(apply_tint(base, 0.3999755851924192)),
            "9DC3E6",
            "lighter 40%"
        );
        assert_eq!(
            hex(apply_tint(base, 0.5999938962981048)),
            "BDD7EE",
            "lighter 60%"
        );
        assert_eq!(
            hex(apply_tint(base, -0.249977111117893)),
            "2E75B6",
            "darker 25%"
        );
        assert_eq!(
            hex(apply_tint(base, -0.499984740745262)),
            "1F4E79",
            "darker 50%"
        );
        assert_eq!(apply_tint(base, 0.0), base);
        assert_eq!(points_to_px(15.0), 20);
        assert_eq!(points_to_px(30.0), 40);
    }

    #[test]
    fn styles_resolve_rgb_theme_indexed_and_known_borders() {
        let theme = r#"<?xml version="1.0"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <a:themeElements>
    <a:clrScheme name="Office">
      <a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1>
      <a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1>
      <a:dk2><a:srgbClr val="1F497D"/></a:dk2>
      <a:lt2><a:srgbClr val="EEECE1"/></a:lt2>
      <a:accent1><a:srgbClr val="5B9BD5"/></a:accent1>
    </a:clrScheme>
  </a:themeElements>
</a:theme>"#;
        let styles = r#"<?xml version="1.0"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <colors>
    <indexedColors>
      <rgbColor rgb="FF112233"/>
    </indexedColors>
  </colors>
  <fonts count="2">
    <font><sz val="11"/><color theme="1"/><name val="Calibri"/></font>
    <font>
      <b/>
      <i val="1"/>
      <u val="single"/>
      <sz val="18"/>
      <color rgb="FF0000FF"/>
    </font>
  </fonts>
  <fills count="3">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill>
    <fill><patternFill patternType="solid"><fgColor theme="4" tint="0.3999755851924192"/></patternFill></fill>
  </fills>
  <borders count="3">
    <border><left/><right/><top/><bottom/><diagonal/></border>
    <border>
      <left style="thin"><color rgb="FF000000"/></left>
      <right style="medium"/>
      <top style="dashed"><color rgb="FFFF0000"/></top>
      <bottom style="double"><color auto="1"/></bottom>
    </border>
    <border>
      <left style="dotted"/>
      <right style="hair"/>
      <top style="thick"/>
      <bottom/>
    </border>
  </borders>
  <cellXfs count="3">
    <xf fontId="0" fillId="0" borderId="0"/>
    <xf fontId="1" fillId="1" borderId="1"/>
    <xf fontId="0" fillId="2" borderId="2"><alignment horizontal="left"/></xf>
  </cellXfs>
</styleSheet>"#;
        let looks = parse_looks(styles, Some(theme));
        assert_eq!(looks.len(), 3);
        assert!(!looks[0].bold);
        assert!(looks[0].fill.is_none());
        assert!(looks[0].border.is_none());
        assert!(
            looks[0].font_color.is_none(),
            "black theme text stays automatic"
        );

        let styled = &looks[1];
        assert!(styled.bold && styled.italic && styled.underline);
        assert_eq!(styled.font_size_pt, Some(18.0));
        assert_eq!(styled.font_color.as_deref(), Some("#0000FF"));
        assert_eq!(styled.fill.as_deref(), Some("#FFFF00"));
        let border = styled.border.as_ref().unwrap();
        assert_eq!(border.left.as_ref().unwrap().style, "thin");
        assert_eq!(border.left.as_ref().unwrap().weight, 1);
        assert_eq!(border.right.as_ref().unwrap().style, "medium");
        assert_eq!(border.right.as_ref().unwrap().weight, 2);
        assert_eq!(
            border.right.as_ref().unwrap().color.as_deref(),
            Some("#000000")
        );
        assert_eq!(border.top.as_ref().unwrap().style, "dashed");
        assert_eq!(
            border.top.as_ref().unwrap().color.as_deref(),
            Some("#FF0000")
        );
        assert_eq!(border.bottom.as_ref().unwrap().style, "double");
        assert_eq!(border.bottom.as_ref().unwrap().weight, 3);

        let tinted = &looks[2];
        assert_eq!(tinted.fill.as_deref(), Some("#9DC3E6"));
        let border = tinted.border.as_ref().unwrap();
        assert_eq!(border.left.as_ref().unwrap().style, "dotted");
        assert!(border.right.is_none(), "hair is not a supported line");
        assert_eq!(border.top.as_ref().unwrap().style, "thick");
        assert_eq!(border.top.as_ref().unwrap().weight, 3);
        assert!(border.bottom.is_none());

        let custom = Palette::parse(styles, Some(theme));
        assert_eq!(
            custom.css(&RawColor::Indexed(0)).as_deref(),
            Some("#112233")
        );
        assert_eq!(
            custom.css(&RawColor::Indexed(2)).as_deref(),
            Some("#FF0000"),
            "indexes past the override keep the built-in palette"
        );
        let _ = parse_looks("<not-styles>", None);
    }

    #[test]
    fn indexed_64_and_65_are_system_foreground_and_background() {
        let palette = Palette::parse("", None);
        assert_eq!(
            palette.css(&RawColor::Indexed(64)).as_deref(),
            Some("#000000")
        );
        assert_eq!(
            palette.css(&RawColor::Indexed(65)).as_deref(),
            Some("#FFFFFF")
        );
        let styles = r#"<?xml version="1.0"?>
<styleSheet>
  <fonts>
    <font><color indexed="64"/><sz val="11"/></font>
    <font><color indexed="65"/><sz val="11"/></font>
  </fonts>
  <fills>
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="solid"><fgColor indexed="64"/></patternFill></fill>
    <fill><patternFill patternType="solid"><fgColor indexed="65"/></patternFill></fill>
  </fills>
  <cellXfs>
    <xf fontId="0" fillId="0" borderId="0"/>
    <xf fontId="1" fillId="0" borderId="0"/>
    <xf fontId="0" fillId="1" borderId="0"/>
    <xf fontId="0" fillId="2" borderId="0"/>
  </cellXfs>
</styleSheet>"#;
        let looks = parse_looks(styles, None);
        assert!(
            looks[0].font_color.is_none(),
            "system foreground text stays automatic black"
        );
        assert_eq!(looks[1].font_color.as_deref(), Some("#FFFFFF"));
        assert_eq!(looks[2].fill.as_deref(), Some("#000000"));
        assert_eq!(looks[3].fill.as_deref(), Some("#FFFFFF"));
    }

    fn hex(rgb: (u8, u8, u8)) -> String {
        format!("{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2)
    }
}
