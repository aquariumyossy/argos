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
    /// The user asked about their own schedule. Tool arguments are not scanned.
    pub own_schedule: bool,
}

/// The first hint that applies and has not been shown in this conversation.
pub fn next_hint(
    input: &HintInput,
    shown: &HashSet<String>,
) -> Option<(&'static str, &'static str)> {
    for (id, line) in candidates(input) {
        if !shown.contains(id) {
            return Some((id, line));
        }
    }
    None
}

fn candidates(input: &HintInput) -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    let blob = format!(
        "{}\n{}\n{}",
        input.user_text, input.arguments, input.tool_name
    );
    let web_tool = input.tool_name == crate::llm::tools::TOOL_SEARCH_WEB
        || (input.tool_name == crate::llm::tools::TOOL_SEARCH && input.web_search_requested);
    if web_tool && !input.searxng_set {
        out.push((
            "searxng",
            "【案内】SearXNG は未設定です。回答の最後に、ウェブ検索には設定のローカルLLMかチャットで URL を入れられると一行で書いてください。",
        ));
    }
    if input.tool_name == crate::llm::tools::TOOL_LOOK_IMAGE && !input.ppocr_ready {
        out.push((
            "ppocr",
            "【案内】PP-OCR は未ダウンロードです。回答の最後に、スキャンの高精度読み取りは設定かチャットから入れられると一行で書いてください。",
        ));
    }
    if input.tool_name == crate::llm::tools::TOOL_SEARCH
        && input.local_index
        && input.index_docs <= FEW_INDEX
    {
        out.push((
            "index_few",
            "【案内】このPCの索引はまだ少ないです。回答の最後に、フォルダ設定かチャットで文書を追加すると探せるようになると一行で書いてください。",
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
    if input.tool_name == crate::llm::tools::TOOL_SEARCH
        && looks_like_mail(&blob)
        && !input.mail_configured
    {
        out.push((
            "mail",
            "【案内】メールは未設定です。回答の最後に、設定のメール設定かチャットで Outlook を同期すると探せるようになると一行で書いてください。",
        ));
    }
    if !input.calendar_connected
        && (input.tool_name == crate::llm::tools::TOOL_LIST_CALENDAR
            || (input.tool_name == crate::llm::tools::TOOL_SEARCH && input.own_schedule))
    {
        out.push((
            "calendar",
            "【案内】予定表は未接続です。回答の最後に、設定の予定表かチャットでオンにして同期すると期日を読めると一行で書いてください。",
        ));
    }
    if input.tool_name == crate::llm::tools::TOOL_SEARCH && input.ocr_unfinished {
        out.push((
            "ocr_busy",
            "【案内】文字認識がまだ終わっていないスキャンがあります。回答の最後に、読み取りが終わると検索できると一行で書いてください。",
        ));
    }
    if (input.image_attached || input.tool_name == crate::llm::tools::TOOL_LOOK_IMAGE)
        && !input.vision_ok
    {
        out.push((
            "vision",
            "【案内】このモデルは画像を読めません。回答の最後に、画像を読むモデルに変える必要があると一行で書いてください。",
        ));
    }
    if created_office(&input.tool_name, input.saved_office) && !input.self_check {
        out.push((
            "self_check",
            "【案内】仕上がりの画像セルフチェックはオフです。回答の最後に、設定のローカルLLMかチャットでオンにすると書式を画像で確かめられると一行で書いてください。",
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
    ["メール", "mail", "outlook", "受信", "件名"]
        .iter()
        .any(|word| lower.contains(word))
}

fn asks_own_schedule(user_text: &str) -> bool {
    const NEEDLES: &[&str] = &[
        "今日の予定",
        "明日の予定",
        "今週の予定",
        "私の予定",
        "自分の予定",
        "私のスケジュール",
        "自分のスケジュール",
        "今日のスケジュール",
        "明日のスケジュール",
        "今週のスケジュール",
        "私のカレンダー",
        "自分のカレンダー",
    ];
    NEEDLES.iter().any(|needle| user_text.contains(needle))
}

/// Append at most one hint. The id is claimed only after the answer is saved.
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
    endpoint_url: &str,
    endpoint_model: &str,
    shown: &HashSet<String>,
) -> (String, Option<&'static str>) {
    let settings = state.settings.read().clone();
    let needs_index = tool_name == crate::llm::tools::TOOL_SEARCH && !shown.contains("index_few");
    let needs_notes = (tool_name == crate::llm::tools::TOOL_LIST_NOTES
        || tool_name == crate::llm::tools::TOOL_READ_NOTE)
        && !shown.contains("notes_few");
    let needs_ocr = tool_name == crate::llm::tools::TOOL_SEARCH && !shown.contains("ocr_busy");
    let needs_images = !shown.contains("vision");
    let needs_ppocr = tool_name == crate::llm::tools::TOOL_LOOK_IMAGE && !shown.contains("ppocr");
    let (ocr_done, ocr_total) = if needs_ocr {
        state.db.ocr_progress_counts().unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    let input = HintInput {
        tool_name: tool_name.to_string(),
        arguments: arguments.to_string(),
        user_text: user_text.to_string(),
        searxng_set: !settings.searxng_url.trim().is_empty(),
        web_search_requested,
        ppocr_ready: if needs_ppocr { ppocr_ready() } else { true },
        index_docs: if needs_index {
            state.backend.num_docs()
        } else {
            u64::MAX
        },
        local_index: settings.search_mode != "remote",
        note_count: if needs_notes {
            state.db.note_count().unwrap_or(0)
        } else {
            u32::MAX
        },
        mail_configured: settings.mail_enabled && !settings.mail_last_sync_at.trim().is_empty(),
        calendar_connected: settings.calendar_enabled
            && !settings.calendar_last_sync_at.trim().is_empty(),
        ocr_unfinished: ocr_total > ocr_done,
        image_attached: needs_images && state.db.llm_thread_image_count(thread_id).unwrap_or(0) > 0,
        vision_ok: !vision_failed
            && !crate::llm::office_check::vision_blocked_for(endpoint_url, endpoint_model),
        self_check: settings.office_self_check,
        saved_office,
        endpoint_count: endpoint_count(&settings),
        waited,
        own_schedule: tool_name == crate::llm::tools::TOOL_SEARCH && asks_own_schedule(user_text),
    };
    let Some((id, line)) = next_hint(&input, shown) else {
        return (content, None);
    };
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(line);
    (content, Some(id))
}

fn endpoint_count(settings: &crate::db::Settings) -> usize {
    let listed = settings
        .llm_endpoints
        .iter()
        .filter(|endpoint| !endpoint.url.trim().is_empty())
        .count();
    if listed == 0 {
        1
    } else {
        listed
    }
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
            own_schedule: false,
        }
    }

    #[test]
    fn a_contract_deadline_is_not_a_calendar_hint() {
        let mut input = base();
        input.calendar_connected = false;
        input.arguments = "期限 期日 予定".into();
        input.user_text = "契約の期限を調べて".into();
        input.own_schedule = false;
        let hint = next_hint(&input, &HashSet::new());
        assert!(hint.is_none() || hint.unwrap().0 != "calendar");
    }

    #[test]
    fn a_hearing_schedule_is_not_the_users_calendar() {
        assert!(!asks_own_schedule("審理スケジュールを確認して"));
        assert!(!asks_own_schedule("カレンダー条項を読んで"));
        assert!(!asks_own_schedule("予定表を作って"));
        assert!(asks_own_schedule("今日の予定を教えて"));
        assert!(asks_own_schedule("私のスケジュールは"));
        let mut input = base();
        input.calendar_connected = false;
        input.user_text = "審理スケジュールを確認して".into();
        input.own_schedule = asks_own_schedule(&input.user_text);
        let hint = next_hint(&input, &HashSet::new());
        assert!(hint.is_none() || hint.unwrap().0 != "calendar");
    }

    #[test]
    fn own_schedule_and_list_calendar_show_the_calendar_hint() {
        let mut input = base();
        input.calendar_connected = false;
        input.own_schedule = true;
        assert_eq!(next_hint(&input, &HashSet::new()).unwrap().0, "calendar");
        input.own_schedule = false;
        input.tool_name = crate::llm::tools::TOOL_LIST_CALENDAR.into();
        input.user_text.clear();
        assert_eq!(next_hint(&input, &HashSet::new()).unwrap().0, "calendar");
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
        assert!(
            next_hint(&input, &shown).is_none()
                || next_hint(&input, &shown).unwrap().0 != "searxng"
        );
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
