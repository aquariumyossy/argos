//! One-file-at-a-time OCR after ordinary indexing has finished.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use crate::db::{Db, OcrClaim, OcrPageRecord, Settings};
use crate::state::AppState;

use super::download::Tier;
use super::preprocess::rgb_from_bytes;
use super::publish::republish_path;
use super::skip::skip_reason;
use super::windows_ocr::{self, RecognizedPage};
use super::{is_pdf, is_scan_image};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrProgress {
    pub current: u32,
    pub total: u32,
    pub paused: bool,
    pub running: bool,
    pub path: String,
}

struct ActiveClaim {
    path: String,
    token: i64,
}

struct EngineFault {
    engine: String,
    message: String,
    until: std::time::Instant,
}

const ENGINE_FAULT_BACKOFF: Duration = Duration::from_secs(45);

fn hold_slot() -> &'static parking_lot::Mutex<Option<EngineFault>> {
    static HOLD: parking_lot::Mutex<Option<EngineFault>> = parking_lot::Mutex::new(None);
    &HOLD
}

pub fn engine_hold_message() -> Option<String> {
    hold_slot().lock().as_ref().map(|fault| fault.message.clone())
}

pub fn set_engine_hold(engine: &str, message: impl Into<String>) {
    *hold_slot().lock() = Some(EngineFault {
        engine: engine.to_string(),
        message: message.into(),
        until: std::time::Instant::now() + ENGINE_FAULT_BACKOFF,
    });
}

pub fn clear_engine_hold() {
    *hold_slot().lock() = None;
}

/// Same engine and the backoff has not elapsed. A settings change does not wait.
#[cfg(test)]
pub(crate) fn fault_still_blocking(engine: &str, now_ms: u64, until_ms: u64, fault_engine: &str) -> bool {
    fault_engine == engine && now_ms < until_ms
}

fn active_claim() -> &'static parking_lot::Mutex<Option<ActiveClaim>> {
    static ACTIVE: parking_lot::Mutex<Option<ActiveClaim>> = parking_lot::Mutex::new(None);
    &ACTIVE
}

fn shown_progress() -> &'static parking_lot::Mutex<Option<ShownProgress>> {
    static SHOWN: parking_lot::Mutex<Option<ShownProgress>> = parking_lot::Mutex::new(None);
    &SHOWN
}

pub fn spawn(app: AppHandle) {
    cleanup_stale_snapshots();
    {
        let state = app.state::<std::sync::Arc<AppState>>();
        if let Err(err) = state.db.reset_running_ocr_jobs() {
            eprintln!("argos: ocr reset running jobs: {err}");
        }
    }
    let _ = std::thread::Builder::new()
        .name("argos-ocr".into())
        .spawn(move || {
            if let Err(err) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let state = app.state::<std::sync::Arc<AppState>>();
                if let Err(err) = state.db.backfill_scan_ocr_jobs() {
                    eprintln!("argos: ocr backfill: {err}");
                }
                state.indexer.publish_deferred_ocr();
            })) {
                eprintln!("argos: ocr backfill panicked: {err:?}");
            }
            loop {
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tick(&app)));
                let wait = match caught {
                    Ok(wait) => wait,
                    Err(_) => {
                        eprintln!("argos: ocr tick panicked");
                        if let Some(claim) = active_claim().lock().take() {
                            let state = app.state::<std::sync::Arc<AppState>>();
                            let _ = state.db.finish_ocr_job(
                                &claim.path,
                                claim.token,
                                "error",
                                "OCRが中断しました。",
                            );
                        }
                        2_000
                    }
                };
                std::thread::sleep(Duration::from_millis(wait));
            }
        });
}

