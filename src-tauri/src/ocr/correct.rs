//! AI補正: a chat re-read of one page is stored beside the original OCR text.
//! Both stay searchable. A changed source file drops the correction.

pub const AI_MARK: &str = "AI補正";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageText {
    pub page: u32,
    pub content_hash: String,
    pub ocr_text: String,
    pub corrected_text: Option<String>,
    pub needs_reread: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPiece {
    pub text: String,
    pub page: u32,
    /// The page has an AI correction, so citations of the original OCR and the
    /// correction are both marked.
    pub ai_corrected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionReject {
    /// The model returned nothing. Leave OCR and other pages' corrections in place.
    Empty,
    /// The file bytes no longer match the page that was corrected.
    FileChanged,
}

impl CorrectionReject {
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "補正の本文が空です。",
            Self::FileChanged => "元ファイルが変わったため、AI補正は捨てて読み直します。",
        }
    }

    pub fn discards_stored_pages(self) -> bool {
        matches!(self, Self::FileChanged)
    }
}

/// Drop runaway repetition and cap a page transcription before it is stored.
pub fn cap_transcription(text: &str) -> String {
    const MAX_CHARS: usize = 12_000;
    let text = super::kana::normalize_halfwidth_kana(text);
    let mut out = String::new();
    let mut previous = String::new();
    let mut repeats = 0u32;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line == previous {
            repeats += 1;
            // Short repeats are real table rows (「同上」). Only a long run is noise.
            if repeats >= 12 {
                continue;
            }
        } else {
            previous = line.to_string();
            repeats = 0;
        }
        let used = out.chars().count();
        let add = line.chars().count();
        if used + add > MAX_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    collapse_repeated_block(&out)
}

fn collapse_repeated_block(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    // A short pattern, even repeated, can be a table. Only a long sentence
    // copied many times over most of the page is collapsed.
    if chars.len() < 800 {
        return text.to_string();
    }
    for period in 24..=80 {
        if chars.len() / period < 20 {
            continue;
        }
        let pattern = &chars[..period];
        let mut repeats = 0usize;
        let mut index = 0usize;
        while index + period <= chars.len() && chars[index..index + period] == *pattern {
            repeats += 1;
            index += period;
        }
        if repeats >= 20 && index * 4 >= chars.len() * 3 {
            return chars[..period * 2].iter().collect();
        }
    }
    text.to_string()
}

pub fn apply_correction(
    page: &mut PageText,
    file_hash: &str,
    text: &str,
) -> Result<(), CorrectionReject> {
    if file_hash.is_empty() || page.content_hash != file_hash {
        discard_for_changed_file(page);
        return Err(CorrectionReject::FileChanged);
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(CorrectionReject::Empty);
    }
    page.corrected_text = Some(text.to_string());
    page.needs_reread = false;
    Ok(())
}

/// Drop the correction and the OCR text so the page is read again.
pub fn discard_for_changed_file(page: &mut PageText) -> bool {
    let had = page.corrected_text.take().is_some();
    page.ocr_text.clear();
    page.needs_reread = true;
    had
}

pub fn searchable_pieces(page: &PageText) -> Vec<SearchPiece> {
    let marked = page
        .corrected_text
        .as_ref()
        .is_some_and(|text| text.chars().any(|ch| !ch.is_whitespace()));
    let mut out = Vec::new();
    if page.ocr_text.chars().any(|ch| !ch.is_whitespace()) {
        out.push(SearchPiece {
            text: page.ocr_text.clone(),
            page: page.page,
            ai_corrected: marked,
        });
    }
    if let Some(fix) = &page.corrected_text {
        if fix.chars().any(|ch| !ch.is_whitespace()) {
            out.push(SearchPiece {
                text: fix.clone(),
                page: page.page,
                ai_corrected: true,
            });
        }
    }
    out
}

pub fn label_with_mark(base: &str, page: u32, ai_corrected: bool) -> String {
    if ai_corrected {
        format!("{base}（{page}ページ目・{AI_MARK}）")
    } else {
        format!("{base}（OCR {page}ページ目）")
    }
}

/// Suffix shown on a citation when the indexed unit came from OCR or AI補正.
pub fn citation_suffix(unit_label: &str) -> Option<String> {
    if unit_label.contains(AI_MARK) {
        return Some(format!("（{AI_MARK}）"));
    }
    let marker = "（OCR ";
    let start = unit_label.find(marker)?;
    let end = unit_label[start..].find('）')?;
    Some(unit_label[start..start + end + '）'.len_utf8()].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> PageText {
        PageText {
            page: 3,
            content_hash: "h1".into(),
            ocr_text: "誤った本文".into(),
            corrected_text: None,
            needs_reread: false,
        }
    }

    #[test]
    fn correction_keeps_the_ocr_text_searchable_and_a_file_change_discards_it() {
        let mut page = page();
        apply_correction(&mut page, "h1", " 正しい本文 ").unwrap();
        assert_eq!(page.ocr_text, "誤った本文");
        assert_eq!(page.corrected_text.as_deref(), Some("正しい本文"));
        let pieces = searchable_pieces(&page);
        assert_eq!(pieces.len(), 2);
        assert!(pieces.iter().any(|piece| piece.text == "誤った本文"));
        assert!(pieces.iter().any(|piece| piece.text == "正しい本文"));
        assert!(pieces.iter().all(|piece| piece.ai_corrected));
        assert!(label_with_mark("第3条", 3, true).contains(AI_MARK));
        assert_eq!(
            citation_suffix(&label_with_mark("第3条", 3, true)).as_deref(),
            Some("（AI補正）")
        );

        let err = apply_correction(&mut page, "h2", "新しい補正").unwrap_err();
        assert!(err.discards_stored_pages());
        assert!(err.message().contains("AI補正は捨てて"), "{}", err.message());
        assert!(page.corrected_text.is_none());
        assert!(page.ocr_text.is_empty());
        assert!(page.needs_reread);
        assert!(searchable_pieces(&page).is_empty());
    }

    #[test]
    fn an_unchanged_page_without_correction_is_marked_as_ocr_only() {
        let page = page();
        let pieces = searchable_pieces(&page);
        assert_eq!(pieces.len(), 1);
        assert!(!pieces[0].ai_corrected);
        let label = label_with_mark("前文", 3, false);
        assert_eq!(
            citation_suffix(&label).as_deref(),
            Some("（OCR 3ページ目）")
        );
        let mut empty = page.clone();
        let err = apply_correction(&mut empty, "h1", "   ").unwrap_err();
        assert!(!err.discards_stored_pages());
        assert_eq!(empty.ocr_text, page.ocr_text);
        assert!(empty.corrected_text.is_none());
    }

    #[test]
    fn a_repeated_transcription_is_cut_before_it_is_stored() {
        let table = "同上\n".repeat(5);
        assert_eq!(cap_transcription(&table).lines().count(), 5);
        let line = "同じ行です。\n".repeat(30);
        let capped = cap_transcription(&line);
        assert_eq!(capped.lines().count(), 12, "{capped}");
        let cell = "あいう".repeat(200);
        assert_eq!(cap_transcription(&cell).chars().count(), cell.chars().count());
        let sentence = "この文は読み取りが同じ箇所を繰り返していますよ。";
        let runaway = sentence.repeat(40);
        let capped = cap_transcription(&runaway);
        assert!(capped.chars().count() < runaway.chars().count() / 4, "{capped}");
        let long = "文".repeat(20_000);
        assert!(cap_transcription(&long).chars().count() <= 12_000);
        assert_eq!(cap_transcription("摘要 ﾌﾞ"), "摘要 ブ");
    }
}
