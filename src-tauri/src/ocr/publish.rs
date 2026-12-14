//! Write OCR text and an optional AI補正 back into the search index.

use std::path::Path;

use crate::db::{Db, OcrPageRecord};
use crate::extractor::{segment_pages, SearchUnit};

use super::correct::{
    apply_correction, cap_transcription, label_with_mark, searchable_pieces, PageText,
};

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
    indexer: &crate::indexer::Indexer,
    fs_path: &Path,
    store_path: &str,
) -> Result<bool, String> {
    let pages = db
        .list_ocr_pages(store_path)
        .map_err(|err| err.to_string())?;
    let units = units_from_pages(&pages);
    indexer.publish_ocr_units(fs_path, store_path, &units)
}

/// `Ok(true)` when a transcription was stored. An empty transcription is skipped
/// and does not discard OCR or other pages. A hash mismatch discards this file.
pub fn save_page_correction(
    db: &Db,
    indexer: &crate::indexer::Indexer,
    fs_path: &Path,
    store_path: &str,
    page_no: u32,
    text: &str,
) -> Result<bool, String> {
    let text = cap_transcription(text);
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
    if let Err(err) = apply_correction(&mut page, &hash, &text) {
        if err.discards_stored_pages() {
            let _ = db.discard_ocr_for_rescan(store_path);
            if let Ok(Some(file)) = db.find_indexed_file(store_path) {
                let _ = db.enqueue_ocr_job(store_path, file.folder_id);
            }
            return Err(err.message().into());
        }
        return Ok(false);
    }
    db.set_ocr_correction(store_path, page_no, page.corrected_text.as_deref())
        .map_err(|err| err.to_string())?;
    republish_path(db, indexer, fs_path, store_path)?;
    Ok(true)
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

    fn temp_db(tag: &str) -> (std::path::PathBuf, crate::db::Db) {
        let dir = std::env::temp_dir().join(format!(
            "argos-ocr-{tag}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
        (dir, db)
    }

    fn scans_folder(db: &crate::db::Db) -> i64 {
        db.add_folder(r"C:\scans", "").unwrap().id
    }

    #[test]
    fn a_stale_finish_does_not_overwrite_a_newer_pending_job() {
        let (dir, db) = temp_db("claim");
        let folder = scans_folder(&db);
        db.enqueue_ocr_job("C:/scans/a.pdf", folder).unwrap();
        let claim = db.claim_next_ocr_job().unwrap().unwrap();
        db.enqueue_ocr_job("C:/scans/a.pdf", 1).unwrap();
        assert!(!db
            .finish_ocr_job(&claim.path, claim.token, "done", "")
            .unwrap());
        assert_eq!(db.ocr_job_status(&claim.path).unwrap().as_deref(), Some("pending"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn running_jobs_return_to_pending_and_reject_the_old_token() {
        let (dir, db) = temp_db("reset");
        let folder = scans_folder(&db);
        db.enqueue_ocr_job("C:/scans/a.pdf", folder).unwrap();
        let claim = db.claim_next_ocr_job().unwrap().unwrap();
        assert_eq!(db.reset_running_ocr_jobs().unwrap(), 1);
        assert_eq!(db.ocr_job_status(&claim.path).unwrap().as_deref(), Some("pending"));
        assert!(!db
            .finish_ocr_job(&claim.path, claim.token, "done", "")
            .unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn requeue_keeps_ai_correction_for_the_same_file() {
        let (dir, db) = temp_db("requeue");
        let path = "C:/scans/a.pdf";
        let folder = scans_folder(&db);
        db.enqueue_ocr_job(path, folder).unwrap();
        db.replace_ocr_pages(path, "h1", "windows", &[page("誤った本文です。", None)])
            .unwrap();
        db.set_ocr_correction(path, 2, Some("正しい本文です。")).unwrap();
        let claim = db.claim_next_ocr_job().unwrap().unwrap();
        assert!(db
            .finish_ocr_job(&claim.path, claim.token, "done", "")
            .unwrap());
        assert!(db.requeue_ocr_jobs().unwrap() >= 1);
        let stored = db.ocr_page(path, 2).unwrap().unwrap();
        assert_eq!(stored.corrected_text.as_deref(), Some("正しい本文です。"));
        assert_eq!(db.ocr_job_status(path).unwrap().as_deref(), Some("pending"));
        assert!(!db
            .replace_ocr_pages_if_claimed(
                path,
                claim.token,
                "h1",
                "ppocr-small",
                &[page("新しい本文です。", None)],
            )
            .unwrap());
        let again = db.claim_next_ocr_job().unwrap().unwrap();
        assert!(db
            .replace_ocr_pages_if_claimed(
                path,
                again.token,
                "h1",
                "ppocr-small",
                &[page("新しい本文です。", None)],
            )
            .unwrap());
        let stored = db.ocr_page(path, 2).unwrap().unwrap();
        assert_eq!(stored.ocr_text, "新しい本文です。");
        assert_eq!(stored.corrected_text.as_deref(), Some("正しい本文です。"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_correction_does_not_discard_other_pages() {
        let (dir, db) = temp_db("empty");
        let folder = dir.join("scans");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("契約.png");
        std::fs::write(&file, b"png-bytes").unwrap();
        let store = file.to_string_lossy().to_string();
        let hash = crate::extractor::content_hash(b"png-bytes");
        let folder_row = db.add_folder(folder.to_str().unwrap(), "").unwrap();
        db.upsert_file(folder_row.id, &store, "png", 9, 1, "").unwrap();
        let mut first = page("1ページの本文です。", None);
        first.page = 1;
        let mut second = page("2ページの本文です。", None);
        second.page = 2;
        db.replace_ocr_pages(&store, &hash, "windows", &[first, second])
            .unwrap();
        db.set_ocr_correction(&store, 2, Some("2ページの補正です。"))
            .unwrap();
        let db = std::sync::Arc::new(db);
        let index = crate::search::tantivy_backend::TantivyBackend::open(&dir.join("index"))
            .unwrap()
            .backend;
        let indexer = crate::indexer::Indexer::new(db.clone(), std::sync::Arc::new(index));
        assert!(!save_page_correction(&db, &indexer, &file, &store, 1, "   ").unwrap());
        assert_eq!(
            db.ocr_page(&store, 2).unwrap().unwrap().corrected_text.as_deref(),
            Some("2ページの補正です。")
        );
        assert!(db.ocr_page(&store, 1).unwrap().is_some());
        let changed = page("別の本文です。", None);
        db.replace_ocr_pages(&store, "not-the-file", "windows", &[changed])
            .unwrap();
        db.set_ocr_correction(&store, 2, Some("残してはいけない補正です。"))
            .unwrap();
        let err = save_page_correction(&db, &indexer, &file, &store, 2, "新しい全文です。").unwrap_err();
        assert!(err.contains("AI補正は捨てて"), "{err}");
        assert!(db.list_ocr_pages(&store).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backfill_enqueues_existing_scans_once_and_skips_text_pdfs() {
        let (dir, db) = temp_db("backfill");
        let folder = db.add_folder("C:/scans", "").unwrap();
        db.upsert_file(folder.id, "C:/scans/画像.pdf", "pdf", 10, 1, "")
            .unwrap();
        db.upsert_file(folder.id, "C:/scans/本文.pdf", "pdf", 10, 1, "hash")
            .unwrap();
        db.upsert_file(folder.id, "C:/scans/写真.png", "png", 10, 1, "")
            .unwrap();
        db.upsert_file(folder.id, "C:/scans/メモ.txt", "txt", 10, 1, "hash")
            .unwrap();
        assert_eq!(db.backfill_scan_ocr_jobs().unwrap(), 2);
        assert_eq!(
            db.ocr_job_status("C:/scans/画像.pdf").unwrap().as_deref(),
            Some("pending")
        );
        assert_eq!(
            db.ocr_job_status("C:/scans/写真.png").unwrap().as_deref(),
            Some("pending")
        );
        assert!(db.ocr_job_status("C:/scans/本文.pdf").unwrap().is_none());
        assert_eq!(db.backfill_scan_ocr_jobs().unwrap(), 0);
        let claim = db.claim_next_ocr_job().unwrap().unwrap();
        db.finish_ocr_job(&claim.path, claim.token, "done", "").unwrap();
        assert_eq!(db.backfill_scan_ocr_jobs().unwrap(), 0);
        assert_eq!(
            db.ocr_job_status(&claim.path).unwrap().as_deref(),
            Some("done")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_disabled_folder_is_not_claimed() {
        let (dir, db) = temp_db("disabled");
        let folder = db.add_folder(r"C:\off", "").unwrap();
        db.upsert_file(folder.id, r"C:\off\a.png", "png", 1, 1, "")
            .unwrap();
        db.enqueue_ocr_job(r"C:\off\a.png", folder.id).unwrap();
        db.set_folder_enabled(folder.id, false).unwrap();
        assert!(db.claim_next_ocr_job().unwrap().is_none());
        db.set_folder_enabled(folder.id, true).unwrap();
        let claim = db.claim_next_ocr_job().unwrap();
        assert_eq!(claim.as_ref().map(|claim| claim.path.as_str()), Some(r"C:\off\a.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebinding_moves_ocr_rows_and_removal_deletes_them() {
        let (dir, db) = temp_db("remap");
        let folder = db.add_folder(r"C:\Old", "").unwrap();
        db.upsert_file(folder.id, r"C:\Old\a.png", "png", 1, 1, "")
            .unwrap();
        db.enqueue_ocr_job(r"C:\Old\a.png", folder.id).unwrap();
        db.replace_ocr_pages(r"C:\Old\a.png", "h", "windows", &[page("本文です。", None)])
            .unwrap();
        db.set_ocr_correction(r"C:\Old\a.png", 2, Some("補正です。"))
            .unwrap();
        assert_eq!(
            db.remap_ocr_paths_prefix(folder.id, r"C:\Old", r"D:\New")
                .unwrap(),
            1
        );
        assert!(db.ocr_page(r"C:\Old\a.png", 2).unwrap().is_none());
        let moved = db.ocr_page(r"D:\New\a.png", 2).unwrap().unwrap();
        assert_eq!(moved.ocr_text, "本文です。");
        assert_eq!(moved.corrected_text.as_deref(), Some("補正です。"));
        assert_eq!(
            db.ocr_job_status(r"D:\New\a.png").unwrap().as_deref(),
            Some("pending")
        );
        let running = db.claim_next_ocr_job().unwrap().unwrap();
        assert_eq!(running.path, r"D:\New\a.png");
        assert_eq!(
            db.remap_ocr_paths_prefix(folder.id, r"D:\New", r"E:\Moved")
                .unwrap(),
            1
        );
        assert_eq!(
            db.ocr_job_status(r"E:\Moved\a.png").unwrap().as_deref(),
            Some("pending")
        );
        assert!(!db
            .finish_ocr_job(&running.path, running.token, "done", "")
            .unwrap());
        db.mark_file_deleted(r"E:\Moved\a.png").unwrap();
        assert!(db.ocr_page(r"E:\Moved\a.png", 2).unwrap().is_none());
        assert!(db.ocr_job_status(r"E:\Moved\a.png").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_blocked_directory_prefix_keeps_ocr_under_it() {
        let (dir, db) = temp_db("blocked");
        let folder = db.add_folder(r"C:\share", "").unwrap();
        db.enqueue_ocr_job(r"C:\share\sub\a.pdf", folder.id).unwrap();
        db.replace_ocr_pages(
            r"C:\share\sub\a.pdf",
            "h",
            "windows",
            &[page("本文です。", None)],
        )
        .unwrap();
        db.set_ocr_correction(r"C:\share\sub\a.pdf", 2, Some("補正です。"))
            .unwrap();
        db.enqueue_ocr_job(r"C:\share\other.pdf", folder.id).unwrap();
        let seen = std::collections::HashSet::new();
        let blocked = vec![r"C:\share\sub".to_string()];
        assert_eq!(db.delete_unseen_ocr(folder.id, &seen, &blocked).unwrap(), 1);
        assert_eq!(
            db.ocr_page(r"C:\share\sub\a.pdf", 2)
                .unwrap()
                .unwrap()
                .corrected_text
                .as_deref(),
            Some("補正です。")
        );
        assert!(db.ocr_job_status(r"C:\share\other.pdf").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deferred_publish_is_remembered_until_it_is_cleared() {
        let (dir, db) = temp_db("publish");
        let folder = scans_folder(&db);
        db.enqueue_ocr_job(r"C:\scans\a.pdf", folder).unwrap();
        assert!(db.list_ocr_needs_publish().unwrap().is_empty());
        db.mark_ocr_needs_publish(r"C:\scans\a.pdf").unwrap();
        assert_eq!(
            db.list_ocr_needs_publish().unwrap(),
            vec![r"C:\scans\a.pdf".to_string()]
        );
        db.clear_ocr_needs_publish(r"C:\scans\a.pdf").unwrap();
        assert!(db.list_ocr_needs_publish().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
