//! Windows.Media.Ocr. No download. Japanese requires the OS language feature.

use super::layout::{boxes_json, layout_words, WordBox};
use super::preprocess::rgb_from_bytes;
use super::skip::skip_reason;

pub const JA_OCR_INSTALL: &str = "\
この PC には日本語の光学式文字認識が入っていません。Windows の標準 OCR は追加のダウンロードなしで使えますが、日本語の言語機能が必要です。\
入れ方: 「設定」→「時刻と言語」→「言語と地域」→「日本語」の「…」→「言語のオプション」→「光学式文字認識」をインストールします。\
日本語が一覧に無いときは、先に「言語の追加」で日本語を追加してから、同じ場所で光学式文字認識を入れます。";

#[derive(Debug, Clone)]
pub struct RecognizedPage {
    pub text: String,
    pub order: String,
    pub boxes_json: String,
    pub status: String,
    pub skip_reason: String,
}

pub fn skipped(reason: impl Into<String>) -> RecognizedPage {
    RecognizedPage {
        text: String::new(),
        order: String::new(),
        boxes_json: String::new(),
        status: "skipped".into(),
        skip_reason: reason.into(),
    }
}

pub fn from_words(words: Vec<WordBox>) -> RecognizedPage {
    let mut laid = layout_words(&words);
    for line in &mut laid.lines {
        line.text = super::kana::normalize_halfwidth_kana(&line.text);
    }
    laid.text = laid
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    RecognizedPage {
        text: laid.text.clone(),
        order: laid.order.as_str().into(),
        boxes_json: boxes_json(&laid),
        status: "ok".into(),
        skip_reason: String::new(),
    }
}

#[cfg(windows)]
pub fn japanese_ocr_ready() -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Media::Ocr::OcrEngine;

    ensure_mta();
    let tag = HSTRING::from("ja");
    let language =
        Language::CreateLanguage(&tag).map_err(|err| format!("言語を確認できません（{err}）。"))?;
    let supported = OcrEngine::IsLanguageSupported(&language)
        .map_err(|err| format!("日本語の文字認識を確認できません（{err}）。"))?;
    if supported {
        Ok(())
    } else {
        Err(JA_OCR_INSTALL.into())
    }
}

#[cfg(not(windows))]
pub fn japanese_ocr_ready() -> Result<(), String> {
    Err("Windows の標準 OCR は Windows でのみ使えます。".into())
}

struct JapaneseOcrCache {
    at: std::time::Instant,
    result: Result<(), String>,
}

fn japanese_ocr_cache() -> &'static parking_lot::Mutex<Option<JapaneseOcrCache>> {
    static CACHE: parking_lot::Mutex<Option<JapaneseOcrCache>> = parking_lot::Mutex::new(None);
    &CACHE
}

/// Status polls and the OCR loop share one result so a paused queue does not
/// call into WinRT on every tick.
pub fn japanese_ocr_ready_cached() -> Result<(), String> {
    {
        let cache = japanese_ocr_cache().lock();
        if let Some(hit) = cache.as_ref() {
            if hit.at.elapsed() < std::time::Duration::from_secs(30) {
                return hit.result.clone();
            }
        }
    }
    let result = japanese_ocr_ready();
    *japanese_ocr_cache().lock() = Some(JapaneseOcrCache {
        at: std::time::Instant::now(),
        result: result.clone(),
    });
    result
}

pub fn clear_japanese_ocr_cache() {
    *japanese_ocr_cache().lock() = None;
}

