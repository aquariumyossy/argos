//! Settings the chat may change. API keys, endpoint URLs, and iCal URLs stay manual.

use std::path::Path;

use crate::db::{CalendarFolderRow, EmailFolderRow, Settings};
use crate::state::AppState;

const MANUAL_ONLY: &str = "APIキーと接続先のURLは、設定画面で変更してください。";
const ICAL_MANUAL: &str =
    "Google カレンダーの iCal URL は秘密のリンクなので、設定画面で入れてください。";
const NOT_CHANGEABLE: &str = "この項目はチャットから変更できません。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatSetting {
    Author,
    SelfCheck,
    AutoSwitch,
    Searxng,
    AddFolder,
    MailSetup,
    CalendarSetup,
    OcrSetup,
}

pub const SETTING_MARKER: &str = "[[argos-setting]]";

#[derive(Debug)]
pub struct PendingSetting {
    pub key: &'static str,
    pub value: String,
    pub notice_line: String,
    pub tool_line: String,
}

/// Work that starts only after the confirmation button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmFollowUp {
    None,
    ReindexFolder(i64),
    MailSync,
    CalendarSync,
    OcrDownload(String),
}

#[derive(Debug)]
pub struct ConfirmedCommit {
    pub line: String,
    pub follow_up: ConfirmFollowUp,
}

/// Bool settings save immediately. Everything else waits for 変更する.
pub fn dispatch(
    state: &AppState,
    thread_id: &str,
    key: &str,
    value: &str,
) -> Result<String, String> {
    match classify(key)? {
        ChatSetting::SelfCheck | ChatSetting::AutoSwitch => apply_immediate(state, key, value),
        ChatSetting::Author
        | ChatSetting::Searxng
        | ChatSetting::AddFolder
        | ChatSetting::MailSetup
        | ChatSetting::CalendarSetup
        | ChatSetting::OcrSetup => stage_confirm(state, thread_id, key, value),
    }
}

fn apply_immediate(state: &AppState, key: &str, value: &str) -> Result<String, String> {
    match classify(key)? {
        ChatSetting::SelfCheck | ChatSetting::AutoSwitch => {}
        _ => return Err("この項目は「変更する」を押すまで保存しません。".into()),
    }
    let mut settings = settings_for_commit(state);
    let line = patch_settings(&mut settings, key, value)?;
    crate::commands::commit_settings(state, &settings)?;
    *state.settings.write() = settings;
    Ok(line)
}

/// Clone live settings, but keep sync timestamps that background jobs wrote to the DB.
fn settings_for_commit(state: &AppState) -> Settings {
    let mut settings = state.settings.read().clone();
    crate::db::keep_db_managed_sync_fields(&mut settings, &state.db.load_settings());
    settings
}

/// Save a confirmed value. The value is the one stored with the button.
pub fn commit_confirmed(state: &AppState, key: &str, value: &str) -> Result<ConfirmedCommit, String> {
    match key {
        "author" => {
            let mut settings = settings_for_commit(state);
            let line = set_author(&mut settings, value)?;
            crate::commands::commit_settings(state, &settings)?;
            *state.settings.write() = settings;
            Ok(ConfirmedCommit {
                line,
                follow_up: ConfirmFollowUp::None,
            })
        }
        "searxng" => {
            let mut settings = settings_for_commit(state);
            let line = set_searxng(&mut settings, value)?;
            crate::commands::commit_settings(state, &settings)?;
            *state.settings.write() = settings;
            Ok(ConfirmedCommit {
                line,
                follow_up: ConfirmFollowUp::None,
            })
        }
        "add_folder" => commit_add_folder(state, value),
        "mail_setup" => commit_mail_setup(state, value),
        "calendar_setup" => commit_calendar_setup(state, value),
        "ocr_setup" => commit_ocr_setup(state, value),
        _ => Err(NOT_CHANGEABLE.into()),
    }
}

pub fn preview_confirm(key: &str, value: &str) -> Result<PendingSetting, String> {
    match classify(key)? {
        ChatSetting::Author => preview_author(value),
        ChatSetting::Searxng => preview_searxng(value),
        ChatSetting::AddFolder => preview_add_folder(value),
        ChatSetting::MailSetup => preview_mail_setup(value),
        ChatSetting::CalendarSetup => preview_calendar_setup(value),
        ChatSetting::OcrSetup => preview_ocr_setup(value),
        ChatSetting::SelfCheck | ChatSetting::AutoSwitch => {
            Err("この項目は確認なしで変更します。".into())
        }
    }
}

fn preview_author(value: &str) -> Result<PendingSetting, String> {
    let mut draft = Settings::default();
    let _ = set_author(&mut draft, value)?;
    if draft.office_revision_author.is_empty() {
        Ok(PendingSetting {
            key: "author",
            value: String::new(),
            notice_line: "変更履歴の作成者を Windows のユーザー名に戻します。".into(),
            tool_line: "まだ保存していません。チャットの「変更する」を押すと、変更履歴の作成者を Windows のユーザー名に戻します。".into(),
        })
    } else {
        let name = draft.office_revision_author.clone();
        Ok(PendingSetting {
            key: "author",
            value: name.clone(),
            notice_line: format!("変更履歴の作成者を{name}に変更します。"),
            tool_line: format!(
                "まだ保存していません。チャットの「変更する」を押すと、変更履歴の作成者を{name}にします。"
            ),
        })
    }
}

fn preview_searxng(value: &str) -> Result<PendingSetting, String> {
    let mut draft = Settings::default();
    let _ = set_searxng(&mut draft, value)?;
    if draft.searxng_url.is_empty() {
        Ok(PendingSetting {
            key: "searxng",
            value: String::new(),
            notice_line: "SearXNG の URL を空にします。".into(),
            tool_line: "まだ保存していません。チャットの「変更する」を押すと、SearXNG の URL を空にします。".into(),
        })
    } else {
        let url = draft.searxng_url.clone();
        Ok(PendingSetting {
            key: "searxng",
            value: url.clone(),
            notice_line: format!("SearXNG の URL を {url} に変更します。"),
            tool_line: format!(
                "まだ保存していません。チャットの「変更する」を押すと、SearXNG の URL を {url} にします。"
            ),
        })
    }
}

