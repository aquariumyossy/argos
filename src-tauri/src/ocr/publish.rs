//! Write OCR text and an optional AI補正 back into the search index.

use std::path::Path;

use crate::db::{Db, OcrPageRecord};
use crate::extractor::{segment_pages, SearchUnit};
use crate::search::tantivy_backend::TantivyBackend;

use super::correct::{apply_correction, label_with_mark, searchable_pieces, PageText};

pub fn units_from_pages(pages: &[OcrPageRecord]) -> Vec<SearchUnit> {
    let mut units = Vec::new();
    let mut next_id = 0u32;
    for page in pages {
        if page.status != "ok" {
            continue;
        }
        let logical = PageText {
            page: page.page,
            content_hash: page.content_hash.clone(),
            ocr_text: page.ocr_text.clone(),
            corrected_text: page.corrected_text.clone(),
            needs_reread: false,
        };
        for piece in searchable_pieces(&logical) {
            push_page_text(
                &mut units,
                &mut next_id,
                piece.page,
                &piece.text,
                piece.ai_corrected,
            );
        }
    }
    units
}

fn push_page_text(
    units: &mut Vec<SearchUnit>,
    next_id: &mut u32,
    page_no: u32,
    text: &str,
    marked: bool,
) {
    if !text.chars().any(|ch| !ch.is_whitespace()) {
        return;
    }
    for mut unit in segment_pages(std::slice::from_ref(&text.to_string())) {
        unit.page = Some(page_no);
        unit.unit_id = *next_id;
        *next_id += 1;
        unit.label = label_with_mark(&unit.label, page_no, marked);
        unit.kind = "ocr".into();
        units.push(unit);
    }
}

pub fn republish_path(
    db: &Db,
    backend: &TantivyBackend,
    fs_path: &Path,
    store_path: &str,
) -> Result<(), String> {
    let pages = db
        .list_ocr_pages(store_path)
        .map_err(|err| err.to_string())?;
    let units = units_from_pages(&pages);
    let file = db
        .find_indexed_file(store_path)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "索引にそのファイルはありません。".to_string())?;
    let folder = db
        .get_folder(file.folder_id)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "索引フォルダが見つかりません。".to_string())?;
    let state = db.file_state(store_path).map_err(|err| err.to_string())?;
    let (size, mtime) = match &state {
        Some(state) => (state.size.max(0) as u64, state.mtime.max(0) as u64),
        None => (0, 0),
    };
    let title = fs_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("untitled");
    backend.commit_file_units(
        fs_path,
        store_path,
        &folder.path,
        mtime,
        size,
        title,
        &units,
    )
}

pub fn save_page_correction(
    db: &Db,
    backend: &TantivyBackend,
    fs_path: &Path,
    store_path: &str,
    page_no: u32,
    text: &str,
) -> Result<(), String> {
    let bytes =
        std::fs::read(fs_path).map_err(|err| format!("元ファイルを読めません（{err}）。"))?;
    let hash = crate::extractor::content_hash(&bytes);
    let Some(row) = db
        .ocr_page(store_path, page_no)
        .map_err(|err| err.to_string())?
    else {
        return Err("このページは OCR されていないので、AI補正は保存しません。".into());
    };
    let mut page = PageText {
        page: page_no,
        content_hash: row.content_hash.clone(),
        ocr_text: row.ocr_text.clone(),
        corrected_text: row.corrected_text.clone(),
        needs_reread: false,
    };
    if let Err(err) = apply_correction(&mut page, &hash, text) {
        let _ = db.discard_ocr_for_rescan(store_path);
        if let Ok(Some(file)) = db.find_indexed_file(store_path) {
            let _ = db.enqueue_ocr_job(store_path, file.folder_id);
        }
        return Err(err);
    }
    db.set_ocr_correction(store_path, page_no, page.corrected_text.as_deref())
        .map_err(|err| err.to_string())?;
    republish_path(db, backend, fs_path, store_path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::OcrPageRecord;

    fn page(text: &str, corrected: Option<&str>) -> OcrPageRecord {
        OcrPageRecord {
            page: 2,
            content_hash: "h".into(),
            engine: "windows".into(),
            ocr_text: text.into(),
            corrected_text: corrected.map(str::to_string),
            boxes_json: String::new(),
            reading_order: "vertical".into(),
            status: "ok".into(),
            skip_reason: String::new(),
        }
    }

    #[test]
    fn both_texts_are_indexed_and_a_correction_marks_the_page() {
        let units = units_from_pages(&[page(
            "誤った本文を検索できるように十分な長さを持たせる。",
            Some("正しい本文も検索できるように十分な長さを持たせる。"),
        )]);
        assert!(units.len() >= 2, "{units:?}");
        assert!(units.iter().any(|unit| unit.text.contains("誤った本文")));
        assert!(units.iter().any(|unit| unit.text.contains("正しい本文")));
        assert!(units.iter().all(|unit| unit.label.contains("AI補正")));
        assert!(units.iter().all(|unit| unit.page == Some(2)));
    }

    #[test]
    fn sqlite_stores_the_correction_and_a_rescan_discards_it() {
        let dir = std::env::temp_dir().join(format!("argos-ocr-correct-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
        let path = "C:/scans/契約.png";
        db.replace_ocr_pages(path, "h1", "windows", &[page("誤った本文です。", None)])
            .unwrap();
        db.set_ocr_correction(path, 2, Some("正しい本文です。"))
            .unwrap();
        let stored = db.ocr_page(path, 2).unwrap().unwrap();
        assert_eq!(stored.ocr_text, "誤った本文です。");
        assert_eq!(stored.corrected_text.as_deref(), Some("正しい本文です。"));
        db.discard_ocr_for_rescan(path).unwrap();
        assert!(db.ocr_page(path, 2).unwrap().is_none());
        db.enqueue_ocr_job(path, 1).unwrap();
        assert_eq!(db.ocr_job_status(path).unwrap().as_deref(), Some("pending"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
