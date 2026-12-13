//! Page images of a Word or Excel file, attached back to the chat model.
//!
//! Windows renders through Word or Excel COM (`ExportAsFixedFormat` to a
//! temporary PDF) and then the same `Windows.Data.Pdf` JPEG path scanned PDFs
//! already use. Anywhere that path is missing — not Windows, or Office/COM
//! cannot export — rendering is unavailable and no page images are attached.

use std::path::Path;
use std::time::{Duration, SystemTime};

#[cfg(windows)]
use super::pdf_win::RasterizePdf;

pub const RENDER_UNAVAILABLE: &str = "ページ画像を作れません。";
pub const TEMP_PREFIX: &str = "argos-office-check-";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderFail {
    Unavailable,
    WordDown,
    ExcelDown,
    /// The automation instance already had documents. It was left alone.
    Shared,
    /// A document appeared in the instance Argos started. It was shown and not closed.
    LeftOpen,
    TimedOut,
}

pub const CHECK_DIR_MAX_AGE: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy)]
pub struct RasterCaps {
    pub max_pages: u32,
    pub later_edge_px: f32,
    pub first_edge_px: f32,
    pub max_jpeg_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct RenderedPages {
    pub jpegs: Vec<Vec<u8>>,
    /// 1-based page numbers, parallel to `jpegs`. Empty means the images are
    /// pages 1, 2, 3, … in order.
    pub page_nos: Vec<u32>,
    pub total_pages: u32,
}

pub fn platform_can_render() -> bool {
    cfg!(windows)
}

pub fn is_stale_check_dir(name: &str) -> bool {
    let rest = name.strip_prefix(TEMP_PREFIX).unwrap_or("");
    !rest.is_empty() && !rest.contains(['/', '\\', '.'])
}

pub fn dir_is_old(modified: SystemTime, now: SystemTime, max_age: Duration) -> bool {
    match now.duration_since(modified) {
        Ok(age) => age >= max_age,
        Err(_) => false,
    }
}

/// `older_than: None` removes every check folder. `Some(age)` removes only
/// folders whose modified time is at least that old, so an in-flight render
/// is left alone.
pub fn should_remove_check_dir(
    name: &str,
    modified: Option<SystemTime>,
    now: SystemTime,
    older_than: Option<Duration>,
) -> bool {
    if !is_stale_check_dir(name) {
        return false;
    }
    match older_than {
        None => true,
        Some(max_age) => modified.is_some_and(|modified| dir_is_old(modified, now, max_age)),
    }
}

pub fn clean_check_dirs_in(root: &Path, older_than: Option<Duration>, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let modified = entry.metadata().and_then(|meta| meta.modified()).ok();
        if should_remove_check_dir(&name, modified, now, older_than) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

pub fn clean_all_check_dirs() {
    clean_check_dirs_in(&std::env::temp_dir(), None, SystemTime::now());
}

pub fn clean_old_check_dirs() {
    clean_check_dirs_in(
        &std::env::temp_dir(),
        Some(CHECK_DIR_MAX_AGE),
        SystemTime::now(),
    );
}

/// The only new process id, if the after-set contains exactly one pid that
/// was not running before.
pub fn sole_new_pid(before: &[u32], after: &[u32]) -> Option<u32> {
    let mut fresh: Vec<u32> = after
        .iter()
        .copied()
        .filter(|pid| *pid != 0 && !before.contains(pid))
        .collect();
    fresh.sort_unstable();
    fresh.dedup();
    if fresh.len() == 1 {
        Some(fresh[0])
    } else {
        None
    }
}

/// Pick the process Argos started. A window pid that disagrees with the
/// single new process is rejected, so a user's Office is not terminated.
pub fn choose_office_pid(before: &[u32], after: &[u32], window_pid: Option<u32>) -> Option<u32> {
    let spawned = sole_new_pid(before, after);
    match (spawned, window_pid) {
        (Some(spawned), Some(window)) if spawned == window => Some(spawned),
        (Some(_), Some(_)) => None,
        (Some(spawned), None) => Some(spawned),
        (None, Some(window))
            if window != 0 && !before.contains(&window) && after.contains(&window) =>
        {
            Some(window)
        }
        _ => None,
    }
}

pub fn exe_name_matches(path: &str, expected: &str) -> bool {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .eq_ignore_ascii_case(expected)
}

/// How long the next render waits for a timed-out export thread. A thread
/// still inside hung COM after this is left in place, and the render is skipped.
pub const LEFTOVER_JOIN_LIMIT: Duration = Duration::from_secs(3);

/// One Office export at a time. A render that timed out leaves its thread
/// here so the next render waits until that thread has left, but only up to
/// [`LEFTOVER_JOIN_LIMIT`].
pub struct RenderQueue {
    leftover: Option<std::thread::JoinHandle<()>>,
}

impl RenderQueue {
    pub fn new() -> Self {
        Self { leftover: None }
    }

    /// `true` when no previous export is still running. `false` when that
    /// thread is still alive after the limit; the handle stays queued.
    pub fn prepare(&mut self) -> bool {
        self.prepare_for(LEFTOVER_JOIN_LIMIT)
    }

    pub fn prepare_for(&mut self, limit: Duration) -> bool {
        let Some(handle) = self.leftover.take() else {
            return true;
        };
        let started = std::time::Instant::now();
        while !handle.is_finished() {
            if started.elapsed() >= limit {
                self.leftover = Some(handle);
                return false;
            }
            let slice = Duration::from_millis(50).min(limit.saturating_sub(started.elapsed()));
            if slice.is_zero() {
                self.leftover = Some(handle);
                return false;
            }
            std::thread::sleep(slice);
        }
        let _ = handle.join();
        true
    }

    pub fn complete(&mut self, handle: std::thread::JoinHandle<()>, abandon: bool) {
        if abandon {
            self.leftover = Some(handle);
        } else {
            let _ = handle.join();
        }
    }
}

fn render_queue() -> &'static std::sync::Mutex<RenderQueue> {
    static QUEUE: std::sync::OnceLock<std::sync::Mutex<RenderQueue>> = std::sync::OnceLock::new();
    QUEUE.get_or_init(|| std::sync::Mutex::new(RenderQueue::new()))
}

pub fn render_office_pages(path: &Path, caps: RasterCaps) -> Result<RenderedPages, RenderFail> {
    #[cfg(windows)]
    {
        render_on_windows(path, caps)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, caps);
        Err(RenderFail::Unavailable)
    }
}

