//! One-line state notes appended to a tool result, at most once per conversation.

use std::collections::HashSet;
use std::time::Duration;

use crate::state::AppState;

pub const LONG_WAIT: Duration = Duration::from_secs(30);
const FEW_INDEX: u64 = 2;
const FEW_NOTES: u32 = 2;

pub struct HintInput {
    pub tool_name: String,
    pub arguments: String,
    pub user_text: String,
    pub searxng_set: bool,
    pub web_search_requested: bool,
    pub ppocr_ready: bool,
    pub index_docs: u64,
    pub local_index: bool,
    pub note_count: u32,
    pub mail_configured: bool,
    pub calendar_connected: bool,
    pub ocr_unfinished: bool,
    pub image_attached: bool,
    pub vision_ok: bool,
    pub self_check: bool,
    pub saved_office: bool,
    pub endpoint_count: usize,
    pub waited: Duration,
}

/// The first hint that applies and has not been shown in this conversation.
pub fn next_hint(input: &HintInput, shown: &HashSet<String>) -> Option<(&'static str, &'static str)> {
    for (id, line) in candidates(input) {
        if !shown.contains(id) {
            return Some((id, line));
        }
    }
    None
}

fn candidates(input: &HintInput) -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    let blob = format!("{}\n{}\n{}", input.user_text, input.arguments, input.tool_name);
    let web_tool = input.tool_name == crate::llm::tools::TOOL_SEARCH_WEB
        || (input.tool_name == crate::llm::tools::TOOL_SEARCH && input.web_search_requested);
    if web_tool && !input.searxng_set {
        out.push((
            "searxng",
            "【案内】SearXNG は未設定です。回答の最後に、ウェブ検索には設定のローカルLLMで URL が必要だと一行で書いてください。",
        ));
    }
    if input.tool_name == crate::llm::tools::TOOL_LOOK_IMAGE && !input.ppocr_ready {
        out.push((
            "ppocr",
            "【案内】PP-OCR は未ダウンロードです。回答の最後に、スキャンの高精度読み取りは設定から入れられると一行で書いてください。",
        ));
    }
    if input.tool_name == crate::llm::tools::TOOL_SEARCH && input.local_index && input.index_docs <= FEW_INDEX
    {
        out.push((
            "index_few",
            "【案内】このPCの索引はまだ少ないです。回答の最後に、フォルダ設定で文書を追加すると探せるようになると一行で書いてください。",
        ));
    }
    if (input.tool_name == crate::llm::tools::TOOL_LIST_NOTES
        || input.tool_name == crate::llm::tools::TOOL_READ_NOTE)
        && input.note_count <= FEW_NOTES
    {
        out.push((
            "notes_few",
            "【案内】ノートはまだ少ないです。回答の最後に、検索ヒットのキープやチャットからノートを作れると一行で書いてください。",
        ));
    }
    if input.tool_name == crate::llm::tools::TOOL_SEARCH && looks_like_mail(&blob) && !input.mail_configured
    {
        out.push((
            "mail",
            "【案内】メールは未設定です。回答の最後に、設定のメール設定で Outlook を同期すると探せるようになると一行で書いてください。",
        ));
    }
    if (input.tool_name == crate::llm::tools::TOOL_LIST_CALENDAR
        || (input.tool_name == crate::llm::tools::TOOL_SEARCH && looks_like_schedule(&blob)))
        && !input.calendar_connected
    {
        out.push((
            "calendar",
            "【案内】予定表は未接続です。回答の最後に、設定の予定表をオンにして同期すると期日を読めると一行で書いてください。",
        ));
    }
    if input.tool_name == crate::llm::tools::TOOL_SEARCH && input.ocr_unfinished {
        out.push((
            "ocr_busy",
            "【案内】文字認識がまだ終わっていないスキャンがあります。回答の最後に、読み取りが終わると検索できると一行で書いてください。",
        ));
    }
    if (input.image_attached || input.tool_name == crate::llm::tools::TOOL_LOOK_IMAGE) && !input.vision_ok {
        out.push((
            "vision",
            "【案内】このモデルは画像を読めません。回答の最後に、画像を読むモデルに変える必要があると一行で書いてください。",
        ));
    }
    if created_office(&input.tool_name, input.saved_office) && !input.self_check {
        out.push((
            "self_check",
            "【案内】仕上がりの画像セルフチェックはオフです。回答の最後に、設定のローカルLLMでオンにすると書式を画像で確かめられると一行で書いてください。",
        ));
    }
    if input.endpoint_count <= 1 && input.waited >= LONG_WAIT {
        out.push((
            "one_endpoint",
            "【案内】接続先が1件で待ち時間が長いです。回答の最後に、接続先を足して自動切り替えをオンにすると分散できると一行で書いてください。",
        ));
    }
    out
}

