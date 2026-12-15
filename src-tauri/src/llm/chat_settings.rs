//! Settings the chat may change. API keys and endpoint URLs stay manual.

use crate::db::Settings;
use crate::state::AppState;

const MANUAL_ONLY: &str = "APIキーと接続先のURLは、設定画面で変更してください。";
const NOT_CHANGEABLE: &str = "この項目はチャットから変更できません。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatSetting {
    Author,
    SelfCheck,
    AutoSwitch,
    Searxng,
}

pub const SETTING_MARKER: &str = "[[argos-setting]]";

pub struct PendingSetting {
    pub key: &'static str,
    pub value: String,
    pub notice_line: String,
    pub tool_line: String,
}

/// Bool settings save immediately. Author and SearXNG wait for 変更する.
pub fn dispatch(
    state: &AppState,
    thread_id: &str,
    key: &str,
    value: &str,
) -> Result<String, String> {
    match classify(key)? {
        ChatSetting::SelfCheck | ChatSetting::AutoSwitch => apply_immediate(state, key, value),
        ChatSetting::Author | ChatSetting::Searxng => stage_confirm(state, thread_id, key, value),
    }
}

fn apply_immediate(state: &AppState, key: &str, value: &str) -> Result<String, String> {
    match classify(key)? {
        ChatSetting::SelfCheck | ChatSetting::AutoSwitch => {}
        _ => return Err("この項目は「変更する」を押すまで保存しません。".into()),
    }
    let mut settings = state.settings.read().clone();
    let line = patch_settings(&mut settings, key, value)?;
    crate::commands::commit_settings(state, &settings)?;
    *state.settings.write() = settings;
    Ok(line)
}

/// Save a confirmed author or SearXNG value. The value is the one stored with the button.
pub fn commit_confirmed(state: &AppState, key: &str, value: &str) -> Result<String, String> {
    let mut settings = state.settings.read().clone();
    let line = match key {
        "author" => set_author(&mut settings, value)?,
        "searxng" => set_searxng(&mut settings, value)?,
        _ => return Err(NOT_CHANGEABLE.into()),
    };
    crate::commands::commit_settings(state, &settings)?;
    *state.settings.write() = settings;
    Ok(line)
}

pub fn preview_confirm(key: &str, value: &str) -> Result<PendingSetting, String> {
    match classify(key)? {
        ChatSetting::Author => preview_author(value),
        ChatSetting::Searxng => preview_searxng(value),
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
    state
        .db
        .supersede_setting_confirms(thread_id, pending.key, &id)
        .map_err(|err| err.to_string())?;
    Ok(pending.tool_line)
}

/// A missing value is an error. Bool and number values are accepted for switches.
/// Author and SearXNG reject a JSON boolean instead of treating it as on/off.
pub fn json_setting_value(key: &str, value: Option<&serde_json::Value>) -> Result<String, String> {
    let text_only = matches!(
        classify(key),
        Ok(ChatSetting::Author | ChatSetting::Searxng)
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
    }
}

fn classify(key: &str) -> Result<ChatSetting, String> {
    let normalized = key.trim().to_ascii_lowercase().replace('-', "_");
    if normalized.contains("api_key") || normalized.contains("apikey") {
        return Err(MANUAL_ONLY.into());
    }
    match normalized.as_str() {
        "revision_author" | "office_revision_author" | "author" | "track_author" => {
            Ok(ChatSetting::Author)
        }
        "office_self_check" | "image_self_check" | "self_check" => Ok(ChatSetting::SelfCheck),
        "llm_auto_switch" | "auto_switch" => Ok(ChatSetting::AutoSwitch),
        "searxng_url" | "searxng" => Ok(ChatSetting::Searxng),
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
    }
}
