//! Edit scanned PDFs and JPEG/PNG images from chat.
//!
//! The original file is never overwritten. The result is a new file in the
//! output folder, named like other chat edits. PDF pages are rasterized with
//! Windows.Data.Pdf on Windows. Linux can still open image-only PDFs that
//! Argos itself wrote, so tests do not need the Windows rasterizer.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ab_glyph::{Font, FontRef, ScaleFont};
use image::imageops::FilterType;
use image::{ExtendedColorType, Rgb, RgbImage};
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref};
use serde_json::{json, Value};

use crate::llm::create_office::{
    output_dir, output_file_path, prepare_output_dir, SavedOfficeFile,
};
use crate::llm::page_view::{decode_rgb, deskew_degrees_upto, rotate_expand};
use crate::office_edit::{output_filename, FILE_LINE, OFFICE_MARKER, PATH_LINE, SOURCE_LINE};
use crate::state::AppState;

pub const TOOL_EDIT_SCAN: &str = "edit_scan";
pub const LLM_SCAN_SENTINEL: &str = "スキャンPDFと画像を編集するツールがあります";
pub const LLM_SCAN_HINT: &str = "\
スキャンPDFと画像を編集するツールがあります。回転・傾き補正・拡大縮小・証拠番号は edit_scan です。原本は変えず、出力フォルダに新しいファイルを保存します。";

const STAMP_FONT: &[u8] = include_bytes!("../../assets/fonts/NotoSansJP-Regular.otf");
/// Default stamp text is 15% smaller than the previous page-width size.
const STAMP_SIZE_SCALE: f32 = 0.85;
const STAMP_SIZE_MIN: f32 = 8.0;
const STAMP_SIZE_MAX: f32 = 200.0;
const MAX_PAGES: u32 = 40;
const MAX_SOURCE_BYTES: u64 = 100 * 1024 * 1024;
const MAX_EDGE_PX: u32 = 8_000;
const DESKEW_LIMIT: f32 = 15.0;
const SCALE_MIN: f32 = 0.5;
const SCALE_MAX: f32 = 2.0;
const A4_W_PT: f32 = 595.28;
const A4_H_PT: f32 = 841.89;
const A4_DPI: f32 = 150.0;
const A4_MARGIN_MM: f32 = 12.0;
const JPEG_QUALITY: u8 = 85;
const PDF_RASTER_EDGE: u32 = crate::llm::pdf_win::OCR_PDF_LONG_EDGE;
const SCAN_EXTS: &[&str] = &["pdf", "png", "jpg", "jpeg"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutFormat {
    Pdf,
    Png,
    Jpeg,
}

impl OutFormat {
    fn ext(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StampCorner {
    TopRight,
    TopCenter,
    Center,
    BottomCenter,
    TopLeft,
    BottomRight,
    BottomLeft,
}

#[derive(Debug, Clone)]
struct StampSpec {
    text: String,
    color: Rgb<u8>,
    font_px: Option<f32>,
    corner: StampCorner,
    pages: PagePick,
}

#[derive(Debug, Clone)]
enum PagePick {
    All,
    First,
    List(Vec<u32>),
}

#[derive(Debug, Clone)]
struct EditSpec {
    pages: PagePick,
    rotate: u16,
    deskew: Option<f32>,
    auto_deskew: bool,
    scale: Option<f32>,
    fit_a4: bool,
    format: Option<OutFormat>,
    stamp: Option<StampSpec>,
    filename: Option<String>,
}

#[derive(Debug, Clone)]
struct PageImage {
    page_no: u32,
    image: RgbImage,
}

#[derive(Debug, Clone)]
pub struct ScanEditResult {
    pub message: String,
    pub saved: Option<SavedOfficeFile>,
}

struct LoadedDoc {
    source_name: String,
    source_path: PathBuf,
    input_pdf: bool,
    input_ext: String,
    pages: Vec<PageImage>,
}

pub fn tool_schemas() -> Vec<Value> {
    vec![schema()]
}

fn schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": TOOL_EDIT_SCAN,
            "description": "添付・索引・出力フォルダのスキャンPDFかJPEG/PNGを編集する。原本は変えない。回転、傾き補正、拡大縮小、証拠番号。結果は出力フォルダの新しいファイル。",
            "parameters": {
                "type": "object",
                "properties": {
                    "cite_no": { "type": "integer", "description": "出典番号 [n]。1件なら省略できる。" },
                    "filename": { "type": "string", "description": "添付または出力フォルダのファイル名。パスは渡さない。" },
                    "path": { "type": "string", "description": "索引またはこの会話の添付のパス。" },
                    "pages": { "type": "string", "description": "対象ページ。省略時は all。例: 1 または 1,3" },
                    "rotate": { "type": "integer", "description": "時計回り 90、180、270、-90。" },
                    "deskew": { "type": "number", "description": "傾き補正の角度。-15〜15。" },
                    "auto_deskew": { "type": "boolean", "description": "true なら傾きを推定して水平にする。" },
                    "scale": { "type": "number", "description": "倍率。0.5〜2.0。" },
                    "fit_a4": { "type": "boolean", "description": "PDF出力時にA4へ収める。省略時 true。" },
                    "format": { "type": "string", "description": "pdf、png、jpeg。省略時は入力に合わせる。" },
                    "stamp": { "type": "string", "description": "証拠番号。例: 甲第1号証" },
                    "stamp_color": { "type": "string", "description": "red（既定）、black、blue、または #RRGGBB。" },
                    "stamp_size": { "type": "number", "description": "文字サイズ。省略時はページ幅に合わせた小さめ。" },
                    "stamp_position": { "type": "string", "description": "top_right（既定）、top_center、center、bottom_center。" },
                    "stamp_pages": { "type": "string", "description": "first（既定）、all、または 1,2。" },
                    "new_filename": { "type": "string", "description": "保存するファイル名。拡張子は出力形式に合わせる。" }
                }
            }
        }
    })
}

pub fn exec_from_tool(state: &AppState, thread_id: &str, args: &Value) -> ScanEditResult {
    match edit_from_tool(state, thread_id, args) {
        Ok(result) => result,
        Err(message) => ScanEditResult {
            message,
            saved: None,
        },
    }
}

fn edit_from_tool(
    state: &AppState,
    thread_id: &str,
    args: &Value,
) -> Result<ScanEditResult, String> {
    let spec = parse_spec(args)?;
    let loaded = load_from_tool(state, thread_id, args)?;
    finish_edit(&state.data_dir, loaded, spec)
}

/// Edit a file already on disk. Used by tests and by the tool after path checks.
pub fn edit_file_to_output(
    data_dir: &Path,
    source: &Path,
    args: &Value,
) -> Result<ScanEditResult, String> {
    let spec = parse_spec(args)?;
    let loaded = load_from_path(source, None)?;
    finish_edit(data_dir, loaded, spec)
}

fn finish_edit(
    data_dir: &Path,
    loaded: LoadedDoc,
    spec: EditSpec,
) -> Result<ScanEditResult, String> {
    let original = fs::read(&loaded.source_path).ok();
    let format = choose_format(&loaded, &spec)?;
    validate_page_picks(&spec, loaded.pages.len() as u32)?;
    let (pages, report) = apply_edits(&loaded.pages, &spec, format)?;
    let bytes = encode_output(&pages, format, spec.fit_a4)?;
    let saved = save_output(data_dir, &loaded, format, spec.filename.as_deref(), &bytes)?;
    if let Some(before) = original {
        if let Ok(after) = fs::read(&loaded.source_path) {
            if before != after {
                let _ = fs::remove_file(output_dir(data_dir).join(&saved.name));
                return Err("原本が変わったため、保存した結果を取り消しました。".into());
            }
        }
    }
    Ok(ScanEditResult {
        message: format_report(&saved, &loaded.source_name, &report),
        saved: Some(saved),
    })
}

fn parse_spec(args: &Value) -> Result<EditSpec, String> {
    let rotate = parse_rotate(args.get("rotate"))?;
    let deskew = parse_deskew(args.get("deskew"))?;
    let auto_deskew = json_bool(args.get("auto_deskew")).unwrap_or(false);
    if deskew.is_some() && auto_deskew {
        return Err("deskew と auto_deskew は同時に指定できません。".into());
    }
    let scale = parse_scale(args.get("scale"))?;
    let format = parse_format(args.get("format"))?;
    let fit_a4 = json_bool(args.get("fit_a4")).unwrap_or(true);
    let pages = parse_pages(args.get("pages"), PagePick::All)?;
    let stamp = parse_stamp(args)?;
    if rotate == 0 && deskew.is_none() && !auto_deskew && scale.is_none() && stamp.is_none() {
        return Err(
            "rotate、deskew、auto_deskew、scale、stamp のいずれかを指定してください。".into(),
        );
    }
    let filename = args
        .get("new_filename")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    Ok(EditSpec {
        pages,
        rotate,
        deskew,
        auto_deskew,
        scale,
        fit_a4,
        format,
        stamp,
        filename,
    })
}

fn parse_rotate(value: Option<&Value>) -> Result<u16, String> {
    let Some(value) = value.filter(|item| !item.is_null()) else {
        return Ok(0);
    };
    let degrees =
        json_i64(Some(value)).ok_or_else(|| "rotate は 90、180、270、-90 です。".to_string())?;
    match degrees {
        0 | 360 => Ok(0),
        90 | -270 => Ok(90),
        180 | -180 => Ok(180),
        270 | -90 => Ok(270),
        _ => Err("rotate は 90、180、270、-90 です。".into()),
    }
}

fn parse_deskew(value: Option<&Value>) -> Result<Option<f32>, String> {
    let Some(value) = value.filter(|item| !item.is_null()) else {
        return Ok(None);
    };
    let degrees = json_f32(value).ok_or_else(|| "deskew は -15〜15 の角度です。".to_string())?;
    if !(-DESKEW_LIMIT..=DESKEW_LIMIT).contains(&degrees) {
        return Err("deskew は -15〜15 の角度です。".into());
    }
    if degrees.abs() < 0.05 {
        return Ok(None);
    }
    Ok(Some(degrees))
}

fn parse_scale(value: Option<&Value>) -> Result<Option<f32>, String> {
    let Some(value) = value.filter(|item| !item.is_null()) else {
        return Ok(None);
    };
    let scale = json_f32(value).ok_or_else(|| "scale は 0.5〜2.0 です。".to_string())?;
    if !(SCALE_MIN..=SCALE_MAX).contains(&scale) {
        return Err("scale は 0.5〜2.0 です。".into());
    }
    if (scale - 1.0).abs() < 0.001 {
        return Ok(None);
    }
    Ok(Some(scale))
}

fn parse_format(value: Option<&Value>) -> Result<Option<OutFormat>, String> {
    let Some(raw) = value.and_then(|item| item.as_str()).map(str::trim) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    match raw.to_ascii_lowercase().as_str() {
        "pdf" => Ok(Some(OutFormat::Pdf)),
        "png" => Ok(Some(OutFormat::Png)),
        "jpeg" | "jpg" => Ok(Some(OutFormat::Jpeg)),
        _ => Err("format は pdf、png、jpeg です。".into()),
    }
}

fn parse_stamp(args: &Value) -> Result<Option<StampSpec>, String> {
    let text = args
        .get("stamp")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let Some(text) = text else {
        return Ok(None);
    };
    if text.chars().count() > 40 {
        return Err("stamp は40字までです。".into());
    }
    let color = parse_color(
        args.get("stamp_color")
            .and_then(|value| value.as_str())
            .unwrap_or("red"),
    )?;
    let font_px = match args.get("stamp_size").filter(|value| !value.is_null()) {
        None => None,
        Some(value) => {
            let size = json_f32(value).ok_or_else(|| "stamp_size が読めません。".to_string())?;
            Some(size.clamp(STAMP_SIZE_MIN, STAMP_SIZE_MAX))
        }
    };
    let corner = parse_corner(
        args.get("stamp_position")
            .and_then(|value| value.as_str())
            .unwrap_or("top_right"),
    )?;
    let pages = parse_pages(args.get("stamp_pages"), PagePick::First)?;
    Ok(Some(StampSpec {
        text: text.to_string(),
        color,
        font_px,
        corner,
        pages,
    }))
}

