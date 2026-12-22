//! Windows taskbar overlay for unread routine results. No-op off Windows.

use tauri::{AppHandle, Emitter, Manager};

#[cfg(any(target_os = "windows", test))]
use super::pending::badge_label;

const WINDOW_LABELS: &[&str] = &["main", "popup", "notes", "chat", "preview", "routines"];

pub fn sync_pending_badge(app: &AppHandle, count: u32) {
    #[cfg(target_os = "windows")]
    {
        windows_overlay::apply(app, count);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, count);
    }
}

pub fn emit_pending_changed(app: &AppHandle, count: u32) {
    let _ = app.emit("routine-pending-changed", count);
    sync_pending_badge(app, count);
}

pub fn refresh_from_db(app: &AppHandle) {
    let count = app
        .try_state::<std::sync::Arc<crate::state::AppState>>()
        .and_then(|state| state.db.pending_routine_count().ok())
        .unwrap_or(0);
    emit_pending_changed(app, count);
}

#[cfg(target_os = "windows")]
mod windows_overlay {
    use super::*;
    use tauri::image::Image;

    pub fn apply(app: &AppHandle, count: u32) {
        let icon = if count == 0 {
            None
        } else {
            overlay_image(&badge_label(count)).ok()
        };
        for label in WINDOW_LABELS {
            if let Some(window) = app.get_webview_window(label) {
                let _ = window.set_overlay_icon(icon.clone());
            }
        }
    }

    fn overlay_image(label: &str) -> Result<Image<'static>, String> {
        let png = badge_png(label)?;
        Image::from_bytes(&png).map_err(|e| e.to_string())
    }

    fn badge_png(label: &str) -> Result<Vec<u8>, String> {
        let size = 32u32;
        let mut img = image::RgbaImage::from_pixel(size, size, image::Rgba([0, 0, 0, 0]));
        let cx = 15.5f32;
        let cy = 15.5f32;
        let radius = 14.5f32;
        for y in 0..size {
            for x in 0..size {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx * dx + dy * dy <= radius * radius {
                    img.put_pixel(x, y, image::Rgba([196, 48, 43, 255]));
                }
            }
        }
        draw_label(&mut img, label);
        let mut bytes = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new(&mut bytes);
        image::ImageEncoder::write_image(
            encoder,
            img.as_raw(),
            size,
            size,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
        Ok(bytes)
    }

    fn draw_label(img: &mut image::RgbaImage, label: &str) {
        let glyphs: Vec<[u8; 7]> = label.chars().filter_map(glyph).collect();
        if glyphs.is_empty() {
            return;
        }
        let scale = if glyphs.len() > 1 { 2 } else { 3 };
        let glyph_w = 5 * scale;
        let gap = scale;
        let total_w = glyphs.len() as u32 * glyph_w + (glyphs.len() as u32 - 1) * gap;
        let total_h = 7 * scale;
        let origin_x = (32 - total_w) / 2;
        let origin_y = (32 - total_h) / 2;
        for (i, bits) in glyphs.iter().enumerate() {
            let ox = origin_x + i as u32 * (glyph_w + gap);
            blit_glyph(img, bits, ox, origin_y, scale);
        }
    }

    fn blit_glyph(img: &mut image::RgbaImage, bits: &[u8; 7], ox: u32, oy: u32, scale: u32) {
        for (row, mask) in bits.iter().enumerate() {
            for col in 0..5 {
                if mask & (1 << (4 - col)) != 0 {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let x = ox + col * scale + dx;
                            let y = oy + row as u32 * scale + dy;
                            if x < 32 && y < 32 {
                                img.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
                            }
                        }
                    }
                }
            }
        }
    }

    fn glyph(ch: char) -> Option<[u8; 7]> {
        Some(match ch {
            '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
            '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
            '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
            '3' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110],
            '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
            '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
            '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
            '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
            '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
            '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
            '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_sync_is_safe_to_describe_off_windows() {
        assert_eq!(badge_label(0), "");
        assert_eq!(badge_label(3), "3");
        let _ = WINDOW_LABELS;
    }
}
