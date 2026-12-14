//! Running context length reported by a local server.
//!
//! Probe order for one endpoint:
//! 1. `/v1/models` (`max_model_len`, `context_length`, `max_context_length`,
//!    `meta.n_ctx`, `top_provider.context_length`, `context_window`)
//! 2. `/props` `n_ctx` (the running value, never `n_ctx_train`)
//! 3. `/health` (`execution_window`, `context_window`, `max_context`, …)
//! 4. Ollama `/api/ps` or `/api/show`, then LM Studio `/api/v0/models`
//!
//! Each request uses a short timeout. Chat does not wait on this module.

use std::time::Duration;

use serde_json::Value;

use super::{apply_auth, join_url, normalize_base_url};

const PROBE_TIMEOUT: Duration = Duration::from_millis(2_000);

/// First reported length wins. `None` means that source did not report one.
#[cfg(test)]
pub fn prefer_context(
    model_list: Option<u32>,
    props: Option<u32>,
    health: Option<u32>,
    native: Option<u32>,
) -> Option<u32> {
    model_list.or(props).or(health).or(native)
}

pub fn server_origin(base_url: &str) -> String {
    let base = normalize_base_url(base_url);
    if base.len() >= 3 && base[base.len() - 3..].eq_ignore_ascii_case("/v1") {
        let origin = base[..base.len() - 3].trim_end_matches('/');
        if origin.is_empty() {
            base
        } else {
            origin.to_string()
        }
    } else {
        base
    }
}

pub fn context_from_model_value(item: &Value) -> Option<u32> {
    for key in ["max_model_len", "context_length", "max_context_length"] {
        if let Some(tokens) = json_u32(item.get(key)) {
            return Some(tokens);
        }
    }
    if let Some(tokens) = json_u32(item.pointer("/meta/n_ctx")) {
        return Some(tokens);
    }
    if let Some(tokens) = json_u32(item.pointer("/top_provider/context_length")) {
        return Some(tokens);
    }
    json_u32(item.get("context_window"))
}

pub fn context_from_models_payload(body: &str, model: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(body).ok()?;
    let mut arrays: Vec<&Vec<Value>> = Vec::new();
    if let Some(data) = value.get("data").and_then(|item| item.as_array()) {
        arrays.push(data);
    }
    if let Some(models) = value.get("models").and_then(|item| item.as_array()) {
        arrays.push(models);
    }
    if let Some(list) = value.as_array() {
        arrays.push(list);
    }
    for items in arrays {
        for item in items {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("name").and_then(|v| v.as_str()))
                .unwrap_or("");
            if model_names_match(model, id) {
                if let Some(tokens) = context_from_model_value(item) {
                    return Some(tokens);
                }
            }
        }
    }
    None
}

/// Running `n_ctx`. `n_ctx_train` is the training length and is ignored.
pub fn context_from_props(body: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(body).ok()?;
    json_u32(value.pointer("/default_generation_settings/n_ctx"))
        .or_else(|| json_u32(value.get("n_ctx")))
}

/// Strata publishes `max_context`. MTPLX publishes `execution_window`
/// (the window it can serve) and, on older builds, `context_window`.
pub fn context_from_health(body: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(body).ok()?;
    for key in [
        "execution_window",
        "context_window",
        "max_context",
        "n_ctx",
        "max_context_length",
        "context_length",
        "max_model_len",
    ] {
        if let Some(tokens) = json_u32(value.get(key)) {
            return Some(tokens);
        }
    }
    None
}

pub fn context_from_ollama_ps(body: &str, model: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(body).ok()?;
    let models = value.get("models")?.as_array()?;
    for item in models {
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let id = item.get("model").and_then(|v| v.as_str()).unwrap_or("");
        if ollama_names_match(model, name) || ollama_names_match(model, id) {
            if let Some(tokens) =
                json_u32(item.get("context_length")).or_else(|| json_u32(item.get("num_ctx")))
            {
                return Some(tokens);
            }
        }
    }
    None
}