fn parse_color(raw: &str) -> Result<Rgb<u8>, String> {
    let text = raw.trim();
    match text.to_ascii_lowercase().as_str() {
        "red" | "aka" | "赤" => return Ok(Rgb([0xC6, 0x28, 0x28])),
        "black" | "黒" => return Ok(Rgb([0x11, 0x11, 0x11])),
        "blue" | "青" => return Ok(Rgb([0x15, 0x65, 0xC0])),
        _ => {}
    }
    let hex = text.strip_prefix('#').unwrap_or(text);
    if hex.len() == 6 && hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        let n = u32::from_str_radix(hex, 16).unwrap_or(0);
        return Ok(Rgb([
            ((n >> 16) & 0xFF) as u8,
            ((n >> 8) & 0xFF) as u8,
            (n & 0xFF) as u8,
        ]));
    }
    Err("stamp_color は red、black、blue、または #RRGGBB です。".into())
}

fn parse_corner(raw: &str) -> Result<StampCorner, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "top_right" | "top-right" | "右上" => Ok(StampCorner::TopRight),
        "top_center" | "top-center" | "上部中央" => Ok(StampCorner::TopCenter),
        "center" | "中央" | "ページ中央" => Ok(StampCorner::Center),
        "bottom_center" | "bottom-center" | "下部中央" => Ok(StampCorner::BottomCenter),
        "top_left" | "top-left" | "左上" => Ok(StampCorner::TopLeft),
        "bottom_right" | "bottom-right" | "右下" => Ok(StampCorner::BottomRight),
        "bottom_left" | "bottom-left" | "左下" => Ok(StampCorner::BottomLeft),
        _ => Err("stamp_position は top_right、top_center、center、bottom_center です。".into()),
    }
}

fn parse_pages(value: Option<&Value>, default: PagePick) -> Result<PagePick, String> {
    let Some(value) = value else {
        return Ok(default);
    };
    if let Some(number) = json_page_number(value) {
        return Ok(PagePick::List(vec![number?]));
    }
    if let Some(items) = value.as_array() {
        let mut pages = Vec::new();
        for item in items {
            pages.push(
                json_page_number(item)
                    .ok_or_else(|| "pages の番号が読めません。".to_string())??,
            );
        }
        if pages.is_empty() {
            return Err("pages が空です。".into());
        }
        return Ok(PagePick::List(pages));
    }
    let raw = value.as_str().unwrap_or("").trim();
    if raw.is_empty() {
        return Ok(default);
    }
    match raw.to_ascii_lowercase().as_str() {
        "all" | "全部" | "全ページ" => Ok(PagePick::All),
        "first" | "先頭" | "1ページ目" => Ok(PagePick::First),
        _ => {
            let mut pages = Vec::new();
            for part in raw.split(|ch| ch == ',' || ch == '、' || ch == ' ') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let number: u64 = part
                    .parse()
                    .map_err(|_| "pages は all、first、またはページ番号です。".to_string())?;
                pages.push(page_number_from_u64(number)?);
            }
            if pages.is_empty() {
                return Err("pages は all、first、またはページ番号です。".into());
            }
            Ok(PagePick::List(pages))
        }
    }
}

fn json_page_number(value: &Value) -> Option<Result<u32, String>> {
    if let Some(number) = value.as_i64() {
        return Some(page_number_from_i64(number));
    }
    if let Some(number) = value.as_u64() {
        return Some(page_number_from_u64(number));
    }
    if let Some(number) = value.as_f64() {
        if number.is_finite() && number.fract() == 0.0 {
            if number < 0.0 || number > u64::MAX as f64 {
                return Some(Err("pages の番号が大きすぎます。".into()));
            }
            return Some(page_number_from_u64(number as u64));
        }
    }
    if let Some(text) = value.as_str() {
        let text = text.trim();
        if text.is_empty() || !text.chars().all(|ch| ch.is_ascii_digit()) {
            return None;
        }
        return Some(
            text.parse::<u64>()
                .map_err(|_| "pages の番号が大きすぎます。".to_string())
                .and_then(page_number_from_u64),
        );
    }
    None
}

fn page_number_from_i64(number: i64) -> Result<u32, String> {
    if number < 1 {
        return Err("pages は 1 以上です。".into());
    }
    u32::try_from(number).map_err(|_| "pages の番号が大きすぎます。".into())
}

fn page_number_from_u64(number: u64) -> Result<u32, String> {
    if number < 1 {
        return Err("pages は 1 以上です。".into());
    }
    u32::try_from(number).map_err(|_| "pages の番号が大きすぎます。".into())
}

fn validate_page_picks(spec: &EditSpec, total: u32) -> Result<(), String> {
    validate_page_pick(&spec.pages, total, "pages")?;
    if let Some(stamp) = &spec.stamp {
        validate_page_pick(&stamp.pages, total, "stamp_pages")?;
    }
    Ok(())
}

fn validate_page_pick(pick: &PagePick, total: u32, label: &str) -> Result<(), String> {
    let PagePick::List(pages) = pick else {
        return Ok(());
    };
    if pages.iter().any(|page| *page > total) {
        return Err(format!("{label} は 1〜{total} ページです。"));
    }
    if !pages.iter().any(|page| *page >= 1 && *page <= total) {
        return Err(format!("{label} に対象ページがありません。"));
    }
    Ok(())
}

fn page_selected(pick: &PagePick, page_no: u32) -> bool {
    match pick {
        PagePick::All => true,
        PagePick::First => page_no == 1,
        PagePick::List(pages) => pages.iter().any(|page| *page == page_no),
    }
}

fn choose_format(loaded: &LoadedDoc, spec: &EditSpec) -> Result<OutFormat, String> {
    if let Some(format) = spec.format {
        if loaded.pages.len() > 1 && format != OutFormat::Pdf {
            return Err("複数ページの結果は PDF だけです。".into());
        }
        return Ok(format);
    }
    if loaded.input_pdf {
        return Ok(OutFormat::Pdf);
    }
    match loaded.input_ext.as_str() {
        "png" => Ok(OutFormat::Png),
        _ => Ok(OutFormat::Jpeg),
    }
}

struct EditReport {
    pages: u32,
    ops: Vec<String>,
    deskew: Vec<(u32, f32)>,
}

fn apply_edits(
    pages: &[PageImage],
    spec: &EditSpec,
    format: OutFormat,
) -> Result<(Vec<RgbImage>, EditReport), String> {
    if pages.is_empty() {
        return Err("ページがありません。".into());
    }
    let mut out = Vec::with_capacity(pages.len());
    let mut deskew_notes = Vec::new();
    let mut ops = Vec::new();
    if spec.rotate != 0 {
        ops.push(format!("回転{}度", spec.rotate));
    }
    if let Some(angle) = spec.deskew {
        ops.push(format!("傾き補正 {angle:.1}度"));
    }
    if spec.auto_deskew {
        ops.push("傾き自動補正".into());
    }
    if let Some(scale) = spec.scale {
        ops.push(format!("倍率 {scale}"));
    }
    if format == OutFormat::Pdf && spec.fit_a4 {
        ops.push("A4".into());
    }
    if let Some(stamp) = &spec.stamp {
        ops.push(format!("証拠番号「{}」", stamp.text));
    }
    for page in pages {
        let mut image = page.image.clone();
        if page_selected(&spec.pages, page.page_no) {
            if spec.rotate != 0 {
                image = rotate_quadrant(&image, spec.rotate);
            }
            if let Some(angle) = spec.deskew {
                // Same sign as auto deskew: positive degrees rotate counter-clockwise.
                image = rotate_expand(&image, angle);
            } else if spec.auto_deskew {
                let angle = deskew_degrees_upto(&image, DESKEW_LIMIT);
                if angle.abs() >= 0.25 {
                    image = rotate_expand(&image, angle);
                    deskew_notes.push((page.page_no, angle));
                }
            }
            if let Some(scale) = spec.scale {
                if !(format == OutFormat::Pdf && spec.fit_a4) {
                    image = scale_image(&image, scale)?;
                }
            }
        }
        if format == OutFormat::Pdf && spec.fit_a4 {
            let content_scale = if page_selected(&spec.pages, page.page_no) {
                spec.scale.unwrap_or(1.0)
            } else {
                1.0
            };
            image = fit_a4(&image, content_scale);
        }
        if let Some(stamp) = &spec.stamp {
            if page_selected(&stamp.pages, page.page_no) {
                stamp_page(&mut image, stamp)?;
            }
        }
        out.push(image);
    }
    Ok((
        out,
        EditReport {
            pages: pages.len() as u32,
            ops,
            deskew: deskew_notes,
        },
    ))
}

fn rotate_quadrant(image: &RgbImage, rotate: u16) -> RgbImage {
    match rotate {
        90 => image::imageops::rotate90(image),
        180 => image::imageops::rotate180(image),
        270 => image::imageops::rotate270(image),
        _ => image.clone(),
    }
}

fn scale_image(image: &RgbImage, scale: f32) -> Result<RgbImage, String> {
    let width = ((image.width() as f32) * scale).round().max(1.0) as u32;
    let height = ((image.height() as f32) * scale).round().max(1.0) as u32;
    if width > MAX_EDGE_PX || height > MAX_EDGE_PX {
        return Err("拡大後の画像が大きすぎます。".into());
    }
    Ok(image::imageops::resize(
        image,
        width,
        height,
        FilterType::Triangle,
    ))
}

fn a4_px() -> (u32, u32, u32) {
    let width = (A4_W_PT * A4_DPI / 72.0).round() as u32;
    let height = (A4_H_PT * A4_DPI / 72.0).round() as u32;
    let margin = (A4_MARGIN_MM * A4_DPI / 25.4).round().max(1.0) as u32;
    (width.max(1), height.max(1), margin)
}

fn fit_a4(image: &RgbImage, content_scale: f32) -> RgbImage {
    let (page_w, page_h, _) = a4_px();
    let content_scale = if content_scale.is_finite() && content_scale > 0.0 {
        content_scale
    } else {
        1.0
    };
    // Scale 1 places the page on the full A4 canvas. An already-A4 page stays
    // that size, so a later stamp does not shrink it again inside extra margins.
    let scale = (page_w as f32 / image.width().max(1) as f32)
        .min(page_h as f32 / image.height().max(1) as f32);
    let mut dest_w = ((image.width() as f32) * scale * content_scale)
        .round()
        .max(1.0) as u32;
    let mut dest_h = ((image.height() as f32) * scale * content_scale)
        .round()
        .max(1.0) as u32;
    if dest_w > page_w || dest_h > page_h {
        let clamp =
            (page_w as f32 / dest_w.max(1) as f32).min(page_h as f32 / dest_h.max(1) as f32);
        dest_w = ((dest_w as f32) * clamp).round().max(1.0) as u32;
        dest_h = ((dest_h as f32) * clamp).round().max(1.0) as u32;
    }
    let fitted = if dest_w == image.width() && dest_h == image.height() {
        image.clone()
    } else {
        image::imageops::resize(image, dest_w, dest_h, FilterType::Triangle)
    };
    let mut canvas = RgbImage::from_pixel(page_w, page_h, Rgb([255, 255, 255]));
    let x = page_w.saturating_sub(dest_w) / 2;
    let y = page_h.saturating_sub(dest_h) / 2;
    image::imageops::overlay(&mut canvas, &fitted, x.into(), y.into());
    canvas
}

fn stamp_legacy_default_font_px(image_width: u32) -> f32 {
    (image_width as f32 / 18.0).clamp(18.0, 72.0)
}

fn stamp_font_px(image_width: u32, requested: Option<f32>) -> f32 {
    match requested {
        Some(size) => size.clamp(STAMP_SIZE_MIN, STAMP_SIZE_MAX),
        None => stamp_legacy_default_font_px(image_width) * STAMP_SIZE_SCALE,
    }
}

struct StampLayout {
    font_px: f32,
    box_w: u32,
    box_h: u32,
    x: u32,
    y: u32,
    pad_x: f32,
    pad_y: f32,
    ascent: f32,
}

fn stamp_layout(image: &RgbImage, stamp: &StampSpec, font: &FontRef<'_>) -> StampLayout {
    stamp_layout_at(
        image,
        stamp,
        font,
        stamp_font_px(image.width(), stamp.font_px),
    )
}