#[cfg(windows)]
fn render_on_windows(path: &Path, caps: RasterCaps) -> Result<RenderedPages, RenderFail> {
    match render_inner(path, caps) {
        Ok(pages) => Ok(pages),
        Err(RenderFail::Unavailable) => Err(RenderFail::Unavailable),
        Err(err) => {
            eprintln!("argos: office page images: {err:?}");
            Err(err)
        }
    }
}

#[cfg(windows)]
fn render_inner(path: &Path, caps: RasterCaps) -> Result<RenderedPages, RenderFail> {
    let mut queue = render_queue().lock().unwrap_or_else(|err| err.into_inner());
    if !queue.prepare() {
        return Err(RenderFail::TimedOut);
    }
    clean_old_check_dirs();
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "docx" && ext != "xlsx" {
        return Err(RenderFail::Unavailable);
    }
    let dir = std::env::temp_dir().join(format!("{TEMP_PREFIX}{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).map_err(|_| RenderFail::Unavailable)?;
    let pdf = dir.join("pages.pdf");
    let job = com::export_pdf(path, &pdf, &ext);
    let raster = match &job.result {
        Ok(()) => rasterize_exported(&pdf, caps),
        Err(err) => Err(*err),
    };
    if job.abandoned {
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = std::fs::remove_dir_all(&dir);
    queue.complete(job.worker, job.abandoned);
    raster
}

#[cfg(windows)]
fn rasterize_exported(pdf: &Path, caps: RasterCaps) -> Result<RenderedPages, RenderFail> {
    let raster: RasterizePdf = super::pdf_win::rasterize_pdf_limited(
        pdf,
        caps.max_pages.max(1),
        caps.later_edge_px,
        caps.first_edge_px,
        caps.max_jpeg_bytes,
        true,
    )
    .map_err(|_| RenderFail::Unavailable)?;
    if raster.pages.is_empty() {
        return Ok(RenderedPages {
            jpegs: Vec::new(),
            page_nos: Vec::new(),
            total_pages: raster.total_pages,
        });
    }
    let page_nos = raster.pages.iter().map(|page| page.page_no).collect();
    Ok(RenderedPages {
        jpegs: raster.pages.into_iter().map(|page| page.jpeg).collect(),
        page_nos,
        total_pages: raster.total_pages,
    })
}

#[cfg(windows)]
mod com {
    use super::*;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use windows::core::{BSTR, GUID, PCWSTR};
    use windows::Win32::System::Com::{
        CLSIDFromProgID, CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch,
        CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, DISPATCH_FLAGS, DISPATCH_METHOD,
        DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS, EXCEPINFO,
    };
    use windows::Win32::System::Variant::{VariantClear, VariantInit, VARIANT};

    const WD_EXPORT_PDF: i32 = 17;
    const WD_DO_NOT_SAVE: i32 = 0;
    const WD_ALERTS_NONE: i32 = 0;
    const XL_TYPE_PDF: i32 = 0;

    pub(super) struct ExportJob {
        pub(super) result: Result<(), RenderFail>,
        pub(super) worker: thread::JoinHandle<()>,
        /// The worker was still inside COM after the timeout, so the caller
        /// must not start another export until that thread has been joined.
        pub(super) abandoned: bool,
    }

    pub fn export_pdf(src: &Path, pdf: &Path, ext: &str) -> ExportJob {
        let src = src.to_path_buf();
        let pdf = pdf.to_path_buf();
        let ext = ext.to_string();
        let (tx, rx) = mpsc::channel();
        let permit = std::sync::Arc::new(std::sync::Mutex::new(HeldOffice::new()));
        let permit_worker = permit.clone();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_worker = stop.clone();
        let worker = thread::Builder::new()
            .name("office-pdf".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    export_on_sta(&src, &pdf, &ext, &permit_worker, &stop_worker)
                }));
                let _ = tx.send(match result {
                    Ok(inner) => inner,
                    Err(_) => Err(RenderFail::Unavailable),
                });
            })
            .ok();
        let Some(worker) = worker else {
            return ExportJob {
                result: Err(RenderFail::Unavailable),
                worker: thread::spawn(|| {}),
                abandoned: false,
            };
        };
        let started = std::time::Instant::now();
        let limit = Duration::from_secs(60);
        let mut abandoned = false;
        let result = loop {
            match rx.try_recv() {
                Ok(result) => break result,
                Err(mpsc::TryRecvError::Disconnected) => break Err(RenderFail::Unavailable),
                Err(mpsc::TryRecvError::Empty) => {}
            }
            if started.elapsed() >= limit {
                // The STA thread re-checks the document count when it next
                // notices this flag. If it is blocked inside a COM call, it
                // cannot, and the held process is terminated after the name check.
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
                thread::sleep(Duration::from_secs(2));
                match rx.try_recv() {
                    Ok(result) => break result,
                    _ => {
                        abandoned = true;
                        if let Some(tracked) = take_process(&permit) {
                            terminate_tracked(tracked);
                        }
                        break Err(RenderFail::TimedOut);
                    }
                }
            }
            thread::sleep(Duration::from_millis(100));
        };
        if !abandoned {
            if let Some(tracked) = take_process(&permit) {
                close_tracked(tracked);
            }
        }
        ExportJob {
            result,
            worker,
            abandoned,
        }
    }

    fn export_on_sta(
        src: &Path,
        pdf: &Path,
        ext: &str,
        permit: &std::sync::Arc<std::sync::Mutex<HeldOffice>>,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<(), RenderFail> {
        com_init().map_err(|_| RenderFail::Unavailable)?;
        let result = export_open(src, pdf, ext, permit, stop);
        com_uninit();
        result
    }

    fn com_init() -> Result<(), String> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED)
                .ok()
                .map_err(|err| format!("COM を初期化できません（{err}）。"))
        }
    }

    fn com_uninit() {
        unsafe { CoUninitialize() }
    }

    fn export_open(
        src: &Path,
        pdf: &Path,
        ext: &str,
        permit: &std::sync::Arc<std::sync::Mutex<HeldOffice>>,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<(), RenderFail> {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(RenderFail::TimedOut);
        }
        let src = com_path(src);
        let pdf_path = com_path(pdf);
        if ext == "xlsx" {
            export_excel(&src, &pdf_path, permit, stop)
        } else {
            export_word(&src, &pdf_path, permit, stop)
        }
    }

    fn com_path(path: &Path) -> String {
        let plain = crate::llm::create_office::strip_verbatim_prefix(path);
        plain.to_string_lossy().into_owned()
    }

    fn export_word(
        src: &str,
        pdf: &str,
        permit: &std::sync::Arc<std::sync::Mutex<HeldOffice>>,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<(), RenderFail> {
        let before = pids_named("WINWORD.EXE");
        let app = create_app(windows::core::w!("Word.Application"), RenderFail::WordDown)?;
        let owned = claim_started(&app, &before, "WINWORD.EXE", permit);
        let documents = get_dispatch(&app, "Documents").map_err(|_| RenderFail::WordDown)?;
        let count = collection_count(&documents).map_err(|_| RenderFail::WordDown)?;
        if let Some(err) = refuse_unowned(&app, permit, owned, count, before.is_empty()) {
            return Err(err);
        }
        let _ = set_bool(&app, "Visible", false);
        let _ = set_i32(&app, "DisplayAlerts", WD_ALERTS_NONE);
        let left_open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let outcome = {
            let _app_guard = AppGuard {
                app: app.clone(),
                excel: false,
                ignore_remote_was: None,
                collection: "Documents",
                permit: permit.clone(),
                left_open: left_open.clone(),
            };
            (|| {
                if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(RenderFail::TimedOut);
                }
                let opened = invoke_method(
                    &documents,
                    "Open",
                    &[
                        bstr_variant(src),
                        bool_variant(false),
                        bool_variant(true),
                        bool_variant(false),
                    ],
                )
                .map_err(|_| RenderFail::Unavailable)?;
                let doc = dispatch_from(opened).map_err(|_| RenderFail::Unavailable)?;
                confirm_window_pid(&app, &before, "WINWORD.EXE", permit);
                let _doc_guard = DocGuard {
                    doc: doc.clone(),
                    excel: false,
                };
                if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(RenderFail::TimedOut);
                }
                invoke_method(
                    &doc,
                    "ExportAsFixedFormat",
                    &[
                        bstr_variant(pdf),
                        i32_variant(WD_EXPORT_PDF),
                        bool_variant(false),
                        i32_variant(0),
                        i32_variant(0),
                    ],
                )
                .map_err(|_| RenderFail::Unavailable)?;
                written(pdf)
            })()
        };
        prefer_left_open(&left_open, outcome)
    }

    fn export_excel(
        src: &str,
        pdf: &str,
        permit: &std::sync::Arc<std::sync::Mutex<HeldOffice>>,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<(), RenderFail> {
        let before = pids_named("EXCEL.EXE");
        let app = create_app(
            windows::core::w!("Excel.Application"),
            RenderFail::ExcelDown,
        )?;
        let owned = claim_started(&app, &before, "EXCEL.EXE", permit);
        let books = get_dispatch(&app, "Workbooks").map_err(|_| RenderFail::ExcelDown)?;
        let count = collection_count(&books).map_err(|_| RenderFail::ExcelDown)?;
        if let Some(err) = refuse_unowned(&app, permit, owned, count, before.is_empty()) {
            return Err(err);
        }
        let ignore_remote_was = get_bool(&app, "IgnoreRemoteRequests");
        let _ = set_bool(&app, "IgnoreRemoteRequests", true);
        let _ = set_bool(&app, "Visible", false);
        let _ = set_bool(&app, "DisplayAlerts", false);
        let _ = set_bool(&app, "ScreenUpdating", false);
        let left_open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let outcome = {
            let _app_guard = AppGuard {
                app: app.clone(),
                excel: true,
                ignore_remote_was,
                collection: "Workbooks",
                permit: permit.clone(),
                left_open: left_open.clone(),
            };
            (|| {
                if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(RenderFail::TimedOut);
                }
                let opened = invoke_method(
                    &books,
                    "Open",
                    &[bstr_variant(src), i32_variant(0), bool_variant(true)],
                )
                .map_err(|_| RenderFail::Unavailable)?;
                let book = dispatch_from(opened).map_err(|_| RenderFail::Unavailable)?;
                confirm_window_pid(&app, &before, "EXCEL.EXE", permit);
                let _book_guard = DocGuard {
                    doc: book.clone(),
                    excel: true,
                };
                if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(RenderFail::TimedOut);
                }
                invoke_method(
                    &book,
                    "ExportAsFixedFormat",
                    &[
                        i32_variant(XL_TYPE_PDF),
                        bstr_variant(pdf),
                        i32_variant(0),
                        bool_variant(true),
                        bool_variant(false),
                    ],
                )
                .map_err(|_| RenderFail::Unavailable)?;
                written(pdf)
            })()
        };
        prefer_left_open(&left_open, outcome)
    }

    /// An instance Argos did not start is left untouched. A new instance that
    /// already has documents is shown and not closed.
    fn refuse_unowned(
        app: &IDispatch,
        permit: &std::sync::Mutex<HeldOffice>,
        owned: bool,
        count: i32,
        no_office_before: bool,
    ) -> Option<RenderFail> {
        if owned && count == 0 {
            return None;
        }
        // The pid snapshot can miss a process we just started when nothing
        // with that name was running. Quit is still safe; a hang cannot be killed.
        if !owned && count == 0 && no_office_before {
            permit.lock().unwrap_or_else(|err| err.into_inner()).owned = true;
            return None;
        }
        release_process(permit);
        if owned && count > 0 {
            let _ = set_bool(app, "Visible", true);
            Some(RenderFail::LeftOpen)
        } else {
            Some(RenderFail::Shared)
        }
    }

    fn prefer_left_open(
        left_open: &std::sync::atomic::AtomicBool,
        result: Result<(), RenderFail>,
    ) -> Result<(), RenderFail> {
        if left_open.load(std::sync::atomic::Ordering::SeqCst) {
            Err(RenderFail::LeftOpen)
        } else {
            result
        }
    }

    fn claim_started(
        app: &IDispatch,
        before: &[u32],
        exe: &'static str,
        permit: &std::sync::Mutex<HeldOffice>,
    ) -> bool {
        let after = pids_named(exe);
        let window = process_id(app);
        let mut slot = permit.lock().unwrap_or_else(|err| err.into_inner());
        let Some(pid) = choose_office_pid(before, &after, window) else {
            slot.owned = false;
            return false;
        };
        slot.owned = true;
        if let Some(tracked) = open_tracked(pid, exe) {
            slot.process = Some(tracked);
        }
        true
    }

    fn confirm_window_pid(
        app: &IDispatch,
        before: &[u32],
        exe: &'static str,
        permit: &std::sync::Mutex<HeldOffice>,
    ) {
        let after = pids_named(exe);
        let window = active_window_pid(app).or_else(|| process_id(app));
        let chosen = choose_office_pid(before, &after, window);
        let mut slot = permit.lock().unwrap_or_else(|err| err.into_inner());
        if chosen.is_none() {
            if let Some(tracked) = slot.process.take() {
                close_tracked(tracked);
            }
            slot.disowned = true;
            return;
        }
        let current = slot.process.as_ref().map(|tracked| tracked.pid);
        if chosen == current {
            return;
        }
        if let Some(tracked) = slot.process.take() {
            close_tracked(tracked);
        }
        if let Some(pid) = chosen {
            if let Some(tracked) = open_tracked(pid, exe) {
                slot.process = Some(tracked);
            }
        }
    }

    fn release_process(permit: &std::sync::Mutex<HeldOffice>) {
        if let Some(tracked) = permit
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .process
            .take()
        {
            close_tracked(tracked);
        }
    }

    fn take_process(permit: &std::sync::Mutex<HeldOffice>) -> Option<TrackedProcess> {
        permit
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .process
            .take()
    }

    fn written(pdf: &str) -> Result<(), RenderFail> {
        let meta = std::fs::metadata(pdf).map_err(|_| RenderFail::Unavailable)?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(RenderFail::Unavailable);
        }
        Ok(())
    }

    fn create_app(progid: PCWSTR, down: RenderFail) -> Result<IDispatch, RenderFail> {
        unsafe {
            let clsid = CLSIDFromProgID(progid).map_err(|_| down)?;
            CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER).map_err(|_| down)
        }
    }

    fn collection_count(collection: &IDispatch) -> Result<i32, ()> {
        let value = invoke(collection, "Count", DISPATCH_PROPERTYGET, &[]).map_err(|_| ())?;
        i32_from_variant(&value).ok_or(())
    }

    fn i32_from_variant(value: &VARIANT) -> Option<i32> {
        i32::try_from(value).ok().or_else(|| {
            i64::try_from(value)
                .ok()
                .and_then(|n| i32::try_from(n).ok())
        })
    }

    struct TrackedProcess {
        pid: u32,
        raw: isize,
        exe: &'static str,
    }

    struct HeldOffice {
        process: Option<TrackedProcess>,
        owned: bool,
        disowned: bool,
    }

    impl HeldOffice {
        fn new() -> Self {
            Self {
                process: None,
                owned: false,
                disowned: false,
            }
        }
    }

    fn process_id(app: &IDispatch) -> Option<u32> {
        hwnd_pid(app, "Hwnd")
    }

    fn active_window_pid(app: &IDispatch) -> Option<u32> {
        let window = get_dispatch(app, "ActiveWindow").ok()?;
        hwnd_pid(&window, "Hwnd")
    }

    fn hwnd_pid(obj: &IDispatch, name: &str) -> Option<u32> {
        let value = invoke(obj, name, DISPATCH_PROPERTYGET, &[]).ok()?;
        let hwnd = i32_from_variant(&value).unwrap_or(0);
        if hwnd == 0 {
            return None;
        }
        unsafe {
            let mut pid = 0u32;
            let handle = windows::Win32::Foundation::HWND(hwnd as *mut std::ffi::c_void);
            let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                handle,
                Some(&mut pid),
            );
            if pid == 0 {
                None
            } else {
                Some(pid)
            }
        }
    }

    fn pids_named(exe: &str) -> Vec<u32> {
        listed_pids()
            .into_iter()
            .filter(|pid| process_exe_name(*pid).is_some_and(|name| name.eq_ignore_ascii_case(exe)))
            .collect()
    }

    fn listed_pids() -> Vec<u32> {
        use windows::Win32::System::ProcessStatus::EnumProcesses;
        let mut cap = 1024usize;
        loop {
            let mut buf = vec![0u32; cap];
            let mut needed = 0u32;
            let bytes = (buf.len() * std::mem::size_of::<u32>()) as u32;
            if unsafe { EnumProcesses(buf.as_mut_ptr(), bytes, &mut needed) }.is_err() {
                return Vec::new();
            }
            if needed < bytes {
                let count = needed as usize / std::mem::size_of::<u32>();
                buf.truncate(count);
                return buf;
            }
            cap = cap
                .saturating_mul(2)
                .max(needed as usize / std::mem::size_of::<u32>() + 64);
        }
    }

    fn process_exe_name(pid: u32) -> Option<String> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        if pid == 0 {
            return None;
        }
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let name = image_base_name(handle);
        let _ = unsafe { CloseHandle(handle) };
        name
    }

    fn image_base_name(handle: windows::Win32::Foundation::HANDLE) -> Option<String> {
        use windows::core::PWSTR;
        use windows::Win32::System::Threading::QueryFullProcessImageNameW;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                handle,
                windows::Win32::System::Threading::PROCESS_NAME_FORMAT(0),
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .ok()?;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_string)
    }

    fn open_tracked(pid: u32, exe: &'static str) -> Option<TrackedProcess> {
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        };
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE;
        let handle = unsafe { OpenProcess(access, false, pid) }.ok()?;
        let matched = image_base_name(handle).is_some_and(|name| exe_name_matches(&name, exe));
        if !matched {
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
            return None;
        }
        Some(TrackedProcess {
            pid,
            raw: handle.0 as isize,
            exe,
        })
    }

    fn terminate_tracked(tracked: TrackedProcess) {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::Threading::TerminateProcess;
        let handle = HANDLE(tracked.raw as *mut std::ffi::c_void);
        if image_base_name(handle).is_some_and(|name| exe_name_matches(&name, tracked.exe)) {
            let _ = unsafe { TerminateProcess(handle, 1) };
        }
        let _ = unsafe { CloseHandle(handle) };
    }

    fn close_tracked(tracked: TrackedProcess) {
        let handle = windows::Win32::Foundation::HANDLE(tracked.raw as *mut std::ffi::c_void);
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
    }

    fn get_bool(obj: &IDispatch, name: &str) -> Option<bool> {
        let value = invoke(obj, name, DISPATCH_PROPERTYGET, &[]).ok()?;
        bool::try_from(&value).ok()
    }

    struct AppGuard {
        app: IDispatch,
        excel: bool,
        ignore_remote_was: Option<bool>,
        collection: &'static str,
        permit: std::sync::Arc<std::sync::Mutex<HeldOffice>>,
        left_open: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl Drop for AppGuard {
        fn drop(&mut self) {
            if self.excel {
                let restore = self.ignore_remote_was.unwrap_or(false);
                let _ = set_bool(&self.app, "IgnoreRemoteRequests", restore);
            }
            let held = self.permit.lock().unwrap_or_else(|err| err.into_inner());
            let disowned = held.disowned || !held.owned;
            drop(held);
            let count = get_dispatch(&self.app, self.collection)
                .ok()
                .and_then(|collection| collection_count(&collection).ok());
            if disowned || count.is_none_or(|count| count > 0) {
                let _ = set_bool(&self.app, "Visible", true);
                self.left_open
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                return;
            }
            let _ = set_bool(&self.app, "DisplayAlerts", false);
            let _ = invoke_method0(&self.app, "Quit");
        }
    }

    struct DocGuard {
        doc: IDispatch,
        excel: bool,
    }

    impl Drop for DocGuard {
        fn drop(&mut self) {
            if self.excel {
                let _ = invoke_method(&self.doc, "Close", &[bool_variant(false)]);
            } else {
                let _ = set_i32(&self.doc, "Saved", -1);
                let _ = invoke_method(&self.doc, "Close", &[i32_variant(WD_DO_NOT_SAVE)]);
            }
        }
    }

    fn get_dispatch(obj: &IDispatch, name: &str) -> Result<IDispatch, String> {
        dispatch_from(invoke(obj, name, DISPATCH_PROPERTYGET, &[])?)
    }

    fn dispatch_from(value: VARIANT) -> Result<IDispatch, String> {
        IDispatch::try_from(&value)
            .map_err(|err| format!("Office のオブジェクトを受け取れません（{err}）。"))
    }

    fn invoke_method0(obj: &IDispatch, name: &str) -> Result<VARIANT, String> {
        invoke(obj, name, DISPATCH_METHOD, &[])
    }

    /// `args` are in VBA order. COM receives them reversed.
    fn invoke_method(obj: &IDispatch, name: &str, args: &[VARIANT]) -> Result<VARIANT, String> {
        let mut reversed = args.to_vec();
        reversed.reverse();
        invoke(obj, name, DISPATCH_METHOD, &reversed)
    }

    fn set_bool(obj: &IDispatch, name: &str, value: bool) -> Result<(), String> {
        set_prop(obj, name, bool_variant(value))
    }

    fn set_i32(obj: &IDispatch, name: &str, value: i32) -> Result<(), String> {
        set_prop(obj, name, i32_variant(value))
    }

    fn set_prop(obj: &IDispatch, name: &str, mut arg: VARIANT) -> Result<(), String> {
        unsafe {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut dispid = 0i32;
            let name_ptr = PCWSTR::from_raw(wide.as_ptr());
            obj.GetIDsOfNames(&GUID::zeroed(), &name_ptr, 1, 0, &mut dispid)
                .map_err(|err| format!("GetIDsOfNames({name}): {err}"))?;
            let mut named = -3i32;
            let params = DISPPARAMS {
                rgvarg: &mut arg,
                rgdispidNamedArgs: &mut named,
                cArgs: 1,
                cNamedArgs: 1,
            };
            let mut result = VariantInit();
            let mut excep = EXCEPINFO::default();
            let mut arg_err = 0u32;
            let hr = obj.Invoke(
                dispid,
                &GUID::zeroed(),
                0,
                DISPATCH_PROPERTYPUT,
                &params,
                Some(&mut result),
                Some(&mut excep),
                Some(&mut arg_err),
            );
            let _ = VariantClear(&mut arg);
            let _ = VariantClear(&mut result);
            hr.map_err(|err| invoke_err(name, &excep, err))?;
            Ok(())
        }
    }

    fn invoke(
        obj: &IDispatch,
        name: &str,
        flags: DISPATCH_FLAGS,
        args: &[VARIANT],
    ) -> Result<VARIANT, String> {
        unsafe {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut dispid = 0i32;
            let name_ptr = PCWSTR::from_raw(wide.as_ptr());
            obj.GetIDsOfNames(&GUID::zeroed(), &name_ptr, 1, 0, &mut dispid)
                .map_err(|err| format!("GetIDsOfNames({name}): {err}"))?;
            let mut args_owned: Vec<VARIANT> = args.to_vec();
            let mut params = DISPPARAMS::default();
            if !args_owned.is_empty() {
                params.cArgs = args_owned.len() as u32;
                params.rgvarg = args_owned.as_mut_ptr();
            }
            let mut result = VariantInit();
            let mut excep = EXCEPINFO::default();
            let mut arg_err = 0u32;
            let hr = obj.Invoke(
                dispid,
                &GUID::zeroed(),
                0,
                flags,
                &params,
                Some(&mut result),
                Some(&mut excep),
                Some(&mut arg_err),
            );
            for arg in &mut args_owned {
                let _ = VariantClear(arg);
            }
            hr.map_err(|err| invoke_err(name, &excep, err))?;
            Ok(result)
        }
    }

    fn invoke_err(name: &str, excep: &EXCEPINFO, err: windows::core::Error) -> String {
        let desc = if !excep.bstrDescription.is_empty() {
            excep.bstrDescription.to_string()
        } else {
            err.to_string()
        };
        format!("Invoke({name}): {desc}")
    }

    fn bstr_variant(text: &str) -> VARIANT {
        VARIANT::from(BSTR::from(text))
    }

    fn i32_variant(value: i32) -> VARIANT {
        VARIANT::from(value)
    }

    fn bool_variant(value: bool) -> VARIANT {
        VARIANT::from(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_dir_modified(path: &Path, when: SystemTime) {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // A directory needs FILE_FLAG_BACKUP_SEMANTICS to open, and
            // FILE_WRITE_ATTRIBUTES so SetFileTime is allowed. GENERIC_READ
            // is not enough on Windows.
            const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            let file = std::fs::OpenOptions::new()
                .access_mode(FILE_WRITE_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .unwrap();
            file.set_modified(when).unwrap();
        }
        #[cfg(not(windows))]
        {
            std::fs::File::open(path)
                .unwrap()
                .set_modified(when)
                .unwrap();
        }
    }

    #[test]
    fn render_without_office_pdf_support_is_unavailable() {
        if platform_can_render() {
            return;
        }
        let err = render_office_pages(
            Path::new("memo.docx"),
            RasterCaps {
                max_pages: 2,
                later_edge_px: 512.0,
                first_edge_px: 768.0,
                max_jpeg_bytes: 96 * 1024,
            },
        )
        .unwrap_err();
        assert_eq!(err, RenderFail::Unavailable);
    }

    #[test]
    fn stale_check_dirs_match_only_this_prefix() {
        assert!(is_stale_check_dir("argos-office-check-abc"));
        assert!(!is_stale_check_dir("argos-office-check-"));
        assert!(!is_stale_check_dir("argos-office-other"));
        assert!(!is_stale_check_dir("argos-office-check-a/b"));
    }

    #[test]
    fn young_check_dirs_stay_until_startup_cleanup() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let young = now - Duration::from_secs(30);
        let old = now - Duration::from_secs(11 * 60);
        let future = now + Duration::from_secs(60);
        let name = "argos-office-check-abc";
        assert!(!should_remove_check_dir(
            name,
            Some(young),
            now,
            Some(CHECK_DIR_MAX_AGE)
        ));
        assert!(should_remove_check_dir(
            name,
            Some(old),
            now,
            Some(CHECK_DIR_MAX_AGE)
        ));
        assert!(!should_remove_check_dir(
            name,
            Some(future),
            now,
            Some(CHECK_DIR_MAX_AGE)
        ));
        assert!(!should_remove_check_dir(
            name,
            None,
            now,
            Some(CHECK_DIR_MAX_AGE)
        ));
        assert!(should_remove_check_dir(name, Some(young), now, None));
        assert!(!should_remove_check_dir("other", Some(old), now, None));

        let root = std::env::temp_dir().join(format!("argos-office-age-{}", uuid::Uuid::new_v4()));
        let young_dir = root.join(format!("{TEMP_PREFIX}young"));
        let old_dir = root.join(format!("{TEMP_PREFIX}old"));
        let other = root.join("notes");
        std::fs::create_dir_all(&young_dir).unwrap();
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        set_dir_modified(
            &old_dir,
            SystemTime::now() - CHECK_DIR_MAX_AGE - Duration::from_secs(5),
        );
        clean_check_dirs_in(&root, Some(CHECK_DIR_MAX_AGE), SystemTime::now());
        assert!(young_dir.is_dir());
        assert!(!old_dir.exists());
        assert!(other.is_dir());
        clean_check_dirs_in(&root, None, SystemTime::now());
        assert!(!young_dir.exists());
        assert!(other.is_dir());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn office_pid_is_the_single_new_process_unless_the_window_disagrees() {
        assert_eq!(sole_new_pid(&[1, 2], &[2, 1, 9, 9]), Some(9));
        assert_eq!(sole_new_pid(&[1], &[1, 4, 5]), None);
        assert_eq!(sole_new_pid(&[1], &[1, 0]), None);
        assert_eq!(choose_office_pid(&[1], &[1, 9], Some(9)), Some(9));
        assert_eq!(choose_office_pid(&[1], &[1, 9], Some(4)), None);
        assert_eq!(choose_office_pid(&[1], &[1, 9], None), Some(9));
        assert_eq!(choose_office_pid(&[1, 4], &[1, 4], Some(4)), None);
        assert_eq!(choose_office_pid(&[1], &[1, 4, 5], Some(4)), Some(4));
        assert_eq!(choose_office_pid(&[1], &[1], Some(4)), None);
        assert!(exe_name_matches(
            r"C:\Program Files\Microsoft Office\WINWORD.EXE",
            "winword.exe"
        ));
        assert!(!exe_name_matches(r"C:\Office\EXCEL.EXE", "WINWORD.EXE"));
    }

    #[test]
    fn render_queue_joins_the_leftover_thread_before_the_next_render() {
        use std::sync::{Arc, Mutex};
        use std::thread;

        let release = Arc::new(Mutex::new(false));
        let started = Arc::new(Mutex::new(false));
        let handle = {
            let release = release.clone();
            let started = started.clone();
            thread::spawn(move || {
                *started.lock().unwrap() = true;
                while !*release.lock().unwrap() {
                    thread::sleep(Duration::from_millis(5));
                }
            })
        };
        let mut queue = RenderQueue::new();
        queue.complete(handle, true);
        while !*started.lock().unwrap() {
            thread::sleep(Duration::from_millis(5));
        }
        let queue = Arc::new(Mutex::new(queue));
        let waiting = queue.clone();
        let joiner = thread::spawn(move || {
            waiting.lock().unwrap().prepare();
        });
        thread::sleep(Duration::from_millis(40));
        assert!(!joiner.is_finished());
        *release.lock().unwrap() = true;
        joiner.join().unwrap();
        assert!(queue.lock().unwrap().prepare());
    }

    #[test]
    fn render_queue_releases_the_mutex_when_a_leftover_stays_stuck() {
        use std::sync::{mpsc, Arc, Mutex};
        use std::thread;

        let (tx, rx) = mpsc::channel::<()>();
        let handle = thread::spawn(move || {
            let _ = rx.recv();
        });
        let mut queue = RenderQueue::new();
        queue.complete(handle, true);
        let queue = Arc::new(Mutex::new(queue));
        let waiting = queue.clone();
        let limit = Duration::from_millis(200);
        let joiner = thread::spawn(move || {
            let started = std::time::Instant::now();
            let mut guard = waiting.lock().unwrap();
            let ready = guard.prepare_for(limit);
            let elapsed = started.elapsed();
            drop(guard);
            (ready, elapsed)
        });
        let (ready, elapsed) = joiner.join().unwrap();
        assert!(!ready);
        assert!(elapsed >= limit);
        assert!(elapsed < Duration::from_secs(2));
        let started = std::time::Instant::now();
        assert!(!queue.lock().unwrap().prepare_for(Duration::ZERO));
        assert!(started.elapsed() < Duration::from_millis(500));
        drop(tx);
        assert!(queue.lock().unwrap().prepare_for(Duration::from_secs(2)));
    }

    #[test]
    fn first_page_edge_is_larger_than_the_rest() {
        let caps = RasterCaps {
            max_pages: 2,
            later_edge_px: 512.0,
            first_edge_px: 768.0,
            max_jpeg_bytes: 96 * 1024,
        };
        assert!(caps.first_edge_px > caps.later_edge_px);
        assert!(caps.first_edge_px <= 768.0);
        assert!(caps.max_jpeg_bytes <= 96 * 1024);
    }
}