fn preview_add_folder(value: &str) -> Result<PendingSetting, String> {
    let path = resolve_existing_dir(value)?;
    Ok(PendingSetting {
        key: "add_folder",
        value: path.clone(),
        notice_line: format!("検索フォルダに {path} を追加し、索引を始めます。"),
        tool_line: format!(
            "まだ保存していません。チャットの「変更する」を押すと、検索フォルダに {path} を追加して索引を始めます。"
        ),
    })
}

fn preview_mail_setup(value: &str) -> Result<PendingSetting, String> {
    reject_ical_text(value)?;
    if parse_bool(value).ok() == Some(false) {
        return Ok(PendingSetting {
            key: "mail_setup",
            value: "off".into(),
            notice_line: "メール連携をオフにします。".into(),
            tool_line: "まだ保存していません。チャットの「変更する」を押すと、メール連携をオフにします。".into(),
        });
    }
    let stored = normalize_setup_value(value);
    let notice = if stored == "on" {
        "Outlook クラシックを検出し、メール検索をオンにして同期を始めます。".to_string()
    } else {
        format!("Outlook クラシックを検出し、メールフォルダ「{stored}」を選んで同期を始めます。")
    };
    Ok(PendingSetting {
        key: "mail_setup",
        value: stored,
        notice_line: notice.clone(),
        tool_line: format!("まだ保存していません。チャットの「変更する」を押すと、{notice}"),
    })
}

fn preview_calendar_setup(value: &str) -> Result<PendingSetting, String> {
    reject_ical_text(value)?;
    if looks_like_google_calendar(value) {
        return Err(ICAL_MANUAL.into());
    }
    if parse_bool(value).ok() == Some(false) {
        return Ok(PendingSetting {
            key: "calendar_setup",
            value: "off".into(),
            notice_line: "予定表をオフにします。".into(),
            tool_line: "まだ保存していません。チャットの「変更する」を押すと、予定表をオフにします。".into(),
        });
    }
    Ok(PendingSetting {
        key: "calendar_setup",
        value: "on".into(),
        notice_line: "予定表をオンにし、Outlook の予定表を同期します。Google カレンダーは設定画面で iCal URL を入れてください。".into(),
        tool_line: "まだ保存していません。チャットの「変更する」を押すと、予定表をオンにして Outlook の予定表を同期します。Google カレンダーは設定画面で入れてください。".into(),
    })
}

fn preview_ocr_setup(value: &str) -> Result<PendingSetting, String> {
    let plan = parse_ocr_setup(value)?;
    Ok(PendingSetting {
        key: "ocr_setup",
        value: plan.stored.clone(),
        notice_line: plan.notice,
        tool_line: format!("まだ保存していません。チャットの「変更する」を押すと、{}", plan.action),
    })
}

fn stage_confirm(
    state: &AppState,
    thread_id: &str,
    key: &str,
    value: &str,
) -> Result<String, String> {
    let pending = preview_confirm(key, value)?;
    let id = uuid::Uuid::new_v4().to_string();
    let notice = format!("{}\n{SETTING_MARKER}\t{id}", pending.notice_line);
    let message = state
        .db
        .insert_llm_notice(thread_id, &notice)
        .map_err(|err| err.to_string())?;
    if let Err(err) = state.db.insert_setting_confirm(
        &id,
        thread_id,
        &message.id,
        pending.key,
        &pending.value,
    ) {
        let _ = state.db.delete_llm_message(&message.id);
        return Err(err.to_string());
    }
    if pending.key == "add_folder" {
        state
            .db
            .supersede_setting_confirms_same_value(thread_id, pending.key, &pending.value, &id)
            .map_err(|err| err.to_string())?;
    } else {
        state
            .db
            .supersede_setting_confirms(thread_id, pending.key, &id)
            .map_err(|err| err.to_string())?;
    }
    Ok(pending.tool_line)
}

/// A missing value is an error. Bool and number values are accepted for switches.
/// Author, SearXNG, and folder paths reject a JSON boolean instead of treating it as on/off.
pub fn json_setting_value(key: &str, value: Option<&serde_json::Value>) -> Result<String, String> {
    let text_only = matches!(
        classify(key),
        Ok(ChatSetting::Author | ChatSetting::Searxng | ChatSetting::AddFolder)
    );
    match value {
        None | Some(serde_json::Value::Null) => Err("値を指定してください。".into()),
        Some(serde_json::Value::String(text)) => Ok(text.clone()),
        Some(serde_json::Value::Bool(_)) if text_only => {
            Err("値は文字列で指定してください。".into())
        }
        Some(serde_json::Value::Bool(true)) => Ok("on".into()),
        Some(serde_json::Value::Bool(false)) => Ok("off".into()),
        Some(serde_json::Value::Number(number)) => Ok(number.to_string()),
        _ => Err("値は文字列で指定してください。".into()),
    }
}

pub fn patch_settings(settings: &mut Settings, key: &str, value: &str) -> Result<String, String> {
    match classify(key)? {
        ChatSetting::Author => set_author(settings, value),
        ChatSetting::SelfCheck => {
            let on = parse_bool(value)?;
            settings.office_self_check = on;
            Ok(if on {
                "仕上がりの画像セルフチェックをオンにしました。".into()
            } else {
                "仕上がりの画像セルフチェックをオフにしました。".into()
            })
        }
        ChatSetting::AutoSwitch => {
            let on = parse_bool(value)?;
            settings.llm_auto_switch = on;
            Ok(if on {
                "接続先の自動切り替えをオンにしました。".into()
            } else {
                "接続先の自動切り替えをオフにしました。".into()
            })
        }
        ChatSetting::Searxng => set_searxng(settings, value),
        ChatSetting::AddFolder
        | ChatSetting::MailSetup
        | ChatSetting::CalendarSetup
        | ChatSetting::OcrSetup => Err("この項目は「変更する」を押すまで保存しません。".into()),
    }
}

