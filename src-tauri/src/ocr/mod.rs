//! Scan OCR for image-only PDFs and jpg/png files in indexed folders.
//!
//! Windows OCR is the default and does not download anything. PP-OCRv6 small
//! or medium is optional and is stored per user under local app data.

pub mod api;
mod correct;
mod dict;
mod download;
mod kana;

pub use kana::normalize_halfwidth_kana;
mod layout;
mod ppocr;
mod preprocess;
mod publish;
mod runtime;
mod skip;
mod storage;
mod windows_ocr;
mod worker;

pub use api::{
    ocr_check_runtime, ocr_download, ocr_page_marks, ocr_pause, ocr_resume, ocr_set_engine,
    ocr_status,
};
pub(crate) use api::{apply_engine, download_now};
pub use correct::{citation_suffix, AI_MARK};
pub use publish::save_page_correction;
pub(crate) use publish::units_from_pages;
pub use runtime::{
    assess_runtime, check_runtime, check_runtime_cached, RuntimeReport, EXPECTED_ORT_PREFIX,
    EXPECTED_ORT_VERSION,
};
pub use storage::{
    default_ocr_dir, is_inside, model_dir, ocr_dir_from_local_data_dir, runtime_dir,
    runtime_dll_path,
};
pub use worker::spawn;
pub use worker::clear_engine_hold;

/// True when a PP-OCRv6 tier is already on disk.
pub fn ppocr_downloaded() -> bool {
    ppocr_small_ready() || ppocr_medium_ready()
}

/// True when PP-OCRv6 small is already on disk.
pub fn ppocr_small_ready() -> bool {
    tier_ready_named("ppocr-small")
}

/// True when PP-OCRv6 medium is already on disk.
pub fn ppocr_medium_ready() -> bool {
    tier_ready_named("ppocr-medium")
}

fn tier_ready_named(engine: &str) -> bool {
    let Ok(dir) = default_ocr_dir() else {
        return false;
    };
    download::Tier::parse(engine).is_some_and(|tier| download::tier_ready(&dir, tier))
}

/// True when the named PP-OCR engine can run: model files and ONNX Runtime.
pub fn ppocr_engine_ready(engine: &str) -> bool {
    let Ok(dir) = default_ocr_dir() else {
        return false;
    };
    ppocr_engine_ready_in(&dir, engine)
}

pub(crate) fn ppocr_engine_ready_in(dir: &std::path::Path, engine: &str) -> bool {
    download::Tier::parse(engine).is_some_and(|tier| {
        download::tier_ready(dir, tier) && download::runtime_ready(dir)
    })
}

pub fn is_scan_image(path: &std::path::Path) -> bool {
    matches!(extension(path).as_str(), "jpg" | "jpeg" | "png")
}

pub fn is_pdf(path: &std::path::Path) -> bool {
    extension(path) == "pdf"
}

fn extension(path: &std::path::Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_is_not_ready_without_runtime_even_if_the_folder_exists() {
        let dir = std::env::temp_dir().join(format!(
            "argos-ocr-ready-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let model = dir.join("ppocr-small");
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(model.join("det.onnx"), b"det").unwrap();
        std::fs::write(model.join("rec.onnx"), b"rec").unwrap();
        std::fs::write(model.join("dict.txt"), "あ\n").unwrap();
        assert!(!ppocr_engine_ready_in(&dir, "ppocr-small"));
        assert!(!ppocr_engine_ready_in(&dir, "windows"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
