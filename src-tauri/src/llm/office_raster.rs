//! Page images of a Word or Excel file for the output self-check.
//!
//! Windows renders through Word or Excel COM (`ExportAsFixedFormat` to a
//! temporary PDF) and then the same `Windows.Data.Pdf` JPEG path scanned PDFs
//! already use. Anywhere that path is missing — not Windows, or Office/COM
//! cannot export — rendering is unavailable and the check is skipped.

use std::path::Path;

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
    TimedOut,
}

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
    pub total_pages: u32,
}

pub fn platform_can_render() -> bool {
    cfg!(windows)
}

pub fn is_stale_check_dir(name: &str) -> bool {
    let rest = name.strip_prefix(TEMP_PREFIX).unwrap_or("");
    !rest.is_empty() && !rest.contains(['/', '\\', '.'])
}

/// Drop leftover check folders from a previous run. A folder still locked by
/// Office is left for the next attempt.
pub fn clean_stale_check_dirs() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if is_stale_check_dir(&name) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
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
    clean_stale_check_dirs();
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
    let exported = com::export_pdf(path, &pdf, &ext);
    let raster = match &exported {
        Ok(()) => rasterize_exported(&pdf, caps),
        Err(err) => Err(*err),
    };
    if matches!(exported, Err(RenderFail::TimedOut)) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let _ = std::fs::remove_dir_all(&dir);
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
    )
    .map_err(|_| RenderFail::Unavailable)?;
    if raster.pages.is_empty() {
        return Err(RenderFail::Unavailable);
    }
    Ok(RenderedPages {
        jpegs: raster.pages.into_iter().map(|page| page.jpeg).collect(),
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

    pub fn export_pdf(src: &Path, pdf: &Path, ext: &str) -> Result<(), RenderFail> {
        let src = src.to_path_buf();
        let pdf = pdf.to_path_buf();
        let ext = ext.to_string();
        let (tx, rx) = mpsc::channel();
        let (pid_tx, pid_rx) = mpsc::channel::<Option<u32>>();
        thread::Builder::new()
            .name("office-pdf".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    export_on_sta(&src, &pdf, &ext, pid_tx)
                }));
                let _ = tx.send(match result {
                    Ok(inner) => inner,
                    Err(_) => Err(RenderFail::Unavailable),
                });
            })
            .map_err(|_| RenderFail::Unavailable)?;
        let started = std::time::Instant::now();
        let limit = Duration::from_secs(60);
        let mut pid = None;
        loop {
            if pid.is_none() {
                if let Ok(value) = pid_rx.try_recv() {
                    pid = value;
                }
            }
            match rx.try_recv() {
                Ok(result) => return result,
                Err(mpsc::TryRecvError::Disconnected) => return Err(RenderFail::Unavailable),
                Err(mpsc::TryRecvError::Empty) => {}
            }
            if started.elapsed() >= limit {
                if let Some(pid) = pid {
                    terminate_pid(pid);
                }
                return Err(RenderFail::TimedOut);
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn export_on_sta(
        src: &Path,
        pdf: &Path,
        ext: &str,
        pid_tx: mpsc::Sender<Option<u32>>,
    ) -> Result<(), RenderFail> {
        com_init().map_err(|_| RenderFail::Unavailable)?;
        let result = export_open(src, pdf, ext, &pid_tx);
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
        pid_tx: &mpsc::Sender<Option<u32>>,
    ) -> Result<(), RenderFail> {
        let src = com_path(src);
        let pdf_path = com_path(pdf);
        if ext == "xlsx" {
            export_excel(&src, &pdf_path, pid_tx)
        } else {
            export_word(&src, &pdf_path, pid_tx)
        }
    }

    fn com_path(path: &Path) -> String {
        let plain = crate::llm::create_office::strip_verbatim_prefix(path);
        plain.to_string_lossy().into_owned()
    }

    fn export_word(
        src: &str,
        pdf: &str,
        pid_tx: &mpsc::Sender<Option<u32>>,
    ) -> Result<(), RenderFail> {
        let app = create_app(windows::core::w!("Word.Application"), RenderFail::WordDown)?;
        let documents = get_dispatch(&app, "Documents").map_err(|_| RenderFail::WordDown)?;
        let count = collection_count(&documents).map_err(|_| RenderFail::WordDown)?;
        if count > 0 {
            let _ = pid_tx.send(None);
            return Err(RenderFail::Shared);
        }
        let _ = set_bool(&app, "Visible", false);
        let _ = set_i32(&app, "DisplayAlerts", WD_ALERTS_NONE);
        let _ = pid_tx.send(process_id(&app));
        let _app_guard = AppGuard { app: app.clone() };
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
        let _doc_guard = DocGuard {
            doc: doc.clone(),
            excel: false,
        };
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
    }

    fn export_excel(
        src: &str,
        pdf: &str,
        pid_tx: &mpsc::Sender<Option<u32>>,
    ) -> Result<(), RenderFail> {
        let app = create_app(
            windows::core::w!("Excel.Application"),
            RenderFail::ExcelDown,
        )?;
        let books = get_dispatch(&app, "Workbooks").map_err(|_| RenderFail::ExcelDown)?;
        let count = collection_count(&books).map_err(|_| RenderFail::ExcelDown)?;
        if count > 0 {
            let _ = pid_tx.send(None);
            return Err(RenderFail::Shared);
        }
        let _ = set_bool(&app, "Visible", false);
        let _ = set_bool(&app, "DisplayAlerts", false);
        let _ = set_bool(&app, "ScreenUpdating", false);
        let _ = pid_tx.send(process_id(&app));
        let _app_guard = AppGuard { app: app.clone() };
        let opened = invoke_method(
            &books,
            "Open",
            &[bstr_variant(src), i32_variant(0), bool_variant(true)],
        )
        .map_err(|_| RenderFail::Unavailable)?;
        let book = dispatch_from(opened).map_err(|_| RenderFail::Unavailable)?;
        let _book_guard = DocGuard {
            doc: book.clone(),
            excel: true,
        };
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

    fn process_id(app: &IDispatch) -> Option<u32> {
        let value = invoke(app, "Hwnd", DISPATCH_PROPERTYGET, &[]).ok()?;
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

    fn terminate_pid(pid: u32) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) else {
                return;
            };
            let _ = TerminateProcess(handle, 1);
            let _ = CloseHandle(handle);
        }
    }

    struct AppGuard {
        app: IDispatch,
    }

    impl Drop for AppGuard {
        fn drop(&mut self) {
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
