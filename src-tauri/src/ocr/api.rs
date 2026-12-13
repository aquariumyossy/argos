//! Settings commands for scan OCR.

use std::sync::Arc;

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::db::normalize_ocr_engine;
use crate::state::AppState;

use super::download::{self, Tier};
use super::runtime::check_runtime;
use super::storage::{default_ocr_dir, runtime_dll_path};
use super::windows_ocr::{self, JA_OCR_INSTALL};
use super::worker::OcrProgress;

struct DownloadState {
    running: bool,
    message: String,
}

fn download_state() -> &'static Mutex<DownloadState> {
    static STATE: Mutex<DownloadState> = Mutex::new(DownloadState {
        running: false,
        message: String::new(),
    });
    &STATE
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrStatus {
    pub engine: String,
    pub paused: bool,
    pub current: u32,
    pub total: u32,
    pub japanese_ocr_ready: bool,
    pub japanese_ocr_message: String,
    pub runtime_ready: bool,
    pub runtime_message: String,
    pub runtime_version: String,
    pub runtime_path: String,
    pub small_ready: bool,
    pub medium_ready: bool,
    pub download_running: bool,
    pub download_message: String,
    pub model_dir: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrPageMark {
    pub page: u32,
    pub status: String,
    pub skip_reason: String,
    pub ai_corrected: bool,
    pub reading_order: String,
}

#[tauri::command]
pub fn ocr_status(state: State<'_, Arc<AppState>>) -> Result<OcrStatus, String> {
    status(state.inner())
}

#[tauri::command]
pub fn ocr_pause(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<OcrStatus, String> {
    set_paused(&app, state.inner(), true)
}

#[tauri::command]
pub fn ocr_resume(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<OcrStatus, String> {
    set_paused(&app, state.inner(), false)
}

#[tauri::command]
pub fn ocr_set_engine(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    engine: String,
) -> Result<OcrStatus, String> {
    let engine = normalize_ocr_engine(&engine);
    if let Some(tier) = Tier::parse(&engine) {
        if !download::tier_ready(&default_ocr_dir(), tier) {
            return Err("そのモデルはまだダウンロードされていません。".into());
        }
    }
    apply_engine(state.inner(), &engine)?;
    let _ = app.emit("settings-updated", ());
    status(state.inner())
}

#[tauri::command]
pub fn ocr_download(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    tier: String,
) -> Result<(), String> {
    let Some(tier) = Tier::parse(&tier) else {
        return Err(
            "small または medium を指定してください。tiny は日本語を読めないため選べません。"
                .into(),
        );
    };
    {
        let mut download = download_state().lock();
        if download.running {
            return Err("すでにダウンロードしています。".into());
        }
        download.running = true;
        download.message = "ダウンロードを開始しました。".into();
    }
    let app_for_thread = app.clone();
    let db = state.db.clone();
    let settings = state.settings.clone();
    std::thread::Builder::new()
        .name("argos-ocr-download".into())
        .spawn(move || {
            let dir = default_ocr_dir();
            let result = download::download_tier(&dir, tier, |fraction, message| {
                let _ = app_for_thread.emit(
                    "ocr-download",
                    serde_json::json!({ "fraction": fraction, "message": message }),
                );
            });
            let mut download = download_state().lock();
            download.running = false;
            match result {
                Ok(()) => {
                    let dll = runtime_dll_path(&dir);
                    match check_runtime(&dll) {
                        Ok(report) => {
                            download.message = format!(
                                "ONNX Runtime {} を読み込みました（{}）。",
                                report.version,
                                report.loaded_path.display()
                            );
                            drop(download);
                            {
                                let mut settings = settings.write();
                                let engine = tier.engine_name().to_string();
                                if settings.ocr_engine != engine {
                                    settings.ocr_engine = engine;
                                    let saved = settings.clone();
                                    drop(settings);
                                    let _ = db.save_settings(&saved);
                                    let _ = db.requeue_ocr_jobs();
                                }
                            }
                        }
                        Err(err) => {
                            download.message = err;
                        }
                    }
                }
                Err(err) => {
                    download.message = err;
                }
            }
            let _ = app_for_thread.emit("ocr-progress", serde_json::json!({ "refresh": true }));
        })
        .map_err(|err| format!("ダウンロードを開始できません（{err}）。"))?;
    Ok(())
}

#[tauri::command]
pub fn ocr_check_runtime() -> Result<String, String> {
    let dll = runtime_dll_path(&default_ocr_dir());
    if !dll.is_file() {
        return Err(
            "ONNX Runtime はまだダウンロードされていません。設定の高精度OCRから入手できます。"
                .into(),
        );
    }
    let report = check_runtime(&dll)?;
    Ok(format!(
        "ONNX Runtime {} を読み込みました（{}）。",
        report.version,
        report.loaded_path.display()
    ))
}

#[tauri::command]
pub fn ocr_page_marks(
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<Vec<OcrPageMark>, String> {
    let pages = state
        .db
        .list_ocr_pages(path.trim())
        .map_err(|err| err.to_string())?;
    Ok(pages
        .into_iter()
        .map(|page| OcrPageMark {
            page: page.page,
            status: page.status,
            skip_reason: page.skip_reason,
            ai_corrected: page
                .corrected_text
                .as_ref()
                .is_some_and(|text| text.chars().any(|ch| !ch.is_whitespace())),
            reading_order: page.reading_order,
        })
        .collect())
}

fn status(state: &AppState) -> Result<OcrStatus, String> {
    let settings = state.settings.read().clone();
    let (current, total) = state
        .db
        .ocr_progress_counts()
        .map_err(|err| err.to_string())?;
    let dir = default_ocr_dir();
    let (japanese_ocr_ready, japanese_ocr_message) = match windows_ocr::japanese_ocr_ready() {
        Ok(()) => (true, String::new()),
        Err(err) => (false, err),
    };
    let dll = runtime_dll_path(&dir);
    let (runtime_ready, runtime_message, runtime_version, runtime_path) = if dll.is_file() {
        match check_runtime(&dll) {
            Ok(report) => (
                true,
                format!("ONNX Runtime {} を読み込みました。", report.version),
                report.version,
                report.loaded_path.display().to_string(),
            ),
            Err(err) => (false, err, String::new(), dll.display().to_string()),
        }
    } else {
        (
            false,
            "ONNX Runtime はまだありません。高精度OCRを選ぶと、利用者の PC に保存されます。".into(),
            String::new(),
            dll.display().to_string(),
        )
    };
    let download = download_state().lock();
    let _ = JA_OCR_INSTALL;
    Ok(OcrStatus {
        engine: settings.ocr_engine,
        paused: settings.ocr_paused,
        current,
        total,
        japanese_ocr_ready,
        japanese_ocr_message,
        runtime_ready,
        runtime_message,
        runtime_version,
        runtime_path,
        small_ready: download::tier_ready(&dir, Tier::Small),
        medium_ready: download::tier_ready(&dir, Tier::Medium),
        download_running: download.running,
        download_message: download.message.clone(),
        model_dir: dir.display().to_string(),
    })
}

fn set_paused(app: &AppHandle, state: &AppState, paused: bool) -> Result<OcrStatus, String> {
    let mut settings = state.settings.write();
    settings.ocr_paused = paused;
    let saved = settings.clone();
    drop(settings);
    state
        .db
        .save_settings(&saved)
        .map_err(|err| err.to_string())?;
    let (current, total) = state.db.ocr_progress_counts().unwrap_or((0, 0));
    let _ = app.emit(
        "ocr-progress",
        OcrProgress {
            current,
            total,
            paused,
            running: false,
            path: String::new(),
        },
    );
    status(state)
}

fn apply_engine(state: &AppState, engine: &str) -> Result<(), String> {
    let mut settings = state.settings.write();
    if settings.ocr_engine == engine {
        return Ok(());
    }
    settings.ocr_engine = engine.to_string();
    let saved = settings.clone();
    drop(settings);
    state
        .db
        .save_settings(&saved)
        .map_err(|err| err.to_string())?;
    state.db.requeue_ocr_jobs().map_err(|err| err.to_string())?;
    Ok(())
}
