//! Crop, rotate, and deskew a page before it is sent to the vision model.
//!
//! A quadrant is cut from the original pixels (or from a PDF region rendered
//! at [`LOOK_SEND_MAX_EDGE`]), then shrunk only if it is still larger than that
//! cap. A small source is not enlarged.

use image::imageops::FilterType;
use image::{ExtendedColorType, GenericImageView, Rgb, RgbImage};
use serde_json::Value;

/// Long edge of a zoomed region, a rotated page, or a deskewed page sent to the model.
pub const LOOK_SEND_MAX_EDGE: u32 = 1600;
/// JPEG byte cap for an image this module encodes. The untouched full page is not recompressed.
pub const LOOK_MAX_JPEG_BYTES: usize = 1_200_000;

const DESKEW_MAX_DEG: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PageRegion {
    #[default]
    Page,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LookView {
    pub region: PageRegion,
    pub rotate: u16,
    pub deskew: bool,
}

impl Default for LookView {
    fn default() -> Self {
        Self {
            region: PageRegion::Page,
            rotate: 0,
            deskew: false,
        }
    }
}

impl LookView {
    /// Whole page, no rotation, no deskew. Callers keep the original bytes.
    pub fn is_plain(self) -> bool {
        self.region == PageRegion::Page && self.rotate == 0 && !self.deskew
    }
}

pub fn parse_look_view(args: &Value) -> Result<LookView, String> {
    let region = match args.get("region").and_then(|value| value.as_str()) {
        None => PageRegion::Page,
        Some(raw) => parse_region(raw).ok_or_else(|| {
            "region は page、top-left、top-right、bottom-left、bottom-right です。".to_string()
        })?,
    };
    let rotate = match args.get("rotate") {
        None => 0,
        Some(value) => {
            let degrees = json_i64(Some(value))
                .ok_or_else(|| "rotate は 0、90、180、270 です。".to_string())?;
            match degrees {
                0 | 360 => 0,
                90 | -270 => 90,
                180 | -180 => 180,
                270 | -90 => 270,
                _ => return Err("rotate は 0、90、180、270 です。".into()),
            }
        }
    };
    let deskew = match args.get("deskew") {
        None => false,
        Some(value) => {
            json_bool(value).ok_or_else(|| "deskew は true か false です。".to_string())?
        }
    };
    Ok(LookView {
        region,
        rotate,
        deskew,
    })
}

fn parse_region(raw: &str) -> Option<PageRegion> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "page" | "full" | "whole" | "all" | "全体" => Some(PageRegion::Page),
        "top-left" | "top_left" | "topleft" | "tl" | "左上" => Some(PageRegion::TopLeft),
        "top-right" | "top_right" | "topright" | "tr" | "右上" => Some(PageRegion::TopRight),
        "bottom-left" | "bottom_left" | "bottomleft" | "bl" | "左下" => {
            Some(PageRegion::BottomLeft)
        }
        "bottom-right" | "bottom_right" | "bottomright" | "br" | "右下" => {
            Some(PageRegion::BottomRight)
        }
        _ => None,
    }
}

pub fn look_view_note(view: &LookView) -> String {
    let mut parts = Vec::new();
    match view.region {
        PageRegion::Page => {}
        PageRegion::TopLeft => parts.push("左上"),
        PageRegion::TopRight => parts.push("右上"),
        PageRegion::BottomLeft => parts.push("左下"),
        PageRegion::BottomRight => parts.push("右下"),
    }
    match view.rotate {
        90 => parts.push("右90度"),
        180 => parts.push("180度"),
        270 => parts.push("右270度"),
        _ => {}
    }
    if view.deskew {
        parts.push("傾き補正");
    }
    parts.join("・")
}

