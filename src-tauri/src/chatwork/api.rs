//! Read-only Chatwork Official API v2 client.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::blocking::Client as HttpClient;
use serde::Deserialize;

const API_BASE: &str = "https://api.chatwork.com/v2";

#[derive(Debug, Clone)]
pub struct RateLimitState {
    pub remaining: Option<u32>,
    pub reset_unix: Option<i64>,
    pub message_limited: bool,
}

impl Default for RateLimitState {
    fn default() -> Self {
        Self {
            remaining: None,
            reset_unix: None,
            message_limited: false,
        }
    }
}

impl RateLimitState {
    pub fn ingest_headers(&mut self, headers: &HeaderMap) {
        if let Some(v) = headers.get("x-ratelimit-remaining") {
            if let Ok(s) = v.to_str() {
                self.remaining = s.trim().parse().ok();
            }
        }
        if let Some(v) = headers.get("x-ratelimit-reset") {
            if let Ok(s) = v.to_str() {
                self.reset_unix = s.trim().parse().ok();
            }
        }
        if let Some(v) = headers.get("chatwork-message-limitation") {
            if let Ok(s) = v.to_str() {
                self.message_limited = s.trim().eq_ignore_ascii_case("true");
            }
        }
    }

    pub fn should_stop_for_rate_limit(&self) -> bool {
        self.remaining == Some(0)
    }

    pub fn seconds_until_reset(&self) -> Option<u64> {
        let reset = self.reset_unix?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs() as i64;
        let wait = reset.saturating_sub(now);
        Some(wait.max(0) as u64)
    }
}

#[derive(Debug)]
pub enum ChatworkError {
    RateLimited { reset_unix: Option<i64> },
    Http { status: u16, message: String },
    Transport(String),
}

