//! Rasterize scanned PDFs to JPEG pages via Windows.Data.Pdf.

use std::path::Path;

#[cfg(windows)]
use crate::llm::files::IMAGE_MAX_BYTES;

pub const MAX_PDF_OCR_PAGES: u32 = 20;
/// Same ceiling as the indexer. A scan that was indexed must still open here.
pub const MAX_PDF_BYTES: u64 = 100 * 1024 * 1024;
const PDF_RENDER_DPI: f32 = 150.0;
const PDF_DIP_DPI: f32 = 96.0;
const PDF_MAX_EDGE_PX: f32 = 1600.0;
/// Index-time OCR long edge. The UI preview stays at [`PDF_MAX_EDGE_PX`].
/// 2560 is about 220 DPI on A4: 2.56× the pixels of the old 1600 edge, and the
/// bitmap stays within 2560² pixels (about 25 MB of BGRA). Windows OCR may
/// still clamp to its own max dimension, often 2048.
pub const OCR_PDF_LONG_EDGE: u32 = 2560;
#[cfg(windows)]
const PDF_MIN_EDGE_PX: u32 = 320;

#[derive(Debug, Clone)]
pub struct RasterPage {
    pub page_no: u32,
    pub jpeg: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct RasterizePdf {
    pub pages: Vec<RasterPage>,
    pub total_pages: u32,
    pub truncated: bool,
}

pub fn pdf_page_paragraph_id(page_no: u32) -> String {
    format!("pdf-page:{page_no}")
}

pub fn pdf_page_title(filename: &str, page_no: u32) -> String {
    format!("{filename}（{page_no}ページ目）")
}

pub fn truncation_warning(kept: u32, total: u32) -> String {
    format!("先頭{kept}ページだけ読み取ります（全{total}ページ）。")
}

/// One page that cannot be compressed is skipped. The rest of the file is still checked.
pub fn page_too_large_to_attach(keep_last: bool, err: &str) -> bool {
    keep_last && err.contains("大きすぎます")
}

/// 1-based pages for an Office self-check. At most `max_pages`.
/// A longer document keeps the first `max_pages - 1` pages and the last page.
pub fn office_page_numbers(total_pages: u32, max_pages: u32) -> Vec<u32> {
    let max_pages = max_pages.max(1);
    let total = total_pages.max(1);
    if total <= max_pages {
        return (1..=total).collect();
    }
    let lead = max_pages.saturating_sub(1).max(1);
    let mut pages: Vec<u32> = (1..=lead.min(total)).collect();
    if pages.last().copied() != Some(total) {
        pages.push(total);
    }
    pages
}

pub fn dest_size(width: f32, height: f32, scale: f32) -> (u32, u32) {
    dest_size_capped(width, height, scale, PDF_MAX_EDGE_PX)
}

/// Like [`dest_size`], with an explicit long-edge cap in pixels.
pub fn dest_size_capped(width: f32, height: f32, scale: f32, max_edge: f32) -> (u32, u32) {
    let max_edge = if max_edge.is_finite() && max_edge >= 1.0 {
        max_edge
    } else {
        PDF_MAX_EDGE_PX
    };
    let w = (width * PDF_RENDER_DPI / PDF_DIP_DPI).max(1.0) * scale;
    let h = (height * PDF_RENDER_DPI / PDF_DIP_DPI).max(1.0) * scale;
    let long = w.max(h);
    let fit = if long > max_edge {
        max_edge / long
    } else {
        1.0
    };
    (
        (w * fit).round().max(1.0) as u32,
        (h * fit).round().max(1.0) as u32,
    )
}

/// Preview bitmap size. Width is clamped, then the long edge stays within
/// [`PDF_MAX_EDGE_PX`] so a tall page cannot allocate a huge bitmap.
pub fn preview_dest(page_w: f32, page_h: f32, target_w: u32) -> (u32, u32) {
    if page_w <= 0.0 || page_h <= 0.0 {
        return (1, 1);
    }
    let dest_w = (target_w as f32).clamp(64.0, PDF_MAX_EDGE_PX);
    let dest_h = (dest_w * (page_h / page_w)).round().max(1.0);
    let long = dest_w.max(dest_h);
    let fit = if long > PDF_MAX_EDGE_PX {
        PDF_MAX_EDGE_PX / long
    } else {
        1.0
    };
    (
        (dest_w * fit).round().max(1.0) as u32,
        (dest_h * fit).round().max(1.0) as u32,
    )
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfPageSize {
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfPreviewInfo {
    pub page_count: u32,
    pub pages: Vec<PdfPageSize>,
}

pub fn pdf_preview_unsupported() -> String {
    "PDFのページ画像は Windows のみです。".into()
}

#[cfg(not(windows))]
pub fn rasterize_pdf(_path: &Path) -> Result<RasterizePdf, String> {
    Err("スキャンPDFの画像化は Windows のみです。".into())
}

#[cfg(not(windows))]
pub fn rasterize_pdf_limited(
    _path: &Path,
    _max_pages: u32,
    _later_edge_px: f32,
    _first_edge_px: f32,
    _max_jpeg_bytes: u64,
    _keep_last: bool,
) -> Result<RasterizePdf, String> {
    Err("スキャンPDFの画像化は Windows のみです。".into())
}

#[cfg(not(windows))]
pub fn pdf_preview_info(_path: &Path) -> Result<PdfPreviewInfo, String> {
    Err(pdf_preview_unsupported())
}

#[cfg(not(windows))]
pub fn pdf_preview_page(_path: &Path, _index: u32, _target_width: u32) -> Result<Vec<u8>, String> {
    Err(pdf_preview_unsupported())
}

#[cfg(not(windows))]
pub fn pdf_raster_page(
    _path: &Path,
    _index: u32,
    _long_edge: u32,
    _region: super::page_view::PageRegion,
) -> Result<Vec<u8>, String> {
    Err(pdf_preview_unsupported())
}

#[cfg(not(windows))]
pub fn pdf_preview_close(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
pub fn rasterize_pdf(path: &Path) -> Result<RasterizePdf, String> {
    win::rasterize_pdf(path)
}

#[cfg(windows)]
pub fn rasterize_pdf_limited(
    path: &Path,
    max_pages: u32,
    later_edge_px: f32,
    first_edge_px: f32,
    max_jpeg_bytes: u64,
    keep_last: bool,
) -> Result<RasterizePdf, String> {
    win::rasterize_pdf_limited(
        path,
        max_pages,
        later_edge_px,
        first_edge_px,
        max_jpeg_bytes,
        keep_last,
    )
}

#[cfg(windows)]
pub fn pdf_preview_info(path: &Path) -> Result<PdfPreviewInfo, String> {
    win::pdf_preview_info(path)
}

#[cfg(windows)]
pub fn pdf_preview_page(path: &Path, index: u32, target_width: u32) -> Result<Vec<u8>, String> {
    win::pdf_preview_page(path, index, target_width)
}

#[cfg(windows)]
pub fn pdf_raster_page(
    path: &Path,
    index: u32,
    long_edge: u32,
    region: super::page_view::PageRegion,
) -> Result<Vec<u8>, String> {
    win::pdf_raster_page(path, index, long_edge, region)
}

/// Render one PDF page for index OCR. The long edge is [`OCR_PDF_LONG_EDGE`],
/// not the 1600px preview cap.
pub fn pdf_ocr_page(path: &Path, index: u32) -> Result<Vec<u8>, String> {
    pdf_raster_page(
        path,
        index,
        OCR_PDF_LONG_EDGE,
        super::page_view::PageRegion::Page,
    )
}

#[cfg(windows)]
pub fn pdf_preview_close(path: &Path) -> Result<(), String> {
    win::pdf_preview_close(path)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::fs;

    use windows::core::Interface;
    use windows::Data::Pdf::{PdfDocument, PdfPage, PdfPageRenderOptions};
    use windows::Foundation::IClosable;
    use windows::Graphics::Imaging::BitmapEncoder;
    use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    fn win_err(e: windows::core::Error) -> String {
        format!("PDF を画像化できませんでした（{e}）。")
    }

    fn ensure_mta() {
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    }

    fn bytes_to_stream(bytes: &[u8]) -> Result<InMemoryRandomAccessStream, String> {
        let stream = InMemoryRandomAccessStream::new().map_err(win_err)?;
        let writer = DataWriter::CreateDataWriter(&stream).map_err(win_err)?;
        writer.WriteBytes(bytes).map_err(win_err)?;
        writer
            .StoreAsync()
            .map_err(win_err)?
            .join()
            .map_err(win_err)?;
        let _ = writer.DetachStream();
        stream.Seek(0).map_err(win_err)?;
        Ok(stream)
    }

    fn stream_to_bytes(stream: &InMemoryRandomAccessStream) -> Result<Vec<u8>, String> {
        stream.Seek(0).map_err(win_err)?;
        let n = stream.Size().map_err(win_err)?;
        if n == 0 {
            return Err("ページ画像を作れませんでした。".into());
        }
        if n > u32::MAX as u64 {
            return Err("ページ画像が大きすぎます。".into());
        }
        let reader = DataReader::CreateDataReader(stream).map_err(win_err)?;
        let loaded = reader
            .LoadAsync(n as u32)
            .map_err(win_err)?
            .join()
            .map_err(win_err)?;
        let mut buf = vec![0u8; loaded as usize];
        reader.ReadBytes(&mut buf).map_err(win_err)?;
        let _ = reader.DetachStream();
        Ok(buf)
    }

    fn close_page(page: &PdfPage) {
        if let Ok(c) = page.cast::<IClosable>() {
            let _ = c.Close();
        }
    }

    fn render_page_jpeg(page: &PdfPage, dest_w: u32, dest_h: u32) -> Result<Vec<u8>, String> {
        let out = InMemoryRandomAccessStream::new().map_err(win_err)?;
        let opts = PdfPageRenderOptions::new().map_err(win_err)?;
        opts.SetDestinationWidth(dest_w).map_err(win_err)?;
        opts.SetDestinationHeight(dest_h).map_err(win_err)?;
        let jpeg_id = BitmapEncoder::JpegEncoderId().map_err(win_err)?;
        opts.SetBitmapEncoderId(jpeg_id).map_err(win_err)?;
        page.RenderWithOptionsToStreamAsync(&out, &opts)
            .map_err(win_err)?
            .join()
            .map_err(win_err)?;
        stream_to_bytes(&out)
    }

    fn render_page_limited(
        page: &PdfPage,
        max_edge: f32,
        max_bytes: u64,
        min_edge: u32,
        too_big: &str,
    ) -> Result<Vec<u8>, String> {
        let size = page.Size().map_err(win_err)?;
        if size.Width <= 0.0 || size.Height <= 0.0 {
            return Err("ページサイズが不正です。".into());
        }
        let mut scale = 1.0f32;
        loop {
            let (dw, dh) = super::dest_size_capped(size.Width, size.Height, scale, max_edge);
            let jpeg = render_page_jpeg(page, dw, dh)?;
            if jpeg.is_empty() {
                return Err("ページ画像を作れませんでした。".into());
            }
            if (jpeg.len() as u64) <= max_bytes.max(1) {
                return Ok(jpeg);
            }
            if dw <= min_edge && dh <= min_edge {
                return Err(too_big.to_string());
            }
            scale *= 0.7;
        }
    }

    pub fn rasterize_pdf(path: &Path) -> Result<RasterizePdf, String> {
        let too_big = format!(
            "ページ画像が大きすぎます（{} MBまで）。",
            IMAGE_MAX_BYTES / (1024 * 1024)
        );
        rasterize_with(
            path,
            MAX_PDF_OCR_PAGES,
            PDF_MAX_EDGE_PX,
            PDF_MAX_EDGE_PX,
            IMAGE_MAX_BYTES,
            PDF_MIN_EDGE_PX,
            &too_big,
            false,
        )
    }

    pub fn rasterize_pdf_limited(
        path: &Path,
        max_pages: u32,
        later_edge_px: f32,
        first_edge_px: f32,
        max_jpeg_bytes: u64,
        keep_last: bool,
    ) -> Result<RasterizePdf, String> {
        let max_pages = max_pages.max(1);
        let later_edge = finite_edge(later_edge_px);
        let first_edge = finite_edge(first_edge_px);
        let min_edge = (later_edge.min(first_edge) * 0.5)
            .round()
            .clamp(64.0, later_edge.min(first_edge)) as u32;
        let too_big = format!(
            "ページ画像が大きすぎます（{} KBまで）。",
            max_jpeg_bytes.max(1) / 1024
        );
        rasterize_with(
            path,
            max_pages,
            later_edge,
            first_edge,
            max_jpeg_bytes.max(1),
            min_edge,
            &too_big,
            keep_last,
        )
    }

    fn finite_edge(edge: f32) -> f32 {
        if edge.is_finite() && edge >= 64.0 {
            edge
        } else {
            PDF_MAX_EDGE_PX
        }
    }

    fn rasterize_with(
        path: &Path,
        max_pages: u32,
        later_edge: f32,
        first_edge: f32,
        max_bytes: u64,
        min_edge: u32,
        too_big: &str,
        keep_last: bool,
    ) -> Result<RasterizePdf, String> {
        ensure_mta();
        let meta = fs::metadata(path).map_err(|e| format!("PDF を読めません（{e}）。"))?;
        if meta.len() == 0 {
            return Err("PDF が空です。".into());
        }
        if meta.len() > MAX_PDF_BYTES {
            return Err(format!(
                "PDF が大きすぎます（{} MBまで）。",
                MAX_PDF_BYTES / (1024 * 1024)
            ));
        }
        let bytes = fs::read(path).map_err(|e| format!("PDF を読めません（{e}）。"))?;
        let stream = bytes_to_stream(&bytes)?;
        let doc = PdfDocument::LoadFromStreamAsync(&stream)
            .map_err(win_err)?
            .join()
            .map_err(|_| {
                "PDF を開けませんでした。パスワード付きや非対応の形式の可能性があります。"
                    .to_string()
            })?;
        if doc.IsPasswordProtected().unwrap_or(false) {
            return Err("パスワード付き PDF は未対応です。".into());
        }
        let total = doc.PageCount().map_err(win_err)?;
        if total == 0 {
            return Err("ページがありません。".into());
        }
        let indexes: Vec<u32> = if keep_last {
            super::office_page_numbers(total, max_pages)
                .into_iter()
                .map(|page| page.saturating_sub(1))
                .filter(|index| *index < total)
                .collect()
        } else {
            let take = total.min(max_pages.max(1));
            (0..take).collect()
        };
        let mut pages = Vec::with_capacity(indexes.len());
        for i in indexes {
            let page = doc.GetPage(i).map_err(win_err)?;
            let edge = if i == 0 { first_edge } else { later_edge };
            let jpeg = match render_page_limited(&page, edge, max_bytes, min_edge, too_big) {
                Ok(j) => j,
                Err(e) if page_too_large_to_attach(keep_last, &e) => {
                    close_page(&page);
                    continue;
                }
                Err(e) => {
                    close_page(&page);
                    return Err(e);
                }
            };
            close_page(&page);
            pages.push(RasterPage {
                page_no: i + 1,
                jpeg,
            });
        }
        if let Ok(c) = doc.cast::<IClosable>() {
            let _ = c.Close();
        }
        Ok(RasterizePdf {
            pages,
            total_pages: total,
            truncated: total > max_pages,
        })
    }

    const PREVIEW_WAIT: std::time::Duration = std::time::Duration::from_secs(25);
    const PREVIEW_IO_WAIT: std::time::Duration = std::time::Duration::from_secs(20);
    const PREVIEW_IDLE: std::time::Duration = std::time::Duration::from_secs(45);

    struct CachedPdf {
        path: std::path::PathBuf,
        modified: Option<std::time::SystemTime>,
        len: u64,
        stream: InMemoryRandomAccessStream,
        doc: PdfDocument,
        page_count: u32,
        sizes: Vec<Option<(f32, f32)>>,
    }

    enum PreviewJob {
        Info(
            std::path::PathBuf,
            std::sync::mpsc::Sender<Result<super::PdfPreviewInfo, String>>,
        ),
        Page(
            std::path::PathBuf,
            u32,
            u32,
            std::sync::mpsc::Sender<Result<Vec<u8>, String>>,
        ),
        Raster(
            std::path::PathBuf,
            u32,
            u32,
            super::super::page_view::PageRegion,
            std::sync::mpsc::Sender<Result<Vec<u8>, String>>,
        ),
        Close(std::path::PathBuf),
    }

    fn preview_slot() -> &'static std::sync::Mutex<Option<std::sync::mpsc::Sender<PreviewJob>>> {
        static SLOT: std::sync::OnceLock<
            std::sync::Mutex<Option<std::sync::mpsc::Sender<PreviewJob>>>,
        > = std::sync::OnceLock::new();
        SLOT.get_or_init(|| std::sync::Mutex::new(None))
    }

    fn preview_sender() -> std::sync::mpsc::Sender<PreviewJob> {
        let mut slot = preview_slot().lock().unwrap_or_else(|err| err.into_inner());
        if let Some(tx) = slot.clone() {
            return tx;
        }
        let (tx, rx) = std::sync::mpsc::channel::<PreviewJob>();
        std::thread::Builder::new()
            .name("pdf-preview".into())
            .spawn(move || {
                let crashed =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| preview_loop(rx)));
                if crashed.is_err() {
                    eprintln!("argos: pdf preview worker stopped");
                }
                if let Ok(mut slot) = preview_slot().lock() {
                    *slot = None;
                }
            })
            .expect("pdf preview thread");
        *slot = Some(tx.clone());
        tx
    }

    fn submit_preview(job: PreviewJob) -> Result<(), String> {
        let tx = preview_sender();
        if tx.send(job).is_err() {
            if let Ok(mut slot) = preview_slot().lock() {
                *slot = None;
            }
            return Err("PDF を画像化できませんでした。".into());
        }
        Ok(())
    }

    fn preview_loop(rx: std::sync::mpsc::Receiver<PreviewJob>) {
        ensure_mta();
        let mut cache: std::collections::VecDeque<CachedPdf> = std::collections::VecDeque::new();
        loop {
            match rx.recv_timeout(PREVIEW_IDLE) {
                Ok(job) => {
                    let mut jobs = vec![job];
                    while let Ok(next) = rx.try_recv() {
                        jobs.push(next);
                    }
                    let jobs = compact_preview_jobs(jobs);
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        run_preview_jobs(&mut cache, jobs)
                    }))
                    .is_err()
                    {
                        release_cache(&mut cache);
                        eprintln!("argos: pdf preview worker recovered from a panic");
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => release_cache(&mut cache),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    release_cache(&mut cache);
                    break;
                }
            }
        }
    }

    fn compact_preview_jobs(jobs: Vec<PreviewJob>) -> Vec<PreviewJob> {
        let mut latest_page: std::collections::HashMap<(std::path::PathBuf, u32), usize> =
            std::collections::HashMap::new();
        for (i, job) in jobs.iter().enumerate() {
            if let PreviewJob::Page(path, index, _, _) = job {
                latest_page.insert((path.clone(), *index), i);
            }
        }
        let mut kept = Vec::with_capacity(jobs.len());
        for (i, job) in jobs.into_iter().enumerate() {
            if let PreviewJob::Page(path, index, _, reply) = &job {
                if latest_page.get(&(path.clone(), *index)) != Some(&i) {
                    let _ = reply.send(Err("プレビューを更新しました。".into()));
                    continue;
                }
            }
            kept.push(job);
        }
        kept
    }

    fn run_preview_jobs(cache: &mut std::collections::VecDeque<CachedPdf>, jobs: Vec<PreviewJob>) {
        let mut closed = std::collections::HashSet::new();
        for job in &jobs {
            if let PreviewJob::Close(path) = job {
                closed.insert(path.clone());
            }
        }
        for job in jobs {
            match job {
                PreviewJob::Close(path) => drop_cached(cache, &path),
                PreviewJob::Info(path, reply) if closed.contains(&path) => {
                    let _ = reply.send(Err("プレビューを閉じました。".into()));
                }
                PreviewJob::Info(path, reply) => {
                    let _ = reply.send(preview_info_cached(cache, &path));
                }
                PreviewJob::Page(path, _, _, reply) if closed.contains(&path) => {
                    let _ = reply.send(Err("プレビューを閉じました。".into()));
                }
                PreviewJob::Page(path, index, width, reply) => {
                    let _ = reply.send(preview_page_cached(cache, &path, index, width));
                }
                PreviewJob::Raster(path, index, long_edge, region, reply) => {
                    let _ = reply.send(raster_page_cached(cache, &path, index, long_edge, region));
                }
            }
        }
    }

    fn release_cache(cache: &mut std::collections::VecDeque<CachedPdf>) {
        while let Some(old) = cache.pop_front() {
            close_doc(&old.doc);
        }
    }

    fn drop_cached(cache: &mut std::collections::VecDeque<CachedPdf>, path: &std::path::Path) {
        let key = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let mut i = 0;
        while i < cache.len() {
            if cache[i].path == key {
                if let Some(old) = cache.remove(i) {
                    close_doc(&old.doc);
                }
            } else {
                i += 1;
            }
        }
    }

    fn poll_async(
        status_code: impl Fn() -> Result<i32, String>,
        cancel: impl Fn(),
        timeout: std::time::Duration,
        timeout_msg: &str,
    ) -> Result<(), String> {
        let start = std::time::Instant::now();
        loop {
            match status_code()? {
                0 => {}
                1 => return Ok(()),
                2 => return Err("PDF の読み込みを取り消しました。".into()),
                _ => return Err("PDF を開けませんでした。".into()),
            }
            if start.elapsed() >= timeout {
                cancel();
                return Err(timeout_msg.into());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    pub fn pdf_preview_info(path: &std::path::Path) -> Result<super::PdfPreviewInfo, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        submit_preview(PreviewJob::Info(path.to_path_buf(), tx))?;
        rx.recv_timeout(PREVIEW_WAIT)
            .map_err(|_| "PDF の読み込みがタイムアウトしました。".to_string())?
    }

    pub fn pdf_preview_page(
        path: &std::path::Path,
        index: u32,
        target_width: u32,
    ) -> Result<Vec<u8>, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        submit_preview(PreviewJob::Page(
            path.to_path_buf(),
            index,
            target_width,
            tx,
        ))?;
        rx.recv_timeout(PREVIEW_WAIT)
            .map_err(|_| "PDF の読み込みがタイムアウトしました。".to_string())?
    }

    pub fn pdf_raster_page(
        path: &std::path::Path,
        index: u32,
        long_edge: u32,
        region: super::super::page_view::PageRegion,
    ) -> Result<Vec<u8>, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        submit_preview(PreviewJob::Raster(
            path.to_path_buf(),
            index,
            long_edge,
            region,
            tx,
        ))?;
        rx.recv_timeout(PREVIEW_WAIT)
            .map_err(|_| "PDF の読み込みがタイムアウトしました。".to_string())?
    }

    pub fn pdf_preview_close(path: &std::path::Path) -> Result<(), String> {
        submit_preview(PreviewJob::Close(path.to_path_buf()))
    }

    fn preview_info_cached(
        cache: &mut std::collections::VecDeque<CachedPdf>,
        path: &std::path::Path,
    ) -> Result<super::PdfPreviewInfo, String> {
        let doc = cached_doc(cache, path)?;
        Ok(super::PdfPreviewInfo {
            page_count: doc.page_count,
            pages: Vec::new(),
        })
    }

    fn preview_page_cached(
        cache: &mut std::collections::VecDeque<CachedPdf>,
        path: &std::path::Path,
        index: u32,
        target_width: u32,
    ) -> Result<Vec<u8>, String> {
        let slot = cached_doc(cache, path)?;
        let (width, height) = page_size(slot, index)?;
        if width <= 0.0 || height <= 0.0 {
            return Err("ページサイズが不正です。".into());
        }
        let (dest_w, dest_h) = super::preview_dest(width, height, target_width);
        let page = slot.doc.GetPage(index).map_err(win_err)?;
        let jpeg = match render_page_jpeg_bounded(&page, dest_w, dest_h) {
            Ok(jpeg) => jpeg,
            Err(err) => {
                close_page(&page);
                return Err(err);
            }
        };
        close_page(&page);
        Ok(jpeg)
    }

    fn raster_page_cached(
        cache: &mut std::collections::VecDeque<CachedPdf>,
        path: &std::path::Path,
        index: u32,
        long_edge: u32,
        region: super::super::page_view::PageRegion,
    ) -> Result<Vec<u8>, String> {
        let slot = cached_doc(cache, path)?;
        let (width, height) = page_size(slot, index)?;
        if width <= 0.0 || height <= 0.0 {
            return Err("ページサイズが不正です。".into());
        }
        let (sx, sy, sw, sh) = super::super::page_view::source_rect(width, height, region);
        let (dest_w, dest_h) =
            super::super::page_view::dest_long_edge(sw, sh, long_edge.max(1) as f32);
        if dest_w > 4096 || dest_h > 4096 {
            return Err("ページ画像が大きすぎます。".into());
        }
        let page = slot.doc.GetPage(index).map_err(win_err)?;
        let source = if region == super::super::page_view::PageRegion::Page {
            None
        } else {
            Some((sx, sy, sw, sh))
        };
        let jpeg = match render_page_jpeg_region(&page, dest_w, dest_h, source) {
            Ok(jpeg) => jpeg,
            Err(err) => {
                close_page(&page);
                return Err(err);
            }
        };
        close_page(&page);
        Ok(jpeg)
    }

    fn cached_doc<'a>(
        cache: &'a mut std::collections::VecDeque<CachedPdf>,
        path: &std::path::Path,
    ) -> Result<&'a mut CachedPdf, String> {
        let (key, modified, len) = cache_identity(path)?;
        if let Some(pos) = cache
            .iter()
            .position(|slot| slot.path == key && slot.modified == modified && slot.len == len)
        {
            if pos != 0 {
                if let Some(slot) = cache.remove(pos) {
                    cache.push_front(slot);
                }
            }
            return Ok(&mut cache[0]);
        }
        let opened = open_cached(path, key, modified, len)?;
        cache.push_front(opened);
        while cache.len() > 2 {
            if let Some(old) = cache.pop_back() {
                close_doc(&old.doc);
            }
        }
        Ok(&mut cache[0])
    }

    fn cache_identity(
        path: &std::path::Path,
    ) -> Result<(std::path::PathBuf, Option<std::time::SystemTime>, u64), String> {
        let meta = fs::metadata(path).map_err(|e| format!("PDF を読めません（{e}）。"))?;
        if !meta.is_file() {
            return Err("PDF を読めません。".into());
        }
        if meta.len() == 0 {
            return Err("PDF が空です。".into());
        }
        if meta.len() > MAX_PDF_BYTES {
            return Err(format!(
                "PDF が大きすぎます（{} MBまで）。",
                MAX_PDF_BYTES / (1024 * 1024)
            ));
        }
        let key = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        Ok((key, meta.modified().ok(), meta.len()))
    }

    fn open_cached(
        path: &std::path::Path,
        key: std::path::PathBuf,
        modified: Option<std::time::SystemTime>,
        len: u64,
    ) -> Result<CachedPdf, String> {
        let bytes = fs::read(path).map_err(|e| format!("PDF を読めません（{e}）。"))?;
        let stream = bytes_to_stream(&bytes)?;
        let open = PdfDocument::LoadFromStreamAsync(&stream).map_err(win_err)?;
        poll_async(
            || open.Status().map(|status| status.0).map_err(win_err),
            || {
                let _ = open.Cancel();
            },
            PREVIEW_IO_WAIT,
            "PDF の読み込みがタイムアウトしました。",
        )?;
        let doc = open.GetResults().map_err(|_| {
            "PDF を開けませんでした。パスワード付きや非対応の形式の可能性があります。".to_string()
        })?;
        if doc.IsPasswordProtected().unwrap_or(false) {
            close_doc(&doc);
            return Err("パスワード付き PDF は未対応です。".into());
        }
        let total = doc.PageCount().map_err(win_err)?;
        if total == 0 {
            close_doc(&doc);
            return Err("ページがありません。".into());
        }
        Ok(CachedPdf {
            path: key,
            modified,
            len,
            stream,
            doc,
            page_count: total,
            sizes: Vec::new(),
        })
    }

    fn page_size(slot: &mut CachedPdf, index: u32) -> Result<(f32, f32), String> {
        let i = index as usize;
        if i >= slot.page_count as usize {
            return Err("ページがありません。".into());
        }
        if slot.sizes.len() < slot.page_count as usize {
            slot.sizes.resize(slot.page_count as usize, None);
        }
        if let Some(size) = slot.sizes[i] {
            return Ok(size);
        }
        let page = slot.doc.GetPage(index).map_err(win_err)?;
        let size = match page.Size() {
            Ok(size) => size,
            Err(err) => {
                close_page(&page);
                return Err(win_err(err));
            }
        };
        close_page(&page);
        let pair = (size.Width, size.Height);
        slot.sizes[i] = Some(pair);
        Ok(pair)
    }

    fn render_page_jpeg_bounded(
        page: &PdfPage,
        dest_w: u32,
        dest_h: u32,
    ) -> Result<Vec<u8>, String> {
        render_page_jpeg_region(page, dest_w, dest_h, None)
    }

    fn render_page_jpeg_region(
        page: &PdfPage,
        dest_w: u32,
        dest_h: u32,
        source: Option<(f32, f32, f32, f32)>,
    ) -> Result<Vec<u8>, String> {
        let out = InMemoryRandomAccessStream::new().map_err(win_err)?;
        let opts = PdfPageRenderOptions::new().map_err(win_err)?;
        opts.SetDestinationWidth(dest_w).map_err(win_err)?;
        opts.SetDestinationHeight(dest_h).map_err(win_err)?;
        if let Some((x, y, w, h)) = source {
            let rect = windows::Foundation::Rect {
                X: x,
                Y: y,
                Width: w,
                Height: h,
            };
            opts.SetSourceRect(rect).map_err(win_err)?;
        }
        let jpeg_id = BitmapEncoder::JpegEncoderId().map_err(win_err)?;
        opts.SetBitmapEncoderId(jpeg_id).map_err(win_err)?;
        let render = page
            .RenderWithOptionsToStreamAsync(&out, &opts)
            .map_err(win_err)?;
        poll_async(
            || render.Status().map(|status| status.0).map_err(win_err),
            || {
                let _ = render.Cancel();
            },
            PREVIEW_IO_WAIT,
            "PDF の読み込みがタイムアウトしました。",
        )?;
        render.GetResults().map_err(win_err)?;
        stream_to_bytes(&out)
    }

    fn close_doc(doc: &PdfDocument) {
        if let Ok(c) = doc.cast::<IClosable>() {
            let _ = c.Close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_id_and_title() {
        assert_eq!(pdf_page_paragraph_id(1), "pdf-page:1");
        assert_eq!(pdf_page_paragraph_id(20), "pdf-page:20");
        assert_eq!(pdf_page_title("契約.pdf", 3), "契約.pdf（3ページ目）");
        assert_eq!(office_page_numbers(1, 10), vec![1]);
        assert_eq!(office_page_numbers(10, 10), (1..=10).collect::<Vec<_>>());
        assert_eq!(
            office_page_numbers(11, 10),
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 11]
        );
        assert_eq!(
            office_page_numbers(15, 10),
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 15]
        );
        assert_eq!(
            truncation_warning(20, 31),
            "先頭20ページだけ読み取ります（全31ページ）。"
        );
        assert!(page_too_large_to_attach(
            true,
            "ページ画像が大きすぎます（96 KBまで）。"
        ));
        assert!(!page_too_large_to_attach(
            false,
            "ページ画像が大きすぎます。"
        ));
        assert!(!page_too_large_to_attach(true, "PDF を開けませんでした。"));
    }

    #[test]
    fn dest_size_caps_long_edge() {
        let (w, h) = dest_size(2000.0, 1000.0, 1.0);
        assert!(w.max(h) <= PDF_MAX_EDGE_PX as u32);
        assert!(w > 0 && h > 0);
        let (w2, h2) = dest_size(200.0, 100.0, 1.0);
        assert_eq!(w2 / h2, 2);
        let (w3, h3) = dest_size_capped(800.0, 1100.0, 1.0, 512.0);
        assert!(w3.max(h3) <= 512, "{w3}x{h3}");
        assert!(h3 > w3 && w3 >= 1);
    }

    #[test]
    fn preview_dest_caps_the_long_edge() {
        let (w, h) = preview_dest(100.0, 4_000.0, 4_000);
        assert!(w.max(h) <= 1600, "{w}x{h}");
        assert!(w >= 1 && h >= 1);
        let (w2, h2) = preview_dest(400.0, 200.0, 200);
        assert_eq!((w2, h2), (200, 100));
    }

    #[test]
    fn ocr_render_is_finer_than_1600_and_a_quadrant_is_not_an_upscale() {
        assert!(OCR_PDF_LONG_EDGE > 1600);
        let (ow, oh) =
            super::super::page_view::dest_long_edge(595.0, 842.0, OCR_PDF_LONG_EDGE as f32);
        assert_eq!(ow.max(oh), OCR_PDF_LONG_EDGE, "{ow}x{oh}");
        assert!(ow as u64 * oh as u64 <= (OCR_PDF_LONG_EDGE as u64).pow(2));
        let (huge_w, huge_h) =
            super::super::page_view::dest_long_edge(20_000.0, 40_000.0, OCR_PDF_LONG_EDGE as f32);
        assert!(huge_w.max(huge_h) <= OCR_PDF_LONG_EDGE, "{huge_w}x{huge_h}");
        let (preview_w, preview_h) = preview_dest(595.0, 842.0, 1400);
        let preview_quadrant = preview_w.max(preview_h) / 2;
        let (sx, sy, sw, sh) = super::super::page_view::source_rect(
            595.0,
            842.0,
            super::super::page_view::PageRegion::TopLeft,
        );
        assert_eq!(sx, 0.0);
        assert_eq!(sy, 0.0);
        let (zw, zh) = super::super::page_view::dest_long_edge(
            sw,
            sh,
            super::super::page_view::LOOK_SEND_MAX_EDGE as f32,
        );
        assert!(
            zw.max(zh) > preview_quadrant,
            "quadrant {zw}x{zh} should be finer than cropping the {preview_w}x{preview_h} preview"
        );
        assert_eq!(zw.max(zh), super::super::page_view::LOOK_SEND_MAX_EDGE);
    }

    #[cfg(windows)]
    fn minimal_blank_pdf() -> Vec<u8> {
        let o1 = b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n";
        let o2 = b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n";
        let o3 = b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>\nendobj\n";
        let header = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n";
        let mut data = Vec::new();
        data.extend_from_slice(header);
        let p1 = data.len();
        data.extend_from_slice(o1);
        let p2 = data.len();
        data.extend_from_slice(o2);
        let p3 = data.len();
        data.extend_from_slice(o3);
        let xref_pos = data.len();
        let xref = format!(
            "xref\n0 4\n0000000000 65535 f \n{p1:010} 00000 n \n{p2:010} 00000 n \n{p3:010} 00000 n \ntrailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n"
        );
        data.extend_from_slice(xref.as_bytes());
        data
    }

    #[cfg(windows)]
    #[test]
    fn raster_region_of_a_blank_pdf_decodes() {
        let dir = std::env::temp_dir().join(format!(
            "argos-pdf-region-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blank.pdf");
        std::fs::write(&path, minimal_blank_pdf()).unwrap();
        let jpeg = pdf_raster_page(
            &path,
            0,
            super::super::page_view::LOOK_SEND_MAX_EDGE,
            super::super::page_view::PageRegion::TopLeft,
        );
        let _ = std::fs::remove_dir_all(&dir);
        let jpeg = jpeg.expect("region render");
        assert!(jpeg.len() > 20, "{}", jpeg.len());
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let image = super::super::page_view::decode_rgb(&jpeg).expect("jpeg");
        assert_eq!(
            image.width().max(image.height()),
            super::super::page_view::LOOK_SEND_MAX_EDGE
        );
        assert!(image.width() >= 1 && image.height() >= 1);
    }

    #[cfg(windows)]
    #[test]
    fn rasterize_blank_pdf_makes_jpeg() {
        let dir = std::env::temp_dir().join(format!(
            "argos-pdf-win-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blank.pdf");
        std::fs::write(&path, minimal_blank_pdf()).unwrap();
        let out = rasterize_pdf(&path);
        let _ = std::fs::remove_dir_all(&dir);
        let out = out.expect("rasterize blank pdf");
        assert_eq!(out.pages.len(), 1);
        assert_eq!(out.total_pages, 1);
        assert!(!out.truncated);
        assert!(out.pages[0].jpeg.len() > 20);
        assert_eq!(&out.pages[0].jpeg[0..2], &[0xFF, 0xD8]);
    }
}