/// `(x, y, width, height)` in original pixels. The right and bottom edges keep
/// the leftover pixel so the four quadrants cover the page.
pub fn region_pixels(width: u32, height: u32, region: PageRegion) -> (u32, u32, u32, u32) {
    let width = width.max(1);
    let height = height.max(1);
    let left = width / 2;
    let top = height / 2;
    let (x, w) = match region {
        PageRegion::Page => (0, width),
        PageRegion::TopLeft | PageRegion::BottomLeft => {
            if left == 0 {
                (0, width)
            } else {
                (0, left)
            }
        }
        PageRegion::TopRight | PageRegion::BottomRight => {
            if left == 0 {
                (0, width)
            } else {
                (left, width - left)
            }
        }
    };
    let (y, h) = match region {
        PageRegion::Page => (0, height),
        PageRegion::TopLeft | PageRegion::TopRight => {
            if top == 0 {
                (0, height)
            } else {
                (0, top)
            }
        }
        PageRegion::BottomLeft | PageRegion::BottomRight => {
            if top == 0 {
                (0, height)
            } else {
                (top, height - top)
            }
        }
    };
    (x, y, w.max(1), h.max(1))
}

/// Source rectangle in PDF page units (origin at the top left).
pub fn source_rect(page_w: f32, page_h: f32, region: PageRegion) -> (f32, f32, f32, f32) {
    let (fx, fy, fw, fh) = match region {
        PageRegion::Page => (0.0, 0.0, 1.0, 1.0),
        PageRegion::TopLeft => (0.0, 0.0, 0.5, 0.5),
        PageRegion::TopRight => (0.5, 0.0, 0.5, 0.5),
        PageRegion::BottomLeft => (0.0, 0.5, 0.5, 0.5),
        PageRegion::BottomRight => (0.5, 0.5, 0.5, 0.5),
    };
    (
        page_w * fx,
        page_h * fy,
        (page_w * fw).max(0.1),
        (page_h * fh).max(0.1),
    )
}

/// Destination bitmap for a source rectangle. The long edge is `long_edge`.
/// Pixel count stays within `long_edge`², so a huge page cannot allocate a huge bitmap.
pub fn dest_long_edge(src_w: f32, src_h: f32, long_edge: f32) -> (u32, u32) {
    if !(src_w.is_finite() && src_h.is_finite())
        || src_w <= 0.0
        || src_h <= 0.0
        || !long_edge.is_finite()
        || long_edge < 1.0
    {
        return (1, 1);
    }
    let long = src_w.max(src_h);
    let scale = long_edge / long;
    let mut w = (src_w * scale).round().max(1.0);
    let mut h = (src_h * scale).round().max(1.0);
    let got = w.max(h);
    if got > long_edge {
        let fit = long_edge / got;
        w = (w * fit).floor().max(1.0);
        h = (h * fit).floor().max(1.0);
    }
    let max_pixels = long_edge * long_edge;
    let pixels = w * h;
    if pixels > max_pixels {
        let fit = (max_pixels / pixels).sqrt();
        w = (w * fit).floor().max(1.0);
        h = (h * fit).floor().max(1.0);
    }
    (w as u32, h as u32)
}

fn needs_shrink(width: u32, height: u32, max_edge: u32) -> bool {
    let long = width.max(height);
    max_edge != 0 && long > max_edge && long != 0
}

fn shrink_long_edge(image: &impl GenericImageView<Pixel = Rgb<u8>>, max_edge: u32) -> RgbImage {
    let scale = max_edge as f32 / image.width().max(image.height()) as f32;
    let width = ((image.width() as f32) * scale).round().max(1.0) as u32;
    let height = ((image.height() as f32) * scale).round().max(1.0) as u32;
    image::imageops::resize(image, width, height, FilterType::Triangle)
}

/// Shrink so the long edge is at most `max_edge`. A buffer that already fits is returned as-is.
pub fn fit_long_edge(image: RgbImage, max_edge: u32) -> RgbImage {
    if needs_shrink(image.width(), image.height(), max_edge) {
        shrink_long_edge(&image, max_edge)
    } else {
        image
    }
}