/// Loaded `num_ctx`. The architecture's training length in `model_info` is ignored.
pub fn context_from_ollama_show(body: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(body).ok()?;
    if let Some(tokens) =
        json_u32(value.get("context_length")).or_else(|| json_u32(value.get("num_ctx")))
    {
        return Some(tokens);
    }
    match value.get("parameters") {
        Some(Value::String(text)) => num_ctx_in_parameters(text),
        Some(Value::Object(_)) => json_u32(value.pointer("/parameters/num_ctx")),
        _ => None,
    }
}

pub fn context_from_lmstudio(body: &str, model: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(body).ok()?;
    let items = value
        .get("data")
        .and_then(|item| item.as_array())
        .or_else(|| value.as_array())?;
    for item in items {
        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if model_names_match(model, id) {
            if let Some(tokens) = json_u32(item.get("loaded_context_length")) {
                return Some(tokens);
            }
        }
    }
    None
}

/// What one probe pass learned. `Retry` means ask again on the next send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextProbe {
    Found(u32),
    /// A server answered and did not report a length.
    NoLength,
    /// Network failure, timeout, or the model is not loaded yet.
    Retry,
}

/// A found length wins. A timeout, a failed connection, or an unloaded model
/// is not treated as "no length".
pub fn decide_probe(found: Option<u32>, answered: bool, down: bool, not_loaded: bool) -> ContextProbe {
    if let Some(tokens) = found {
        return ContextProbe::Found(tokens);
    }
    if not_loaded || down || !answered {
        return ContextProbe::Retry;
    }
    ContextProbe::NoLength
}

/// `/v1/models`, then `/props`, `/health`, and the native APIs. Stops at the first report.
pub async fn probe_context(base_url: &str, api_key: &str, model: &str) -> ContextProbe {
    let model = model.trim();
    if model.is_empty() || base_url.trim().is_empty() {
        return ContextProbe::Retry;
    }
    let Some(client) = probe_client() else {
        return ContextProbe::Retry;
    };
    let mut acc = ProbeAcc::default();
    if let Some(tokens) = take_model_list(&client, base_url, api_key, model, &mut acc).await {
        return ContextProbe::Found(tokens);
    }
    probe_after_with(&client, base_url, api_key, model, acc).await
}

/// Later probes when `/v1/models` already came back without a context field.
pub async fn probe_after_model_list(base_url: &str, api_key: &str, model: &str) -> ContextProbe {
    let model = model.trim();
    if model.is_empty() || base_url.trim().is_empty() {
        return ContextProbe::Retry;
    }
    let Some(client) = probe_client() else {
        return ContextProbe::Retry;
    };
    // The model list itself already answered.
    let acc = ProbeAcc {
        answered: true,
        ..ProbeAcc::default()
    };
    probe_after_with(&client, base_url, api_key, model, acc).await
}

#[derive(Default)]
struct ProbeAcc {
    answered: bool,
    down: bool,
    not_loaded: bool,
}

async fn probe_after_with(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    mut acc: ProbeAcc,
) -> ContextProbe {
    let origin = server_origin(base_url);
    if origin.is_empty() {
        return ContextProbe::Retry;
    }
    if let Some(tokens) = take_positive(client, &format!("{origin}/props"), api_key, &mut acc, context_from_props).await {
        return ContextProbe::Found(tokens);
    }
    if let Some(tokens) = take_positive(client, &format!("{origin}/health"), api_key, &mut acc, context_from_health).await {
        return ContextProbe::Found(tokens);
    }
    match ollama_context(client, &origin, api_key, model, &mut acc).await {
        Some(tokens) => return ContextProbe::Found(tokens),
        None => {}
    }
    if let Some(tokens) = take_positive(
        client,
        &format!("{origin}/api/v0/models"),
        api_key,
        &mut acc,
        |body| context_from_lmstudio(body, model),
    )
    .await
    {
        return ContextProbe::Found(tokens);
    }
    decide_probe(None, acc.answered, acc.down, acc.not_loaded)
}

async fn take_model_list(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    acc: &mut ProbeAcc,
) -> Option<u32> {
    let url = join_url(base_url, "models");
    let body = note_fetch(acc, fetch(client, &url, api_key).await)?;
    context_from_models_payload(&body, model)
}

