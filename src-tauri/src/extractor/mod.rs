mod docx;
mod html;
pub mod segment;

use std::fs;
use std::path::Path;

use docx::extract_docx;

pub use html::{decode_html_bytes, decode_html_bytes_with_charset, html_to_text};
pub use segment::{
    segment_mail_body, segment_pages, SearchUnit, MAIL_UNIT_MAX_CHARS, UNIT_MAX_CHARS,
    UNIT_MIN_CHARS,
};

#[derive(Debug, Clone)]
pub struct ExtractedDoc {
    pub title: String,
    pub pages: Vec<String>, // for PDF: one string per page; others: single element
}

pub fn extract_file(path: &Path) -> Result<ExtractedDoc, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    extract_loaded(path, &bytes)
}

/// Extract from bytes already read by the indexer. Docx and spreadsheets still
/// open `path` themselves; the caller keeps that open inside its timeout.
pub fn extract_loaded(path: &Path, bytes: &[u8]) -> Result<ExtractedDoc, String> {
    let ext = extension_of(path);
    match ext.as_str() {
        "txt" | "md" | "markdown" | "json" => extract_text_bytes(path, bytes),
        "html" | "htm" => extract_html_bytes(path, bytes),
        "pdf" => extract_pdf_bytes(path, bytes),
        "docx" => extract_docx(path),
        "doc" => extract_doc_bytes(path, bytes),
        "jtd" => extract_jtd_bytes(path, bytes),
        "xls" | "xlsx" => extract_spreadsheet(path),
        _ => Err(format!("unsupported extension: {ext}")),
    }
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
}

pub fn is_supported(path: &Path) -> bool {
    matches!(
        extension_of(path).as_str(),
        "txt"
            | "md"
            | "markdown"
            | "json"
            | "html"
            | "htm"
            | "pdf"
            | "docx"
            | "doc"
            | "jtd"
            | "xls"
            | "xlsx"
    )
}

fn extract_text_bytes(path: &Path, bytes: &[u8]) -> Result<ExtractedDoc, String> {
    let content = decode_indexed_text(bytes)?;
    let title = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("untitled")
        .to_string();
    Ok(ExtractedDoc {
        title,
        pages: vec![content],
    })
}

fn extract_html_bytes(path: &Path, bytes: &[u8]) -> Result<ExtractedDoc, String> {
    let decoded = html::decode_html_bytes(bytes);
    let (doc_title, text) = html::html_to_text(&decoded);
    if !text.chars().any(|c| !c.is_whitespace()) {
        return Err(SKIP_NO_TEXT.into());
    }
    // List title matches PDF/Office: filename with extension.
    // Keep <title> searchable by prefixing the body when it differs.
    let file_name = file_title(path);
    let body = match doc_title {
        Some(page) if !page.is_empty() && page != file_name => format!("{page}\n{text}"),
        _ => text,
    };
    Ok(ExtractedDoc {
        title: file_name,
        pages: vec![body],
    })
}

fn extract_pdf_bytes(path: &Path, bytes: &[u8]) -> Result<ExtractedDoc, String> {
    let pages = extract_pdf_pages_from_bytes(bytes)?;
    let title = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("untitled")
        .to_string();
    Ok(ExtractedDoc { title, pages })
}

/// PDF text from in-memory bytes (chat URL fetch). Panics in pdf-extract are isolated.
///
/// Each page keeps its own string, including an empty page between text pages,
/// so the index `page` field is the PDF page number. A scanned PDF with no text
/// is still [`SKIP_NO_TEXT`].
pub fn extract_pdf_pages_from_bytes(bytes: &[u8]) -> Result<Vec<String>, String> {
    let extract_result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pdf_pages_checked(bytes)));
    let pages = match extract_result {
        Ok(Ok(pages)) => pages,
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            return Err("pdf extract panicked (unsupported encoding or corrupt PDF)".into());
        }
    };
    let pages: Vec<String> = pages
        .into_iter()
        .map(|page| page.trim().to_string())
        .collect();
    if pages.is_empty() || pages.iter().all(|p| !p.chars().any(|c| !c.is_whitespace())) {
        return Err(SKIP_NO_TEXT.into());
    }
    Ok(pages)
}

/// One pass over the page tree. A page that fails, or a count that does not
/// match the document, is an error. Stopping at the first page and returning
/// the pages already collected would index the rest with the wrong page number.
fn pdf_pages_checked(bytes: &[u8]) -> Result<Vec<String>, String> {
    let mut doc =
        pdf_extract::Document::load_mem(bytes).map_err(|e| format!("pdf extract failed: {e}"))?;
    if doc.is_encrypted() {
        doc.decrypt("")
            .map_err(|e| format!("pdf extract failed: {e}"))?;
    }
    let expected = doc.get_pages().len();
    let buf = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let mut out = PageSplit {
        inner: pdf_extract::PlainTextOutput::new(PageBuf {
            buf: std::rc::Rc::clone(&buf),
        }),
        buf,
        pages: Vec::with_capacity(expected),
    };
    pdf_extract::output_doc(&doc, &mut out).map_err(|e| format!("pdf extract failed: {e}"))?;
    if out.pages.len() != expected {
        return Err(format!(
            "pdf extract failed: extracted {} pages, document has {expected}",
            out.pages.len()
        ));
    }
    Ok(out.pages)
}