fn classify(key: &str) -> Result<ChatSetting, String> {
    let normalized = key.trim().to_ascii_lowercase().replace('-', "_");
    if normalized.contains("api_key") || normalized.contains("apikey") {
        return Err(MANUAL_ONLY.into());
    }
    if looks_like_ical_key(&normalized) {
        return Err(ICAL_MANUAL.into());
    }
    match normalized.as_str() {
        "revision_author" | "office_revision_author" | "author" | "track_author" => {
            Ok(ChatSetting::Author)
        }
        "office_self_check" | "image_self_check" | "self_check" => Ok(ChatSetting::SelfCheck),
        "llm_auto_switch" | "auto_switch" => Ok(ChatSetting::AutoSwitch),
        "searxng_url" | "searxng" => Ok(ChatSetting::Searxng),
        "add_folder" | "folder" | "search_folder" | "index_folder" => Ok(ChatSetting::AddFolder),
        "mail_setup" | "mail_enabled" | "outlook_mail" | "mail" => Ok(ChatSetting::MailSetup),
        "calendar_setup" | "calendar_enabled" | "outlook_calendar" | "calendar" => {
            Ok(ChatSetting::CalendarSetup)
        }
        "ocr_setup" | "ocr_engine" | "ocr" | "ppocr" => Ok(ChatSetting::OcrSetup),
        "url" | "base_url" | "llm_base_url" | "endpoint" | "endpoint_url" | "baseurl" | "model"
        | "llm_model" => Err(MANUAL_ONLY.into()),
        _ => Err(NOT_CHANGEABLE.into()),
    }
}

fn set_author(settings: &mut Settings, value: &str) -> Result<String, String> {
    let name = value.trim();
    if name.chars().count() > 64 || name.contains(['\n', '\r']) {
        return Err("変更履歴の作成者は64字以内の1行にしてください。".into());
    }
    if name.is_empty() {
        settings.office_revision_author.clear();
        return Ok("変更履歴の作成者を、Windows のユーザー名に戻しました。".into());
    }
    settings.office_revision_author = name.to_string();
    Ok(format!("変更履歴の作成者を{name}にしました。"))
}

fn set_searxng(settings: &mut Settings, value: &str) -> Result<String, String> {
    let url = crate::llm::searxng::normalize_base_url(value);
    if !url.is_empty() && !crate::llm::searxng::is_http_url(&url) {
        return Err("SearXNG の URL は http か https で指定してください。".into());
    }
    settings.searxng_url = url.clone();
    if url.is_empty() {
        Ok("SearXNG の URL を空にしました。".into())
    } else {
        Ok(format!("SearXNG の URL を {url} にしました。"))
    }
}

fn parse_bool(value: &str) -> Result<bool, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "オン" | "はい" | "有効" => Ok(true),
        "0" | "false" | "off" | "オフ" | "いいえ" | "無効" => Ok(false),
        _ => Err("オンまたはオフで指定してください。".into()),
    }
}

fn commit_add_folder(state: &AppState, value: &str) -> Result<ConfirmedCommit, String> {
    let path = resolve_existing_dir(value)?;
    if let Some(existing) = state
        .db
        .list_folders()
        .map_err(|err| err.to_string())?
        .into_iter()
        .find(|folder| same_folder_path(&folder.path, &path))
    {
        state.watch_folder(&existing.path);
        return Ok(ConfirmedCommit {
            line: format!("検索フォルダ {} は既に登録されています。索引を始めました。", existing.path),
            follow_up: ConfirmFollowUp::ReindexFolder(existing.id),
        });
    }
    let public_path = crate::pathutil::suggest_public_path(&path).unwrap_or_default();
    let row = state
        .db
        .add_folder(&path, &public_path)
        .map_err(|err| err.to_string())?;
    state.watch_folder(&row.path);
    state.refresh_remote_share();
    Ok(ConfirmedCommit {
        line: format!("検索フォルダに {} を追加し、索引を始めました。", row.path),
        follow_up: ConfirmFollowUp::ReindexFolder(row.id),
    })
}

fn commit_mail_setup(state: &AppState, value: &str) -> Result<ConfirmedCommit, String> {
    reject_ical_text(value)?;
    if parse_bool(value).ok() == Some(false) {
        let mut settings = settings_for_commit(state);
        settings.mail_enabled = false;
        crate::commands::commit_settings(state, &settings)?;
        *state.settings.write() = settings;
        return Ok(ConfirmedCommit {
            line: "メール検索をオフにしました。".into(),
            follow_up: ConfirmFollowUp::None,
        });
    }
    let detected = state.mail.detect()?;
    let folders = refresh_mail_catalog(state)?;
    let selected = select_mail_folders(&folders, value)?;
    if selected.is_empty() {
        return Err("同期するメールフォルダが見つかりません。設定のメール設定で選んでください。".into());
    }
    let keys: Vec<(String, String)> = selected
        .iter()
        .map(|folder| (folder.store_id.clone(), folder.entry_id.clone()))
        .collect();
    state
        .db
        .set_email_folders_selected(&keys)
        .map_err(|err| err.to_string())?;
    let mut settings = settings_for_commit(state);
    settings.mail_enabled = true;
    crate::commands::commit_settings(state, &settings)?;
    *state.settings.write() = settings;
    let names = selected
        .iter()
        .map(|folder| {
            if folder.path_label.trim().is_empty() {
                folder.name.clone()
            } else {
                folder.path_label.clone()
            }
        })
        .collect::<Vec<_>>()
        .join("、");
    Ok(ConfirmedCommit {
        line: format!("{detected} を検出し、メール検索をオンにして {names} の同期を始めました。"),
        follow_up: ConfirmFollowUp::MailSync,
    })
}

fn commit_calendar_setup(state: &AppState, value: &str) -> Result<ConfirmedCommit, String> {
    reject_ical_text(value)?;
    if looks_like_google_calendar(value) {
        return Err(ICAL_MANUAL.into());
    }
    if parse_bool(value).ok() == Some(false) {
        let mut settings = settings_for_commit(state);
        settings.calendar_enabled = false;
        crate::commands::commit_settings(state, &settings)?;
        *state.settings.write() = settings;
        return Ok(ConfirmedCommit {
            line: "予定表をオフにしました。".into(),
            follow_up: ConfirmFollowUp::None,
        });
    }
    if state.mail.is_syncing() {
        return Err("メールの同期中です。同期が終わってから、予定表の設定をもう一度お試しください。".into());
    }
    let _ = state.mail.detect()?;
    refresh_calendar_catalog(state)?;
    select_default_calendar_folders_if_none(state)?;
    let mut settings = settings_for_commit(state);
    settings.calendar_enabled = true;
    crate::commands::commit_settings(state, &settings)?;
    *state.settings.write() = settings;
    Ok(ConfirmedCommit {
        line: "予定表をオンにし、Outlook の予定表の同期を始めました。Google カレンダーは設定画面で iCal URL を入れてください。".into(),
        follow_up: ConfirmFollowUp::CalendarSync,
    })
}

