//! Concise Japanese status for `read_usage` with `topic` = `status`.
//! Secrets stay out: API keys, tokens, passwords, and iCal URLs are omitted.

use crate::folder_inspect::{
    discover_setup_candidates, format_summary_lines, inspect_registered, InspectLimits,
};
use crate::state::AppState;

const STATUS_TOPIC_ALIASES: &[&str] = &["status", "setup", "状態", "設定", "初期設定"];

/// True when the tool asked for the current settings summary.
pub fn is_status_topic(topic: &str) -> bool {
    STATUS_TOPIC_ALIASES
        .iter()
        .any(|name| topic.eq_ignore_ascii_case(name))
}

/// Current settings and setup readiness. Never includes secrets.
pub fn status_report(state: &AppState) -> String {
    let settings = state.settings.read().clone();
    let limits = InspectLimits::default();
    let folders = state.db.list_folders().unwrap_or_default();
    let registered_paths: Vec<_> = folders
        .iter()
        .map(|folder| std::path::PathBuf::from(&folder.path))
        .collect();

    let mut lines = vec!["いまの設定".to_string(), String::new(), "LLM".to_string()];
    let endpoints = visible_endpoints(&settings);
    if endpoints.is_empty() {
        lines.push("- 接続先: 未設定".into());
    } else {
        for (index, endpoint) in endpoints.iter().enumerate() {
            let model = if endpoint.model.trim().is_empty() {
                "（サーバの先頭）"
            } else {
                endpoint.model.trim()
            };
            let priority = if endpoint.priority { "優先" } else { "優先なし" };
            let thinking = thinking_label(&settings.llm_thinking);
            let context = context_label(&settings, &endpoint.url, &endpoint.model);
            lines.push(format!(
                "- 接続先{}: {} / モデル {} / {} / 思考{} / コンテキスト {}",
                index + 1,
                &public_url(&endpoint.url),
                model,
                priority,
                thinking,
                context
            ));
        }
    }
    lines.push(format!(
        "- 自動切り替え: {}",
        on_off(settings.llm_auto_switch)
    ));

    lines.push(String::new());
    lines.push("検索フォルダ".into());
    if folders.is_empty() {
        lines.push("- 登録: なし".into());
    } else {
        lines.push(format!("- 登録: {}件", folders.len()));
        for folder in &folders {
            lines.push(format!(
                "  - {} （索引 {}件）",
                folder.path, folder.indexed_count
            ));
            let summary = inspect_registered(std::path::Path::new(&folder.path), &limits);
            for line in format_summary_lines(&summary, 2).into_iter().skip(1) {
                lines.push(line);
            }
        }
    }
    let candidates = discover_setup_candidates(&registered_paths, &limits);
    if candidates.is_empty() {
        lines.push("- 候補: 見つかった標準フォルダはありません".into());
    } else {
        lines.push("- 候補:".into());
        for candidate in candidates {
            for line in format_summary_lines(&candidate, 1) {
                lines.push(line);
            }
        }
    }

    lines.push(String::new());
    lines.push("メールと予定表".into());
    lines.push(format!("- Outlook: {}", outlook_label(state)));
    lines.push(format!("- メール: {}", on_off(settings.mail_enabled)));
    let mail_folders = state
        .db
        .list_selected_email_folders()
        .unwrap_or_default()
        .into_iter()
        .map(|folder| {
            if folder.path_label.trim().is_empty() {
                folder.name
            } else {
                folder.path_label
            }
        })
        .collect::<Vec<_>>();
    if mail_folders.is_empty() {
        lines.push("- 選択フォルダ: なし".into());
    } else {
        lines.push(format!("- 選択フォルダ: {}", mail_folders.join("、")));
    }
    lines.push(format!("- 予定表: {}", on_off(settings.calendar_enabled)));
    lines.push(format!(
        "- Outlook予定: {}",
        calendar_outlook_label(state, settings.calendar_enabled)
    ));
    lines.push(format!(
        "- Google iCal: {}件",
        settings.calendar_ical_feeds.len()
    ));

    lines.push(String::new());
    lines.push("OCRとその他".into());
    lines.push(format!("- OCR: {}", settings.ocr_engine));
    lines.push(format!(
        "- PP-OCRv6 small: {}",
        ready_label(crate::ocr::ppocr_engine_ready("ppocr-small"))
    ));
    lines.push(format!(
        "- PP-OCRv6 medium: {}",
        ready_label(crate::ocr::ppocr_engine_ready("ppocr-medium"))
    ));
    if settings.searxng_url.trim().is_empty() {
        lines.push("- SearXNG: 未設定".into());
    } else {
        lines.push(format!("- SearXNG: {}", public_url(&settings.searxng_url)));
    }
    if settings.office_revision_author.trim().is_empty() {
        lines.push("- 変更履歴の作成者: Windows のユーザー名".into());
    } else {
        lines.push(format!(
            "- 変更履歴の作成者: {}",
            settings.office_revision_author.trim()
        ));
    }
    lines.push(format!(
        "- 画像セルフチェック: {}",
        on_off(settings.office_self_check)
    ));
    lines.push(format!(
        "- ノート: {}件",
        state.db.note_count().unwrap_or(0)
    ));

    let text = lines.join("\n");
    redact_secrets(&text, &settings)
}