fn tick(app: &AppHandle) -> u64 {
    let state = app.state::<std::sync::Arc<AppState>>();
    let settings = state.settings.read().clone();
    let (current, total) = state.db.ocr_progress_counts().unwrap_or((0, 0));
    if settings.ocr_paused {
        emit_if_changed(app, current, total, true, false, "");
        return 2_000;
    }
    if state.indexer.is_reindex_busy() {
        return 2_000;
    }
    let pending = state.db.ocr_pending_count().unwrap_or(0);
    if pending == 0 {
        emit_if_changed(app, current, total, false, false, "");
        return 2_000;
    }
    if blocking_fault(&settings.ocr_engine) {
        emit_if_changed(app, current, total, false, false, "");
        return 2_000;
    }
    if let Some(message) = engine_blocked(&settings) {
        set_engine_hold(&settings.ocr_engine, message);
        emit_if_changed(app, current, total, false, false, "");
        return 2_000;
    }
    let Some(claim) = state
        .db
        .claim_next_ocr_job()
        .ok()
        .flatten()
    else {
        return 2_000;
    };
    *active_claim().lock() = Some(ActiveClaim {
        path: claim.path.clone(),
        token: claim.token,
    });
    let (current, total) = state.db.ocr_progress_counts().unwrap_or((current, total));
    emit_if_changed(app, current, total, false, true, &claim.path);
    let outcome = process_job(&state, &settings, &claim);
    *active_claim().lock() = None;
    match outcome {
        Ok(JobEnd::Done) => {
            clear_engine_hold();
            let _ = state.db.finish_ocr_job(&claim.path, claim.token, "done", "");
            emit_file_finished(app, &claim.path);
        }
        Ok(JobEnd::Skipped(reason)) => {
            clear_engine_hold();
            let _ = state
                .db
                .finish_ocr_job(&claim.path, claim.token, "skipped", &reason);
            emit_file_finished(app, &claim.path);
        }
        Ok(JobEnd::Released) => {}
        Err(err) if is_engine_fault(&err) => {
            set_engine_hold(&settings.ocr_engine, err);
            let _ = state.db.release_ocr_claim(&claim.path, claim.token);
        }
        Err(err) => {
            let _ = state
                .db
                .finish_ocr_job(&claim.path, claim.token, "error", &err);
            emit_file_finished(app, &claim.path);
        }
    }
    let paused = state.settings.read().ocr_paused;
    let (current, total) = state.db.ocr_progress_counts().unwrap_or((0, 0));
    let still_running = !paused && state.db.ocr_pending_count().unwrap_or(0) > 0;
    emit_if_changed(app, current, total, paused, still_running, "");
    400
}

fn engine_blocked(settings: &Settings) -> Option<String> {
    match settings.ocr_engine.as_str() {
        "windows" => windows_ocr::japanese_ocr_ready_cached().err(),
        "ppocr-small" | "ppocr-medium" => {
            let dir = match super::default_ocr_dir() {
                Ok(dir) => dir,
                Err(err) => return Some(err),
            };
            let tier = Tier::parse(&settings.ocr_engine)?;
            if super::download::tier_ready(&dir, tier) && super::download::runtime_ready(&dir) {
                None
            } else if !super::download::runtime_ready(&dir) {
                Some(
                    "ONNX Runtime のファイルが揃っていないか、中身が想定と違います。設定から入れ直してください。高精度OCRは使いません。"
                        .into(),
                )
            } else {
                Some("高精度OCRのモデルがまだありません。設定から入手できます。".into())
            }
        }
        _ => Some("OCR エンジンが不正です。".into()),
    }
}

fn is_engine_fault(message: &str) -> bool {
    message.contains("高精度OCR")
        || message.contains("ONNX Runtime")
        || message.contains("光学式文字認識")
        || message.contains("Windows の標準 OCR")
        || message.contains("文字認識を確認できません")
}

enum JobEnd {
    Done,
    Skipped(String),
    Released,
}