/// Crop from `image` as-is, then shrink to [`LOOK_SEND_MAX_EDGE`]. Never upscales.
pub fn raster_for_look(image: &RgbImage, view: &LookView) -> RgbImage {
    let fitted = if view.region == PageRegion::Page {
        // The whole page is already one buffer. Resize that, instead of copying it first.
        if needs_shrink(image.width(), image.height(), LOOK_SEND_MAX_EDGE) {
            shrink_long_edge(image, LOOK_SEND_MAX_EDGE)
        } else {
            image.clone()
        }
    } else {
        let (x, y, w, h) = region_pixels(image.width(), image.height(), view.region);
        let cropped = image::imageops::crop_imm(image, x, y, w, h);
        if needs_shrink(cropped.width(), cropped.height(), LOOK_SEND_MAX_EDGE) {
            shrink_long_edge(&*cropped, LOOK_SEND_MAX_EDGE)
        } else {
            cropped.to_image()
        }
    };
    finish_look(fitted, view)
}

fn finish_look(fitted: RgbImage, view: &LookView) -> RgbImage {
    let turned = match view.rotate {
        90 => image::imageops::rotate90(&fitted),
        180 => image::imageops::rotate180(&fitted),
        270 => image::imageops::rotate270(&fitted),
        _ => fitted,
    };
    if !view.deskew {
        return fit_long_edge(turned, LOOK_SEND_MAX_EDGE);
    }
    let degrees = deskew_degrees(&turned);
    if degrees.abs() < 0.25 {
        return turned;
    }
    let straightened = rotate_expand(&turned, degrees);
    fit_long_edge(straightened, LOOK_SEND_MAX_EDGE)
}

pub fn encode_look(bytes: &[u8], view: &LookView) -> Result<Vec<u8>, String> {
    let image = decode_rgb_limited(bytes, view.region == PageRegion::Page)?;
    let image = if view.region == PageRegion::Page {
        finish_look(fit_long_edge(image, LOOK_SEND_MAX_EDGE), view)
    } else {
        raster_for_look(&image, view)
    };
    encode_jpeg_capped(&image)
}

/// Pixels above this are not decoded. 60 megapixels covers an A4 scan at 600 dpi
/// (about 35) and an A3 scan at 300 dpi (about 17).
pub const LOOK_DECODE_MAX_PIXELS: u64 = 60_000_000;
pub const LOOK_DECODE_MAX_EDGE: u32 = 16_000;
/// RGBA bytes of the pixel cap. A PNG of that size has to fit in one allocation.
const LOOK_DECODE_MAX_ALLOC: u64 = LOOK_DECODE_MAX_PIXELS * 4;

pub fn decode_too_large(width: u32, height: u32) -> Option<&'static str> {
    if image_exceeds_decode_limit(width, height) {
        Some(too_large_message(false))
    } else {
        None
    }
}

fn image_exceeds_decode_limit(width: u32, height: u32) -> bool {
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    width > LOOK_DECODE_MAX_EDGE || height > LOOK_DECODE_MAX_EDGE || pixels > LOOK_DECODE_MAX_PIXELS
}

/// A quadrant can say which range failed. A rotated or deskewed full page cannot.
fn too_large_message(whole_page: bool) -> &'static str {
    if whole_page {
        "画像が大きすぎます。元の解像度では用意できません。"
    } else {
        "画像が大きすぎます。この範囲は元の解像度では用意できません。"
    }
}

pub fn decode_rgb(bytes: &[u8]) -> Result<RgbImage, String> {
    decode_rgb_limited(bytes, false)
}

fn decode_rgb_limited(bytes: &[u8], whole_page: bool) -> Result<RgbImage, String> {
    let (width, height) = image_reader(bytes)?
        .into_dimensions()
        .map_err(|err| format!("画像を読めません（{err}）。"))?;
    if image_exceeds_decode_limit(width, height) {
        return Err(too_large_message(whole_page).into());
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(LOOK_DECODE_MAX_ALLOC);
    limits.max_image_width = Some(LOOK_DECODE_MAX_EDGE);
    limits.max_image_height = Some(LOOK_DECODE_MAX_EDGE);
    let mut reader = image_reader(bytes)?;
    reader.limits(limits);
    let decoded = (|| {
        let mut decoder = reader.into_decoder()?;
        let orientation = image::ImageDecoder::orientation(&mut decoder)
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut image = image::DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        Ok::<_, image::ImageError>(image)
    })();
    let image = decoded.map_err(|err| {
        if image_exceeds_decode_limit(width, height) {
            return too_large_message(whole_page).to_string();
        }
        let text = err.to_string();
        if text.contains("limit") || text.contains("dimension") {
            too_large_message(whole_page).to_string()
        } else {
            format!("画像を読めません（{text}）。")
        }
    })?;
    Ok(image.into_rgb8())
}

fn image_reader(bytes: &[u8]) -> Result<image::ImageReader<std::io::Cursor<&[u8]>>, String> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| format!("画像を読めません（{err}）。"))
}

