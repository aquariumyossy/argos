//! Image scaling and CTC decode shared by PP-OCRv6. No model weights.

use image::imageops::FilterType;
use image::RgbImage;

pub const DET_LIMIT_SIDE: f32 = 736.0;
pub const DET_MAX_SIDE: f32 = 4000.0;
pub const REC_HEIGHT: u32 = 48;
pub const REC_MIN_WIDTH: u32 = 160;
pub const REC_MAX_WIDTH: u32 = 3200;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetSize {
    pub width: u32,
    pub height: u32,
    pub ratio_w: f32,
    pub ratio_h: f32,
}

/// PP-OCRv6 det `DetResizeForTest` with an empty config: min side 736, multiple of 32.
pub fn det_resize(width: u32, height: u32) -> DetSize {
    let src_w = width.max(1) as f32;
    let src_h = height.max(1) as f32;
    let mut ratio = 1.0f32;
    if src_w.min(src_h) < DET_LIMIT_SIDE {
        ratio = DET_LIMIT_SIDE / src_w.min(src_h);
    }
    let mut resize_w = (src_w * ratio).round();
    let mut resize_h = (src_h * ratio).round();
    resize_w = ((resize_w / 32.0).round() * 32.0).max(32.0);
    resize_h = ((resize_h / 32.0).round() * 32.0).max(32.0);
    let long = resize_w.max(resize_h);
    if long > DET_MAX_SIDE {
        let scale = DET_MAX_SIDE / long;
        resize_w = ((resize_w * scale / 32.0).floor() * 32.0).max(32.0);
        resize_h = ((resize_h * scale / 32.0).floor() * 32.0).max(32.0);
    }
    DetSize {
        width: resize_w as u32,
        height: resize_h as u32,
        ratio_w: resize_w / src_w,
        ratio_h: resize_h / src_h,
    }
}

pub fn det_input(image: &RgbImage, size: DetSize) -> Vec<f32> {
    let resized = image::imageops::resize(image, size.width, size.height, FilterType::Triangle);
    let mean = [0.485f32, 0.456, 0.406];
    let std = [0.229f32, 0.224, 0.225];
    let plane = (size.height as usize) * (size.width as usize);
    let mut data = vec![0f32; plane * 3];
    for (index, pixel) in resized.pixels().enumerate() {
        // Official yml decodes BGR and applies these means in that channel order.
        let bgr = [pixel[2], pixel[1], pixel[0]];
        for channel in 0..3 {
            let value = bgr[channel] as f32 / 255.0;
            data[channel * plane + index] = (value - mean[channel]) / std[channel];
        }
    }
    data
}

/// Height 48, width padded to a multiple of 32 in `[160, 3200]`. Values are
/// `(pixel/255 - 0.5) / 0.5` in BGR, which is what `RecResizeImg` does.
pub fn rec_input(image: &RgbImage) -> (Vec<f32>, u32) {
    let src_h = image.height().max(1);
    let mut target_w =
        ((REC_HEIGHT as f32) * (image.width() as f32) / (src_h as f32)).ceil() as u32;
    target_w = target_w.clamp(1, REC_MAX_WIDTH);
    let resized = image::imageops::resize(image, target_w, REC_HEIGHT, FilterType::Triangle);
    let mut padded = target_w.max(REC_MIN_WIDTH);
    padded = padded.div_ceil(32) * 32;
    padded = padded.min(REC_MAX_WIDTH);
    let plane = (REC_HEIGHT as usize) * (padded as usize);
    let mut data = vec![0f32; plane * 3];
    for y in 0..REC_HEIGHT {
        for x in 0..resized.width().min(padded) {
            let pixel = resized.get_pixel(x, y);
            let bgr = [pixel[2], pixel[1], pixel[0]];
            for channel in 0..3 {
                let value = bgr[channel] as f32 / 255.0;
                let norm = (value - 0.5) / 0.5;
                data[channel * plane + (y as usize) * (padded as usize) + x as usize] = norm;
            }
        }
    }
    (data, padded)
}

pub fn crop_for_recognition(image: &RgbImage, x: u32, y: u32, w: u32, h: u32) -> RgbImage {
    let x = x.min(image.width().saturating_sub(1));
    let y = y.min(image.height().saturating_sub(1));
    let w = w.max(1).min(image.width() - x);
    let h = h.max(1).min(image.height() - y);
    let crop = image::imageops::crop_imm(image, x, y, w, h).to_image();
    if h > w.saturating_mul(6) / 5 {
        // 270° clockwise puts the top of a vertical column on the left.
        image::imageops::rotate270(&crop)
    } else {
        crop
    }
}