fn stamp_layout_at(
    image: &RgbImage,
    stamp: &StampSpec,
    font: &FontRef<'_>,
    font_px: f32,
) -> StampLayout {
    let scaled = font.as_scaled(font_px);
    let mut width = 0.0f32;
    for ch in stamp.text.chars() {
        width += scaled.h_advance(scaled.glyph_id(ch));
    }
    let ascent = scaled.ascent();
    let descent = scaled.descent();
    let text_h = (ascent - descent).max(font_px);
    let pad_x = (font_px * 0.35).max(6.0);
    let pad_y = (font_px * 0.22).max(4.0);
    let box_w = (width + pad_x * 2.0).ceil() as u32;
    let box_h = (text_h + pad_y * 2.0).ceil() as u32;
    let margin = ((image.width().min(image.height()) as f32) * 0.03).max(8.0) as u32;
    let (x, y) = match stamp.corner {
        StampCorner::TopRight => (
            image.width().saturating_sub(box_w.saturating_add(margin)),
            margin,
        ),
        StampCorner::TopCenter => (image.width().saturating_sub(box_w) / 2, margin),
        StampCorner::Center => (
            image.width().saturating_sub(box_w) / 2,
            image.height().saturating_sub(box_h) / 2,
        ),
        StampCorner::BottomCenter => (
            image.width().saturating_sub(box_w) / 2,
            image.height().saturating_sub(box_h.saturating_add(margin)),
        ),
        StampCorner::TopLeft => (margin, margin),
        StampCorner::BottomRight => (
            image.width().saturating_sub(box_w.saturating_add(margin)),
            image.height().saturating_sub(box_h.saturating_add(margin)),
        ),
        StampCorner::BottomLeft => (
            margin,
            image.height().saturating_sub(box_h.saturating_add(margin)),
        ),
    };
    StampLayout {
        font_px,
        box_w,
        box_h,
        x,
        y,
        pad_x,
        pad_y,
        ascent,
    }
}

fn stamp_page(image: &mut RgbImage, stamp: &StampSpec) -> Result<(), String> {
    let font = FontRef::try_from_slice(STAMP_FONT).map_err(|_| "証拠番号の字体を読めません。")?;
    let layout = stamp_layout(image, stamp, &font);
    // Keep the red outer border. Leave the interior unpainted so the page shows through.
    stroke_rect(
        image,
        layout.x,
        layout.y,
        layout.box_w,
        layout.box_h,
        stamp.color,
    );
    let scaled = font.as_scaled(layout.font_px);
    let baseline = layout.y as f32 + layout.pad_y + layout.ascent;
    let mut cursor = layout.x as f32 + layout.pad_x;
    for ch in stamp.text.chars() {
        let glyph_id = scaled.glyph_id(ch);
        let glyph =
            glyph_id.with_scale_and_position(layout.font_px, ab_glyph::point(cursor, baseline));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                if coverage <= 0.02 {
                    return;
                }
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                blend_pixel(image, px, py, stamp.color, coverage);
                blend_pixel(image, px + 1, py, stamp.color, coverage * 0.65);
            });
        }
        cursor += scaled.h_advance(glyph_id);
    }
    Ok(())
}

fn stroke_rect(image: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, color: Rgb<u8>) {
    if w == 0 || h == 0 {
        return;
    }
    let max_x = image.width().saturating_sub(1);
    let max_y = image.height().saturating_sub(1);
    let x2 = x.saturating_add(w.saturating_sub(1)).min(max_x);
    let y2 = y.saturating_add(h.saturating_sub(1)).min(max_y);
    for px in x..=x2 {
        if y < image.height() {
            image.put_pixel(px.min(max_x), y, color);
        }
        if y2 < image.height() {
            image.put_pixel(px.min(max_x), y2, color);
        }
    }
    for py in y..=y2 {
        if x < image.width() {
            image.put_pixel(x, py.min(max_y), color);
        }
        if x2 < image.width() {
            image.put_pixel(x2, py.min(max_y), color);
        }
    }
}

fn blend_pixel(image: &mut RgbImage, x: i32, y: i32, color: Rgb<u8>, coverage: f32) {
    if x < 0 || y < 0 || x >= image.width() as i32 || y >= image.height() as i32 {
        return;
    }
    let dst = image.get_pixel_mut(x as u32, y as u32);
    let alpha = coverage.clamp(0.0, 1.0);
    for channel in 0..3 {
        let mixed = dst[channel] as f32 * (1.0 - alpha) + color[channel] as f32 * alpha;
        dst[channel] = mixed.round().clamp(0.0, 255.0) as u8;
    }
}

fn encode_output(pages: &[RgbImage], format: OutFormat, fit_a4: bool) -> Result<Vec<u8>, String> {
    match format {
        OutFormat::Png => encode_png(&pages[0]),
        OutFormat::Jpeg => encode_jpeg(&pages[0]),
        OutFormat::Pdf => write_pdf(pages, fit_a4),
    }
}

fn encode_png(image: &RgbImage) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    image::DynamicImage::ImageRgb8(image.clone())
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|err| format!("画像を保存できません（{err}）。"))?;
    Ok(buf)
}

fn encode_jpeg(image: &RgbImage) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, JPEG_QUALITY);
    encoder
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|err| format!("画像を保存できません（{err}）。"))?;
    Ok(buf)
}

fn write_pdf(pages: &[RgbImage], fit_a4: bool) -> Result<Vec<u8>, String> {
    if pages.is_empty() {
        return Err("ページがありません。".into());
    }
    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let pages_id = Ref::new(2);
    let mut next = 3;
    let mut page_ids = Vec::new();
    pdf.catalog(catalog_id).pages(pages_id);
    for image in pages {
        let jpeg = encode_jpeg(image)?;
        let page_id = Ref::new(next);
        next += 1;
        let content_id = Ref::new(next);
        next += 1;
        let image_id = Ref::new(next);
        next += 1;
        page_ids.push(page_id);
        let (page_w, page_h) = if fit_a4 {
            (A4_W_PT, A4_H_PT)
        } else {
            (
                image.width() as f32 * 72.0 / A4_DPI,
                image.height() as f32 * 72.0 / A4_DPI,
            )
        };
        let mut content = Content::new();
        content.save_state();
        content.transform([page_w, 0.0, 0.0, page_h, 0.0, 0.0]);
        content.x_object(Name(b"Im0"));
        content.restore_state();
        let content = content.finish();
        pdf.page(page_id)
            .parent(pages_id)
            .media_box(Rect::new(0.0, 0.0, page_w, page_h))
            .contents(content_id)
            .resources()
            .x_objects()
            .pair(Name(b"Im0"), image_id)
            .finish();
        pdf.stream(content_id, &content);
        let mut image_obj = pdf.image_xobject(image_id, &jpeg);
        image_obj.filter(Filter::DctDecode);
        image_obj.width(image.width() as i32);
        image_obj.height(image.height() as i32);
        image_obj.color_space().device_rgb();
        image_obj.bits_per_component(8);
        image_obj.finish();
    }
    pdf.pages(pages_id).kids(page_ids).count(pages.len() as i32);
    Ok(pdf.finish())
}

fn save_output(
    data_dir: &Path,
    loaded: &LoadedDoc,
    format: OutFormat,
    requested: Option<&str>,
    bytes: &[u8],
) -> Result<SavedOfficeFile, String> {
    let dir = prepare_output_dir(data_dir)?;
    let filename = if let Some(name) = requested {
        requested_output_name(name, format)?
    } else {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H-%M-%S").to_string();
        output_filename(Path::new(&loaded.source_name), &stamp, format.ext())
    };
    let dest = unique_scan_dest(&dir, &filename)?;
    write_contained(data_dir, &dir, &dest, bytes)?;
    let name = dest
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "ファイル名を作れませんでした。".to_string())?
        .to_string();
    Ok(SavedOfficeFile {
        kind: format.kind().into(),
        name,
        path: dest.to_string_lossy().into_owned(),
        notes: String::new(),
    })
}

fn requested_output_name(raw: &str, format: OutFormat) -> Result<String, String> {
    let name = raw.trim().trim_matches(|ch| ch == '"' || ch == '\'');
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains("..")
    {
        return Err("ファイル名だけを指定してください。".into());
    }
    let stem = Path::new(name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(name);
    let candidate = format!("{stem}.{}", format.ext());
    crate::llm::create_office::validate_new_output_name(&candidate)
}

fn unique_scan_dest(dir: &Path, filename: &str) -> Result<PathBuf, String> {
    let first = dir.join(filename);
    if first.parent() != Some(dir) {
        return Err("出力フォルダの外には保存できません。".into());
    }
    if !first.exists() {
        return Ok(first);
    }
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("スキャン");
    let ext = Path::new(filename)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("pdf");
    for n in 2..1000 {
        let path = dir.join(format!("{stem} ({n}).{ext}"));
        if !path.exists() {
            return Ok(path);
        }
    }
    Ok(dir.join(format!("{stem}-{}.{ext}", uuid::Uuid::new_v4())))
}

fn write_contained(data_dir: &Path, dir: &Path, dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let contained = crate::llm::create_office::contained_output_dir(data_dir)?;
    let canon_dir = fs::canonicalize(dir).map_err(|_| "出力フォルダがありません。".to_string())?;
    if canon_dir != contained
        && crate::llm::create_office::strip_verbatim_prefix(&canon_dir) != contained
    {
        return Err("出力フォルダの外には保存できません。".into());
    }
    let name = dest
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "ファイル名を作れませんでした。".to_string())?;
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || !is_scan_output_name(name)
    {
        return Err("ファイル名を作れませんでした。".into());
    }
    if dest.parent() != Some(dir) {
        return Err("出力フォルダの外には保存できません。".into());
    }
    let tmp = dir.join(format!(".argos-{}.tmp", uuid::Uuid::new_v4()));
    if let Err(err) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("ファイルを保存できませんでした（{err}）。"));
    }
    if let Err(err) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("ファイルを保存できませんでした（{err}）。"));
    }
    let canon_dir = fs::canonicalize(dir).map_err(|_| "出力フォルダがありません。".to_string())?;
    let canon_file =
        fs::canonicalize(dest).map_err(|_| "ファイルを保存できませんでした。".to_string())?;
    if !canon_file.starts_with(&canon_dir) {
        let _ = fs::remove_file(dest);
        return Err("出力フォルダの外には保存できません。".into());
    }
    Ok(())
}

fn format_report(saved: &SavedOfficeFile, source_name: &str, report: &EditReport) -> String {
    let mut lines = vec![
        format!("{FILE_LINE}{}", saved.name),
        format!("{OFFICE_MARKER}\t{}\t{}", saved.kind, saved.name),
        format!("{SOURCE_LINE}{source_name}"),
        format!("{PATH_LINE}{}", saved.path),
        format!("処理ページ: {}", report.pages),
        format!("操作: {}", report.ops.join("、")),
        "原本は変更していません。".into(),
    ];
    if !report.deskew.is_empty() {
        let angles = report
            .deskew
            .iter()
            .map(|(page, angle)| format!("{page}ページ目 {angle:.1}度"))
            .collect::<Vec<_>>()
            .join("、");
        lines.push(format!("検出した傾き: {angles}"));
    }
    lines.push("回答にはこのファイル名を書いてください。".into());
    lines.join("\n")
}

fn load_from_tool(state: &AppState, thread_id: &str, args: &Value) -> Result<LoadedDoc, String> {
    let mut sources = state
        .db
        .list_llm_sources(thread_id)
        .map_err(|err| err.to_string())?;
    sources.retain(|row| !row.is_candidate());
    if let Some(path) = resolve_tool_path(state, &sources, args)? {
        let stored = stored_pages_for_path(state, &sources, &path);
        let mut loaded = if file_ext(&path) == "pdf" && !path.is_file() {
            load_stored_pdf(&path, stored.as_deref())?
        } else {
            load_from_path(&path, stored.as_deref())?
        };
        if let Some(name) = display_name_for(&sources, &path, args) {
            loaded.source_name = name;
        }
        return Ok(loaded);
    }
    Err("編集するスキャンPDFまたは画像を cite_no、filename、path で指定してください。".into())
}