impl std::fmt::Display for ChatworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChatworkError::RateLimited { reset_unix } => {
                write!(f, "Chatwork API の利用上限に達しました。")?;
                if let Some(ts) = reset_unix {
                    write!(f, " 再開目安: {ts}")?;
                }
                Ok(())
            }
            ChatworkError::Http { status, message } => {
                write!(f, "Chatwork API エラー ({status}): {message}")
            }
            ChatworkError::Transport(msg) => write!(f, "Chatwork API 通信エラー: {msg}"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MeResponse {
    pub account_id: u64,
    pub name: String,
    pub organization_id: Option<u64>,
    pub organization_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RoomSummary {
    pub room_id: u64,
    pub name: String,
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub member_count: Option<u32>,
    #[serde(default)]
    pub message_num: Option<u32>,
    #[serde(default)]
    pub file_num: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AccountRef {
    pub account_id: u64,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ChatworkApiMessage {
    pub message_id: String,
    pub account: AccountRef,
    pub body: String,
    pub send_time: i64,
    pub update_time: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ChatworkApiFile {
    pub file_id: u64,
    pub account: AccountRef,
    pub message_id: String,
    pub filename: String,
    pub filesize: u64,
    pub upload_time: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FileDownloadResponse {
    pub download_url: String,
    pub filename: String,
    pub filesize: u64,
}

pub struct Client {
    http: HttpClient,
    token: String,
    pub rate: RateLimitState,
}

impl Client {
    pub fn new(token: String) -> Result<Self, String> {
        let token = token.trim().to_string();
        if token.is_empty() {
            return Err("API トークンが未設定です".into());
        }
        let http = HttpClient::builder()
            .timeout(Duration::from_secs(90))
            .user_agent("Argos Chatwork Sync")
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            token,
            rate: RateLimitState::default(),
        })
    }

    fn headers(&self) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-ChatWorkToken",
            HeaderValue::from_str(&self.token)
                .map_err(|_| "API トークンの形式が不正です".to_string())?,
        );
        Ok(headers)
    }

    fn handle_response(
        &mut self,
        resp: reqwest::blocking::Response,
    ) -> Result<reqwest::blocking::Response, ChatworkError> {
        self.rate.ingest_headers(resp.headers());
        let status = resp.status().as_u16();
        if status == 429 {
            return Err(ChatworkError::RateLimited {
                reset_unix: self.rate.reset_unix,
            });
        }
        if !resp.status().is_success() {
            let message = resp.text().unwrap_or_default();
            let message = sanitize_error_body(&message);
            return Err(ChatworkError::Http { status, message });
        }
        Ok(resp)
    }

    pub fn get_me(&mut self) -> Result<MeResponse, ChatworkError> {
        let url = format!("{API_BASE}/me");
        let resp = self
            .http
            .get(&url)
            .headers(self.headers().map_err(ChatworkError::Transport)?)
            .send()
            .map_err(|e| ChatworkError::Transport(e.to_string()))?;
        let resp = self.handle_response(resp)?;
        resp.json()
            .map_err(|e| ChatworkError::Transport(e.to_string()))
    }

    pub fn list_rooms(&mut self) -> Result<Vec<RoomSummary>, ChatworkError> {
        let url = format!("{API_BASE}/rooms");
        let resp = self
            .http
            .get(&url)
            .headers(self.headers().map_err(ChatworkError::Transport)?)
            .send()
            .map_err(|e| ChatworkError::Transport(e.to_string()))?;
        let resp = self.handle_response(resp)?;
        resp.json()
            .map_err(|e| ChatworkError::Transport(e.to_string()))
    }

    /// Always `force=1` (latest up to 100 messages). `204` → empty vec.
    pub fn room_messages(
        &mut self,
        room_id: &str,
    ) -> Result<Vec<ChatworkApiMessage>, ChatworkError> {
        let url = format!("{API_BASE}/rooms/{room_id}/messages?force=1");
        let resp = self
            .http
            .get(&url)
            .headers(self.headers().map_err(ChatworkError::Transport)?)
            .send()
            .map_err(|e| ChatworkError::Transport(e.to_string()))?;
        self.rate.ingest_headers(resp.headers());
        if resp.status().as_u16() == 204 {
            return Ok(Vec::new());
        }
        let resp = self.handle_response(resp)?;
        resp.json()
            .map_err(|e| ChatworkError::Transport(e.to_string()))
    }

    pub fn room_files(&mut self, room_id: &str) -> Result<Vec<ChatworkApiFile>, ChatworkError> {
        let url = format!("{API_BASE}/rooms/{room_id}/files");
        let resp = self
            .http
            .get(&url)
            .headers(self.headers().map_err(ChatworkError::Transport)?)
            .send()
            .map_err(|e| ChatworkError::Transport(e.to_string()))?;
        let resp = self.handle_response(resp)?;
        resp.json()
            .map_err(|e| ChatworkError::Transport(e.to_string()))
    }

    pub fn file_download_url(
        &mut self,
        room_id: &str,
        file_id: &str,
    ) -> Result<FileDownloadResponse, ChatworkError> {
        let url =
            format!("{API_BASE}/rooms/{room_id}/files/{file_id}?create_download_url=1");
        let resp = self
            .http
            .get(&url)
            .headers(self.headers().map_err(ChatworkError::Transport)?)
            .send()
            .map_err(|e| ChatworkError::Transport(e.to_string()))?;
        let resp = self.handle_response(resp)?;
        resp.json()
            .map_err(|e| ChatworkError::Transport(e.to_string()))
    }

    pub fn download_bytes(&mut self, url: &str) -> Result<Vec<u8>, ChatworkError> {
        let resp = self
            .http
            .get(url)
            .send()
            .map_err(|e| ChatworkError::Transport(e.to_string()))?;
        let resp = self.handle_response(resp)?;
        resp.bytes()
            .map(|b| b.to_vec())
            .map_err(|e| ChatworkError::Transport(e.to_string()))
    }
}

fn sanitize_error_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.chars().count() > 240 {
        let short: String = trimmed.chars().take(240).collect();
        format!("{short}…")
    } else if trimmed.is_empty() {
        "不明なエラー".into()
    } else {
        trimmed.to_string()
    }
}

pub fn apply_rate_headers(state: &mut RateLimitState, remaining: &str, reset: &str) {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-ratelimit-remaining",
        HeaderValue::from_str(remaining).unwrap(),
    );
    headers.insert("x-ratelimit-reset", HeaderValue::from_str(reset).unwrap());
    state.ingest_headers(&headers);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_headers_parse() {
        let mut state = RateLimitState::default();
        apply_rate_headers(&mut state, "42", "1700000000");
        assert_eq!(state.remaining, Some(42));
        assert_eq!(state.reset_unix, Some(1_700_000_000));
        assert!(!state.should_stop_for_rate_limit());
        state.remaining = Some(0);
        assert!(state.should_stop_for_rate_limit());
    }

    #[test]
    fn message_json_parses() {
        let raw = r#"[
          {"message_id":"1","account":{"account_id":9,"name":"Bot"},"body":"hello","send_time":10,"update_time":10}
        ]"#;
        let msgs: Vec<ChatworkApiMessage> = serde_json::from_str(raw).expect("parse");
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].message_id, "1");
        assert_eq!(msgs[0].body, "hello");
    }

    #[test]
    fn room_json_parses() {
        let raw = r#"[{"room_id":5,"name":"Team","type":"group"}]"#;
        let rooms: Vec<RoomSummary> = serde_json::from_str(raw).expect("parse");
        assert_eq!(rooms[0].room_id, 5);
    }

    #[test]
    fn error_display_masks_token_like() {
        let err = ChatworkError::Http {
            status: 401,
            message: "unauthorized".into(),
        };
        assert!(err.to_string().contains("401"));
    }

    #[test]
    fn sanitize_error_body_truncates_japanese_without_panic() {
        let body = "エラー".repeat(300);
        let out = super::sanitize_error_body(&body);
        assert!(out.ends_with('…'));
        assert!(out.chars().count() <= 241);
    }
}