#[cfg(windows)]
pub fn recognize_image(bytes: &[u8]) -> Result<RecognizedPage, String> {
    use std::io::Cursor;

    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapDecoder, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

    ensure_mta();
    japanese_ocr_ready_cached()?;
    let image = rgb_from_bytes(bytes)?;
    if let Some(reason) = skip_reason(image.width(), image.height()) {
        return Ok(skipped(reason));
    }
    let max_edge = OcrEngine::MaxImageDimension().unwrap_or(2048).max(64);
    let prepared = scale_to_edge(&image, max_edge);
    let mut jpeg = Vec::new();
    image::DynamicImage::ImageRgb8(prepared)
        .write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .map_err(|err| format!("画像を用意できません（{err}）。"))?;

    let stream = InMemoryRandomAccessStream::new().map_err(win_err)?;
    let writer = DataWriter::CreateDataWriter(&stream).map_err(win_err)?;
    writer.WriteBytes(&jpeg).map_err(win_err)?;
    writer
        .StoreAsync()
        .map_err(win_err)?
        .join()
        .map_err(win_err)?;
    let _ = writer.DetachStream();
    stream.Seek(0).map_err(win_err)?;
    let decoder = BitmapDecoder::CreateAsync(&stream)
        .map_err(win_err)?
        .join()
        .map_err(win_err)?;
    let bitmap = decoder
        .GetSoftwareBitmapAsync()
        .map_err(win_err)?
        .join()
        .map_err(win_err)?;
    let bitmap = SoftwareBitmap::Convert(&bitmap, BitmapPixelFormat::Bgra8).unwrap_or(bitmap);

    let tag = HSTRING::from("ja");
    let language = Language::CreateLanguage(&tag).map_err(win_err)?;
    let engine = OcrEngine::TryCreateFromLanguage(&language)
        .map_err(|err| format!("{JA_OCR_INSTALL}（{err}）"))?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(win_err)?
        .join()
        .map_err(win_err)?;
    let lines = result.Lines().map_err(win_err)?;
    let line_count = lines.Size().map_err(win_err)?;
    let mut words = Vec::new();
    for line_index in 0..line_count {
        let line = lines.GetAt(line_index).map_err(win_err)?;
        let line_words = line.Words().map_err(win_err)?;
        let word_count = line_words.Size().map_err(win_err)?;
        for word_index in 0..word_count {
            let word = line_words.GetAt(word_index).map_err(win_err)?;
            let rect = word.BoundingRect().map_err(win_err)?;
            let text = word.Text().map_err(win_err)?.to_string();
            if text.trim().is_empty() {
                continue;
            }
            words.push(WordBox {
                text,
                x: rect.X,
                y: rect.Y,
                w: rect.Width,
                h: rect.Height,
            });
        }
    }
    Ok(from_words(words))
}

#[cfg(not(windows))]
pub fn recognize_image(_bytes: &[u8]) -> Result<RecognizedPage, String> {
    Err("Windows の標準 OCR は Windows でのみ使えます。".into())
}

#[cfg(windows)]
fn scale_to_edge(image: &image::RgbImage, max_edge: u32) -> image::RgbImage {
    let long = image.width().max(image.height());
    if long <= max_edge || long == 0 {
        return image.clone();
    }
    let scale = max_edge as f32 / long as f32;
    let width = ((image.width() as f32) * scale).round().max(1.0) as u32;
    let height = ((image.height() as f32) * scale).round().max(1.0) as u32;
    image::imageops::resize(image, width, height, image::imageops::FilterType::Triangle)
}

#[cfg(windows)]
fn win_err(err: windows::core::Error) -> String {
    format!("Windows の文字認識に失敗しました（{err}）。")
}

#[cfg(test)]
mod kana_tests {
    use super::from_words;
    use crate::ocr::layout::WordBox;

    #[test]
    fn split_halfwidth_dakuten_is_composed_in_the_page_text() {
        let page = from_words(vec![
            WordBox {
                text: "ﾌ".into(),
                x: 0.0,
                y: 10.0,
                w: 40.0,
                h: 16.0,
            },
            WordBox {
                text: "ﾞ".into(),
                x: 42.0,
                y: 10.0,
                w: 16.0,
                h: 16.0,
            },
        ]);
        assert_eq!(page.text, "ブ");
        assert!(page.boxes_json.contains("ブ"), "{}", page.boxes_json);
    }
}

#[cfg(windows)]
fn ensure_mta() {
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
}