fn resolve_tool_path(
    state: &AppState,
    sources: &[crate::db::LlmSourceRow],
    args: &Value,
) -> Result<Option<PathBuf>, String> {
    let cite = json_i64(args.get("cite_no")).filter(|n| *n > 0);
    let filename = bare_name_arg(args);
    let path_arg = args
        .get("path")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|path| !path.is_empty());
    let sources: Vec<&crate::db::LlmSourceRow> =
        sources.iter().filter(|row| !row.is_candidate()).collect();
    if let Some(cite_no) = cite {
        let row = sources
            .iter()
            .find(|row| row.cite_no == cite_no)
            .ok_or_else(|| format!("出典 [{cite_no}] はこの会話にありません。"))?;
        return Ok(Some(path_from_source(state, row)?));
    }
    if let Some(name) = filename {
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err("ファイル名だけを指定してください。".into());
        }
        let matches: Vec<&crate::db::LlmSourceRow> = sources
            .iter()
            .copied()
            .filter(|row| source_matches_name(row, &name) && is_scan_source(row))
            .collect();
        if matches.len() > 1 {
            let unique_paths: Vec<&str> = {
                let mut paths: Vec<&str> = matches.iter().map(|row| row.path.as_str()).collect();
                paths.sort();
                paths.dedup();
                paths
            };
            if unique_paths.len() > 1 {
                return Err("同じ名前の添付が複数あります。cite_no で指定してください。".into());
            }
        }
        if let Some(row) = matches.first() {
            return Ok(Some(path_from_source(state, row)?));
        }
        if is_scan_output_name(&name) {
            if let Ok(path) = output_file_path(&state.data_dir, &name) {
                return Ok(Some(path));
            }
        }
        return Err("そのファイルは見つかりません。".into());
    }
    if let Some(path) = path_arg {
        if let Some(row) = sources
            .iter()
            .find(|row| row.path == path && is_scan_source(row))
        {
            return Ok(Some(path_from_source(state, row)?));
        }
        if let Ok(found) = crate::indexed_read::resolve_indexed_file(&state.db, path, SCAN_EXTS) {
            return Ok(Some(found));
        }
        if let Ok(output) = contained_output_path(&state.data_dir, path) {
            return Ok(Some(output));
        }
        return Err("そのパスは開けません。".into());
    }
    let mut docs: Vec<PathBuf> = Vec::new();
    for row in sources.iter().filter(|row| is_scan_source(row)) {
        if let Ok(path) = path_from_source(state, row) {
            if !docs.iter().any(|have| have == &path) {
                docs.push(path);
            }
        }
    }
    if docs.len() == 1 {
        return Ok(docs.pop());
    }
    if docs.len() > 1 {
        return Err("スキャンが複数あります。cite_no か filename で指定してください。".into());
    }
    Ok(None)
}

fn path_from_source(state: &AppState, row: &crate::db::LlmSourceRow) -> Result<PathBuf, String> {
    if row.origin.eq_ignore_ascii_case("attach") {
        if is_pdf_page_source(row) {
            let path = PathBuf::from(row.path.trim());
            if path.as_os_str().is_empty() {
                return Err("ファイルの場所がありません。".into());
            }
            // The original may already be gone. The loader uses saved page
            // images only in that case, and still rasterizes when the file exists.
            return Ok(path);
        }
        if !row.stored_relpath.trim().is_empty() {
            return crate::llm::files::resolve_stored(&state.data_dir, &row.stored_relpath);
        }
        let path = PathBuf::from(row.path.trim());
        if path.is_file() {
            return Ok(path);
        }
        return Err("ファイルが見つかりません。".into());
    }
    crate::indexed_read::resolve_indexed_file(&state.db, &row.path, SCAN_EXTS)
}

fn display_name_for(
    sources: &[crate::db::LlmSourceRow],
    resolved: &Path,
    args: &Value,
) -> Option<String> {
    if let Some(name) = bare_name_arg(args) {
        if let Some(file) = Path::new(&name).file_name().and_then(|name| name.to_str()) {
            return Some(file.to_string());
        }
    }
    let cite = json_i64(args.get("cite_no")).filter(|n| *n > 0);
    let row = if let Some(cite_no) = cite {
        sources.iter().find(|row| row.cite_no == cite_no)
    } else {
        sources.iter().find(|row| {
            is_scan_source(row)
                && (row.path == resolved.to_string_lossy()
                    || Path::new(&row.path).file_name() == resolved.file_name()
                    || Path::new(&row.stored_relpath).file_name() == resolved.file_name())
        })
    }?;
    let title = row.title.trim();
    if !title.is_empty() && Path::new(title).extension().is_some() {
        return Path::new(title)
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string);
    }
    Path::new(row.path.trim())
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

fn stored_pages_for_path(
    state: &AppState,
    sources: &[crate::db::LlmSourceRow],
    path: &Path,
) -> Option<Vec<PathBuf>> {
    let key = path.to_string_lossy();
    let mut pages = BTreeMap::new();
    for row in sources
        .iter()
        .filter(|row| row.path == key && is_pdf_page_source(row))
    {
        let Some(page) = pdf_page_no(&row.paragraph_id) else {
            continue;
        };
        let Ok(stored) = crate::llm::files::resolve_stored(&state.data_dir, &row.stored_relpath)
        else {
            continue;
        };
        // A later attach of the same PDF adds another row for each page.
        // Keep the newest stored image so a 2-page file stays 2 pages.
        pages.insert(page, stored);
    }
    if pages.is_empty() {
        return None;
    }
    Some(pages.into_values().collect())
}

fn contained_output_path(data_dir: &Path, raw: &str) -> Result<PathBuf, String> {
    let requested = PathBuf::from(raw);
    let name = requested
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "ファイル名だけを指定してください。".to_string())?;
    let path = output_file_path(data_dir, name)?;
    let canon_requested = fs::canonicalize(&requested).unwrap_or_else(|_| requested.clone());
    let canon_path = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    if crate::llm::create_office::strip_verbatim_prefix(&canon_requested)
        != crate::llm::create_office::strip_verbatim_prefix(&canon_path)
    {
        return Err("出力フォルダの外は開けません。".into());
    }
    Ok(path)
}

fn load_from_path(path: &Path, stored_pages: Option<&[PathBuf]>) -> Result<LoadedDoc, String> {
    let ext = file_ext(path);
    if !SCAN_EXTS.contains(&ext.as_str()) {
        return Err("編集できるのはスキャンPDFと JPEG / PNG です。".into());
    }
    let meta = fs::metadata(path).map_err(|_| "ファイルが見つかりません。".to_string())?;
    if !meta.is_file() {
        return Err("ファイルが見つかりません。".into());
    }
    if meta.len() > MAX_SOURCE_BYTES {
        return Err("ファイルが大きすぎます。".into());
    }
    let source_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("スキャン")
        .to_string();
    let pages = if ext == "pdf" {
        load_pdf_pages(path, stored_pages)?
    } else {
        let bytes = fs::read(path).map_err(|_| "ファイルを読めませんでした。".to_string())?;
        vec![PageImage {
            page_no: 1,
            image: decode_rgb(&bytes)?,
        }]
    };
    if pages.is_empty() {
        return Err("ページがありません。".into());
    }
    if pages.len() as u32 > MAX_PAGES {
        return Err(format!("編集できるのは {MAX_PAGES} ページまでです。"));
    }
    Ok(LoadedDoc {
        source_name,
        source_path: path.to_path_buf(),
        input_pdf: ext == "pdf",
        input_ext: ext,
        pages,
    })
}

fn load_stored_pdf(path: &Path, stored_pages: Option<&[PathBuf]>) -> Result<LoadedDoc, String> {
    let Some(stored) = stored_pages.filter(|pages| !pages.is_empty()) else {
        return Err("原本のPDFが見つからず、保存したページ画像もありません。".into());
    };
    if stored.len() as u32 > MAX_PAGES {
        return Err(format!("編集できるのは {MAX_PAGES} ページまでです。"));
    }
    let mut pages = Vec::with_capacity(stored.len());
    for (index, stored_path) in stored.iter().enumerate() {
        let bytes = fs::read(stored_path)
            .map_err(|_| "保存したページ画像を読めませんでした。".to_string())?;
        pages.push(PageImage {
            page_no: (index as u32) + 1,
            image: decode_rgb(&bytes)?,
        });
    }
    let source_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("スキャン")
        .to_string();
    Ok(LoadedDoc {
        source_name,
        source_path: path.to_path_buf(),
        input_pdf: true,
        input_ext: "pdf".into(),
        pages,
    })
}

fn load_pdf_pages(path: &Path, stored_pages: Option<&[PathBuf]>) -> Result<Vec<PageImage>, String> {
    match raster_pdf_pages(path) {
        Ok(pages) => Ok(pages),
        Err(err) => {
            #[cfg(windows)]
            {
                let _ = stored_pages;
                Err(err)
            }
            #[cfg(not(windows))]
            {
                let _ = stored_pages;
                match extract_image_pdf_pages(path) {
                    Ok(pages) if !pages.is_empty() => Ok(pages),
                    _ => Err(err),
                }
            }
        }
    }
}

fn raster_pdf_pages(path: &Path) -> Result<Vec<PageImage>, String> {
    let info = crate::llm::pdf_win::pdf_preview_info(path)?;
    if info.page_count == 0 {
        return Err("ページがありません。".into());
    }
    if info.page_count > MAX_PAGES {
        return Err(format!("編集できるのは {MAX_PAGES} ページまでです。"));
    }
    let mut pages = Vec::new();
    for index in 0..info.page_count {
        let jpeg = crate::llm::pdf_win::pdf_raster_page(
            path,
            index,
            PDF_RASTER_EDGE,
            crate::llm::page_view::PageRegion::Page,
        )?;
        pages.push(PageImage {
            page_no: index + 1,
            image: decode_rgb(&jpeg)?,
        });
    }
    Ok(pages)
}

/// Read JPEG pages from a PDF that Argos wrote (one DCT image per page).
pub(crate) fn extract_image_pdf_pages(path: &Path) -> Result<Vec<PageImage>, String> {
    let bytes = fs::read(path).map_err(|_| "ファイルを読めませんでした。".to_string())?;
    extract_image_pdf_bytes(&bytes)
}

pub(crate) fn extract_image_pdf_bytes(bytes: &[u8]) -> Result<Vec<PageImage>, String> {
    if !bytes.starts_with(b"%PDF") {
        return Err("PDFではありません。".into());
    }
    let mut pages = Vec::new();
    let mut search = 0usize;
    while let Some(rel) = find_slice(&bytes[search..], b"/DCTDecode") {
        let marker = search + rel;
        let Some(stream_rel) = find_slice(&bytes[marker..], b"stream") else {
            break;
        };
        let mut start = marker + stream_rel + 6;
        if bytes.get(start) == Some(&b'\r') {
            start += 1;
        }
        if bytes.get(start) == Some(&b'\n') {
            start += 1;
        }
        let Some(end_rel) = find_slice(&bytes[start..], b"endstream") else {
            break;
        };
        let mut end = start + end_rel;
        if end > start && bytes[end - 1] == b'\n' {
            end -= 1;
        }
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        let jpeg = &bytes[start..end];
        if jpeg.starts_with(&[0xFF, 0xD8]) {
            pages.push(PageImage {
                page_no: (pages.len() as u32) + 1,
                image: decode_rgb(jpeg)?,
            });
        }
        search = start + end_rel + 9;
    }
    if pages.is_empty() {
        return Err("このPDFのページ画像は Windows のみです。".into());
    }
    Ok(pages)
}

fn find_slice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len())
        .position(|window| window == needle)
}