fn commit_ocr_setup(state: &AppState, value: &str) -> Result<ConfirmedCommit, String> {
    let plan = parse_ocr_setup(value)?;
    if let Some(tier) = plan.download.clone() {
        return Ok(ConfirmedCommit {
            line: format!("PP-OCRv6 {tier} のダウンロードを始めました。終わると読み取りエンジンを切り替えます。"),
            follow_up: ConfirmFollowUp::OcrDownload(tier),
        });
    }
    apply_ocr_engine(state, &plan.engine)?;
    Ok(ConfirmedCommit {
        line: format!("読み取りエンジンを {} にしました。", ocr_engine_label(&plan.engine)),
        follow_up: ConfirmFollowUp::None,
    })
}

fn apply_ocr_engine(state: &AppState, engine: &str) -> Result<(), String> {
    let engine = crate::db::normalize_ocr_engine(engine);
    if engine != "windows" {
        if !crate::ocr::ppocr_engine_ready(&engine) {
            return Err("そのモデルはまだダウンロードされていません。".into());
        }
    }
    crate::ocr::clear_engine_hold();
    crate::ocr::apply_engine(state, &engine)
}

struct OcrPlan {
    stored: String,
    engine: String,
    download: Option<String>,
    notice: String,
    action: String,
}

fn parse_ocr_setup(value: &str) -> Result<OcrPlan, String> {
    let raw = value.trim().to_ascii_lowercase().replace('-', "_");
    let engine = match raw.as_str() {
        "" | "on" | "small" | "ppocr_small" | "ppocrv6_small" | "download_small" => "ppocr-small",
        "medium" | "ppocr_medium" | "ppocrv6_medium" | "download_medium" => "ppocr-medium",
        "windows" | "off" | "標準" => "windows",
        other if other.contains("medium") => "ppocr-medium",
        other if other.contains("small") || other.contains("ppocr") => "ppocr-small",
        _ => {
            return Err(
                "OCR は windows、ppocr-small、ppocr-medium のいずれかで指定してください。".into(),
            )
        }
    };
    if engine == "windows" {
        return Ok(OcrPlan {
            stored: "windows".into(),
            engine: "windows".into(),
            download: None,
            notice: "読み取りエンジンを Windows の文字認識に戻します。".into(),
            action: "読み取りエンジンを Windows の文字認識に戻します。".into(),
        });
    }
    Ok(ocr_plan_for(engine, crate::ocr::ppocr_engine_ready(engine)))
}

fn ocr_plan_for(engine: &str, ready: bool) -> OcrPlan {
    let tier = if engine == "ppocr-medium" {
        "medium"
    } else {
        "small"
    };
    if ready {
        OcrPlan {
            stored: engine.into(),
            engine: engine.into(),
            download: None,
            notice: format!("読み取りエンジンを PP-OCRv6 {tier} に切り替えます。"),
            action: format!("読み取りエンジンを PP-OCRv6 {tier} に切り替えます。"),
        }
    } else {
        OcrPlan {
            stored: engine.into(),
            engine: engine.into(),
            download: Some(tier.into()),
            notice: format!("PP-OCRv6 {tier} をダウンロードし、読み取りエンジンを切り替えます。"),
            action: format!("PP-OCRv6 {tier} をダウンロードして読み取りエンジンを切り替えます。"),
        }
    }
}

fn ocr_engine_label(engine: &str) -> &'static str {
    match engine {
        "ppocr-small" => "PP-OCRv6 small",
        "ppocr-medium" => "PP-OCRv6 medium",
        _ => "Windows の文字認識",
    }
}

fn refresh_mail_catalog(state: &AppState) -> Result<Vec<EmailFolderRow>, String> {
    let listed = state.mail.list_folders()?;
    let rows: Vec<EmailFolderRow> = listed
        .into_iter()
        .map(|folder| EmailFolderRow {
            id: 0,
            store_id: folder.store_id,
            entry_id: folder.entry_id,
            name: folder.name,
            path_label: folder.path_label,
            selected: false,
            item_count: folder.item_count,
            indexed_count: 0,
        })
        .collect();
    state
        .db
        .replace_email_folder_catalog(&rows)
        .map_err(|err| err.to_string())?;
    state.db.list_email_folders().map_err(|err| err.to_string())
}

fn refresh_calendar_catalog(state: &AppState) -> Result<Vec<CalendarFolderRow>, String> {
    let listed = state.mail.list_calendars()?;
    let rows: Vec<CalendarFolderRow> = listed
        .into_iter()
        .map(|folder| CalendarFolderRow {
            id: 0,
            store_id: folder.store_id,
            entry_id: folder.entry_id,
            name: folder.name,
            path_label: folder.path_label,
            selected: false,
            is_default: folder.is_default,
            item_count: folder.item_count,
            event_count: 0,
        })
        .collect();
    state
        .db
        .replace_calendar_folder_catalog(&rows)
        .map_err(|err| err.to_string())?;
    state
        .db
        .list_calendar_folders()
        .map_err(|err| err.to_string())
}

/// Initial catalog load selects default folders only when the table was empty.
/// Chat setup must do the same when the user previously unchecked every folder.
fn select_default_calendar_folders_if_none(state: &AppState) -> Result<(), String> {
    let folders = state
        .db
        .list_calendar_folders()
        .map_err(|err| err.to_string())?;
    if folders.iter().any(|folder| folder.selected) {
        return Ok(());
    }
    let keys: Vec<(String, String)> = folders
        .iter()
        .filter(|folder| folder.is_default)
        .map(|folder| (folder.store_id.clone(), folder.entry_id.clone()))
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    state
        .db
        .set_calendar_folders_selected(&keys)
        .map_err(|err| err.to_string())
}