async fn take_positive(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    acc: &mut ProbeAcc,
    parse: impl FnOnce(&str) -> Option<u32>,
) -> Option<u32> {
    let body = note_fetch(acc, fetch(client, url, api_key).await)?;
    parse(&body)
}

/// Loaded context, or the signal that this model is not in `/api/ps` yet.
pub fn ollama_ps_state(body: &str, model: &str) -> OllamaPs {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return OllamaPs::Unreadable;
    };
    let Some(models) = value.get("models").and_then(|item| item.as_array()) else {
        return OllamaPs::Unreadable;
    };
    if models.is_empty() {
        return OllamaPs::NotLoaded;
    }
    let mut saw = false;
    for item in models {
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let id = item.get("model").and_then(|v| v.as_str()).unwrap_or("");
        if !ollama_names_match(model, name) && !ollama_names_match(model, id) {
            continue;
        }
        saw = true;
        if let Some(tokens) =
            json_u32(item.get("context_length")).or_else(|| json_u32(item.get("num_ctx")))
        {
            return OllamaPs::Found(tokens);
        }
    }
    if saw {
        OllamaPs::NoField
    } else {
        OllamaPs::NotLoaded
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OllamaPs {
    Found(u32),
    NoField,
    NotLoaded,
    Unreadable,
}

async fn ollama_context(
    client: &reqwest::Client,
    origin: &str,
    api_key: &str,
    model: &str,
    acc: &mut ProbeAcc,
) -> Option<u32> {
    if let Some(body) = note_fetch(acc, fetch(client, &format!("{origin}/api/ps"), api_key).await) {
        match ollama_ps_state(&body, model) {
            OllamaPs::Found(tokens) => return Some(tokens),
            OllamaPs::NotLoaded => acc.not_loaded = true,
            OllamaPs::NoField | OllamaPs::Unreadable => {}
        }
    }
    let url = format!("{origin}/api/show");
    let req = apply_auth(
        client.post(&url).json(&serde_json::json!({ "name": model })),
        api_key,
    );
    let fetched = match req.send().await {
        Ok(resp) => response_fetch(resp.status(), resp.text().await),
        Err(_) => Fetch::Down,
    };
    let Some(body) = note_fetch(acc, fetched) else {
        return None;
    };
    context_from_ollama_show(&body)
}

fn probe_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PROBE_TIMEOUT)
        .connect_timeout(Duration::from_millis(800))
        .tcp_nodelay(true)
        .build()
        .ok()
}

enum Fetch {
    Body(String),
    Http,
    Down,
}

async fn fetch(client: &reqwest::Client, url: &str, api_key: &str) -> Fetch {
    let resp = match apply_auth(client.get(url), api_key).send().await {
        Ok(resp) => resp,
        Err(_) => return Fetch::Down,
    };
    response_fetch(resp.status(), resp.text().await)
}

/// 404/405/501 mean this path is not the server's API. Other failures are retried.
fn unsupported_probe_status(code: u16) -> bool {
    matches!(code, 404 | 405 | 501)
}

fn response_fetch(status: reqwest::StatusCode, body: Result<String, reqwest::Error>) -> Fetch {
    if status.is_success() {
        return match body {
            Ok(text) if text.len() <= 1_000_000 => Fetch::Body(text),
            Ok(_) => Fetch::Http,
            Err(_) => Fetch::Down,
        };
    }
    if unsupported_probe_status(status.as_u16()) {
        Fetch::Http
    } else {
        Fetch::Down
    }
}

fn note_fetch(acc: &mut ProbeAcc, fetched: Fetch) -> Option<String> {
    match fetched {
        Fetch::Body(body) => {
            acc.answered = true;
            Some(body)
        }
        Fetch::Http => {
            acc.answered = true;
            None
        }
        Fetch::Down => {
            acc.down = true;
            None
        }
    }
}

fn json_u32(value: Option<&Value>) -> Option<u32> {
    let value = value?;
    let n = value
        .as_u64()
        .or_else(|| value.as_f64().map(|n| n as u64))
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))?;
    if n == 0 || n > u32::MAX as u64 {
        None
    } else {
        Some(n as u32)
    }
}