pub(crate) fn pdf_page_count_and_boxes(bytes: &[u8]) -> Result<(u32, Vec<(f32, f32)>), String> {
    if !bytes.starts_with(b"%PDF") {
        return Err("PDFではありません。".into());
    }
    let text = String::from_utf8_lossy(bytes);
    let mut boxes = Vec::new();
    let mut rest = text.as_ref();
    while let Some(index) = rest.find("/MediaBox") {
        rest = &rest[index + 9..];
        let Some(start) = rest.find('[') else {
            break;
        };
        let Some(end) = rest[start..].find(']') else {
            break;
        };
        let body = &rest[start + 1..start + end];
        let nums: Vec<f32> = body
            .split_whitespace()
            .filter_map(|part| part.parse().ok())
            .collect();
        if nums.len() >= 4 {
            boxes.push((nums[2] - nums[0], nums[3] - nums[1]));
        }
        rest = &rest[start + end..];
    }
    let pages = boxes.len() as u32;
    Ok((pages, boxes))
}

pub fn is_scan_output_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".pdf")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
}

pub fn preview_kind(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".pdf") {
        Some("pdf")
    } else if lower.ends_with(".png") {
        Some("png")
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        Some("jpeg")
    } else {
        None
    }
}

fn is_scan_source(row: &crate::db::LlmSourceRow) -> bool {
    let ext = file_ext(Path::new(&row.path));
    SCAN_EXTS.contains(&ext.as_str()) || row.is_image()
}

fn is_pdf_page_source(row: &crate::db::LlmSourceRow) -> bool {
    row.paragraph_id.starts_with("pdf-page:")
}

fn pdf_page_no(paragraph_id: &str) -> Option<u32> {
    paragraph_id
        .strip_prefix("pdf-page:")
        .and_then(|raw| raw.parse().ok())
        .filter(|page| *page > 0)
}

fn source_matches_name(row: &crate::db::LlmSourceRow, name: &str) -> bool {
    Path::new(&row.path)
        .file_name()
        .and_then(|file| file.to_str())
        .is_some_and(|file| file.eq_ignore_ascii_case(name))
        || row.title.eq_ignore_ascii_case(name)
}