fn process_job(
    state: &AppState,
    settings: &Settings,
    claim: &OcrClaim,
) -> Result<JobEnd, String> {
    let db = &state.db;
    let store_path = claim.path.as_str();
    if db
        .find_indexed_file(store_path)
        .map_err(|err| err.to_string())?
        .is_none()
    {
        return Ok(JobEnd::Skipped("索引から外れたため読み飛ばしました。".into()));
    }
    let fs_path = match crate::indexed_read::resolve_indexed_file(
        db,
        store_path,
        &["pdf", "png", "jpg", "jpeg"],
    ) {
        Ok(path) => path,
        Err(err) if err.contains("検索対象外") => {
            let _ = db.release_ocr_claim(store_path, claim.token);
            return Ok(JobEnd::Released);
        }
        Err(err) if err.contains("索引にそのファイルはありません") => {
            return Ok(JobEnd::Skipped("索引から外れたため読み飛ばしました。".into()));
        }
        Err(err) => return Err(err),
    };
    let bytes = std::fs::read(&fs_path).map_err(|err| format!("ファイルを読めません（{err}）。"))?;
    let hash = crate::extractor::content_hash(&bytes);
    let pages = if is_scan_image(&fs_path) {
        vec![recognize_bytes(&bytes, 1, settings)?]
    } else if is_pdf(&fs_path) {
        let snapshot = write_snapshot(&bytes, "pdf")?;
        match recognize_pdf(state, settings, claim, snapshot.path(), &hash)? {
            PdfRead::Released => return Ok(JobEnd::Released),
            PdfRead::Pages(pages) => pages,
        }
    } else {
        return Err("この形式は OCR の対象ではありません。".into());
    };
    if !still_ours(db, claim)? {
        return Ok(JobEnd::Released);
    }
    let again = std::fs::read(&fs_path).map_err(|err| format!("ファイルを読めません（{err}）。"))?;
    if crate::extractor::content_hash(&again) != hash {
        let _ = db.release_ocr_claim(store_path, claim.token);
        return Ok(JobEnd::Released);
    }
    if pages.is_empty() {
        return Ok(JobEnd::Skipped("ページがありません。".into()));
    }
    let saved = db
        .replace_ocr_pages_if_claimed(store_path, claim.token, &hash, &settings.ocr_engine, &pages)
        .map_err(|err| err.to_string())?;
    if !saved {
        return Ok(JobEnd::Released);
    }
    republish_path(db, &state.indexer, &fs_path, store_path)?;
    if pages.iter().all(|page| page.status == "skipped") {
        let reason = pages
            .iter()
            .map(|page| page.skip_reason.clone())
            .filter(|reason| !reason.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        return Ok(JobEnd::Skipped(if reason.is_empty() {
            "読み飛ばしました。".into()
        } else {
            reason
        }));
    }
    Ok(JobEnd::Done)
}

/// `(block new file work, keep the Settings message)`.
/// The message stays through a retry so it does not flicker off and on.
/// A different engine drops it. Download and the settings screen also clear it.
pub(crate) fn hold_decision(same_engine: bool, expired: bool) -> (bool, bool) {
    if !same_engine {
        return (false, false);
    }
    (!expired, true)
}

fn blocking_fault(engine: &str) -> bool {
    let mut guard = hold_slot().lock();
    let Some(fault) = guard.as_ref() else {
        return false;
    };
    let (block, keep) = hold_decision(
        fault.engine == engine,
        std::time::Instant::now() >= fault.until,
    );
    if !keep {
        *guard = None;
    }
    block
}

fn still_ours(db: &Db, claim: &OcrClaim) -> Result<bool, String> {
    db.claim_still_running(&claim.path, claim.token)
        .map_err(|err| err.to_string())
}

enum PdfRead {
    Pages(Vec<OcrPageRecord>),
    Released,
}

fn recognize_pdf(
    state: &AppState,
    settings: &Settings,
    claim: &OcrClaim,
    snapshot: &Path,
    file_hash: &str,
) -> Result<PdfRead, String> {
    let existing = state
        .db
        .list_ocr_pages(&claim.path)
        .map_err(|err| err.to_string())?;
    let mut pages = reusable_pages(&existing, file_hash, &settings.ocr_engine);
    let done = pages.iter().map(|page| page.page).collect::<Vec<_>>();
    let info = crate::llm::pdf_win::pdf_preview_info(snapshot)?;
    let mut rendered = false;
    for index in 0..info.page_count {
        let page_no = index + 1;
        if done.contains(&page_no) {
            continue;
        }
        if state.settings.read().ocr_paused || !still_ours(&state.db, claim)? {
            save_partial(&state.db, claim, file_hash, &settings.ocr_engine, &pages, rendered);
            if state.settings.read().ocr_paused {
                let _ = state.db.release_ocr_claim(&claim.path, claim.token);
            }
            return Ok(PdfRead::Released);
        }
        let jpeg = crate::llm::pdf_win::pdf_preview_page(snapshot, index, 1600)?;
        match recognize_bytes(&jpeg, page_no, settings) {
            Ok(page) => {
                pages.push(page);
                rendered = true;
            }
            Err(err) => {
                save_partial(
                    &state.db,
                    claim,
                    file_hash,
                    &settings.ocr_engine,
                    &pages,
                    rendered,
                );
                return Err(err);
            }
        }
    }
    pages.sort_by_key(|page| page.page);
    Ok(PdfRead::Pages(pages))
}

fn reusable_pages(existing: &[OcrPageRecord], file_hash: &str, engine: &str) -> Vec<OcrPageRecord> {
    let mut pages: Vec<OcrPageRecord> = existing
        .iter()
        .filter(|page| {
            page.content_hash == file_hash
                && page.engine == engine
                && matches!(page.status.as_str(), "ok" | "skipped")
        })
        .cloned()
        .collect();
    pages.sort_by_key(|page| page.page);
    pages
}

/// Pages not in this partial stay in the file, including another engine's text
/// and its AI補正, until they are read again.
pub(crate) fn merge_unreplaced_pages(
    existing: &[OcrPageRecord],
    rendered: &[OcrPageRecord],
) -> Vec<OcrPageRecord> {
    let replaced = rendered.iter().map(|page| page.page).collect::<Vec<_>>();
    let mut pages: Vec<OcrPageRecord> = existing
        .iter()
        .filter(|page| !replaced.contains(&page.page))
        .cloned()
        .collect();
    pages.extend(rendered.iter().cloned());
    pages.sort_by_key(|page| page.page);
    pages
}

fn save_partial(
    db: &Db,
    claim: &OcrClaim,
    file_hash: &str,
    engine: &str,
    pages: &[OcrPageRecord],
    rendered: bool,
) {
    if !rendered || pages.is_empty() {
        return;
    }
    let existing = db.list_ocr_pages(&claim.path).unwrap_or_default();
    let merged = merge_unreplaced_pages(&existing, pages);
    let _ = db.replace_ocr_pages_if_claimed(&claim.path, claim.token, file_hash, engine, &merged);
}

struct Snapshot {
    path: PathBuf,
}

impl Snapshot {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(crate) fn cleanup_stale_snapshots() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let mine = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(pid) = snapshot_pid(name) else {
            continue;
        };
        if pid == mine || process_alive(pid) {
            continue;
        }
        let _ = std::fs::remove_file(entry.path());
    }
}