fn num_ctx_in_parameters(text: &str) -> Option<u32> {
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("num_ctx") else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        let token = rest.trim().split_whitespace().next().unwrap_or("");
        if let Ok(n) = token.parse::<u32>() {
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

/// Full name, including the tag after `:`. `qwen3.6` does not match `qwen3.6:27b`.
fn model_names_match(requested: &str, candidate: &str) -> bool {
    let requested = requested.trim();
    let candidate = candidate.trim();
    !requested.is_empty() && requested.eq_ignore_ascii_case(candidate)
}

/// Ollama treats a name with no tag as `name:latest`.
fn ollama_names_match(requested: &str, candidate: &str) -> bool {
    model_names_match(&ollama_tagged(requested), &ollama_tagged(candidate))
}

fn ollama_tagged(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() || name.contains(':') {
        name.to_string()
    } else {
        format!("{name}:latest")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_order_uses_the_first_report() {
        assert_eq!(
            prefer_context(Some(100), Some(200), Some(300), Some(400)),
            Some(100)
        );
        assert_eq!(
            prefer_context(None, Some(200), Some(300), Some(400)),
            Some(200)
        );
        assert_eq!(prefer_context(None, None, Some(300), Some(400)), Some(300));
        assert_eq!(prefer_context(None, None, None, Some(400)), Some(400));
        assert_eq!(prefer_context(None, None, None, None), None);
    }

    #[test]
    fn strata_model_list_reads_the_published_window() {
        let body = r#"{"object":"list","data":[{"id":"swift-iq3_s","max_model_len":262144,"context_length":262144,"max_context_length":262144,"meta":{"n_ctx":262144}}]}"#;
        assert_eq!(
            context_from_models_payload(body, "swift-iq3_s"),
            Some(262_144)
        );
    }

    #[test]
    fn stripped_model_list_and_training_length_are_not_a_window() {
        let stripped = r#"{"object":"list","data":[{"id":"swift-iq3_s","object":"model"}]}"#;
        assert_eq!(context_from_models_payload(stripped, "swift-iq3_s"), None);
        let train = r#"{"data":[{"id":"m","meta":{"n_ctx_train":1048576}}]}"#;
        assert_eq!(context_from_models_payload(train, "m"), None);
    }

    #[test]
    fn model_list_reads_meta_n_ctx_and_top_provider() {
        let meta = r#"{"data":[{"id":"swift","meta":{"n_ctx":262144,"n_ctx_train":1048576}}]}"#;
        assert_eq!(context_from_models_payload(meta, "swift"), Some(262_144));
        let provider = r#"{"data":[{"id":"open","top_provider":{"context_length":32768}}]}"#;
        assert_eq!(context_from_models_payload(provider, "open"), Some(32_768));
        let window = r#"{"data":[{"id":"w","context_window":16384}]}"#;
        assert_eq!(context_from_models_payload(window, "w"), Some(16_384));
    }

    #[test]
    fn props_uses_running_n_ctx_not_the_training_length() {
        let body =
            r#"{"n_ctx_train":1048576,"default_generation_settings":{"n_ctx":8192},"n_ctx":8192}"#;
        assert_eq!(context_from_props(body), Some(8192));
        assert_eq!(context_from_props(r#"{"n_ctx":4096}"#), Some(4096));
        assert_eq!(context_from_props(r#"{"n_ctx_train":1048576}"#), None);
    }

    #[test]
    fn health_reads_strata_and_mtplx() {
        let strata = r#"{"status":"ok","max_context":262144,"model":"swift-1.5-iq3_s","loaded":true,"service":"strata"}"#;
        assert_eq!(context_from_health(strata), Some(262_144));
        let mtplx = r#"{"model":"qwen","execution_window":32768,"context_window":262144}"#;
        assert_eq!(context_from_health(mtplx), Some(32_768));
        let older = r#"{"model":"qwen","context_window":32768}"#;
        assert_eq!(context_from_health(older), Some(32_768));
    }

    #[test]
    fn mtplx_model_list_without_context_reports_nothing() {
        let body =
            r#"{"object":"list","data":[{"id":"qwen","object":"model","owned_by":"mtplx"}]}"#;
        assert_eq!(context_from_models_payload(body, "qwen"), None);
    }

    #[test]
    fn ollama_ps_and_show_use_the_loaded_context() {
        let ps =
            r#"{"models":[{"name":"qwen3.6:27b","model":"qwen3.6:27b","context_length":8192}]}"#;
        assert_eq!(context_from_ollama_ps(ps, "qwen3.6:27b"), Some(8192));
        assert_eq!(context_from_ollama_ps(ps, "qwen3.6"), None);
        assert_eq!(context_from_ollama_ps(ps, "qwen3.6:latest"), None);
        let latest = r#"{"models":[{"name":"qwen3:latest","context_length":4096}]}"#;
        assert_eq!(context_from_ollama_ps(latest, "qwen3"), Some(4096));
        assert_eq!(context_from_ollama_ps(latest, "qwen3:latest"), Some(4096));
        assert_eq!(context_from_ollama_ps(latest, "qwen3:27b"), None);
        assert!(unsupported_probe_status(404));
        assert!(unsupported_probe_status(405));
        assert!(unsupported_probe_status(501));
        assert!(!unsupported_probe_status(503));
        assert!(!unsupported_probe_status(302));
        assert!(!unsupported_probe_status(401));
        assert!(!unsupported_probe_status(403));
        assert!(!unsupported_probe_status(408));
        assert!(!unsupported_probe_status(429));
        assert_eq!(context_from_ollama_ps(ps, "other"), None);
        assert_eq!(
            ollama_ps_state(r#"{"models":[]}"#, "qwen3.6:27b"),
            OllamaPs::NotLoaded
        );
        assert_eq!(decide_probe(None, true, false, true), ContextProbe::Retry);
        assert_eq!(decide_probe(None, true, true, false), ContextProbe::Retry);
        assert_eq!(decide_probe(None, false, true, false), ContextProbe::Retry);
        assert_eq!(decide_probe(None, true, false, false), ContextProbe::NoLength);
        assert_eq!(decide_probe(Some(8192), true, true, true), ContextProbe::Found(8192));
        let show = r#"{"parameters":"num_ctx                        8192\n","model_info":{"llama.context_length":131072}}"#;
        assert_eq!(context_from_ollama_show(show), Some(8192));
        let train_only =
            r#"{"parameters":"temperature 0.6","model_info":{"llama.context_length":131072}}"#;
        assert_eq!(context_from_ollama_show(train_only), None);
    }

    #[test]
    fn lmstudio_uses_the_loaded_length() {
        let body = r#"{"data":[{"id":"local","loaded_context_length":16384,"max_context_length":131072}]}"#;
        assert_eq!(context_from_lmstudio(body, "local"), Some(16_384));
        assert_eq!(context_from_lmstudio(body, "other"), None);
    }

    fn serve(
        routes: Vec<(&'static str, u16, &'static str)>,
    ) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = std::sync::Arc::clone(&seen);
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let mut idle = std::time::Instant::now();
            while idle.elapsed() < std::time::Duration::from_millis(500) {
                let mut sock = match listener.accept() {
                    Ok((sock, _)) => sock,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                        continue;
                    }
                    Err(_) => break,
                };
                idle = std::time::Instant::now();
                let _ = sock.set_nonblocking(false);
                let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                let mut buf = [0u8; 2048];
                let n = std::io::Read::read(&mut sock, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("")
                    .to_string();
                record.lock().unwrap().push(path.clone());
                let (status, body) = routes
                    .iter()
                    .find(|(route, _, _)| path == *route || path.starts_with(route))
                    .map(|(_, status, body)| (*status, *body))
                    .unwrap_or((404, "{}"));
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut sock, resp.as_bytes());
            }
        });
        (port, seen)
    }

    #[tokio::test]
    async fn model_list_context_stops_before_later_probes() {
        let (port, seen) = serve(vec![(
            "/v1/models",
            200,
            r#"{"data":[{"id":"swift","max_model_len":262144}]}"#,
        )]);
        let base = format!("http://127.0.0.1:{port}/v1");
        let tokens = probe_context(&base, "", "swift").await;
        assert_eq!(tokens, ContextProbe::Found(262_144));
        let paths = seen.lock().unwrap().clone();
        assert_eq!(paths, vec!["/v1/models".to_string()]);
    }

    #[tokio::test]
    async fn missing_model_fields_then_use_health() {
        let (port, seen) = serve(vec![
            (
                "/v1/models",
                200,
                r#"{"data":[{"id":"qwen","object":"model"}]}"#,
            ),
            ("/props", 404, "{}"),
            (
                "/health",
                200,
                r#"{"model":"qwen","execution_window":32768,"context_window":262144}"#,
            ),
        ]);
        let base = format!("http://127.0.0.1:{port}/v1");
        let tokens = probe_context(&base, "", "qwen").await;
        assert_eq!(tokens, ContextProbe::Found(32_768));
        let paths = seen.lock().unwrap().clone();
        assert!(
            paths.iter().any(|path| path.contains("/v1/models")),
            "{paths:?}"
        );
        assert!(
            paths.iter().any(|path| path.contains("/props")),
            "{paths:?}"
        );
        assert!(
            paths.iter().any(|path| path.ends_with("/health")),
            "{paths:?}"
        );
        assert!(
            !paths.iter().any(|path| path.contains("/api/")),
            "{paths:?}"
        );
    }

    #[tokio::test]
    async fn native_apis_run_only_after_props_and_health_miss() {
        let (port, seen) = serve(vec![
            ("/v1/models", 200, r#"{"data":[{"id":"local"}]}"#),
            ("/props", 200, r#"{"n_ctx_train":1048576}"#),
            ("/health", 200, r#"{"status":"ok"}"#),
            ("/api/ps", 404, "{}"),
            (
                "/api/v0/models",
                200,
                r#"{"data":[{"id":"local","loaded_context_length":16384,"max_context_length":131072}]}"#,
            ),
        ]);
        let base = format!("http://127.0.0.1:{port}/v1");
        let tokens = probe_context(&base, "", "local").await;
        assert_eq!(tokens, ContextProbe::Found(16_384));
        let paths = seen.lock().unwrap().clone();
        let health_at = paths
            .iter()
            .position(|path| path.ends_with("/health"))
            .unwrap();
        let native_at = paths
            .iter()
            .position(|path| path.contains("/api/v0/models"))
            .unwrap();
        assert!(health_at < native_at, "{paths:?}");
    }

    #[tokio::test]
    async fn unloaded_ollama_model_is_not_treated_as_no_length() {
        let (port, _) = serve(vec![
            ("/v1/models", 200, r#"{"data":[{"id":"qwen3.6:27b"}]}"#),
            ("/props", 404, "{}"),
            ("/health", 404, "{}"),
            ("/api/ps", 200, r#"{"models":[]}"#),
        ]);
        let base = format!("http://127.0.0.1:{port}/v1");
        assert_eq!(
            probe_context(&base, "secret", "qwen3.6:27b").await,
            ContextProbe::Retry
        );
    }

    #[tokio::test]
    async fn probe_does_not_follow_a_redirect_with_the_api_key() {
        let sink = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let sink_port = sink.local_addr().unwrap().port();
        let hits = std::sync::Arc::new(std::sync::Mutex::new(0u32));
        let hits_for_thread = std::sync::Arc::clone(&hits);
        sink.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let start = std::time::Instant::now();
            while start.elapsed() < std::time::Duration::from_millis(800) {
                match sink.accept() {
                    Ok((mut sock, _)) => {
                        *hits_for_thread.lock().unwrap() += 1;
                        let _ = sock.set_nonblocking(false);
                        let _ = std::io::Write::write_all(
                            &mut sock,
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        );
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
        });
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let location = format!("http://127.0.0.1:{sink_port}/steal");
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let start = std::time::Instant::now();
            while start.elapsed() < std::time::Duration::from_millis(800) {
                let mut sock = match listener.accept() {
                    Ok((sock, _)) => sock,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = sock.set_nonblocking(false);
                let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(1)));
                let mut buf = [0u8; 1024];
                let _ = std::io::Read::read(&mut sock, &mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = std::io::Write::write_all(&mut sock, resp.as_bytes());
            }
        });
        let base = format!("http://127.0.0.1:{port}/v1");
        let _ = probe_context(&base, "secret-key", "swift").await;
        assert_eq!(*hits.lock().unwrap(), 0);
    }
}