fn select_mail_folders(folders: &[EmailFolderRow], value: &str) -> Result<Vec<EmailFolderRow>, String> {
    let wanted = normalize_setup_value(value);
    if wanted != "on" {
        let names: Vec<String> = wanted
            .split([',', '、', ';'])
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect();
        let mut matched = Vec::new();
        for name in &names {
            let hits: Vec<_> = folders
                .iter()
                .filter(|folder| {
                    folder.name.eq_ignore_ascii_case(name)
                        || folder.path_label.eq_ignore_ascii_case(name)
                })
                .cloned()
                .collect();
            if hits.is_empty() {
                return Err(format!(
                    "メールフォルダ「{name}」が見つかりません。設定のメール設定で選んでください。"
                ));
            }
            for hit in hits {
                if !matched.iter().any(|folder: &EmailFolderRow| {
                    folder.store_id == hit.store_id && folder.entry_id == hit.entry_id
                }) {
                    matched.push(hit);
                }
            }
        }
        return Ok(matched);
    }
    let already: Vec<_> = folders.iter().filter(|folder| folder.selected).cloned().collect();
    if !already.is_empty() {
        return Ok(already);
    }
    let inbox: Vec<_> = folders.iter().filter(|folder| is_inbox(folder)).cloned().collect();
    if !inbox.is_empty() {
        return Ok(inbox);
    }
    if folders.len() == 1 {
        return Ok(folders.to_vec());
    }
    Ok(Vec::new())
}

fn is_inbox(folder: &EmailFolderRow) -> bool {
    let blob = format!("{} {}", folder.name, folder.path_label);
    let lower = blob.to_ascii_lowercase();
    lower.contains("inbox") || blob.contains("受信トレイ")
}

/// Resolve a path the user named. The folder must already exist.
/// Relative paths are rejected, and `..` is collapsed before the path is stored.
pub fn resolve_existing_dir(value: &str) -> Result<String, String> {
    let raw = value.trim();
    if raw.is_empty() {
        return Err("フォルダパスを指定してください。".into());
    }
    let simplified = crate::pathutil::simplify_windows_path(raw);
    let candidate = [raw, simplified.as_str()]
        .into_iter()
        .map(Path::new)
        .find(|path| path.is_dir())
        .ok_or_else(|| {
            if Path::new(raw).exists() || Path::new(&simplified).exists() {
                "指定したパスはフォルダではありません。".to_string()
            } else {
                "指定したフォルダが見つかりません。".to_string()
            }
        })?;
    if !candidate.is_absolute() {
        return Err("フォルダは絶対パスで指定してください。".into());
    }
    let canonical = candidate
        .canonicalize()
        .map_err(|_| "指定したフォルダが見つかりません。".to_string())?;
    if !canonical.is_dir() {
        return Err("指定したパスはフォルダではありません。".into());
    }
    Ok(store_folder_path(&canonical))
}

fn store_folder_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        crate::pathutil::simplify_windows_path(&text)
    } else {
        text.into_owned()
    }
}

fn same_folder_path(left: &str, right: &str) -> bool {
    let left_key = folder_identity(left);
    let right_key = folder_identity(right);
    !left_key.is_empty() && left_key == right_key
}

fn folder_identity(path: &str) -> String {
    let raw = Path::new(path);
    let resolved = raw.canonicalize().unwrap_or_else(|_| raw.to_path_buf());
    crate::folder_inspect::path_key(&resolved)
}

fn normalize_setup_value(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() || parse_bool(trimmed).ok() == Some(true) {
        "on".into()
    } else {
        trimmed.to_string()
    }
}

fn looks_like_ical_key(key: &str) -> bool {
    key.contains("ical") || key.contains("google_calendar") || key.contains("calendar_ical")
}

fn looks_like_google_calendar(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("google")
        || lower.contains("ical")
        || lower.contains("webcal:")
        || lower.contains("calendar.google.com")
}

fn reject_ical_text(value: &str) -> Result<(), String> {
    let lower = value.to_ascii_lowercase();
    if lower.contains("webcal:")
        || lower.contains("calendar.google.com")
        || lower.contains("://") && (lower.contains("ical") || lower.contains(".ics"))
    {
        return Err(ICAL_MANUAL.into());
    }
    Ok(())
}