pub(crate) fn snapshot_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("argos-ocr-")?;
    if !rest.ends_with(".pdf") {
        return None;
    }
    let rest = rest.strip_prefix("look-").unwrap_or(rest);
    rest.split('-').next()?.parse().ok()
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    pid == std::process::id()
}

fn write_snapshot(bytes: &[u8], ext: &str) -> Result<Snapshot, String> {
    let path = std::env::temp_dir().join(format!(
        "argos-ocr-{}-{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0),
        ext
    ));
    std::fs::write(&path, bytes).map_err(|err| format!("作業用のコピーを作れません（{err}）。"))?;
    Ok(Snapshot { path })
}

fn recognize_bytes(bytes: &[u8], page: u32, settings: &Settings) -> Result<OcrPageRecord, String> {
    if let Ok(image) = rgb_from_bytes(bytes) {
        if let Some(reason) = skip_reason(image.width(), image.height()) {
            return Ok(record(page, windows_ocr::skipped(reason)));
        }
    }
    let recognized = match settings.ocr_engine.as_str() {
        "ppocr-small" => {
            let dir = super::default_ocr_dir()?;
            super::ppocr::recognize(&dir, Tier::Small, bytes)?
        }
        "ppocr-medium" => {
            let dir = super::default_ocr_dir()?;
            super::ppocr::recognize(&dir, Tier::Medium, bytes)?
        }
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

/// Count changes are at most once a second while a batch is still running.
/// Pause, resume, and the moment the batch stops are sent immediately.
/// Identical snapshots, including a path-only change, are not sent.
/// A file that just finished is announced separately, so an open preview can
/// reload that path while the next job is still running.
pub(crate) fn progress_emit_allowed(
    previous: Option<&OcrProgress>,
    next: &OcrProgress,
    since_last_ms: Option<u64>,
) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    if previous.paused != next.paused || previous.running != next.running {
        return true;
    }
    if previous.current == next.current && previous.total == next.total {
        return false;
    }
    match since_last_ms {
        Some(elapsed) if elapsed < 1_000 => false,
        _ => true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OcrFileFinished {
    pub path: String,
}

/// One notice per finished file. Empty paths are not announced. This does not
/// go through the progress throttle.
pub(crate) fn finished_file_event(path: &str) -> Option<OcrFileFinished> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    Some(OcrFileFinished {
        path: path.to_string(),
    })
}

fn emit_file_finished(app: &AppHandle, path: &str) {
    let Some(event) = finished_file_event(path) else {
        return;
    };
    let _ = app.emit("ocr-file-finished", event);
}

fn emit_if_changed(
    app: &AppHandle,
    current: u32,
    total: u32,
    paused: bool,
    running: bool,
    path: &str,
) {
    let next = OcrProgress {
        current,
        total,
        paused,
        running,
        path: path.to_string(),
    };
    let mut shown = shown_progress().lock();
    let previous = shown.as_ref().map(|slot| &slot.progress);
    let since_last_ms = shown.as_ref().map(|slot| slot.at.elapsed().as_millis() as u64);
    if !progress_emit_allowed(previous, &next, since_last_ms) {
        return;
    }
    *shown = Some(ShownProgress {
        progress: next.clone(),
        at: std::time::Instant::now(),
    });
    drop(shown);
    let _ = app.emit("ocr-progress", next);
}

struct ShownProgress {
    progress: OcrProgress,
    at: std::time::Instant,
}

#[cfg(test)]
mod tests {
    use super::{cleanup_stale_snapshots, fault_still_blocking, snapshot_pid};

    #[test]
    fn progress_events_are_not_emitted_for_every_file() {
        let base = super::OcrProgress {
            current: 4,
            total: 2769,
            paused: false,
            running: true,
            path: "a.pdf".into(),
        };
        let next = super::OcrProgress {
            current: 5,
            total: 2769,
            paused: false,
            running: true,
            path: "b.pdf".into(),
        };
        assert!(!super::progress_emit_allowed(Some(&base), &next, Some(0)));
        assert!(!super::progress_emit_allowed(Some(&base), &next, Some(999)));
        assert!(super::progress_emit_allowed(Some(&base), &next, Some(1_000)));
        let paused = super::OcrProgress {
            paused: true,
            running: false,
            path: String::new(),
            ..base.clone()
        };
        assert!(super::progress_emit_allowed(Some(&next), &paused, Some(0)));
        let same = next.clone();
        assert!(!super::progress_emit_allowed(Some(&next), &same, Some(5_000)));
        let stopped = super::OcrProgress {
            running: false,
            path: String::new(),
            ..next.clone()
        };
        assert!(super::progress_emit_allowed(
            Some(&next),
            &stopped,
            Some(0)
        ));
        assert!(super::progress_emit_allowed(None, &base, Some(0)));
    }

    #[test]
    fn a_finished_file_is_announced_while_the_next_job_is_throttled() {
        let before = super::OcrProgress {
            current: 4,
            total: 2769,
            paused: false,
            running: true,
            path: "C:/docs/終わった.pdf".into(),
        };
        let trailing = super::OcrProgress {
            current: 5,
            total: 2769,
            paused: false,
            running: true,
            path: String::new(),
        };
        assert!(!super::progress_emit_allowed(
            Some(&before),
            &trailing,
            Some(0)
        ));
        assert_eq!(
            super::finished_file_event("C:/docs/終わった.pdf").map(|event| event.path),
            Some("C:/docs/終わった.pdf".into())
        );
        assert!(super::finished_file_event("  ").is_none());
    }

    #[test]
    fn an_engine_fault_waits_and_keeps_the_message_until_the_engine_changes() {
        assert!(fault_still_blocking("ppocr-small", 0, 45_000, "ppocr-small"));
        assert!(!fault_still_blocking("ppocr-small", 45_000, 45_000, "ppocr-small"));
        let (block, keep) = super::hold_decision(true, false);
        assert!(block && keep);
        let (block, keep) = super::hold_decision(true, true);
        assert!(!block && keep, "retry without clearing the message");
        let (block, keep) = super::hold_decision(false, false);
        assert!(!block && !keep);
    }

    #[test]
    fn a_paused_pdf_keeps_pages_that_already_finished() {
        let saved = [
            super::OcrPageRecord {
                page: 1,
                content_hash: "h".into(),
                engine: "windows".into(),
                ocr_text: "1ページ".into(),
                corrected_text: Some("補正".into()),
                boxes_json: String::new(),
                reading_order: "horizontal".into(),
                status: "ok".into(),
                skip_reason: String::new(),
            },
            super::OcrPageRecord {
                page: 2,
                content_hash: "other".into(),
                engine: "windows".into(),
                ocr_text: "古い".into(),
                corrected_text: None,
                boxes_json: String::new(),
                reading_order: "horizontal".into(),
                status: "ok".into(),
                skip_reason: String::new(),
            },
        ];
        let kept = super::reusable_pages(&saved, "h", "windows");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].page, 1);
        assert_eq!(kept[0].corrected_text.as_deref(), Some("補正"));
    }

    #[test]
    fn a_different_engine_is_read_again_and_a_pause_keeps_the_unread_correction() {
        let windows = super::OcrPageRecord {
            page: 1,
            content_hash: "h".into(),
            engine: "windows".into(),
            ocr_text: "標準の本文です。".into(),
            corrected_text: Some("1ページの補正です。".into()),
            boxes_json: String::new(),
            reading_order: "horizontal".into(),
            status: "ok".into(),
            skip_reason: String::new(),
        };
        let mut second = windows.clone();
        second.page = 2;
        second.corrected_text = Some("2ページの補正です。".into());
        let saved = [windows, second];
        let again = super::reusable_pages(&saved, "h", "ppocr-medium");
        assert!(again.is_empty(), "{again:?}");
        let rendered = [super::OcrPageRecord {
            page: 1,
            content_hash: String::new(),
            engine: String::new(),
            ocr_text: "高精度の本文です。".into(),
            corrected_text: None,
            boxes_json: String::new(),
            reading_order: "horizontal".into(),
            status: "ok".into(),
            skip_reason: String::new(),
        }];
        let merged = super::merge_unreplaced_pages(&saved, &rendered);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].ocr_text, "高精度の本文です。");
        assert_eq!(merged[1].engine, "windows");
        assert_eq!(merged[1].corrected_text.as_deref(), Some("2ページの補正です。"));
    }

    #[test]
    fn stale_ocr_snapshots_from_a_dead_process_are_removed() {
        let dead = std::env::temp_dir().join("argos-ocr-999999999-1.pdf");
        let mine = std::env::temp_dir().join(format!(
            "argos-ocr-look-{}-1.pdf",
            std::process::id()
        ));
        std::fs::write(&dead, b"stale").unwrap();
        std::fs::write(&mine, b"live").unwrap();
        assert_eq!(snapshot_pid("argos-ocr-999999999-1.pdf"), Some(999_999_999));
        assert_eq!(
            snapshot_pid(&format!("argos-ocr-look-{}-1.pdf", std::process::id())),
            Some(std::process::id())
        );
        cleanup_stale_snapshots();
        assert!(!dead.exists());
        assert!(mine.exists());
        let _ = std::fs::remove_file(&mine);
    }
}
