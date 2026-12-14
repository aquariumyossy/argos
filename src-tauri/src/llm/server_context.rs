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
        if model_names_match(model, name) || model_names_match(model, id) {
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

/// `/v1/models`, then `/props`, `/health`, and the native APIs. Stops at the first report.
pub async fn probe_context(base_url: &str, api_key: &str, model: &str) -> Option<u32> {
    let model = model.trim();
    if model.is_empty() || base_url.trim().is_empty() {
        return None;
    }
    let client = probe_client()?;
    if let Some(tokens) = fetch_model_list(&client, base_url, api_key, model).await {
        return Some(tokens);
    }
    probe_after_model_list_with(&client, base_url, api_key, model).await
}

/// Later probes when `/v1/models` already came back without a context field.
pub async fn probe_after_model_list(base_url: &str, api_key: &str, model: &str) -> Option<u32> {
    let model = model.trim();
    if model.is_empty() || base_url.trim().is_empty() {
        return None;
    }
    let client = probe_client()?;
    probe_after_model_list_with(&client, base_url, api_key, model).await
}

async fn probe_after_model_list_with(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
) -> Option<u32> {
    let origin = server_origin(base_url);
    if origin.is_empty() {
        return None;
    }
    if let Some(body) = get_body(client, &format!("{origin}/props"), api_key).await {
        if let Some(tokens) = context_from_props(&body) {
            return Some(tokens);
        }
    }
    if let Some(body) = get_body(client, &format!("{origin}/health"), api_key).await {
        if let Some(tokens) = context_from_health(&body) {
            return Some(tokens);
        }
    }
    if let Some(tokens) = ollama_context(client, &origin, api_key, model).await {
        return Some(tokens);
    }
    if let Some(body) = get_body(client, &format!("{origin}/api/v0/models"), api_key).await {
        if let Some(tokens) = context_from_lmstudio(&body, model) {
            return Some(tokens);
        }
    }
    None
}

async fn fetch_model_list(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
) -> Option<u32> {
    let url = join_url(base_url, "models");
    let body = get_body(client, &url, api_key).await?;
    context_from_models_payload(&body, model)
}

async fn ollama_context(
    client: &reqwest::Client,
    origin: &str,
    api_key: &str,
    model: &str,
) -> Option<u32> {
    if let Some(body) = get_body(client, &format!("{origin}/api/ps"), api_key).await {
        if let Some(tokens) = context_from_ollama_ps(&body, model) {
            return Some(tokens);
        }
    }
    let url = format!("{origin}/api/show");
    let req = apply_auth(
        client
            .post(&url)
            .json(&serde_json::json!({ "name": model })),
        api_key,
    );
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().await.ok()?;
    context_from_ollama_show(&body)
}

fn probe_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .connect_timeout(Duration::from_millis(800))
        .tcp_nodelay(true)
        .build()
        .ok()
}

async fn get_body(client: &reqwest::Client, url: &str, api_key: &str) -> Option<String> {
    let resp = apply_auth(client.get(url), api_key).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().await.ok()?;
    if body.len() > 1_000_000 {
        return None;
    }
    Some(body)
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

fn model_names_match(requested: &str, candidate: &str) -> bool {
    let requested = requested.trim();
    let candidate = candidate.trim();
    if requested.is_empty() || candidate.is_empty() {
        return false;
    }
    if requested.eq_ignore_ascii_case(candidate) {
        return true;
    }
    let requested_base = requested.split(':').next().unwrap_or(requested);
    let candidate_base = candidate.split(':').next().unwrap_or(candidate);
    requested_base.eq_ignore_ascii_case(candidate)
        || candidate_base.eq_ignore_ascii_case(requested)
        || requested_base.eq_ignore_ascii_case(candidate_base)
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
        assert_eq!(context_from_ollama_ps(ps, "other"), None);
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
        assert_eq!(tokens, Some(262_144));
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
        assert_eq!(tokens, Some(32_768));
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
        assert_eq!(tokens, Some(16_384));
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
}