struct PageBuf {
    buf: std::rc::Rc<std::cell::RefCell<String>>,
}

impl std::fmt::Write for PageBuf {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.buf.borrow_mut().push_str(s);
        Ok(())
    }
}

impl pdf_extract::ConvertToFmt for PageBuf {
    type Writer = PageBuf;
    fn convert(self) -> Self::Writer {
        self
    }
}

struct PageSplit {
    inner: pdf_extract::PlainTextOutput<PageBuf>,
    buf: std::rc::Rc<std::cell::RefCell<String>>,
    pages: Vec<String>,
}

impl pdf_extract::OutputDev for PageSplit {
    fn begin_page(
        &mut self,
        page_num: u32,
        media_box: &pdf_extract::MediaBox,
        art_box: Option<(f64, f64, f64, f64)>,
    ) -> Result<(), pdf_extract::OutputError> {
        self.buf.borrow_mut().clear();
        self.inner.begin_page(page_num, media_box, art_box)
    }

    fn end_page(&mut self) -> Result<(), pdf_extract::OutputError> {
        self.inner.end_page()?;
        let text = self.buf.borrow().clone();
        self.buf.borrow_mut().clear();
        self.pages.push(text);
        Ok(())
    }

    fn output_character(
        &mut self,
        trm: &pdf_extract::Transform,
        width: f64,
        spacing: f64,
        font_size: f64,
        char: &str,
    ) -> Result<(), pdf_extract::OutputError> {
        self.inner
            .output_character(trm, width, spacing, font_size, char)
    }

    fn begin_word(&mut self) -> Result<(), pdf_extract::OutputError> {
        self.inner.begin_word()
    }

    fn end_word(&mut self) -> Result<(), pdf_extract::OutputError> {
        self.inner.end_word()
    }

    fn end_line(&mut self) -> Result<(), pdf_extract::OutputError> {
        self.inner.end_line()
    }
}

/// Same decoding the indexer uses for `.txt` / `.md` / `.json`: UTF-8.
/// HTML is the format that also accepts Shift_JIS; markdown does not.
pub fn decode_indexed_text(bytes: &[u8]) -> Result<String, String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| "UTF-8 として読めません。".to_string())
}

/// Extract errors that should count as skipped (not hard failures).
pub const SKIP_NO_TEXT: &str = "no extractable text (image-only or empty)";

pub fn is_skippable_extract_error(err: &str) -> bool {
    err == SKIP_NO_TEXT || err.starts_with("pdf extract panicked")
}

fn extract_doc_bytes(path: &Path, bytes: &[u8]) -> Result<ExtractedDoc, String> {
    let text = rwml::extract_text(bytes).map_err(|e| e.to_string())?;
    Ok(ExtractedDoc {
        title: file_title(path),
        pages: vec![text],
    })
}

fn extract_jtd_bytes(path: &Path, bytes: &[u8]) -> Result<ExtractedDoc, String> {
    let text = rjtd_core::document_text::extract_document_text(bytes);
    if text.trim().is_empty() {
        return Err("jtd: no extractable text".to_string());
    }
    Ok(ExtractedDoc {
        title: file_title(path),
        pages: vec![text],
    })
}

fn extract_spreadsheet(path: &Path) -> Result<ExtractedDoc, String> {
    use calamine::{open_workbook_auto, Data, Reader};

    let mut workbook = open_workbook_auto(path).map_err(|e| e.to_string())?;
    let sheet_names = workbook.sheet_names().to_vec();
    let mut pages = Vec::new();

    for name in sheet_names {
        let Ok(range) = workbook.worksheet_range(&name) else {
            continue;
        };
        let mut lines = Vec::new();
        lines.push(name.clone());
        for row in range.rows() {
            let cells: Vec<String> = row
                .iter()
                .filter_map(|c| match c {
                    Data::Empty => None,
                    other => {
                        let s = other.to_string();
                        if s.trim().is_empty() {
                            None
                        } else {
                            Some(s)
                        }
                    }
                })
                .collect();
            if !cells.is_empty() {
                lines.push(cells.join("\t"));
            }
        }
        let page = lines.join("\n");
        if page.trim().len() > name.len() {
            pages.push(page);
        }
    }

    if pages.is_empty() {
        return Err("spreadsheet: no extractable text".to_string());
    }
    Ok(ExtractedDoc {
        title: file_title(path),
        pages,
    })
}

