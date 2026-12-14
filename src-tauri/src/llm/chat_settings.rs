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

/// Apply one allow-listed change and return the one-line report.
pub fn apply(state: &AppState, key: &str, value: &str) -> Result<String, String> {
    let mut settings = state.settings.read().clone();
    let line = patch_settings(&mut settings, key, value)?;
    crate::commands::commit_settings(state, &settings)?;
    *state.settings.write() = settings;
    Ok(line)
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
        "url" | "base_url" | "llm_base_url" | "endpoint" | "endpoint_url" | "baseurl"
        | "model" | "llm_model" => Err(MANUAL_ONLY.into()),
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
    match value.trim() {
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
        for key in ["api_key", "llm_api_key", "apiKey", "url", "llm_base_url", "endpoint_url", "model"] {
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

        let url = patch_settings(&mut settings, "searxng_url", "http://127.0.0.1:8080/search").unwrap();
        assert_eq!(settings.searxng_url, "http://127.0.0.1:8080");
        assert!(url.contains("http://127.0.0.1:8080"));
        assert_eq!(settings.llm_api_key, "secret");
    }
}