/// Start indexing, mail sync, calendar sync, or an OCR download after confirm.
pub fn run_follow_up(
    app: &tauri::AppHandle,
    state: &AppState,
    follow_up: ConfirmFollowUp,
) -> Result<(), String> {
    match follow_up {
        ConfirmFollowUp::None => Ok(()),
        ConfirmFollowUp::ReindexFolder(id) => {
            let indexer = state.indexer.clone();
            let app = app.clone();
            std::thread::Builder::new()
                .name("argos-chat-reindex".into())
                .spawn(move || {
                    let progress_app = app.clone();
                    let _ = indexer.reindex_folder(id, move |progress| {
                        let _ = tauri::Emitter::emit(&progress_app, "index-progress", &progress);
                    });
                    let _ = tauri::Emitter::emit(&app, "folders-updated", ());
                })
                .map_err(|err| format!("索引を開始できません（{err}）。"))?;
            Ok(())
        }
        ConfirmFollowUp::MailSync => {
            let mail = state.mail.clone();
            let db = state.db.clone();
            let settings = state.settings.clone();
            let app = app.clone();
            std::thread::Builder::new()
                .name("argos-chat-mail-sync".into())
                .spawn(move || {
                    let progress_app = app.clone();
                    let _ = mail.sync_all(true, move |progress| {
                        let _ = tauri::Emitter::emit(&progress_app, "mail-sync-progress", &progress);
                    });
                    *settings.write() = db.load_settings();
                    let _ = tauri::Emitter::emit(&app, "settings-updated", ());
                })
                .map_err(|err| format!("メール同期を開始できません（{err}）。"))?;
            Ok(())
        }
        ConfirmFollowUp::CalendarSync => {
            let db = state.db.clone();
            let mail = state.mail.clone();
            let settings = state.settings.clone();
            let app = app.clone();
            std::thread::Builder::new()
                .name("argos-chat-calendar-sync".into())
                .spawn(move || {
                    let progress_app = app.clone();
                    let _ = crate::mail::ical::sync_calendar_sources(&db, &mail, true, move |progress| {
                        let _ = tauri::Emitter::emit(&progress_app, "calendar-sync-progress", &progress);
                    });
                    *settings.write() = db.load_settings();
                    let _ = tauri::Emitter::emit(&app, "settings-updated", ());
                })
                .map_err(|err| format!("予定表の同期を開始できません（{err}）。"))?;
            Ok(())
        }
        ConfirmFollowUp::OcrDownload(tier) => {
            crate::ocr::download_now(app.clone(), state, tier)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Settings {
        let mut settings = Settings::default();
        settings.llm_api_key = "secret".into();
        settings.llm_base_url = "http://127.0.0.1:11434/v1".into();
        settings.llm_model = "local".into();
        settings
    }

    #[test]
    fn allow_list_rejects_api_key_and_endpoint_url() {
        let mut settings = sample();
        for key in [
            "api_key",
            "llm_api_key",
            "apiKey",
            "url",
            "llm_base_url",
            "endpoint_url",
            "model",
        ] {
            let err = patch_settings(&mut settings, key, "changed").unwrap_err();
            assert!(err.contains("設定画面"), "{key}: {err}");
        }
        assert_eq!(settings.llm_api_key, "secret");
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(settings.llm_model, "local");
        assert!(patch_settings(&mut settings, "font_size", "20").is_err());
        let ical = preview_confirm("calendar_ical_feeds", "https://example.test/a.ics").unwrap_err();
        assert!(ical.contains("設定画面"), "{ical}");
        let google = preview_confirm("calendar_setup", "Google カレンダー").unwrap_err();
        assert!(google.contains("iCal"), "{google}");
    }

    #[test]
    fn allow_list_changes_author_self_check_auto_switch_and_searxng() {
        let mut settings = sample();
        let author = patch_settings(&mut settings, "revision_author", "利用者").unwrap();
        assert_eq!(settings.office_revision_author, "利用者");
        assert_eq!(author, "変更履歴の作成者を利用者にしました。");

        let off = patch_settings(&mut settings, "office_self_check", "オフ").unwrap();
        assert!(!settings.office_self_check);
        assert!(off.contains("オフ"));

        let on = patch_settings(&mut settings, "llm_auto_switch", "on").unwrap();
        assert!(settings.llm_auto_switch);
        assert!(on.contains("オン"));

        let url =
            patch_settings(&mut settings, "searxng_url", "http://127.0.0.1:8080/search").unwrap();
        assert_eq!(settings.searxng_url, "http://127.0.0.1:8080");
        assert!(url.contains("http://127.0.0.1:8080"));
        assert_eq!(settings.llm_api_key, "secret");

        let off = patch_settings(&mut settings, "office_self_check", "OFF").unwrap();
        assert!(!settings.office_self_check);
        assert!(off.contains("オフ"));
        let on = patch_settings(&mut settings, "llm_auto_switch", "True").unwrap();
        assert!(settings.llm_auto_switch);
        assert!(on.contains("オン"));
    }

    #[test]
    fn author_and_searxng_wait_for_the_button() {
        let settings = sample();
        let author = preview_confirm("revision_author", "利用者").unwrap();
        assert_eq!(author.key, "author");
        assert_eq!(author.value, "利用者");
        assert!(author.tool_line.contains("まだ保存していません"));
        assert!(author.tool_line.contains("変更する"));
        assert!(author.notice_line.contains("利用者"));
        assert!(settings.office_revision_author.is_empty());

        let url = preview_confirm("searxng_url", "http://127.0.0.1:8080/search").unwrap();
        assert_eq!(url.key, "searxng");
        assert_eq!(url.value, "http://127.0.0.1:8080");
        assert!(url.tool_line.contains("まだ保存していません"));
        assert!(settings.searxng_url.is_empty());
        assert!(preview_confirm("office_self_check", "on").is_err());
    }

    #[test]
    fn new_setup_actions_wait_for_the_button() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-folder-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let folder = preview_confirm("add_folder", dir.to_str().unwrap()).unwrap();
        assert_eq!(folder.key, "add_folder");
        assert!(folder.tool_line.contains("まだ保存していません"));
        assert!(folder.notice_line.contains("索引"));
        assert!(preview_confirm("add_folder", dir.join("missing").to_str().unwrap()).is_err());
        let file = dir.join("memo.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(preview_confirm("add_folder", file.to_str().unwrap())
            .unwrap_err()
            .contains("フォルダではありません"));

        let mail = preview_confirm("mail_setup", "on").unwrap();
        assert_eq!(mail.key, "mail_setup");
        assert!(mail.tool_line.contains("変更する"));
        let calendar = preview_confirm("calendar_setup", "on").unwrap();
        assert_eq!(calendar.key, "calendar_setup");
        assert!(calendar.notice_line.contains("設定画面"));
        let ocr = preview_confirm("ocr_setup", "ppocr-small").unwrap();
        assert_eq!(ocr.key, "ocr_setup");
        assert!(ocr.tool_line.contains("まだ保存していません"));
        assert!(patch_settings(&mut sample(), "add_folder", dir.to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_or_non_string_value_is_an_error_except_bool_and_number() {
        assert!(json_setting_value("office_self_check", None).is_err());
        assert!(json_setting_value("office_self_check", Some(&serde_json::Value::Null)).is_err());
        assert!(json_setting_value("office_self_check", Some(&serde_json::json!({"a": 1}))).is_err());
        assert_eq!(
            json_setting_value("office_self_check", Some(&serde_json::json!(true))).unwrap(),
            "on"
        );
        assert_eq!(
            json_setting_value("llm_auto_switch", Some(&serde_json::json!(false))).unwrap(),
            "off"
        );
        assert_eq!(
            json_setting_value("office_self_check", Some(&serde_json::json!(0))).unwrap(),
            "0"
        );
        assert_eq!(
            json_setting_value("revision_author", Some(&serde_json::json!("利用者"))).unwrap(),
            "利用者"
        );
        assert!(json_setting_value("revision_author", Some(&serde_json::json!(true))).is_err());
        assert!(json_setting_value("searxng_url", Some(&serde_json::json!(false))).is_err());
        assert!(json_setting_value("add_folder", Some(&serde_json::json!(true))).is_err());
        assert_eq!(
            json_setting_value("mail_setup", Some(&serde_json::json!(true))).unwrap(),
            "on"
        );
    }

    fn test_state(dir: &std::path::Path) -> std::sync::Arc<crate::state::AppState> {
        let db = std::sync::Arc::new(crate::db::Db::open(&dir.join("argos.db")).unwrap());
        let settings = crate::db::Settings::default();
        let backend = std::sync::Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open(&dir.join("index"))
                .unwrap()
                .backend,
        );
        let mail_backend = std::sync::Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open_mail(&dir.join("index-mail"))
                .unwrap()
                .backend,
        );
        let indexer =
            std::sync::Arc::new(crate::indexer::Indexer::new(db.clone(), backend.clone()));
        let mail = crate::mail::MailStaHandle::start(db.clone(), mail_backend.clone()).unwrap();
        let statute = std::sync::Arc::new(
            crate::statute::StatuteService::open_offline(dir).expect("statute db"),
        );
        let chatwork = crate::chatwork::ChatworkHandle::new(db.clone(), mail_backend.clone(), dir);
        std::sync::Arc::new(crate::state::AppState {
            db,
            settings: std::sync::Arc::new(parking_lot::RwLock::new(settings)),
            data_dir: dir.to_path_buf(),
            backend,
            mail_backend,
            indexer,
            remote_server: crate::remote_server::RemoteServerHandle::new(),
            watcher: parking_lot::RwLock::new(None),
            user_dict: std::sync::Arc::new(parking_lot::RwLock::new(
                crate::search::UserDictMatcher::from_words(std::iter::empty::<String>()),
            )),
            mail,
            chatwork,
            statute,
            calendar_sync: parking_lot::Mutex::new(()),
            llm_job: parking_lot::RwLock::new(None),
            preview_target: parking_lot::RwLock::new(None),
            routines: crate::routines::Runtime::new(),
            chat_unread: crate::chat::ChatUnread::new(),
        })
    }

    #[test]
    fn confirming_add_folder_registers_the_directory() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-add-folder-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let docs = dir.join("cases");
        std::fs::create_dir_all(&docs).unwrap();
        let state = test_state(&dir);
        let committed = commit_confirmed(&state, "add_folder", docs.to_str().unwrap()).unwrap();
        assert!(committed.line.contains("追加"));
        assert!(matches!(
            committed.follow_up,
            ConfirmFollowUp::ReindexFolder(_)
        ));
        let folders = state.db.list_folders().unwrap();
        assert_eq!(folders.len(), 1);
        assert!(
            same_folder_path(&folders[0].path, docs.to_str().unwrap()),
            "{}",
            folders[0].path
        );
        let mail = commit_confirmed(&state, "mail_setup", "on").unwrap_err();
        assert!(mail.contains("Outlook") || mail.contains("Windows"), "{mail}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mail_and_calendar_off_preview_matches_the_disable_apply() {
        let mail = preview_confirm("mail_setup", "off").unwrap();
        assert_eq!(mail.value, "off");
        assert!(mail.notice_line.contains("オフ"), "{}", mail.notice_line);
        assert!(!mail.notice_line.contains("「off」"), "{}", mail.notice_line);
        let mail_ja = preview_confirm("mail_enabled", "オフ").unwrap();
        assert_eq!(mail_ja.value, "off");

        let calendar = preview_confirm("calendar_setup", "off").unwrap();
        assert_eq!(calendar.value, "off");
        assert!(calendar.notice_line.contains("オフ"), "{}", calendar.notice_line);
        let calendar_ja = preview_confirm("calendar_enabled", "無効").unwrap();
        assert_eq!(calendar_ja.value, "off");

        let dir = std::env::temp_dir().join(format!(
            "argos-chat-disable-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir);
        {
            let mut settings = state.settings.write();
            settings.mail_enabled = true;
            settings.calendar_enabled = true;
        }
        let mail_done = commit_confirmed(&state, "mail_setup", "off").unwrap();
        assert!(mail_done.line.contains("オフ"), "{}", mail_done.line);
        assert!(!state.settings.read().mail_enabled);
        let calendar_done = commit_confirmed(&state, "calendar_setup", "off").unwrap();
        assert!(calendar_done.line.contains("オフ"), "{}", calendar_done.line);
        assert!(!state.settings.read().calendar_enabled);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn distinct_folder_proposals_stay_confirmable() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-folders-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("a");
        let second = dir.join("b");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let state = test_state(&dir);
        let thread = state.db.create_llm_thread("会話", true).unwrap();
        dispatch(&state, &thread.id, "add_folder", first.to_str().unwrap()).unwrap();
        dispatch(&state, &thread.id, "add_folder", second.to_str().unwrap()).unwrap();
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let pending: Vec<_> = messages
            .iter()
            .filter(|message| message.content.contains(SETTING_MARKER))
            .collect();
        assert_eq!(pending.len(), 2, "{messages:?}");

        dispatch(&state, &thread.id, "add_folder", first.to_str().unwrap()).unwrap();
        let messages = state.db.list_llm_messages(&thread.id).unwrap();
        let pending: Vec<_> = messages
            .iter()
            .filter(|message| message.content.contains(SETTING_MARKER))
            .collect();
        assert_eq!(pending.len(), 2, "{messages:?}");
        assert!(
            messages
                .iter()
                .any(|message| message.content.contains("置き換わりました")),
            "{messages:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ocr_switch_requires_runtime_as_well_as_the_model() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-ocr-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!crate::ocr::ppocr_engine_ready_in(&dir, "ppocr-small"));
        let state = test_state(&dir);
        let pending = preview_confirm("ocr_setup", "ppocr-small").unwrap();
        if crate::ocr::ppocr_engine_ready("ppocr-small") {
            assert!(pending.notice_line.contains("切り替え"), "{}", pending.notice_line);
            assert!(!pending.notice_line.contains("ダウンロード"), "{}", pending.notice_line);
        } else {
            assert!(pending.notice_line.contains("ダウンロード"), "{}", pending.notice_line);
        }
        assert_eq!(state.settings.read().ocr_engine, "windows");
        let missing_runtime = ocr_plan_for("ppocr-small", false);
        assert_eq!(missing_runtime.download.as_deref(), Some("small"));
        assert!(missing_runtime.notice.contains("ダウンロード"));
        let ready = ocr_plan_for("ppocr-small", true);
        assert!(ready.download.is_none());
        assert!(ready.notice.contains("切り替え"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ocr_engine_switch_keeps_sync_timestamps_from_the_database() {
        let dir = std::env::temp_dir().join(format!(
            "argos-ocr-sync-stamp-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir);
        let mut stored = state.db.load_settings();
        stored.mail_last_sync_at = "2026-12-01T00:00:00Z".into();
        stored.calendar_last_sync_at = "2026-12-02T00:00:00Z".into();
        stored.calendar_truncated = true;
        stored.ocr_engine = "windows".into();
        state.db.save_settings(&stored).unwrap();
        {
            let mut live = state.settings.write();
            live.ocr_engine = "windows".into();
            live.mail_last_sync_at.clear();
            live.calendar_last_sync_at.clear();
            live.calendar_truncated = false;
        }
        crate::ocr::apply_engine(&state, "ppocr-small").unwrap();
        let saved = state.db.load_settings();
        assert_eq!(saved.ocr_engine, "ppocr-small");
        assert_eq!(saved.mail_last_sync_at, "2026-12-01T00:00:00Z");
        assert_eq!(saved.calendar_last_sync_at, "2026-12-02T00:00:00Z");
        assert!(saved.calendar_truncated);
        assert_eq!(
            state.settings.read().mail_last_sync_at,
            "2026-12-01T00:00:00Z"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn settings_save_keeps_sync_timestamps_from_the_database() {
        let dir = std::env::temp_dir().join(format!(
            "argos-settings-sync-stamp-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir);
        let mut stored = state.db.load_settings();
        stored.mail_last_sync_at = "2026-12-03T00:00:00Z".into();
        stored.calendar_last_sync_at = "2026-12-04T00:00:00Z".into();
        stored.calendar_truncated = true;
        state.db.save_settings(&stored).unwrap();
        let mut incoming = state.settings.read().clone();
        incoming.mail_last_sync_at.clear();
        incoming.calendar_last_sync_at.clear();
        incoming.calendar_truncated = false;
        incoming.office_self_check = false;
        crate::db::keep_db_managed_sync_fields(&mut incoming, &state.db.load_settings());
        state.db.save_settings(&incoming).unwrap();
        let saved = state.db.load_settings();
        assert!(!saved.office_self_check);
        assert_eq!(saved.mail_last_sync_at, "2026-12-03T00:00:00Z");
        assert_eq!(saved.calendar_last_sync_at, "2026-12-04T00:00:00Z");
        assert!(saved.calendar_truncated);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn mail_folder(name: &str, selected: bool) -> EmailFolderRow {
        EmailFolderRow {
            id: 1,
            store_id: "store".into(),
            entry_id: name.into(),
            name: name.into(),
            path_label: name.into(),
            selected,
            item_count: 1,
            indexed_count: 0,
        }
    }

    #[test]
    fn mail_folder_names_must_match_exactly() {
        let folders = vec![
            mail_folder("受信トレイ", true),
            mail_folder("送信済みアイテム", false),
        ];
        let missing = select_mail_folders(&folders, "トレイ").unwrap_err();
        assert!(missing.contains("見つかりません"), "{missing}");
        let exact = select_mail_folders(&folders, "受信トレイ").unwrap();
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].name, "受信トレイ");
        let kept = select_mail_folders(&folders, "on").unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].name, "受信トレイ");
    }

    #[test]
    fn folder_paths_are_canonical_and_relative_paths_are_rejected() {
        assert!(resolve_existing_dir(".").is_err());
        assert!(resolve_existing_dir("..").is_err());
        assert!(resolve_existing_dir("src").is_err());

        let dir = std::env::temp_dir().join(format!(
            "argos-chat-canon-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cases = dir.join("cases");
        std::fs::create_dir_all(cases.join("sub")).unwrap();
        let direct = resolve_existing_dir(cases.to_str().unwrap()).unwrap();
        let dotted = resolve_existing_dir(cases.join("sub").join("..").to_str().unwrap()).unwrap();
        assert_eq!(direct, dotted);

        let state = test_state(&dir);
        commit_confirmed(&state, "add_folder", cases.to_str().unwrap()).unwrap();
        commit_confirmed(
            &state,
            "add_folder",
            cases.join("sub").join("..").to_str().unwrap(),
        )
        .unwrap();
        assert_eq!(state.db.list_folders().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn immediate_setting_keeps_sync_timestamps_from_the_database() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-sync-stamp-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir);
        let mut stored = state.db.load_settings();
        stored.mail_last_sync_at = "2026-12-01T00:00:00Z".into();
        stored.calendar_last_sync_at = "2026-12-02T00:00:00Z".into();
        state.db.save_settings(&stored).unwrap();
        {
            let mut live = state.settings.write();
            live.mail_last_sync_at.clear();
            live.calendar_last_sync_at.clear();
        }
        apply_immediate(&state, "office_self_check", "off").unwrap();
        let saved = state.db.load_settings();
        assert_eq!(saved.mail_last_sync_at, "2026-12-01T00:00:00Z");
        assert_eq!(saved.calendar_last_sync_at, "2026-12-02T00:00:00Z");
        assert_eq!(
            state.settings.read().mail_last_sync_at,
            "2026-12-01T00:00:00Z"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn calendar_setup_does_not_wait_on_an_active_mail_sync() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-cal-sync-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir);
        state.mail.set_syncing_for_test(true);
        let started = std::time::Instant::now();
        let err = commit_confirmed(&state, "calendar_setup", "on").unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{err}");
        assert!(err.contains("同期中"), "{err}");
        assert!(!state.settings.read().calendar_enabled);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chat_calendar_setup_reselects_default_folders_when_none_are_selected() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-cal-default-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = test_state(&dir);
        let default = CalendarFolderRow {
            id: 0,
            store_id: "s".into(),
            entry_id: "default".into(),
            name: "予定表".into(),
            path_label: "予定表".into(),
            selected: true,
            is_default: true,
            item_count: 1,
            event_count: 0,
        };
        let other = CalendarFolderRow {
            id: 0,
            store_id: "s".into(),
            entry_id: "other".into(),
            name: "別の予定表".into(),
            path_label: "別の予定表".into(),
            selected: false,
            is_default: false,
            item_count: 1,
            event_count: 0,
        };
        state
            .db
            .replace_calendar_folder_catalog(&[default.clone(), other.clone()])
            .unwrap();
        state.db.set_calendar_folders_selected(&[]).unwrap();
        state
            .db
            .replace_calendar_folder_catalog(&[default, other])
            .unwrap();
        assert!(state.db.list_selected_calendar_folders().unwrap().is_empty());
        select_default_calendar_folders_if_none(&state).unwrap();
        let selected = state.db.list_selected_calendar_folders().unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].entry_id, "default");
        let _ = std::fs::remove_dir_all(dir);
    }
}