/// Greedy CTC. Class 0 is blank. Repeats are collapsed. `dict[i]` is class i+1.
pub fn ctc_decode(classes: &[usize], dict: &[String]) -> String {
    let mut out = String::new();
    let mut previous: Option<usize> = None;
    for &class in classes {
        if previous == Some(class) {
            continue;
        }
        previous = Some(class);
        if class == 0 {
            continue;
        }
        let index = class - 1;
        if index < dict.len() {
            out.push_str(&dict[index]);
        } else if index == dict.len() {
            out.push(' ');
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
pub struct RawBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub score: f32,
}

/// Threshold the detector map, keep boxes above `box_thresh`, expand them, and
/// map them back onto the original image.
pub fn boxes_from_map(
    map: &[f32],
    map_w: usize,
    map_h: usize,
    orig_w: u32,
    orig_h: u32,
    thresh: f32,
    box_thresh: f32,
    unclip_ratio: f32,
) -> Vec<RawBox> {
    if map_w == 0 || map_h == 0 || map.len() < map_w * map_h {
        return Vec::new();
    }
    let mut mask = vec![false; map_w * map_h];
    for (index, value) in map.iter().take(map_w * map_h).enumerate() {
        mask[index] = *value > thresh;
    }
    let mut boxes = Vec::new();
    let mut seen = vec![false; mask.len()];
    for start in 0..mask.len() {
        if !mask[start] || seen[start] {
            continue;
        }
        let mut stack = vec![start];
        seen[start] = true;
        let mut min_x = usize::MAX;
        let mut min_y = usize::MAX;
        let mut max_x = 0usize;
        let mut max_y = 0usize;
        let mut count = 0usize;
        let mut score_sum = 0f32;
        while let Some(index) = stack.pop() {
            let x = index % map_w;
            let y = index / map_w;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            count += 1;
            score_sum += map[index];
            for (dx, dy) in [(1isize, 0isize), (-1, 0), (0, 1), (0, -1)] {
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                if nx < 0 || ny < 0 || nx >= map_w as isize || ny >= map_h as isize {
                    continue;
                }
                let next = ny as usize * map_w + nx as usize;
                if mask[next] && !seen[next] {
                    seen[next] = true;
                    stack.push(next);
                }
            }
        }
        if count < 3 {
            continue;
        }
        let score = score_sum / count as f32;
        if score < box_thresh {
            continue;
        }
        let mut x0 = min_x as f32;
        let mut y0 = min_y as f32;
        let mut x1 = (max_x + 1) as f32;
        let mut y1 = (max_y + 1) as f32;
        let width = (x1 - x0).max(1.0);
        let height = (y1 - y0).max(1.0);
        let distance = (width * height * unclip_ratio) / (2.0 * (width + height));
        x0 -= distance;
        y0 -= distance;
        x1 += distance;
        y1 += distance;
        let scale_x = orig_w as f32 / map_w as f32;
        let scale_y = orig_h as f32 / map_h as f32;
        let ox = (x0 * scale_x).max(0.0);
        let oy = (y0 * scale_y).max(0.0);
        let ow = ((x1 * scale_x) - ox).max(1.0).min(orig_w as f32 - ox);
        let oh = ((y1 * scale_y) - oy).max(1.0).min(orig_h as f32 - oy);
        boxes.push(RawBox {
            x: ox,
            y: oy,
            w: ow,
            h: oh,
            score,
        });
        if boxes.len() >= 3000 {
            break;
        }
    }
    nms(&mut boxes);
    boxes
}

fn nms(boxes: &mut Vec<RawBox>) {
    boxes.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept = Vec::new();
    for box_ in boxes.drain(..) {
        if kept.iter().any(|other: &RawBox| iou(&box_, other) > 0.5) {
            continue;
        }
        kept.push(box_);
    }
    *boxes = kept;
}

fn iou(a: &RawBox, b: &RawBox) -> f32 {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    let inter = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    let union = a.w * a.h + b.w * b.h - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

pub fn rgb_from_bytes(bytes: &[u8]) -> Result<RgbImage, String> {
    let image = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| format!("画像を読めません（{err}）。"))?
        .decode()
        .map_err(|err| format!("画像を読めません（{err}）。"))?;
    Ok(image.to_rgb8())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn det_resize_is_a_multiple_of_32_and_ctc_collapses_repeats() {
        let size = det_resize(100, 50);
        assert_eq!(size.width % 32, 0);
        assert_eq!(size.height % 32, 0);
        assert!(size.height >= 736 || size.width >= 736);
        let dict = vec!["あ".into(), "い".into()];
        assert_eq!(ctc_decode(&[1, 1, 0, 2, 2], &dict), "あい");
        assert_eq!(ctc_decode(&[0, 0], &dict), "");
    }

    #[test]
    fn two_blobs_become_two_boxes() {
        let width = 20;
        let height = 10;
        let mut map = vec![0f32; width * height];
        for y in 1..4 {
            for x in 1..4 {
                map[y * width + x] = 0.9;
            }
        }
        for y in 1..4 {
            for x in 12..16 {
                map[y * width + x] = 0.8;
            }
        }
        let boxes = boxes_from_map(&map, width, height, 20, 10, 0.2, 0.45, 1.4);
        assert_eq!(boxes.len(), 2, "{boxes:?}");
        assert!(boxes[0].x < boxes[1].x || boxes[1].x < boxes[0].x);
    }
}