fn bare_name_arg(args: &Value) -> Option<String> {
    args.get("filename")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

fn file_ext(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn json_i64(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(number) = value.as_i64() {
        return Some(number);
    }
    if let Some(number) = value.as_u64() {
        return i64::try_from(number).ok();
    }
    if let Some(number) = value.as_f64() {
        if number.is_finite() && number.fract() == 0.0 {
            return Some(number as i64);
        }
    }
    value
        .as_str()
        .and_then(|text| text.trim().parse::<i64>().ok())
}

fn json_f32(value: &Value) -> Option<f32> {
    if let Some(number) = value.as_f64() {
        return number.is_finite().then_some(number as f32);
    }
    if let Some(number) = value.as_i64() {
        return Some(number as f32);
    }
    value
        .as_str()
        .and_then(|text| text.trim().parse::<f32>().ok())
        .filter(|number| number.is_finite())
}

fn json_bool(value: Option<&Value>) -> Option<bool> {
    let value = value?;
    if let Some(flag) = value.as_bool() {
        return Some(flag);
    }
    match value.as_str().map(str::trim) {
        Some("true" | "1" | "yes") => Some(true),
        Some("false" | "0" | "no") => Some(false),
        _ => None,
    }
}

pub fn output_pdf_preview_info(
    data_dir: &Path,
    name: &str,
) -> Result<crate::llm::pdf_win::PdfPreviewInfo, String> {
    let path = output_file_path(data_dir, name)?;
    match crate::llm::pdf_win::pdf_preview_info(&path) {
        Ok(info) => Ok(info),
        Err(err) => {
            let pages = extract_image_pdf_pages(&path)?;
            let _ = err;
            Ok(crate::llm::pdf_win::PdfPreviewInfo {
                page_count: pages.len() as u32,
                pages: pages
                    .iter()
                    .map(|page| crate::llm::pdf_win::PdfPageSize {
                        width: page.image.width() as f32,
                        height: page.image.height() as f32,
                    })
                    .collect(),
            })
        }
    }
}

pub fn output_pdf_preview_page(
    data_dir: &Path,
    name: &str,
    index: u32,
    target_width: u32,
) -> Result<Vec<u8>, String> {
    let path = output_file_path(data_dir, name)?;
    match crate::llm::pdf_win::pdf_preview_page(&path, index, target_width) {
        Ok(jpeg) => Ok(jpeg),
        Err(_) => {
            let pages = extract_image_pdf_pages(&path)?;
            let page = pages
                .get(index as usize)
                .ok_or_else(|| "そのページはありません。".to_string())?;
            let width = target_width.clamp(64, 1600);
            let scale = width as f32 / page.image.width().max(1) as f32;
            let height = ((page.image.height() as f32) * scale).round().max(1.0) as u32;
            let fitted = image::imageops::resize(&page.image, width, height, FilterType::Triangle);
            encode_jpeg(&fitted)
        }
    }
}

pub fn output_image_preview(data_dir: &Path, name: &str) -> Result<(String, Vec<u8>), String> {
    let path = output_file_path(data_dir, name)?;
    let ext = file_ext(&path);
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
        return Err("画像ファイルではありません。".into());
    }
    let bytes = fs::read(&path).map_err(|_| "ファイルを読めませんでした。".to_string())?;
    let mime = if ext == "png" {
        "image/png"
    } else {
        "image/jpeg"
    };
    Ok((mime.into(), bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("argos-scan-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_png(path: &Path, image: &RgbImage) {
        image.save(path).unwrap();
    }

    fn write_jpeg(path: &Path, image: &RgbImage) {
        fs::write(path, encode_jpeg(image).unwrap()).unwrap();
    }

    fn marker_page(width: u32, height: u32) -> RgbImage {
        let mut image = RgbImage::from_pixel(width, height, Rgb([255, 255, 255]));
        image.put_pixel(2, 2, Rgb([10, 20, 30]));
        image.put_pixel(width - 3, 2, Rgb([200, 10, 10]));
        image
    }

    fn ruled_page() -> RgbImage {
        RgbImage::from_fn(240, 180, |_, y| {
            if (30..34).contains(&y)
                || (70..74).contains(&y)
                || (110..114).contains(&y)
                || (150..154).contains(&y)
            {
                Rgb([0, 0, 0])
            } else {
                Rgb([255, 255, 255])
            }
        })
    }

    fn corner_ink(image: &RgbImage, corner: StampCorner) -> u32 {
        let w = image.width();
        let h = image.height();
        let (x0, y0, x1, y1) = match corner {
            StampCorner::TopRight => (w * 2 / 3, 0, w, h / 4),
            StampCorner::TopCenter => (w / 3, 0, w * 2 / 3, h / 4),
            StampCorner::Center => (w / 3, h / 3, w * 2 / 3, h * 2 / 3),
            StampCorner::BottomCenter => (w / 3, h * 3 / 4, w * 2 / 3, h),
            StampCorner::TopLeft => (0, 0, w / 3, h / 4),
            StampCorner::BottomRight => (w * 2 / 3, h * 3 / 4, w, h),
            StampCorner::BottomLeft => (0, h * 3 / 4, w / 3, h),
        };
        let mut ink = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let pixel = image.get_pixel(x, y);
                if pixel[0] < 250 || pixel[1] < 250 || pixel[2] < 250 {
                    ink += 1;
                }
            }
        }
        ink
    }

    #[test]
    fn rotate_90_moves_the_corner_and_keeps_the_original_file() {
        let tmp = Tmp::new();
        let src = tmp.0.join("証拠.png");
        let image = marker_page(40, 20);
        write_png(&src, &image);
        let before = fs::read(&src).unwrap();
        let result =
            edit_file_to_output(&tmp.0, &src, &json!({"rotate": 90, "fit_a4": false})).unwrap();
        let saved = result.saved.expect("saved");
        assert!(saved.name.ends_with(".png"), "{}", saved.name);
        assert_eq!(fs::read(&src).unwrap(), before);
        let out = decode_rgb(&fs::read(output_dir(&tmp.0).join(&saved.name)).unwrap()).unwrap();
        assert_eq!(out.dimensions(), (20, 40));
        assert_eq!(*out.get_pixel(17, 2), Rgb([10, 20, 30]));
        assert!(result.message.contains("原本は変更していません"));
        assert!(result.message.contains(OFFICE_MARKER));
    }

    #[test]
    fn arbitrary_deskew_and_auto_deskew_straighten_a_tilted_page() {
        let tmp = Tmp::new();
        let src = tmp.0.join("傾き.jpg");
        let tilted = rotate_expand(&ruled_page(), 4.0);
        write_jpeg(&src, &tilted);
        let explicit = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"deskew": -4.0, "format": "png", "fit_a4": false}),
        )
        .unwrap();
        let explicit_img =
            decode_rgb(&fs::read(output_dir(&tmp.0).join(&explicit.saved.unwrap().name)).unwrap())
                .unwrap();
        let explicit_angle = deskew_degrees_upto(&explicit_img, 15.0);
        assert!(
            explicit_angle.abs() < 1.5,
            "explicit deskew left {explicit_angle}"
        );

        let auto = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"auto_deskew": true, "format": "png", "fit_a4": false, "new_filename": "自動.png"}),
        )
        .unwrap();
        assert!(auto.message.contains("検出した傾き"), "{}", auto.message);
        let auto_img =
            decode_rgb(&fs::read(output_dir(&tmp.0).join(&auto.saved.unwrap().name)).unwrap())
                .unwrap();
        let auto_angle = deskew_degrees_upto(&auto_img, 15.0);
        assert!(auto_angle.abs() < 1.5, "auto deskew left {auto_angle}");
    }

    #[test]
    fn scale_and_a4_pdf_have_valid_structure() {
        let tmp = Tmp::new();
        let src = tmp.0.join("縮小.png");
        write_png(&src, &marker_page(80, 60));
        let scaled = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"scale": 0.5, "format": "png", "fit_a4": false}),
        )
        .unwrap();
        let scaled_img =
            decode_rgb(&fs::read(output_dir(&tmp.0).join(&scaled.saved.unwrap().name)).unwrap())
                .unwrap();
        assert_eq!(scaled_img.dimensions(), (40, 30));

        let pdf = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"format": "pdf", "fit_a4": true, "rotate": 180}),
        )
        .unwrap();
        let saved = pdf.saved.unwrap();
        assert!(saved.name.ends_with(".pdf"), "{}", saved.name);
        let bytes = fs::read(output_dir(&tmp.0).join(&saved.name)).unwrap();
        assert!(bytes.starts_with(b"%PDF"));
        let (count, boxes) = pdf_page_count_and_boxes(&bytes).unwrap();
        assert_eq!(count, 1);
        assert_eq!(boxes.len(), 1);
        assert!((boxes[0].0 - A4_W_PT).abs() < 0.2, "{:?}", boxes[0]);
        assert!((boxes[0].1 - A4_H_PT).abs() < 0.2, "{:?}", boxes[0]);
        let pages = extract_image_pdf_bytes(&bytes).unwrap();
        assert_eq!(pages.len(), 1);
        let (a4_w, a4_h, _) = a4_px();
        assert_eq!(pages[0].image.dimensions(), (a4_w, a4_h));
    }

    #[test]
    fn japanese_stamp_changes_the_requested_corner_and_page_selection() {
        let tmp = Tmp::new();
        let src = tmp.0.join("書面.png");
        write_png(&src, &RgbImage::from_pixel(200, 280, Rgb([255, 255, 255])));
        let first = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({
                "stamp": "甲第1号証",
                "stamp_pages": "first",
                "format": "pdf",
                "fit_a4": true
            }),
        )
        .unwrap();
        let pdf_bytes = fs::read(output_dir(&tmp.0).join(&first.saved.unwrap().name)).unwrap();
        let pages = extract_image_pdf_bytes(&pdf_bytes).unwrap();
        assert!(corner_ink(&pages[0].image, StampCorner::TopRight) > 20);
        assert_eq!(corner_ink(&pages[0].image, StampCorner::TopLeft), 0);

        let left = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({
                "stamp": "乙第２号証",
                "stamp_position": "bottom_left",
                "stamp_color": "blue",
                "format": "png",
                "fit_a4": false,
                "new_filename": "左下.png"
            }),
        )
        .unwrap();
        let stamped =
            decode_rgb(&fs::read(output_dir(&tmp.0).join(&left.saved.unwrap().name)).unwrap())
                .unwrap();
        assert!(corner_ink(&stamped, StampCorner::BottomLeft) > 20);
        assert_eq!(corner_ink(&stamped, StampCorner::TopRight), 0);

        let page_a = encode_jpeg(&RgbImage::from_pixel(120, 160, Rgb([255, 255, 255]))).unwrap();
        let page_b = encode_jpeg(&RgbImage::from_pixel(120, 160, Rgb([250, 250, 250]))).unwrap();
        let two = write_pdf_from_jpegs(&[page_a, page_b]).unwrap();
        let pdf_src = tmp.0.join("二頁.pdf");
        fs::write(&pdf_src, &two).unwrap();
        let stamped_all = edit_file_to_output(
            &tmp.0,
            &pdf_src,
            &json!({"stamp": "甲第1号証", "stamp_pages": "all", "fit_a4": false}),
        )
        .unwrap();
        let all_pages =
            extract_image_pdf_pages(&output_dir(&tmp.0).join(&stamped_all.saved.unwrap().name))
                .unwrap();
        assert_eq!(all_pages.len(), 2);
        assert!(corner_ink(&all_pages[0].image, StampCorner::TopRight) > 10);
        assert!(corner_ink(&all_pages[1].image, StampCorner::TopRight) > 10);

        let stamped_first = edit_file_to_output(
            &tmp.0,
            &pdf_src,
            &json!({
                "stamp": "甲第1号証",
                "stamp_pages": "first",
                "fit_a4": false,
                "new_filename": "先頭だけ.pdf"
            }),
        )
        .unwrap();
        let first_pages =
            extract_image_pdf_pages(&output_dir(&tmp.0).join(&stamped_first.saved.unwrap().name))
                .unwrap();
        assert!(corner_ink(&first_pages[0].image, StampCorner::TopRight) > 10);
        assert_eq!(corner_ink(&first_pages[1].image, StampCorner::TopRight), 0);
    }

    #[test]
    fn exhibit_stamp_keeps_page_pixels_inside_a_smaller_red_border() {
        let tmp = Tmp::new();
        let background = Rgb([36, 92, 148]);
        let dark = Rgb([18, 18, 22]);
        let stamp_red = Rgb([0xC6, 0x28, 0x28]);
        let src = tmp.0.join("青地.png");
        write_png(&src, &RgbImage::from_pixel(864, 600, background));
        let stamped = stamp_png(&tmp, &src, "透明.png");
        assert_stamp_shows_through(&stamped, background, stamp_red);

        let dark_src = tmp.0.join("暗地.png");
        write_png(&dark_src, &RgbImage::from_pixel(864, 600, dark));
        let dark_stamped = stamp_png(&tmp, &dark_src, "暗地印.png");
        assert_stamp_shows_through(&dark_stamped, dark, stamp_red);

        let font = FontRef::try_from_slice(STAMP_FONT).unwrap();
        let spec = parse_stamp(&json!({"stamp": "甲第1号証"}))
            .unwrap()
            .unwrap();
        let previous = stamp_layout_at(
            &stamped,
            &spec,
            &font,
            stamp_legacy_default_font_px(stamped.width()),
        );
        let current = stamp_layout(&stamped, &spec, &font);
        assert!(
            (current.font_px / previous.font_px - STAMP_SIZE_SCALE).abs() < 0.001,
            "font {} vs previous {}",
            current.font_px,
            previous.font_px
        );
        let width_ratio = current.box_w as f32 / previous.box_w as f32;
        let height_ratio = current.box_h as f32 / previous.box_h as f32;
        assert!(
            (0.80..=0.90).contains(&width_ratio),
            "box width ratio {width_ratio} ({} / {})",
            current.box_w,
            previous.box_w
        );
        assert!(
            (0.80..=0.90).contains(&height_ratio),
            "box height ratio {height_ratio} ({} / {})",
            current.box_h,
            previous.box_h
        );

        let (min_x, min_y, max_x, max_y) = changed_bounds(&stamped, background);
        assert_eq!(
            (min_x, min_y, max_x, max_y),
            (
                current.x,
                current.y,
                current.x + current.box_w - 1,
                current.y + current.box_h - 1
            )
        );
        assert_eq!(
            current.x + current.box_w + stamp_margin(&stamped),
            stamped.width()
        );
        assert_eq!(current.y, stamp_margin(&stamped));
    }

    #[test]
    fn exhibit_stamp_uses_a_requested_font_size_and_clamps_extremes() {
        let tmp = Tmp::new();
        let background = Rgb([36, 92, 148]);
        let stamp_red = Rgb([0xC6, 0x28, 0x28]);
        let src = tmp.0.join("青地.png");
        write_png(&src, &RgbImage::from_pixel(1240, 900, background));

        let defaulted = parse_stamp(&json!({"stamp": "甲第1号証"}))
            .unwrap()
            .unwrap();
        assert!(defaulted.font_px.is_none());

        let custom = parse_stamp(&json!({"stamp": "甲第1号証", "stamp_size": 64}))
            .unwrap()
            .unwrap();
        assert_eq!(custom.font_px, Some(64.0));
        let too_small = parse_stamp(&json!({"stamp": "甲第1号証", "stamp_size": 2}))
            .unwrap()
            .unwrap();
        assert_eq!(too_small.font_px, Some(STAMP_SIZE_MIN));
        let too_large = parse_stamp(&json!({"stamp": "甲第1号証", "stamp_size": 480}))
            .unwrap()
            .unwrap();
        assert_eq!(too_large.font_px, Some(STAMP_SIZE_MAX));
        let unread = parse_stamp(&json!({"stamp": "甲第1号証", "stamp_size": "大きい"}));
        assert!(unread.unwrap_err().contains("stamp_size"));

        let custom_img = stamp_png_with(
            &tmp,
            &src,
            "指定サイズ.png",
            json!({
                "stamp": "甲第1号証",
                "stamp_size": 64,
                "format": "png",
                "fit_a4": false,
                "new_filename": "指定サイズ.png"
            }),
        );
        assert_stamp_shows_through(&custom_img, background, stamp_red);

        let font = FontRef::try_from_slice(STAMP_FONT).unwrap();
        let default_layout = stamp_layout(&custom_img, &defaulted, &font);
        let custom_layout = stamp_layout(&custom_img, &custom, &font);
        assert!((custom_layout.font_px - 64.0).abs() < 0.001);
        assert!(default_layout.font_px < custom_layout.font_px);
        assert!(custom_layout.box_w > default_layout.box_w);
        assert!(custom_layout.box_h > default_layout.box_h);
        let (min_x, min_y, max_x, max_y) = changed_bounds(&custom_img, background);
        assert_eq!(
            (min_x, min_y, max_x, max_y),
            (
                custom_layout.x,
                custom_layout.y,
                custom_layout.x + custom_layout.box_w - 1,
                custom_layout.y + custom_layout.box_h - 1
            )
        );

        let small_layout = stamp_layout(&custom_img, &too_small, &font);
        let large_layout = stamp_layout(&custom_img, &too_large, &font);
        assert!((small_layout.font_px - STAMP_SIZE_MIN).abs() < 0.001);
        assert!((large_layout.font_px - STAMP_SIZE_MAX).abs() < 0.001);
        assert!(small_layout.box_w < custom_layout.box_w);
        assert!(large_layout.box_w > custom_layout.box_w);
        assert!(large_layout.box_w < custom_img.width());
        assert!(large_layout.box_h < custom_img.height());
    }

    #[test]
    fn exhibit_stamp_supports_the_four_requested_positions() {
        let tmp = Tmp::new();
        let background = Rgb([36, 92, 148]);
        let src = tmp.0.join("青地.png");
        write_png(&src, &RgbImage::from_pixel(864, 600, background));

        let omitted = parse_stamp(&json!({"stamp": "甲第1号証"}))
            .unwrap()
            .unwrap();
        assert_eq!(omitted.corner, StampCorner::TopRight);

        let cases = [
            ("top_right", "右上.png", StampCorner::TopRight),
            ("top_center", "上中央.png", StampCorner::TopCenter),
            ("center", "中央.png", StampCorner::Center),
            ("bottom_center", "下中央.png", StampCorner::BottomCenter),
        ];
        let font = FontRef::try_from_slice(STAMP_FONT).unwrap();
        for (position, filename, corner) in cases {
            let spec = parse_stamp(&json!({"stamp": "甲第1号証", "stamp_position": position}))
                .unwrap()
                .unwrap();
            assert_eq!(spec.corner, corner, "{position}");
            let image = stamp_png_with(
                &tmp,
                &src,
                filename,
                json!({
                    "stamp": "甲第1号証",
                    "stamp_position": position,
                    "format": "png",
                    "fit_a4": false,
                    "new_filename": filename
                }),
            );
            let layout = stamp_layout(&image, &spec, &font);
            let bounds = changed_bounds(&image, background);
            let margin = stamp_margin(&image);
            assert_eq!(
                bounds,
                (
                    layout.x,
                    layout.y,
                    layout.x + layout.box_w - 1,
                    layout.y + layout.box_h - 1
                ),
                "{position}"
            );
            match corner {
                StampCorner::TopRight => {
                    assert_eq!(layout.y, margin, "{position}");
                    assert_eq!(
                        layout.x + layout.box_w + margin,
                        image.width(),
                        "{position}"
                    );
                }
                StampCorner::TopCenter => {
                    assert_eq!(layout.y, margin, "{position}");
                    assert_horizontally_centered(&image, bounds, position);
                }
                StampCorner::Center => {
                    assert_horizontally_centered(&image, bounds, position);
                    let top_gap = bounds.1;
                    let bottom_gap = image.height() - 1 - bounds.3;
                    assert!(
                        top_gap.abs_diff(bottom_gap) <= 1,
                        "center vertical gaps {top_gap} vs {bottom_gap}"
                    );
                    assert_eq!(layout.y, (image.height() - layout.box_h) / 2, "{position}");
                }
                StampCorner::BottomCenter => {
                    assert_eq!(
                        layout.y + layout.box_h + margin,
                        image.height(),
                        "{position}"
                    );
                    assert_horizontally_centered(&image, bounds, position);
                }
                _ => panic!("unexpected corner for {position}"),
            }
            assert!(corner_ink_on(&image, corner, background) > 20, "{position}");
        }

        let default_img = stamp_png(&tmp, &src, "省略.png");
        let default_layout = stamp_layout(&default_img, &omitted, &font);
        let margin = stamp_margin(&default_img);
        assert_eq!(default_layout.y, margin);
        assert_eq!(
            default_layout.x + default_layout.box_w + margin,
            default_img.width()
        );
        assert_eq!(
            parse_stamp(&json!({"stamp": "甲第1号証", "stamp_position": "上部中央"}))
                .unwrap()
                .unwrap()
                .corner,
            StampCorner::TopCenter
        );
        assert_eq!(
            parse_stamp(&json!({"stamp": "甲第1号証", "stamp_position": "ページ中央"}))
                .unwrap()
                .unwrap()
                .corner,
            StampCorner::Center
        );
        assert_eq!(
            parse_stamp(&json!({"stamp": "甲第1号証", "stamp_position": "下部中央"}))
                .unwrap()
                .unwrap()
                .corner,
            StampCorner::BottomCenter
        );
    }

    fn assert_horizontally_centered(
        image: &RgbImage,
        bounds: (u32, u32, u32, u32),
        position: &str,
    ) {
        let left_gap = bounds.0;
        let right_gap = image.width() - 1 - bounds.2;
        assert!(
            left_gap.abs_diff(right_gap) <= 1,
            "{position} gaps {left_gap} vs {right_gap}"
        );
        assert_eq!(bounds.0, (image.width() - (bounds.2 - bounds.0 + 1)) / 2);
    }

    fn stamp_png(tmp: &Tmp, src: &Path, name: &str) -> RgbImage {
        stamp_png_with(
            tmp,
            src,
            name,
            json!({
                "stamp": "甲第1号証",
                "format": "png",
                "fit_a4": false,
                "new_filename": name
            }),
        )
    }

    fn stamp_png_with(tmp: &Tmp, src: &Path, name: &str, args: Value) -> RgbImage {
        let result = edit_file_to_output(&tmp.0, src, &args).unwrap();
        let saved = result.saved.expect(name);
        decode_rgb(&fs::read(output_dir(&tmp.0).join(&saved.name)).unwrap()).unwrap()
    }

    fn corner_ink_on(image: &RgbImage, corner: StampCorner, background: Rgb<u8>) -> u32 {
        let w = image.width();
        let h = image.height();
        let (x0, y0, x1, y1) = match corner {
            StampCorner::TopRight => (w * 2 / 3, 0, w, h / 4),
            StampCorner::TopCenter => (w / 3, 0, w * 2 / 3, h / 4),
            StampCorner::Center => (w / 3, h / 3, w * 2 / 3, h * 2 / 3),
            StampCorner::BottomCenter => (w / 3, h * 3 / 4, w * 2 / 3, h),
            StampCorner::TopLeft => (0, 0, w / 3, h / 4),
            StampCorner::BottomRight => (w * 2 / 3, h * 3 / 4, w, h),
            StampCorner::BottomLeft => (0, h * 3 / 4, w / 3, h),
        };
        let mut ink = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                if image.get_pixel(x, y) != &background {
                    ink += 1;
                }
            }
        }
        ink
    }

    fn stamp_margin(image: &RgbImage) -> u32 {
        ((image.width().min(image.height()) as f32) * 0.03).max(8.0) as u32
    }

    fn changed_bounds(image: &RgbImage, background: Rgb<u8>) -> (u32, u32, u32, u32) {
        let mut min_x = image.width();
        let mut min_y = image.height();
        let mut max_x = 0;
        let mut max_y = 0;
        for y in 0..image.height() {
            for x in 0..image.width() {
                if image.get_pixel(x, y) != &background {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        (min_x, min_y, max_x, max_y)
    }

    fn assert_stamp_shows_through(image: &RgbImage, background: Rgb<u8>, stamp_red: Rgb<u8>) {
        let (min_x, min_y, max_x, max_y) = changed_bounds(image, background);
        assert!(max_x > min_x && max_y > min_y, "stamp box missing");

        for x in min_x..=max_x {
            assert_eq!(
                image.get_pixel(x, min_y),
                &stamp_red,
                "top border {x},{min_y}"
            );
            assert_eq!(
                image.get_pixel(x, max_y),
                &stamp_red,
                "bottom border {x},{max_y}"
            );
        }
        for y in min_y..=max_y {
            assert_eq!(
                image.get_pixel(min_x, y),
                &stamp_red,
                "left border {min_x},{y}"
            );
            assert_eq!(
                image.get_pixel(max_x, y),
                &stamp_red,
                "right border {max_x},{y}"
            );
        }

        let mut untouched = 0u32;
        let mut glyph_core = 0u32;
        let mut blended = 0u32;
        for y in (min_y + 1)..max_y {
            for x in (min_x + 1)..max_x {
                let pixel = *image.get_pixel(x, y);
                if pixel == background {
                    untouched += 1;
                    continue;
                }
                assert_ne!(pixel, Rgb([255, 255, 255]), "white fill at {x},{y}");
                if pixel == stamp_red {
                    glyph_core += 1;
                    continue;
                }
                assert!(
                    is_stamp_blend(pixel, background, stamp_red),
                    "pixel {pixel:?} at {x},{y} is neither background nor a red blend"
                );
                blended += 1;
            }
        }
        assert!(untouched > 40, "interior background pixels {untouched}");
        assert!(glyph_core > 10, "solid red glyph pixels {glyph_core}");
        assert!(blended > 10, "alpha-blended glyph pixels {blended}");
    }

    fn is_stamp_blend(pixel: Rgb<u8>, background: Rgb<u8>, stamp_red: Rgb<u8>) -> bool {
        (0..3).all(|channel| {
            let value = pixel[channel] as i16;
            let low = background[channel].min(stamp_red[channel]) as i16 - 1;
            let high = background[channel].max(stamp_red[channel]) as i16 + 1;
            value >= low && value <= high
        }) && pixel != background
            && pixel != stamp_red
    }

    #[test]
    fn output_stays_in_the_output_folder_and_rejects_path_escape() {
        let tmp = Tmp::new();
        let src = tmp.0.join("原本.png");
        write_png(&src, &marker_page(24, 24));
        let before = fs::read(&src).unwrap();
        let result = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"rotate": 180, "fit_a4": false, "new_filename": "../外.png"}),
        );
        assert!(result.is_err(), "{result:?}");
        assert_eq!(fs::read(&src).unwrap(), before);
        assert!(!tmp.0.join("外.png").exists());

        let saved = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"rotate": 180, "fit_a4": false, "new_filename": "結果.png"}),
        )
        .unwrap()
        .saved
        .unwrap();
        let out = output_dir(&tmp.0).join(&saved.name);
        assert!(out.is_file());
        assert!(fs::canonicalize(&out)
            .unwrap()
            .starts_with(fs::canonicalize(output_dir(&tmp.0)).unwrap()));
        assert_eq!(fs::read(&src).unwrap(), before);
        assert!(output_file_path(&tmp.0, "../原本.png").is_err());
        assert!(output_file_path(&tmp.0, r"..\原本.png").is_err());

        let outside = tmp.0.join("結果.png");
        fs::copy(&src, &outside).unwrap();
        assert!(contained_output_path(&tmp.0, outside.to_str().unwrap()).is_err());
        assert!(contained_output_path(
            &tmp.0,
            output_dir(&tmp.0).join("結果.png").to_str().unwrap()
        )
        .is_ok());
    }

    #[test]
    fn pdf_scale_with_fit_a4_changes_the_placed_size() {
        let tmp = Tmp::new();
        let src = tmp.0.join("黒.png");
        write_png(&src, &RgbImage::from_pixel(80, 60, Rgb([0, 0, 0])));
        let full = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"format": "pdf", "fit_a4": true, "rotate": 180, "new_filename": "全面.pdf"}),
        )
        .unwrap();
        let half = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({
                "format": "pdf",
                "fit_a4": true,
                "scale": 0.5,
                "rotate": 180,
                "new_filename": "半分.pdf"
            }),
        )
        .unwrap();
        let full_page =
            extract_image_pdf_pages(&output_dir(&tmp.0).join(&full.saved.unwrap().name))
                .unwrap()
                .remove(0)
                .image;
        let half_page =
            extract_image_pdf_pages(&output_dir(&tmp.0).join(&half.saved.unwrap().name))
                .unwrap()
                .remove(0)
                .image;
        let full_w = ink_width(&full_page);
        let half_w = ink_width(&half_page);
        assert!(full_w > 100, "{full_w}");
        assert!(half_w < full_w, "full {full_w} half {half_w}");
        assert!(
            half_w * 2 <= full_w + 32 && half_w * 2 + 32 >= full_w,
            "full {full_w} half {half_w}"
        );
    }

    #[test]
    fn null_optional_arguments_are_treated_as_unspecified() {
        let spec = parse_spec(&json!({
            "rotate": null,
            "deskew": null,
            "scale": null,
            "stamp": "甲第1号証",
            "stamp_size": null
        }))
        .unwrap();
        assert_eq!(spec.rotate, 0);
        assert!(spec.deskew.is_none());
        assert!(spec.scale.is_none());
        assert!(spec.stamp.unwrap().font_px.is_none());
    }

    #[test]
    fn reserved_output_names_are_rejected() {
        let tmp = Tmp::new();
        let src = tmp.0.join("原本.png");
        write_png(&src, &marker_page(16, 16));
        let err = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"rotate": 90, "fit_a4": false, "new_filename": "CON.png"}),
        )
        .unwrap_err();
        assert!(err.contains("無効") || err.contains("ファイル名"), "{err}");
    }

    #[test]
    fn out_of_range_pages_and_stamp_pages_are_rejected() {
        let tmp = Tmp::new();
        let image = tmp.0.join("一頁.png");
        write_png(&image, &marker_page(40, 30));
        let pages_err = edit_file_to_output(
            &tmp.0,
            &image,
            &json!({"rotate": 90, "pages": "2", "fit_a4": false}),
        )
        .unwrap_err();
        assert!(pages_err.contains("pages"), "{pages_err}");
        assert!(
            !output_dir(&tmp.0).exists()
                || fs::read_dir(output_dir(&tmp.0)).unwrap().next().is_none()
        );

        let pdf_src = tmp.0.join("一頁.pdf");
        let jpeg = encode_jpeg(&marker_page(40, 30)).unwrap();
        fs::write(&pdf_src, write_pdf_from_jpegs(&[jpeg]).unwrap()).unwrap();
        let stamp_err = edit_file_to_output(
            &tmp.0,
            &pdf_src,
            &json!({"stamp": "甲第1号証", "stamp_pages": "2"}),
        )
        .unwrap_err();
        assert!(stamp_err.contains("stamp_pages"), "{stamp_err}");
    }

    #[test]
    fn stamping_an_a4_pdf_twice_does_not_shrink_the_page() {
        let tmp = Tmp::new();
        let (a4_w, a4_h, _) = a4_px();
        let mut page = RgbImage::from_pixel(a4_w, a4_h, Rgb([230, 230, 230]));
        page.put_pixel(8, 8, Rgb([0, 0, 0]));
        let src = tmp.0.join("a4.pdf");
        let jpeg = encode_jpeg(&page).unwrap();
        fs::write(&src, write_pdf_from_jpegs(&[jpeg]).unwrap()).unwrap();

        let first = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"stamp": "甲第1号証", "new_filename": "一回.pdf"}),
        )
        .unwrap();
        let first_path = output_dir(&tmp.0).join(&first.saved.unwrap().name);
        let first_page = extract_image_pdf_pages(&first_path)
            .unwrap()
            .remove(0)
            .image;
        assert_eq!(first_page.dimensions(), (a4_w, a4_h));
        let first_bounds = content_bounds(&first_page);

        let second = edit_file_to_output(
            &tmp.0,
            &first_path,
            &json!({"stamp": "甲第2号証", "new_filename": "二回.pdf"}),
        )
        .unwrap();
        let second_page =
            extract_image_pdf_pages(&output_dir(&tmp.0).join(&second.saved.unwrap().name))
                .unwrap()
                .remove(0)
                .image;
        assert_eq!(second_page.dimensions(), (a4_w, a4_h));
        let second_bounds = content_bounds(&second_page);
        assert!(
            first_bounds.2 - first_bounds.0 + 1 >= a4_w - 4,
            "{first_bounds:?}"
        );
        assert!(
            first_bounds.3 - first_bounds.1 + 1 >= a4_h - 4,
            "{first_bounds:?}"
        );
        assert!(
            second_bounds.2 - second_bounds.0 + 1 >= a4_w - 4,
            "{second_bounds:?}"
        );
        assert!(
            second_bounds.3 - second_bounds.1 + 1 >= a4_h - 4,
            "{second_bounds:?}"
        );
    }

    #[test]
    fn jpeg_exif_orientation_6_is_applied_before_editing() {
        let tmp = Tmp::new();
        let src = tmp.0.join("携帯.jpg");
        let mut image = RgbImage::from_pixel(80, 40, Rgb([255, 255, 255]));
        image.put_pixel(2, 2, Rgb([10, 20, 30]));
        let jpeg = encode_jpeg(&image).unwrap();
        fs::write(&src, jpeg_with_orientation(&jpeg, 6)).unwrap();
        let decoded = decode_rgb(&fs::read(&src).unwrap()).unwrap();
        assert_eq!(decoded.dimensions(), (40, 80));
        let looked = crate::llm::page_view::encode_look(
            &fs::read(&src).unwrap(),
            &crate::llm::page_view::LookView::default(),
        )
        .unwrap();
        assert_eq!(decode_rgb(&looked).unwrap().dimensions(), (40, 80));

        let result = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"rotate": 180, "format": "png", "fit_a4": false}),
        )
        .unwrap();
        let out =
            decode_rgb(&fs::read(output_dir(&tmp.0).join(&result.saved.unwrap().name)).unwrap())
                .unwrap();
        assert_eq!(out.dimensions(), (40, 80));
    }

    #[test]
    fn missing_attached_pdf_can_be_edited_from_saved_pages() {
        let tmp = Tmp::new();
        let state = test_state(&tmp.0);
        let thread = state.db.create_llm_thread("添付", false).unwrap();
        let original = tmp.0.join("スキャン.pdf");
        let page = marker_page(48, 32);
        let jpeg = encode_jpeg(&page).unwrap();
        fs::write(
            &original,
            write_pdf_from_jpegs(std::slice::from_ref(&jpeg)).unwrap(),
        )
        .unwrap();
        let source_id = "page-1";
        let rel = crate::llm::files::stored_relpath(&thread.id, source_id, "jpg");
        crate::llm::files::write_bytes_into_store(&tmp.0, &rel, &jpeg).unwrap();
        let (row, _) = state
            .db
            .insert_llm_source_full(
                &thread.id,
                "attach",
                original.to_str().unwrap(),
                "スキャン.pdf",
                "pdf-page:1",
                "",
                "",
                "file",
                "image",
                &rel,
                "done",
                Some(source_id),
            )
            .unwrap();
        fs::remove_file(&original).unwrap();
        assert!(!original.exists());

        let result = edit_from_tool(
            &state,
            &thread.id,
            &json!({"cite_no": row.cite_no, "rotate": 180, "format": "png", "fit_a4": false}),
        )
        .unwrap();
        let saved = result.saved.expect("saved");
        let out = decode_rgb(&fs::read(output_dir(&tmp.0).join(&saved.name)).unwrap()).unwrap();
        assert_eq!(out.dimensions(), (48, 32));
        assert!(result.message.contains("原本は変更していません"));
    }

    #[test]
    fn oversized_page_numbers_are_rejected_instead_of_wrapping() {
        let array_err = parse_spec(&json!({"rotate": 90, "pages": [4294967297u64]})).unwrap_err();
        assert!(
            array_err.contains("大きすぎ") || array_err.contains("pages"),
            "{array_err}"
        );
        let text_err = parse_spec(&json!({"rotate": 90, "pages": "4294967297"})).unwrap_err();
        assert!(
            text_err.contains("大きすぎ") || text_err.contains("pages"),
            "{text_err}"
        );

        let tmp = Tmp::new();
        let src = tmp.0.join("一頁.png");
        write_png(&src, &marker_page(24, 16));
        let edit_err = edit_file_to_output(
            &tmp.0,
            &src,
            &json!({"rotate": 90, "pages": [4294967297u64], "fit_a4": false}),
        )
        .unwrap_err();
        assert!(
            edit_err.contains("大きすぎ") || edit_err.contains("pages"),
            "{edit_err}"
        );
    }

    #[test]
    fn edit_scan_rejects_images_over_the_look_decode_limit() {
        let tmp = Tmp::new();
        let src = tmp.0.join("巨大.png");
        let wide = RgbImage::from_pixel(
            crate::llm::page_view::LOOK_DECODE_MAX_EDGE + 1,
            2,
            Rgb([1, 2, 3]),
        );
        write_png(&src, &wide);
        let err =
            edit_file_to_output(&tmp.0, &src, &json!({"rotate": 90, "fit_a4": false})).unwrap_err();
        assert!(err.contains("大きすぎ"), "{err}");
    }

    #[test]
    fn reattached_pdf_pages_are_not_duplicated_after_the_original_is_gone() {
        let tmp = Tmp::new();
        let state = test_state(&tmp.0);
        let thread = state.db.create_llm_thread("再添付", false).unwrap();
        let original = tmp.0.join("二頁.pdf");
        let page_a = encode_jpeg(&marker_page(40, 30)).unwrap();
        let page_b = encode_jpeg(&marker_page(36, 28)).unwrap();
        fs::write(
            &original,
            write_pdf_from_jpegs(&[page_a.clone(), page_b.clone()]).unwrap(),
        )
        .unwrap();
        let path = original.to_str().unwrap();

        let attach = |suffix: &str| {
            let mut rows = Vec::new();
            for (page, jpeg) in [(1u32, page_a.as_slice()), (2, page_b.as_slice())] {
                let id = format!("p{page}-{suffix}");
                let rel = crate::llm::files::stored_relpath(&thread.id, &id, "jpg");
                crate::llm::files::write_bytes_into_store(&tmp.0, &rel, jpeg).unwrap();
                let (row, _) = state
                    .db
                    .insert_llm_source_full(
                        &thread.id,
                        "attach",
                        path,
                        "二頁.pdf",
                        &format!("pdf-page:{page}"),
                        "",
                        "",
                        "file",
                        "image",
                        &rel,
                        "done",
                        Some(&id),
                    )
                    .unwrap();
                rows.push(row);
            }
            rows
        };

        let first = attach("a");
        let user = state
            .db
            .insert_llm_message(&thread.id, "user", "見て")
            .unwrap();
        let assistant = state
            .db
            .insert_llm_message(&thread.id, "assistant", "見ました")
            .unwrap();
        let consumed: Vec<(String, i64)> = first
            .iter()
            .map(|row| (row.id.clone(), row.cite_no))
            .collect();
        state
            .db
            .consume_llm_sources(&consumed, &user.id, &assistant.id)
            .unwrap();
        let second = attach("b");
        fs::remove_file(&original).unwrap();

        let result = edit_from_tool(
            &state,
            &thread.id,
            &json!({
                "cite_no": second[0].cite_no,
                "rotate": 180,
                "format": "pdf",
                "fit_a4": false
            }),
        )
        .unwrap();
        let saved = result.saved.expect("saved");
        let pages = extract_image_pdf_pages(&output_dir(&tmp.0).join(&saved.name)).unwrap();
        assert_eq!(pages.len(), 2, "{}", pages.len());
        assert!(
            result.message.contains("処理ページ: 2"),
            "{}",
            result.message
        );
    }

    #[test]
    fn a_candidate_scan_does_not_compete_with_the_attached_one() {
        let tmp = Tmp::new();
        let state = test_state(&tmp.0);
        let thread = state.db.create_llm_thread("候補", false).unwrap();
        let jpeg = encode_jpeg(&marker_page(40, 30)).unwrap();
        let pdf = write_pdf_from_jpegs(std::slice::from_ref(&jpeg)).unwrap();

        let cases = tmp.0.join("cases");
        fs::create_dir_all(&cases).unwrap();
        let old = cases.join("旧.pdf");
        fs::write(&old, &pdf).unwrap();
        let folder = state.db.add_folder(cases.to_str().unwrap(), "").unwrap();
        state
            .db
            .upsert_file(folder.id, old.to_str().unwrap(), "pdf", 1, 1, "h")
            .unwrap();
        let (found, _) = state
            .db
            .insert_llm_source(
                &thread.id,
                "tool",
                old.to_str().unwrap(),
                "旧.pdf（OCR 1ページ目）",
                "p1",
                "本文",
                "旧",
            )
            .unwrap();

        let new = tmp.0.join("新.pdf");
        fs::write(&new, &pdf).unwrap();
        let rel = crate::llm::files::stored_relpath(&thread.id, "new-p1", "jpg");
        crate::llm::files::write_bytes_into_store(&tmp.0, &rel, &jpeg).unwrap();
        state
            .db
            .insert_llm_source_full(
                &thread.id,
                "attach",
                new.to_str().unwrap(),
                "新.pdf",
                "pdf-page:1",
                "",
                "",
                "file",
                "image",
                &rel,
                "done",
                Some("new-p1"),
            )
            .unwrap();

        let args = json!({"rotate": 180, "format": "pdf", "fit_a4": false});
        let both = state.db.list_llm_sources(&thread.id).unwrap();
        let ambiguous = resolve_tool_path(&state, &both, &args).unwrap_err();
        assert!(ambiguous.contains("スキャンが複数あります"), "{ambiguous}");

        let answer = state
            .db
            .insert_llm_message(&thread.id, "assistant", "引用の無い回答")
            .unwrap();
        state
            .db
            .keep_llm_source_candidates(std::slice::from_ref(&found.id), &answer.id)
            .unwrap();
        let sources = state.db.list_llm_sources(&thread.id).unwrap();
        assert!(sources.iter().any(|row| row.is_candidate()));

        assert_eq!(
            resolve_tool_path(&state, &sources, &args).unwrap(),
            Some(new.clone())
        );
        let by_cite = json!({"cite_no": found.cite_no, "rotate": 180});
        for err in [
            resolve_tool_path(&state, &sources, &by_cite).unwrap_err(),
            edit_from_tool(&state, &thread.id, &by_cite).unwrap_err(),
        ] {
            assert!(err.contains("この会話にありません"), "{err}");
        }
        let by_name = resolve_tool_path(&state, &sources, &json!({"filename": "旧.pdf"}));
        assert!(by_name.is_err(), "{by_name:?}");
        let result = edit_from_tool(&state, &thread.id, &args).unwrap();
        let saved = result.saved.expect("saved");
        assert!(saved.name.starts_with('新'), "{}", saved.name);
    }

    fn content_bounds(image: &RgbImage) -> (u32, u32, u32, u32) {
        let mut min_x = image.width();
        let mut min_y = image.height();
        let mut max_x = 0;
        let mut max_y = 0;
        for y in 0..image.height() {
            for x in 0..image.width() {
                let pixel = image.get_pixel(x, y);
                if pixel[0] < 250 || pixel[1] < 250 || pixel[2] < 250 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        (min_x, min_y, max_x, max_y)
    }

    fn jpeg_with_orientation(jpeg: &[u8], orientation: u8) -> Vec<u8> {
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend_from_slice(&[
            b'I',
            b'I',
            42,
            0,
            8,
            0,
            0,
            0, // TIFF header, IFD at 8
            1,
            0, // one entry
            0x12,
            0x01, // Orientation
            3,
            0, // SHORT
            1,
            0,
            0,
            0, // count
            orientation,
            0,
            0,
            0, // value
            0,
            0,
            0,
            0, // next IFD
        ]);
        let len = (payload.len() + 2) as u16;
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1, (len >> 8) as u8, (len & 0xFF) as u8];
        out.extend_from_slice(&payload);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    fn test_state(dir: &Path) -> crate::state::AppState {
        let db = std::sync::Arc::new(crate::db::Db::open(&dir.join("argos.db")).unwrap());
        let settings = crate::db::Settings::default();
        let backend = std::sync::Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open(&dir.join("index"))
                .unwrap()
                .backend,
        );
        let mail_backend = std::sync::Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open_mail(&dir.join("index-mail"))
                .unwrap()
                .backend,
        );
        let indexer =
            std::sync::Arc::new(crate::indexer::Indexer::new(db.clone(), backend.clone()));
        let mail = crate::mail::MailStaHandle::start(db.clone(), mail_backend.clone()).unwrap();
        let statute = std::sync::Arc::new(
            crate::statute::StatuteService::open_offline(dir).expect("statute"),
        );
        let chatwork = crate::chatwork::ChatworkHandle::new(db.clone(), mail_backend.clone(), dir);
        crate::state::AppState {
            db,
            settings: std::sync::Arc::new(parking_lot::RwLock::new(settings)),
            data_dir: dir.to_path_buf(),
            backend,
            mail_backend,
            indexer,
            remote_server: crate::remote_server::RemoteServerHandle::new(),
            watcher: parking_lot::RwLock::new(None),
            user_dict: std::sync::Arc::new(parking_lot::RwLock::new(
                crate::search::UserDictMatcher::from_words(std::iter::empty::<String>()),
            )),
            mail,
            chatwork,
            statute,
            calendar_sync: parking_lot::Mutex::new(()),
            llm_job: parking_lot::RwLock::new(None),
            preview_target: parking_lot::RwLock::new(None),
            routines: crate::routines::Runtime::new(),
            chat_unread: crate::chat::ChatUnread::new(),
        }
    }

    fn ink_width(image: &RgbImage) -> u32 {
        let mut min_x = image.width();
        let mut max_x = 0;
        for y in 0..image.height() {
            for x in 0..image.width() {
                let pixel = image.get_pixel(x, y);
                if pixel[0] < 250 || pixel[1] < 250 || pixel[2] < 250 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        max_x.saturating_sub(min_x).saturating_add(1)
    }

    fn write_pdf_from_jpegs(pages: &[Vec<u8>]) -> Result<Vec<u8>, String> {
        let images: Result<Vec<RgbImage>, String> =
            pages.iter().map(|jpeg| decode_rgb(jpeg)).collect();
        write_pdf(&images?, false)
    }
}