/// Degrees to rotate the image counter-clockwise (image y grows downward) so
/// slightly tilted text lines become horizontal. Zero when the page is already
/// straight, or the tilt is larger than a small skew.
pub fn deskew_degrees(image: &RgbImage) -> f32 {
    deskew_degrees_upto(image, DESKEW_MAX_DEG)
}

/// Same estimate as [`deskew_degrees`], with a caller-chosen search range.
/// Scan editing uses a wider range than the vision look.
pub fn deskew_degrees_upto(image: &RgbImage, max_deg: f32) -> f32 {
    let max_deg = if max_deg.is_finite() {
        max_deg.abs().clamp(0.5, 15.0)
    } else {
        DESKEW_MAX_DEG
    };
    if image.width() < 24 || image.height() < 24 {
        return 0.0;
    }
    let reduced = if needs_shrink(image.width(), image.height(), 480) {
        Some(shrink_long_edge(image, 480))
    } else {
        None
    };
    let small = reduced.as_ref().unwrap_or(image);
    let ink = ink_points(&small);
    if ink.len() < 40 {
        return 0.0;
    }
    let width = small.width() as f32;
    let height = small.height() as f32;
    let score0 = projection_score(&ink, width, height, 0.0);
    let mut best = 0.0f32;
    let mut best_score = score0;
    let mut degrees = -max_deg;
    while degrees <= max_deg + 0.001 {
        let score = projection_score(&ink, width, height, degrees);
        if score > best_score {
            best_score = score;
            best = degrees;
        }
        degrees += 0.5;
    }
    let center = best;
    degrees = center - 0.5;
    while degrees <= center + 0.5 + 0.001 {
        let score = projection_score(&ink, width, height, degrees);
        if score > best_score {
            best_score = score;
            best = degrees;
        }
        degrees += 0.1;
    }
    if best.abs() < 0.3 || best_score < score0 * 1.08 {
        return 0.0;
    }
    best
}

fn ink_points(image: &RgbImage) -> Vec<(f32, f32)> {
    let mut points = Vec::new();
    for (x, y, pixel) in image.enumerate_pixels() {
        let luma = (pixel[0] as u32 * 3 + pixel[1] as u32 * 4 + pixel[2] as u32) / 8;
        if luma < 160 {
            points.push((x as f32, y as f32));
        }
    }
    points
}

fn projection_score(ink: &[(f32, f32)], width: f32, height: f32, degrees: f32) -> f32 {
    let radians = degrees.to_radians();
    let (sin, cos) = radians.sin_cos();
    let cx = (width - 1.0) / 2.0;
    let cy = (height - 1.0) / 2.0;
    let bins = 96usize;
    let mut hist = [0f32; 96];
    for &(x, y) in ink {
        let dx = x - cx;
        let dy = y - cy;
        let yr = -dx * sin + dy * cos + cy;
        let t = yr / height;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        hist[(t * bins as f32) as usize] += 1.0;
    }
    let mean = hist.iter().sum::<f32>() / bins as f32;
    hist.iter()
        .map(|value| {
            let delta = value - mean;
            delta * delta
        })
        .sum::<f32>()
        / bins as f32
}