fn visible_endpoints(settings: &crate::db::Settings) -> Vec<crate::db::LlmEndpoint> {
    let listed: Vec<_> = settings
        .llm_endpoints
        .iter()
        .filter(|endpoint| !endpoint.url.trim().is_empty())
        .cloned()
        .collect();
    if !listed.is_empty() {
        return listed;
    }
    if settings.llm_base_url.trim().is_empty() {
        Vec::new()
    } else {
        vec![crate::db::LlmEndpoint {
            url: settings.llm_base_url.clone(),
            api_key: String::new(),
            model: settings.llm_model.clone(),
            priority: false,
        }]
    }
}

fn thinking_label(value: &str) -> &'static str {
    if value.eq_ignore_ascii_case("off") {
        "オフ"
    } else {
        "オン"
    }
}

fn context_label(settings: &crate::db::Settings, url: &str, model: &str) -> String {
    if let Some(tokens) = crate::db::reported_context(settings, url, model) {
        return format!("{tokens}（サーバ）");
    }
    let fallback = crate::db::effective_context_tokens(settings);
    if settings.llm_context_user_set {
        format!("{fallback}（保存値）")
    } else {
        format!("{fallback}（既定）")
    }
}

fn outlook_label(state: &AppState) -> String {
    if state.mail.is_syncing() {
        "検出（同期中）".into()
    } else if state.mail.is_running() {
        "検出（起動中）".into()
    } else if cfg!(windows) {
        "未検出（Outlook クラシックが起動していません）".into()
    } else {
        "未検出（Outlook 連携は Windows のみ対応です）".into()
    }
}

fn calendar_outlook_label(state: &AppState, enabled: bool) -> String {
    if !enabled {
        return "オフ".into();
    }
    let selected = state
        .db
        .list_selected_calendar_folders()
        .unwrap_or_default();
    if selected.is_empty() {
        if state.mail.is_running() {
            "オン（フォルダ未選択）".into()
        } else {
            "オン（Outlook 未検出）".into()
        }
    } else {
        let names = selected
            .into_iter()
            .map(|folder| {
                if folder.path_label.trim().is_empty() {
                    folder.name
                } else {
                    folder.path_label
                }
            })
            .collect::<Vec<_>>()
            .join("、");
        format!("オン（{names}）")
    }
}

fn ready_label(ready: bool) -> &'static str {
    if ready {
        "ダウンロード済み"
    } else {
        "未ダウンロード"
    }
}

fn on_off(on: bool) -> &'static str {
    if on {
        "オン"
    } else {
        "オフ"
    }
}