pub(super) fn file_title(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let name = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw.as_ref())
        .trim();
    if name.is_empty() {
        "untitled".into()
    } else {
        name.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Chunk {
    pub text: String,
    pub page: Option<u32>,
    pub chunk_id: u32,
}

pub fn chunk_pages(pages: &[String], size: usize, overlap: usize) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut chunk_id = 0u32;
    for (page_idx, page) in pages.iter().enumerate() {
        let chars: Vec<char> = page.chars().collect();
        if chars.is_empty() {
            continue;
        }
        let mut start = 0usize;
        while start < chars.len() {
            let end = (start + size).min(chars.len());
            let text: String = chars[start..end].iter().collect();
            if !text.trim().is_empty() {
                chunks.push(Chunk {
                    text,
                    page: Some((page_idx as u32) + 1),
                    chunk_id,
                });
                chunk_id += 1;
            }
            if end >= chars.len() {
                break;
            }
            start = end.saturating_sub(overlap).max(start + 1);
        }
    }
    chunks
}

pub fn content_hash(bytes: &[u8]) -> String {
    let h = xxhash_rust::xxh64::xxh64(bytes, 0);
    format!("{h:016x}")
}

/// One-page blank PDF. Used by the page-number tests.
#[cfg(test)]
pub(crate) fn blank_pdf_bytes() -> Vec<u8> {
    pdf_with_page_texts(&[])
}

/// Minimal PDF whose pages draw `texts` with Helvetica. An empty slice is a blank page.
#[cfg(test)]
pub(crate) fn pdf_with_page_texts(texts: &[&str]) -> Vec<u8> {
    let page_texts: Vec<&str> = if texts.is_empty() {
        vec![""]
    } else {
        texts.to_vec()
    };
    let mut objects: Vec<Vec<u8>> = Vec::new();
    // 1 catalog, 2 pages, then pairs of page+content, then font.
    let font_id = 3 + page_texts.len() * 2;
    let mut kids = Vec::new();
    for (i, text) in page_texts.iter().enumerate() {
        let page_id = 3 + i * 2;
        let content_id = page_id + 1;
        kids.push(format!("{page_id} 0 R"));
        let stream = if text.is_empty() {
            b" ".to_vec()
        } else {
            let escaped = text
                .replace('\\', "\\\\")
                .replace('(', "\\(")
                .replace(')', "\\)");
            format!("BT /F1 12 Tf 72 720 Td ({escaped}) Tj ET\n").into_bytes()
        };
        let content = format!(
            "{content_id} 0 obj\n<< /Length {} >>\nstream\n",
            stream.len()
        );
        let mut content_obj = content.into_bytes();
        content_obj.extend_from_slice(&stream);
        content_obj.extend_from_slice(b"endstream\nendobj\n");
        let page_obj = format!(
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_id} 0 R /Resources << /Font << /F1 {font_id} 0 R >> >> >>\nendobj\n"
        );
        objects.push(page_obj.into_bytes());
        objects.push(content_obj);
    }
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
        kids.join(" "),
        page_texts.len()
    );
    let catalog = b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_vec();
    let font = format!(
        "{font_id} 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n"
    );
    let mut ordered = vec![catalog, pages_obj.into_bytes()];
    ordered.extend(objects);
    ordered.push(font.into_bytes());

    let header = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n";
    let mut data = Vec::new();
    data.extend_from_slice(header);
    let mut offsets = vec![0usize];
    for obj in &ordered {
        offsets.push(data.len());
        data.extend_from_slice(obj);
    }
    let xref_pos = data.len();
    let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", ordered.len() + 1);
    for offset in offsets.iter().skip(1) {
        xref.push_str(&format!("{offset:010} 00000 n \n"));
    }
    xref.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
        ordered.len() + 1
    ));
    data.extend_from_slice(xref.as_bytes());
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn file_title_keeps_html_extension() {
        assert_eq!(
            file_title(Path::new("C:\\docs\\report.html")),
            "report.html"
        );
        assert_eq!(file_title(Path::new("C:\\docs\\index.htm")), "index.htm");
    }

    #[test]
    fn multi_page_pdf_keeps_each_page_number() {
        let bytes = pdf_with_page_texts(&[
            "ALPHA page body is long enough that this paragraph stays on page one alone.",
            "BETA page body is long enough that this paragraph stays on page two alone.",
        ]);
        let pages = extract_pdf_pages_from_bytes(&bytes).unwrap();
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert!(pages[0].contains("ALPHA"), "{pages:?}");
        assert!(!pages[0].contains("BETA"), "{pages:?}");
        assert!(pages[1].contains("BETA"), "{pages:?}");
        assert!(!pages[1].contains("ALPHA"), "{pages:?}");
    }

    #[test]
    fn blank_pdf_still_has_no_text() {
        let err = extract_pdf_pages_from_bytes(&blank_pdf_bytes()).unwrap_err();
        assert_eq!(err, SKIP_NO_TEXT);
    }
}