/// Rotate counter-clockwise by `degrees` in image coordinates (y grows down).
/// The canvas grows to keep the corners, and the outside is white.
pub fn rotate_expand(image: &RgbImage, degrees: f32) -> RgbImage {
    if !degrees.is_finite() || degrees.abs() < 0.05 {
        return image.clone();
    }
    let radians = degrees.to_radians();
    let (sin, cos) = radians.sin_cos();
    let width = image.width() as f32;
    let height = image.height() as f32;
    let cx = (width - 1.0) / 2.0;
    let cy = (height - 1.0) / 2.0;
    let corners = [
        (-cx, -cy),
        (width - 1.0 - cx, -cy),
        (-cx, height - 1.0 - cy),
        (width - 1.0 - cx, height - 1.0 - cy),
    ];
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for (x, y) in corners {
        let xr = x * cos + y * sin;
        let yr = -x * sin + y * cos;
        min_x = min_x.min(xr);
        min_y = min_y.min(yr);
        max_x = max_x.max(xr);
        max_y = max_y.max(yr);
    }
    let out_w =
        ((max_x - min_x).round().max(1.0) as u32).min(image.width().saturating_mul(2).max(1));
    let out_h =
        ((max_y - min_y).round().max(1.0) as u32).min(image.height().saturating_mul(2).max(1));
    let mut out = RgbImage::from_pixel(out_w, out_h, Rgb([255, 255, 255]));
    let ocx = (out_w as f32 - 1.0) / 2.0;
    let ocy = (out_h as f32 - 1.0) / 2.0;
    for y in 0..out_h {
        for x in 0..out_w {
            let dx = x as f32 - ocx;
            let dy = y as f32 - ocy;
            let src_x = dx * cos - dy * sin + cx;
            let src_y = dx * sin + dy * cos + cy;
            out.put_pixel(x, y, sample_bilinear(image, src_x, src_y));
        }
    }
    out
}

fn sample_bilinear(image: &RgbImage, x: f32, y: f32) -> Rgb<u8> {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;
    let mut acc = [0f32; 3];
    for dy in 0..2 {
        for dx in 0..2 {
            let xi = x0 + dx;
            let yi = y0 + dy;
            let weight =
                (if dx == 0 { 1.0 - tx } else { tx }) * (if dy == 0 { 1.0 - ty } else { ty });
            let pixel =
                if xi < 0 || yi < 0 || xi >= image.width() as i32 || yi >= image.height() as i32 {
                    Rgb([255, 255, 255])
                } else {
                    *image.get_pixel(xi as u32, yi as u32)
                };
            for channel in 0..3 {
                acc[channel] += pixel[channel] as f32 * weight;
            }
        }
    }
    Rgb([
        acc[0].round().clamp(0.0, 255.0) as u8,
        acc[1].round().clamp(0.0, 255.0) as u8,
        acc[2].round().clamp(0.0, 255.0) as u8,
    ])
}

pub fn encode_jpeg_capped(image: &RgbImage) -> Result<Vec<u8>, String> {
    let mut owned: Option<RgbImage> = None;
    loop {
        let current = owned.as_ref().unwrap_or(image);
        let mut last = Vec::new();
        for quality in [82u8, 70, 58] {
            last = encode_jpeg(current, quality)?;
            if last.len() <= LOOK_MAX_JPEG_BYTES {
                return Ok(last);
            }
        }
        let long = current.width().max(current.height());
        let next = ((long as f32) * 0.8).round() as u32;
        if next < 64 || next >= long {
            return Ok(last);
        }
        owned = Some(shrink_long_edge(current, next));
    }
}

fn encode_jpeg(image: &RgbImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    encoder
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|err| format!("画像を用意できません（{err}）。"))?;
    Ok(buf)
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
        if number.is_finite() && number.fract() == 0.0 && number.abs() < i64::MAX as f64 {
            return Some(number as i64);
        }
    }
    value
        .as_str()
        .and_then(|text| text.trim().parse::<i64>().ok())
}

fn json_bool(value: &Value) -> Option<bool> {
    if let Some(flag) = value.as_bool() {
        return Some(flag);
    }
    if let Some(number) = value.as_i64() {
        return Some(number != 0);
    }
    match value.as_str().map(str::trim) {
        Some("true" | "1" | "yes") => Some(true),
        Some("false" | "0" | "no" | "") => Some(false),
        _ => None,
    }
}

