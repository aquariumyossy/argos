//! Settings commands for scan OCR.

use std::sync::Arc;

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::db::normalize_ocr_engine;
use crate::state::AppState;

use super::download::{self, Tier};
use super::runtime::{check_runtime_cached, check_runtime_fresh};
use super::storage::{default_ocr_dir, runtime_dll_path};
use super::windows_ocr::{self, JA_OCR_INSTALL};
use super::worker::{self, OcrProgress};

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
    /// Set when the engine cannot run. Queued files stay pending.
    pub hold_message: String,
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
pub async fn ocr_status(state: State<'_, Arc<AppState>>) -> Result<OcrStatus, String> {
    let state = Arc::clone(state.inner());
    match tauri::async_runtime::spawn_blocking(move || status(&state)).await {
        Ok(result) => result,
        Err(err) => Err(format!("OCRの状態を読めません（{err}）。")),
    }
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
pub async fn ocr_set_engine(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    engine: String,
) -> Result<OcrStatus, String> {
    let state = Arc::clone(state.inner());
    match tauri::async_runtime::spawn_blocking(move || set_engine_now(app, &state, engine)).await {
        Ok(result) => result,
        Err(err) => Err(format!("OCRのエンジンを切り替えられません（{err}）。")),
    }
}

fn set_engine_now(app: AppHandle, state: &AppState, engine: String) -> Result<OcrStatus, String> {
    let engine = normalize_ocr_engine(&engine);
    if let Some(tier) = Tier::parse(&engine) {
        let dir = default_ocr_dir()?;
        if !download::tier_ready(&dir, tier) || !download::runtime_ready(&dir) {
            return Err("そのモデルはまだダウンロードされていません。".into());
        }
    }
    worker::clear_engine_hold();
    apply_engine(state, &engine)?;
    let _ = app.emit("settings-updated", ());
    status(state)
}

#[tauri::command]
pub async fn ocr_download(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    tier: String,
) -> Result<(), String> {
    let state = Arc::clone(state.inner());
    match tauri::async_runtime::spawn_blocking(move || download_now(app, &state, tier)).await {
        Ok(result) => result,
        Err(err) => Err(format!("ダウンロードを開始できません（{err}）。")),
    }
}

pub(crate) fn download_now(app: AppHandle, state: &AppState, tier: String) -> Result<(), String> {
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
    let spawned = std::thread::Builder::new()
        .name("argos-ocr-download".into())
        .spawn(move || {
            let dir = match default_ocr_dir() {
                Ok(dir) => dir,
                Err(err) => {
                    let mut download = download_state().lock();
                    download.running = false;
                    download.message = err;
                    let _ = app_for_thread.emit("ocr-progress", serde_json::json!({ "refresh": true }));
                    return;
                }
            };
            let mut last_notice = std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(std::time::Instant::now);
            let result = download::download_tier(&dir, tier, |fraction, message| {
                let text = format!("{message}（{:.0}%）", fraction * 100.0);
                {
                    let mut download = download_state().lock();
                    download.message = text;
                }
                let now = std::time::Instant::now();
                if fraction < 1.0
                    && now.duration_since(last_notice) < std::time::Duration::from_millis(500)
                {
                    return;
                }
                last_notice = now;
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
                    match check_runtime_fresh(&dll) {
                        Ok(report) => {
                            download.message = format!(
                                "ONNX Runtime {} を読み込みました（{}）。",
                                report.version,
                                report.loaded_path.display()
                            );
                            drop(download);
                            worker::clear_engine_hold();
                            {
                                let stored = db.load_settings();
                                let mut live = settings.write();
                                crate::db::keep_db_managed_sync_fields(&mut live, &stored);
                                let engine = tier.engine_name().to_string();
                                if live.ocr_engine != engine {
                                    live.ocr_engine = engine;
                                    let saved = live.clone();
                                    drop(live);
                                    let _ = db.save_settings(&saved);
                                    let _ = db.requeue_ocr_jobs();
                                    let _ = app_for_thread.emit("settings-updated", ());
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
        });
    if let Err(err) = spawned {
        let mut download = download_state().lock();
        download.running = false;
        download.message = format!("ダウンロードを開始できません（{err}）。");
        return Err(download.message.clone());
    }
    Ok(())
}

#[tauri::command]
pub async fn ocr_check_runtime() -> Result<String, String> {
    match tauri::async_runtime::spawn_blocking(check_runtime_now).await {
        Ok(result) => result,
        Err(err) => Err(format!("ランタイムを確認できません（{err}）。")),
    }
}

fn check_runtime_now() -> Result<String, String> {
    let dir = default_ocr_dir()?;
    let dll = runtime_dll_path(&dir);
    if !download::runtime_ready(&dir) {
        return Err(
            "ONNX Runtime はまだダウンロードされていないか、ファイルの中身が想定と違います。設定の高精度OCRから入手できます。"
                .into(),
        );
    }
    let report = check_runtime_fresh(&dll)?;
    worker::clear_engine_hold();
    Ok(format!(
        "ONNX Runtime {} を読み込みました（{}）。",
        report.version,
        report.loaded_path.display()
    ))
}

#[tauri::command]
pub async fn ocr_page_marks(
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<Vec<OcrPageMark>, String> {
    let db = state.db.clone();
    match tauri::async_runtime::spawn_blocking(move || page_marks(&db, &path)).await {
        Ok(result) => result,
        Err(err) => Err(format!("OCRの印を読めません（{err}）。")),
    }
}

fn page_marks(db: &crate::db::Db, path: &str) -> Result<Vec<OcrPageMark>, String> {
    let pages = db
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
    let dir = default_ocr_dir().ok();
    let (japanese_ocr_ready, japanese_ocr_message) = match windows_ocr::japanese_ocr_ready_cached() {
        Ok(()) => (true, String::new()),
        Err(err) => (false, err),
    };
    let (runtime_ready, runtime_message, runtime_version, runtime_path) = match &dir {
        Some(dir) => runtime_status(dir),
        None => (
            false,
            "利用者ごとの保存先（ローカルアプリデータ）が見つかりません。".into(),
            String::new(),
            String::new(),
        ),
    };
    let download = download_state().lock();
    let _ = JA_OCR_INSTALL;
    let hold_message = worker::engine_hold_message().unwrap_or_default();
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
        small_ready: dir
            .as_ref()
            .is_some_and(|dir| download::tier_ready(dir, Tier::Small)),
        medium_ready: dir
            .as_ref()
            .is_some_and(|dir| download::tier_ready(dir, Tier::Medium)),
        download_running: download.running,
        download_message: download.message.clone(),
        model_dir: dir
            .as_ref()
            .map(|dir| dir.display().to_string())
            .unwrap_or_default(),
        hold_message,
    })
}

fn runtime_status(dir: &std::path::Path) -> (bool, String, String, String) {
    let dll = runtime_dll_path(dir);
    if !download::runtime_ready(dir) {
        let message = if dll.is_file() {
            "ONNX Runtime のファイルの中身が想定と違います。設定から入れ直してください。高精度OCRは使いません。"
        } else {
            "ONNX Runtime はまだありません。高精度OCRを選ぶと、利用者の PC に保存されます。"
        };
        return (
            false,
            message.into(),
            String::new(),
            dll.display().to_string(),
        );
    }
    match check_runtime_cached(&dll) {
        Ok(report) => (
            true,
            format!("ONNX Runtime {} を読み込みました。", report.version),
            report.version,
            report.loaded_path.display().to_string(),
        ),
        Err(err) => (false, err, String::new(), dll.display().to_string()),
    }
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
    if !paused {
        windows_ocr::clear_japanese_ocr_cache();
        worker::clear_engine_hold();
    }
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

pub(crate) fn apply_engine(state: &AppState, engine: &str) -> Result<(), String> {
    let stored = state.db.load_settings();
    let mut settings = state.settings.write();
    crate::db::keep_db_managed_sync_fields(&mut settings, &stored);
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