/// Show a URL without userinfo or query, so embedded credentials stay out.
fn public_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    if without_query.contains("://") {
        if let Ok(mut parsed) = url::Url::parse(without_query) {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.set_query(None);
            parsed.set_fragment(None);
            let mut shown = parsed.to_string();
            if shown.ends_with('/') && !without_query.ends_with('/') {
                shown.pop();
            }
            return shown;
        }
        if let Some((scheme, rest)) = without_query.split_once("://") {
            if let Some((_, host)) = rest.rsplit_once('@') {
                return format!("{scheme}://{host}");
            }
        }
        return without_query.to_string();
    }
    // Endpoint fields sometimes omit the scheme. Still drop userinfo.
    without_query
        .rsplit_once('@')
        .map(|(_, host)| host.to_string())
        .unwrap_or_else(|| without_query.to_string())
}

fn redact_secrets(text: &str, settings: &crate::db::Settings) -> String {
    let mut out = text.to_string();
    let mut secrets = Vec::new();
    if !settings.llm_api_key.trim().is_empty() {
        secrets.push(settings.llm_api_key.clone());
    }
    for endpoint in &settings.llm_endpoints {
        if !endpoint.api_key.trim().is_empty() {
            secrets.push(endpoint.api_key.clone());
        }
    }
    if !settings.remote_server_token.trim().is_empty() {
        secrets.push(settings.remote_server_token.clone());
    }
    if !settings.remote_token.trim().is_empty() {
        secrets.push(settings.remote_token.clone());
    }
    for feed in &settings.calendar_ical_feeds {
        if !feed.url.trim().is_empty() {
            secrets.push(feed.url.clone());
        }
    }
    for secret in secrets {
        if secret.chars().count() >= 4 {
            out = out.replace(&secret, "（非表示）");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn test_state(dir: &std::path::Path) -> Arc<AppState> {
        let db = Arc::new(crate::db::Db::open(&dir.join("argos.db")).unwrap());
        let settings = crate::db::Settings::default();
        let backend = Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open(&dir.join("index"))
                .unwrap()
                .backend,
        );
        let mail_backend = Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open_mail(&dir.join("index-mail"))
                .unwrap()
                .backend,
        );
        let indexer = Arc::new(crate::indexer::Indexer::new(db.clone(), backend.clone()));
        let mail = crate::mail::MailStaHandle::start(db.clone(), mail_backend.clone()).unwrap();
        let statute = Arc::new(crate::statute::StatuteService::open_offline(dir).expect("statute db"));
        let chatwork = crate::chatwork::ChatworkHandle::new(db.clone(), mail_backend.clone(), dir);
        Arc::new(AppState {
            db,
            settings: Arc::new(parking_lot::RwLock::new(settings)),
            data_dir: dir.to_path_buf(),
            backend,
            mail_backend,
            indexer,
            remote_server: crate::remote_server::RemoteServerHandle::new(),
            watcher: parking_lot::RwLock::new(None),
            user_dict: Arc::new(parking_lot::RwLock::new(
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

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "argos-status-{label}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn status_topic_aliases() {
        assert!(is_status_topic("status"));
        assert!(is_status_topic("STATUS"));
        assert!(is_status_topic("初期設定"));
        assert!(!is_status_topic("office"));
    }

    #[test]
    fn status_report_hides_secrets_and_lists_registered_folders() {
        let dir = temp_dir("secrets");
        let state = test_state(&dir);
        let docs = dir.join("cases");
        std::fs::create_dir_all(docs.join("契約")).unwrap();
        std::fs::write(docs.join("memo.txt"), "本文").unwrap();
        state
            .db
            .add_folder(docs.to_str().unwrap(), "")
            .unwrap();
        {
            let mut settings = state.settings.write();
            settings.llm_api_key = "secret-api-key-xyz".into();
            settings.llm_endpoints = vec![crate::db::LlmEndpoint {
                url: "http://127.0.0.1:11434/v1".into(),
                api_key: "endpoint-secret-key".into(),
                model: "local".into(),
                priority: true,
            }];
            settings.llm_base_url = "http://127.0.0.1:11434/v1".into();
            settings.llm_model = "local".into();
            settings.remote_server_token = "lan-token-secret".into();
            settings.calendar_ical_feeds = vec![crate::db::CalendarIcalFeed {
                id: "feed-1".into(),
                url: "https://calendar.google.com/calendar/ical/secret-feed/basic.ics".into(),
                name: "仕事".into(),
                enabled: true,
            }];
            settings.searxng_url = "http://user:pass@127.0.0.1:8080/search?token=secret".into();
            settings.llm_endpoints[0].url =
                "http://user:pass@127.0.0.1:11434/v1?api_key=secret".into();
            settings.llm_base_url = settings.llm_endpoints[0].url.clone();
        }

        let text = status_report(&state);
        assert!(text.contains("いまの設定"), "{text}");
        assert!(text.contains("http://127.0.0.1:11434/v1"), "{text}");
        assert!(text.contains("優先"), "{text}");
        assert!(text.contains(docs.to_str().unwrap()), "{text}");
        assert!(text.contains("契約"), "{text}");
        assert!(text.contains("Google iCal: 1件"), "{text}");
        assert!(text.contains("http://127.0.0.1:8080/search"), "{text}");
        assert!(!text.contains("user:pass"), "{text}");
        assert!(!text.contains("api_key=secret"), "{text}");
        assert!(!text.contains("token=secret"), "{text}");
        assert!(!text.contains("secret-api-key-xyz"), "{text}");
        assert!(!text.contains("endpoint-secret-key"), "{text}");
        assert!(!text.contains("lan-token-secret"), "{text}");
        assert!(!text.contains("calendar.google.com"), "{text}");
        assert!(!text.contains("secret-feed"), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn public_url_strips_userinfo_and_query() {
        assert_eq!(
            public_url("http://user:pass@127.0.0.1:11434/v1?api_key=secret"),
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(
            public_url("https://searx.example/search?token=abc"),
            "https://searx.example/search"
        );
        assert_eq!(
            public_url("user:pass@127.0.0.1:11434/v1?api_key=secret"),
            "127.0.0.1:11434/v1"
        );
        assert_eq!(
            public_url("user:pass@searx.example/search?token=abc"),
            "searx.example/search"
        );
    }

    #[test]
    fn status_report_hides_schemeless_url_credentials() {
        let dir = temp_dir("schemeless");
        let state = test_state(&dir);
        {
            let mut settings = state.settings.write();
            settings.llm_endpoints = vec![crate::db::LlmEndpoint {
                url: "user:pass@127.0.0.1:11434/v1?api_key=secret".into(),
                api_key: String::new(),
                model: "local".into(),
                priority: false,
            }];
            settings.llm_base_url = settings.llm_endpoints[0].url.clone();
            settings.searxng_url = "user:pass@127.0.0.1:8080/search?token=secret".into();
        }
        let text = status_report(&state);
        assert!(text.contains("127.0.0.1:11434/v1"), "{text}");
        assert!(text.contains("127.0.0.1:8080/search"), "{text}");
        assert!(!text.contains("user:pass"), "{text}");
        assert!(!text.contains("api_key=secret"), "{text}");
        assert!(!text.contains("token=secret"), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn status_ocr_ready_follows_engine_readiness() {
        let dir = temp_dir("ocr-ready");
        let state = test_state(&dir);
        let text = status_report(&state);
        let small = if crate::ocr::ppocr_engine_ready("ppocr-small") {
            "ダウンロード済み"
        } else {
            "未ダウンロード"
        };
        let medium = if crate::ocr::ppocr_engine_ready("ppocr-medium") {
            "ダウンロード済み"
        } else {
            "未ダウンロード"
        };
        assert!(text.contains(&format!("PP-OCRv6 small: {small}")), "{text}");
        assert!(text.contains(&format!("PP-OCRv6 medium: {medium}")), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn status_reports_outlook_sync_without_waiting_on_the_sta() {
        let dir = temp_dir("outlook-sync");
        let state = test_state(&dir);
        state.mail.set_syncing_for_test(true);
        let started = std::time::Instant::now();
        let text = status_report(&state);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{text}"
        );
        assert!(text.contains("検出（同期中）"), "{text}");
        assert!(!text.contains("起動していません"), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