fn created_office(tool_name: &str, saved: bool) -> bool {
    tool_name == crate::llm::tools::TOOL_CREATE_DOCX
        || tool_name == crate::llm::tools::TOOL_CREATE_XLSX
        || (tool_name == crate::llm::tools::TOOL_EDIT_OFFICE && saved)
}

fn looks_like_mail(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["メール", "mail", "outlook", "受信", "件名"].iter().any(|word| lower.contains(word))
}

fn looks_like_schedule(text: &str) -> bool {
    ["予定", "期日", "期限", "締切", "スケジュール", "会議", "カレンダー", "日程"]
        .iter()
        .any(|word| text.contains(word))
}

pub fn decorate_tool_result(
    state: &AppState,
    thread_id: &str,
    tool_name: &str,
    arguments: &str,
    mut content: String,
    user_text: &str,
    web_search_requested: bool,
    vision_failed: bool,
    saved_office: bool,
    waited: Duration,
) -> String {
    let settings = state.settings.read().clone();
    let (ocr_done, ocr_total) = state.db.ocr_progress_counts().unwrap_or((0, 0));
    let image_attached = state
        .db
        .list_llm_sources(thread_id)
        .unwrap_or_default()
        .iter()
        .any(|source| source.kind == "image");
    let input = HintInput {
        tool_name: tool_name.to_string(),
        arguments: arguments.to_string(),
        user_text: user_text.to_string(),
        searxng_set: !settings.searxng_url.trim().is_empty(),
        web_search_requested,
        ppocr_ready: ppocr_ready(),
        index_docs: state.backend.num_docs(),
        local_index: settings.search_mode != "remote",
        note_count: state.db.note_count().unwrap_or(0),
        mail_configured: settings.mail_enabled && !settings.mail_last_sync_at.trim().is_empty(),
        calendar_connected: settings.calendar_enabled
            && !settings.calendar_last_sync_at.trim().is_empty(),
        ocr_unfinished: ocr_total > ocr_done,
        image_attached,
        vision_ok: !vision_failed
            && !crate::llm::office_check::vision_blocked_for(&settings.llm_base_url, &settings.llm_model),
        self_check: settings.office_self_check,
        saved_office,
        endpoint_count: endpoint_count(&settings),
        waited,
    };
    let shown = state.db.thread_hint_ids(thread_id).unwrap_or_default();
    let Some((id, line)) = next_hint(&input, &shown) else {
        return content;
    };
    if !state.db.claim_thread_hint(thread_id, id).unwrap_or(false) {
        return content;
    }
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(line);
    content
}

fn endpoint_count(settings: &crate::db::Settings) -> usize {
    let listed = settings
        .llm_endpoints
        .iter()
        .filter(|endpoint| !endpoint.url.trim().is_empty())
        .count();
    if listed == 0 { 1 } else { listed }
}

fn ppocr_ready() -> bool {
    crate::ocr::ppocr_downloaded()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> HintInput {
        HintInput {
            tool_name: crate::llm::tools::TOOL_SEARCH.into(),
            arguments: String::new(),
            user_text: String::new(),
            searxng_set: true,
            web_search_requested: false,
            ppocr_ready: true,
            index_docs: 100,
            local_index: true,
            note_count: 10,
            mail_configured: true,
            calendar_connected: true,
            ocr_unfinished: false,
            image_attached: false,
            vision_ok: true,
            self_check: true,
            saved_office: false,
            endpoint_count: 2,
            waited: Duration::from_secs(1),
        }
    }

    #[test]
    fn each_hint_is_once_per_conversation() {
        let mut input = base();
        input.tool_name = crate::llm::tools::TOOL_SEARCH_WEB.into();
        input.searxng_set = false;
        input.index_docs = 0;
        let mut shown = HashSet::new();
        let (id, line) = next_hint(&input, &shown).expect("searxng");
        assert_eq!(id, "searxng");
        assert!(line.starts_with("【案内】"));
        shown.insert(id.to_string());
        assert!(next_hint(&input, &shown).is_none() || next_hint(&input, &shown).unwrap().0 != "searxng");
        let again = next_hint(&input, &shown);
        assert!(again.is_none());

        input.tool_name = crate::llm::tools::TOOL_SEARCH.into();
        input.web_search_requested = false;
        input.index_docs = 0;
        let (id, _) = next_hint(&input, &shown).expect("index");
        assert_eq!(id, "index_few");
        shown.insert(id.to_string());
        assert!(next_hint(&input, &shown).is_none());
    }

    #[test]
    fn unrelated_tool_has_no_hint() {
        let input = base();
        assert!(next_hint(&input, &HashSet::new()).is_none());
    }
}
