//! One-file-at-a-time OCR after ordinary indexing has finished.

use std::path::Path;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use crate::db::{Db, OcrPageRecord, Settings};
use crate::state::AppState;

use super::download::Tier;
use super::preprocess::rgb_from_bytes;
use super::publish::republish_path;
use super::skip::skip_reason;
use super::windows_ocr::{self, RecognizedPage};
use super::{is_pdf, is_scan_image};

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrProgress {
    pub current: u32,
    pub total: u32,
    pub paused: bool,
    pub running: bool,
    pub path: String,
}

pub fn spawn(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("argos-ocr".into())
        .spawn(move || loop {
            if let Err(err) = tick(&app) {
                eprintln!("argos: ocr: {err}");
            }
            std::thread::sleep(Duration::from_millis(700));
        });
}

fn tick(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<std::sync::Arc<AppState>>();
    let settings = state.settings.read().clone();
    let (current, total) = state
        .db
        .ocr_progress_counts()
        .map_err(|err| err.to_string())?;
    if settings.ocr_paused || state.indexer.is_reindex_busy() {
        emit(app, current, total, settings.ocr_paused, false, "");
        return Ok(());
    }
    if !engine_ready(&settings)? {
        emit(app, current, total, false, false, "");
        return Ok(());
    }
    let Some(path) = state
        .db
        .claim_next_ocr_job()
        .map_err(|err| err.to_string())?
    else {
        emit(app, current, total, false, false, "");
        return Ok(());
    };
    let (current, total) = state
        .db
        .ocr_progress_counts()
        .map_err(|err| err.to_string())?;
    emit(app, current, total, false, true, &path);
    let outcome = process_job(&state.db, &state.backend, &state.indexer, &settings, &path);
    let (status, reason) = match outcome {
        Ok(JobEnd::Done) => ("done", String::new()),
        Ok(JobEnd::Skipped(reason)) => ("skipped", reason),
        Err(err) => ("error", err),
    };
    state
        .db
        .finish_ocr_job(&path, status, &reason)
        .map_err(|err| err.to_string())?;
    let (current, total) = state
        .db
        .ocr_progress_counts()
        .map_err(|err| err.to_string())?;
    emit(
        app,
        current,
        total,
        state.settings.read().ocr_paused,
        false,
        "",
    );
    let _ = app.emit("folders-updated", ());
    Ok(())
}

enum JobEnd {
    Done,
    Skipped(String),
}

fn engine_ready(settings: &Settings) -> Result<bool, String> {
    match settings.ocr_engine.as_str() {
        "windows" => Ok(windows_ocr::japanese_ocr_ready().is_ok()),
        "ppocr-small" | "ppocr-medium" => {
            let dir = super::default_ocr_dir();
            let tier = Tier::parse(&settings.ocr_engine).ok_or("OCR エンジンが不正です。")?;
            Ok(super::download::tier_ready(&dir, tier) && super::download::runtime_ready(&dir))
        }
        _ => Ok(false),
    }
}

fn process_job(
    db: &Db,
    backend: &crate::search::tantivy_backend::TantivyBackend,
    indexer: &crate::indexer::Indexer,
    settings: &Settings,
    store_path: &str,
) -> Result<JobEnd, String> {
    let fs_path = Path::new(store_path);
    if !fs_path.is_file() {
        return Err("ファイルが見つからないため OCR できません。".into());
    }
    let bytes = std::fs::read(fs_path).map_err(|err| format!("ファイルを読めません（{err}）。"))?;
    let hash = crate::extractor::content_hash(&bytes);
    let pages = if is_scan_image(fs_path) {
        vec![recognize_bytes(&bytes, 1, settings)?]
    } else if is_pdf(fs_path) {
        recognize_pdf(fs_path, settings)?
    } else {
        return Err("この形式は OCR の対象ではありません。".into());
    };
    if pages.is_empty() {
        return Ok(JobEnd::Skipped("ページがありません。".into()));
    }
    if pages.iter().all(|page| page.status == "skipped") {
        let reason = pages
            .iter()
            .map(|page| page.skip_reason.clone())
            .filter(|reason| !reason.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        db.replace_ocr_pages(store_path, &hash, &settings.ocr_engine, &pages)
            .map_err(|err| err.to_string())?;
        return Ok(JobEnd::Skipped(if reason.is_empty() {
            "読み飛ばしました。".into()
        } else {
            reason
        }));
    }
    db.replace_ocr_pages(store_path, &hash, &settings.ocr_engine, &pages)
        .map_err(|err| err.to_string())?;
    while indexer.is_reindex_busy() {
        std::thread::sleep(Duration::from_millis(200));
    }
    republish_path(db, backend, fs_path, store_path)?;
    Ok(JobEnd::Done)
}

fn recognize_pdf(path: &Path, settings: &Settings) -> Result<Vec<OcrPageRecord>, String> {
    let info = crate::llm::pdf_win::pdf_preview_info(path)?;
    let mut pages = Vec::new();
    for index in 0..info.page_count {
        let jpeg = crate::llm::pdf_win::pdf_preview_page(path, index, 1600)?;
        pages.push(recognize_bytes(&jpeg, index + 1, settings)?);
    }
    Ok(pages)
}

fn recognize_bytes(bytes: &[u8], page: u32, settings: &Settings) -> Result<OcrPageRecord, String> {
    if let Ok(image) = rgb_from_bytes(bytes) {
        if let Some(reason) = skip_reason(image.width(), image.height()) {
            return Ok(record(page, windows_ocr::skipped(reason)));
        }
    }
    let recognized = match settings.ocr_engine.as_str() {
        "ppocr-small" => super::ppocr::recognize(&super::default_ocr_dir(), Tier::Small, bytes)?,
        "ppocr-medium" => super::ppocr::recognize(&super::default_ocr_dir(), Tier::Medium, bytes)?,
        _ => windows_ocr::recognize_image(bytes)?,
    };
    Ok(record(page, recognized))
}

fn record(page: u32, recognized: RecognizedPage) -> OcrPageRecord {
    OcrPageRecord {
        page,
        content_hash: String::new(),
        engine: String::new(),
        ocr_text: recognized.text,
        corrected_text: None,
        boxes_json: recognized.boxes_json,
        reading_order: recognized.order,
        status: recognized.status,
        skip_reason: recognized.skip_reason,
    }
}

fn emit(app: &AppHandle, current: u32, total: u32, paused: bool, running: bool, path: &str) {
    let _ = app.emit(
        "ocr-progress",
        OcrProgress {
            current,
            total,
            paused,
            running,
            path: path.to_string(),
        },
    );
}