/// Resize and JPEG cost of a portrait page at the old 1600 edge and at `long_edge`.
/// Returned text is for the change notes. It is not a pass/fail speed gate.
pub fn measure_resize_cost(long_edge: u32) -> String {
    let src_h = 3100u32;
    let src_w = 2200u32;
    let src = RgbImage::from_fn(src_w, src_h, |x, y| {
        if y % 37 < 3 {
            Rgb([20, 20, 20])
        } else {
            Rgb([(x % 32) as u8, 245, 245])
        }
    });
    let time_edge = |edge: u32| -> (std::time::Duration, u32, usize) {
        let start = std::time::Instant::now();
        let fitted = shrink_long_edge(&src, edge);
        let jpeg = encode_jpeg(&fitted, 82).unwrap_or_default();
        (
            start.elapsed(),
            fitted.width().max(fitted.height()),
            jpeg.len(),
        )
    };
    let (old_time, old_edge, old_bytes) = time_edge(1600);
    let (new_time, new_edge, new_bytes) = time_edge(long_edge);
    let ratio = new_time.as_secs_f64() / old_time.as_secs_f64().max(0.000_001);
    format!(
        "resize+jpeg {src_w}x{src_h} -> 1600 took {:.1} ms ({old_edge}px, {old_bytes} bytes); -> {long_edge} took {:.1} ms ({new_edge}px, {new_bytes} bytes); ratio {ratio:.2}",
        old_time.as_secs_f64() * 1000.0,
        new_time.as_secs_f64() * 1000.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view_region(region: PageRegion) -> LookView {
        LookView {
            region,
            ..LookView::default()
        }
    }

    #[test]
    fn arguments_default_to_the_whole_page_and_reject_unknown_values() {
        let plain = parse_look_view(&json!({"focus": "続柄"})).unwrap();
        assert!(plain.is_plain());
        assert!(look_view_note(&plain).is_empty());
        let zoom = parse_look_view(&json!({
            "region": "top-left",
            "rotate": "90",
            "deskew": true
        }))
        .unwrap();
        assert_eq!(zoom.region, PageRegion::TopLeft);
        assert_eq!(zoom.rotate, 90);
        assert!(zoom.deskew);
        assert_eq!(look_view_note(&zoom), "左上・右90度・傾き補正");
        assert_eq!(
            parse_look_view(&json!({"region": "bottom_right", "rotate": 270}))
                .unwrap()
                .region,
            PageRegion::BottomRight
        );
        assert_eq!(
            parse_look_view(&json!({"region": "右上", "rotate": -90}))
                .unwrap()
                .rotate,
            270
        );
        assert!(parse_look_view(&json!({"region": "middle"})).is_err());
        assert!(parse_look_view(&json!({"rotate": 45})).is_err());
        assert!(parse_look_view(&json!({"deskew": "maybe"})).is_err());
    }

    #[test]
    fn quadrant_is_cropped_from_the_original_and_not_upscaled() {
        let mut image = RgbImage::from_pixel(200, 100, Rgb([255, 255, 255]));
        image.put_pixel(150, 10, Rgb([9, 8, 7]));
        image.put_pixel(10, 80, Rgb([1, 2, 3]));
        let top_right = raster_for_look(&image, &view_region(PageRegion::TopRight));
        assert_eq!(top_right.dimensions(), (100, 50));
        assert_eq!(*top_right.get_pixel(50, 10), Rgb([9, 8, 7]));
        let bottom_left = raster_for_look(&image, &view_region(PageRegion::BottomLeft));
        assert_eq!(bottom_left.dimensions(), (100, 50));
        assert_eq!(*bottom_left.get_pixel(10, 30), Rgb([1, 2, 3]));

        let small = RgbImage::from_pixel(80, 80, Rgb([4, 5, 6]));
        let quadrant = raster_for_look(&small, &view_region(PageRegion::TopLeft));
        assert_eq!(
            quadrant.dimensions(),
            (40, 40),
            "a small crop is not enlarged"
        );

        let large = RgbImage::from_pixel(4000, 2000, Rgb([7, 7, 7]));
        let fitted = raster_for_look(&large, &view_region(PageRegion::TopLeft));
        assert_eq!(fitted.dimensions(), (1600, 800));
        assert!(fitted.width().max(fitted.height()) <= LOOK_SEND_MAX_EDGE);
    }

    #[test]
    fn quarter_turns_move_a_corner_clockwise() {
        let mut image = RgbImage::from_pixel(4, 2, Rgb([0, 0, 0]));
        image.put_pixel(0, 0, Rgb([1, 0, 0]));
        image.put_pixel(3, 0, Rgb([0, 255, 0]));
        let turned = raster_for_look(
            &image,
            &LookView {
                rotate: 90,
                ..LookView::default()
            },
        );
        assert_eq!(turned.dimensions(), (2, 4));
        assert_eq!(*turned.get_pixel(1, 0), Rgb([1, 0, 0]));
        assert_eq!(*turned.get_pixel(1, 3), Rgb([0, 255, 0]));
        let flipped = raster_for_look(
            &image,
            &LookView {
                rotate: 180,
                ..LookView::default()
            },
        );
        assert_eq!(flipped.dimensions(), (4, 2));
        assert_eq!(*flipped.get_pixel(3, 1), Rgb([1, 0, 0]));
        let back = raster_for_look(
            &image,
            &LookView {
                rotate: 270,
                ..LookView::default()
            },
        );
        assert_eq!(back.dimensions(), (2, 4));
        assert_eq!(*back.get_pixel(0, 3), Rgb([1, 0, 0]));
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

    #[test]
    fn deskew_straightens_a_small_tilt_and_leaves_a_level_page() {
        let level = ruled_page();
        assert!(
            deskew_degrees(&level).abs() < 0.5,
            "{}",
            deskew_degrees(&level)
        );
        let tilted = rotate_expand(&level, 4.0);
        let correction = deskew_degrees(&tilted);
        assert!(
            (correction + 4.0).abs() < 1.0,
            "correction {correction} for a +4 degree tilt"
        );
        let looked = raster_for_look(
            &level,
            &LookView {
                deskew: true,
                ..LookView::default()
            },
        );
        assert_eq!(looked.dimensions(), level.dimensions());
        assert_eq!(
            looked.as_raw(),
            level.as_raw(),
            "a level page is not rewritten"
        );
    }

    #[test]
    fn whole_page_rotate_and_quadrant_keep_the_source_pixels() {
        let mut page = RgbImage::from_fn(48, 32, |x, y| Rgb([(x * 3) as u8, (y * 5) as u8, 80]));
        page.put_pixel(36, 6, Rgb([9, 8, 7]));
        page.put_pixel(6, 24, Rgb([1, 2, 3]));

        let turned = raster_for_look(
            &page,
            &LookView {
                rotate: 90,
                ..LookView::default()
            },
        );
        assert_eq!(turned.as_raw(), image::imageops::rotate90(&page).as_raw());
        let half = raster_for_look(
            &page,
            &LookView {
                rotate: 180,
                ..LookView::default()
            },
        );
        assert_eq!(half.as_raw(), image::imageops::rotate180(&page).as_raw());

        let quadrant = raster_for_look(&page, &view_region(PageRegion::TopRight));
        let (x, y, w, h) = region_pixels(page.width(), page.height(), PageRegion::TopRight);
        let expected = image::imageops::crop_imm(&page, x, y, w, h).to_image();
        assert_eq!(quadrant.as_raw(), expected.as_raw());
        assert_eq!(*quadrant.get_pixel(36 - x, 6 - y), Rgb([9, 8, 7]));

        let wide = RgbImage::from_fn(1800, 900, |x, y| {
            Rgb([(x % 200) as u8, (y % 150) as u8, 20])
        });
        let fitted = raster_for_look(&wide, &LookView::default());
        let expected = image::imageops::resize(&wide, 1600, 800, FilterType::Triangle);
        assert_eq!(fitted.dimensions(), (1600, 800));
        assert_eq!(fitted.as_raw(), expected.as_raw());
    }

    #[test]
    fn encoded_look_is_a_jpeg_under_the_byte_cap() {
        let image = RgbImage::from_fn(32, 24, |x, y| Rgb([x as u8, y as u8, 200]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let jpeg = encode_look(
            &bytes,
            &LookView {
                region: PageRegion::BottomRight,
                rotate: 180,
                deskew: false,
            },
        )
        .unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        assert!(jpeg.len() <= LOOK_MAX_JPEG_BYTES);
        let decoded = decode_rgb(&jpeg).unwrap();
        assert_eq!(decoded.dimensions(), (16, 12));
    }

    #[test]
    #[ignore = "debug timing note for the OCR long edge; not a pass/fail gate"]
    fn resize_cost_note_mentions_both_edges() {
        let note = measure_resize_cost(2560);
        assert!(note.contains("1600"), "{note}");
        assert!(note.contains("2560"), "{note}");
        eprintln!("{note}");
    }

    #[test]
    fn a_huge_page_stays_inside_the_long_edge_budget() {
        let (w, h) = dest_long_edge(20_000.0, 40_000.0, 2560.0);
        assert!(w.max(h) <= 2560, "{w}x{h}");
        assert!(w as u64 * h as u64 <= 2560 * 2560);
        let (sx, sy, sw, sh) = source_rect(595.0, 842.0, PageRegion::BottomRight);
        assert!((sx - 595.0 / 2.0).abs() < 0.01);
        assert!((sy - 842.0 / 2.0).abs() < 0.01);
        assert!((sw - 595.0 / 2.0).abs() < 0.01 && (sh - 842.0 / 2.0).abs() < 0.01);
        let (zw, zh) = dest_long_edge(sw, sh, LOOK_SEND_MAX_EDGE as f32);
        assert_eq!(zw.max(zh), LOOK_SEND_MAX_EDGE);
    }

    #[test]
    fn a_huge_image_is_refused_before_it_is_decoded() {
        assert!(decode_too_large(100, 80).is_none());
        // A4 at 600 dpi is about 4961×7016, just under 35 megapixels.
        assert!(decode_too_large(4961, 7016).is_none());
        // A3 at 300 dpi is about 3508×4961.
        assert!(decode_too_large(3508, 4961).is_none());
        let message = decode_too_large(20_000, 20_000).unwrap();
        assert!(message.contains("大きすぎ"), "{message}");
        assert!(message.contains("この範囲は"), "{message}");
        let page = too_large_message(true);
        assert!(page.contains("大きすぎ"), "{page}");
        assert!(!page.contains("この範囲は"), "{page}");
        let wide = RgbImage::from_pixel(8, 8, Rgb([10, 20, 30]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(wide)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let decoded = decode_rgb(&png).unwrap();
        assert_eq!(decoded.dimensions(), (8, 8));
        assert!(encode_look(
            &png,
            &LookView {
                region: PageRegion::TopLeft,
                ..LookView::default()
            },
        )
        .is_ok());
    }

    #[test]
    fn encode_look_applies_jpeg_exif_orientation_6() {
        let image = RgbImage::from_pixel(80, 40, Rgb([255, 255, 255]));
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode(image.as_raw(), 80, 40, ExtendedColorType::Rgb8)
            .unwrap();
        let oriented = jpeg_with_orientation(&jpeg, 6);
        let decoded = decode_rgb(&oriented).unwrap();
        assert_eq!(decoded.dimensions(), (40, 80));
        let looked = encode_look(&oriented, &LookView::default()).unwrap();
        let shown = decode_rgb(&looked).unwrap();
        assert_eq!(shown.dimensions(), (40, 80));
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
            0,
            1,
            0,
            0x12,
            0x01,
            3,
            0,
            1,
            0,
            0,
            0,
            orientation,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ]);
        let len = (payload.len() + 2) as u16;
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1, (len >> 8) as u8, (len & 0xFF) as u8];
        out.extend_from_slice(&payload);
        out.extend_from_slice(&jpeg[2..]);
        out
    }
}
