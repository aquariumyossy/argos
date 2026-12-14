//! Pick one OpenAI-compatible endpoint for a job and keep it for that job.
//!
//! Automatic switching probes every registered server once, in parallel, then
//! ranks them. The caller writes the winner onto `llm_base_url`, `llm_api_key`,
//! and `llm_model` and does not probe again until the next job.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::db::{LlmEndpoint, Settings, DEFAULT_LLM_BASE_URL};

use super::http_error::UNREACHABLE_MESSAGE;
use super::{apply_auth, join_url, metrics_origin, normalize_base_url};

/// Shared deadline for every probe. Unreachable hosts stop at the connect
/// timeout, which is inside this budget, so a dead Tailscale address cannot
/// hold the send for longer than this.
const PROBE_BUDGET: Duration = Duration::from_millis(1_200);
const PROBE_CONNECT: Duration = Duration::from_millis(700);

/// How many requests a running server says it is processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inflight {
    Known(u32),
    /// The server answered, but not with a count (LM Studio, Ollama, mlx-lm).
    Unknown,
}

/// Result of one probe. `inflight` is meaningful only when `running` is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    pub running: bool,
    pub inflight: Inflight,
}

impl Probe {
    fn down() -> Self {
        Self {
            running: false,
            inflight: Inflight::Unknown,
        }
    }

    fn known(count: u32) -> Self {
        Self {
            running: true,
            inflight: Inflight::Known(count),
        }
    }

    fn unknown() -> Self {
        Self {
            running: true,
            inflight: Inflight::Unknown,
        }
    }
}

/// The endpoint a job will use. Applying it does not look at later probes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedEndpoint {
    pub url: String,
    pub api_key: String,
    pub model: String,
}

impl PinnedEndpoint {
    fn from_endpoint(endpoint: &LlmEndpoint) -> Self {
        Self {
            url: normalize_base_url(&endpoint.url),
            api_key: endpoint.api_key.clone(),
            model: endpoint.model.trim().to_string(),
        }
    }

    pub fn apply(&self, settings: &mut Settings) {
        settings.llm_base_url = self.url.clone();
        settings.llm_api_key = self.api_key.clone();
        settings.llm_model = self.model.clone();
    }
}

/// Endpoints with a URL. An empty list falls back to the single fields so a
/// settings value that only set `llm_base_url` still sends.
pub fn resolved_endpoints(settings: &Settings) -> Vec<LlmEndpoint> {
    let mut out = Vec::new();
    for endpoint in &settings.llm_endpoints {
        let url = normalize_base_url(&endpoint.url);
        if url.is_empty() {
            continue;
        }
        out.push(LlmEndpoint {
            url,
            api_key: endpoint.api_key.clone(),
            model: endpoint.model.trim().to_string(),
        });
    }
    if out.is_empty() {
        let url = normalize_base_url(&settings.llm_base_url);
        let url = if url.is_empty() {
            DEFAULT_LLM_BASE_URL.to_string()
        } else {
            url
        };
        out.push(LlmEndpoint {
            url,
            api_key: settings.llm_api_key.clone(),
            model: settings.llm_model.trim().to_string(),
        });
    }
    out
}

/// Make the stored list and the three single fields describe the same first entry.
pub fn sync_settings_endpoints(settings: &mut Settings) {
    let list = resolved_endpoints(settings);
    settings.llm_endpoints = list;
    let first = &settings.llm_endpoints[0];
    settings.llm_base_url = first.url.clone();
    settings.llm_api_key = first.api_key.clone();
    settings.llm_model = first.model.clone();
}

/// `auto_switch` off always returns the first endpoint and ignores `probes`.
/// On, the rank is: least busy known count (an idle server is count 0), and an
/// unknown count only when no running server reported a count.
pub fn choose_pinned(
    endpoints: &[LlmEndpoint],
    probes: &[Probe],
    auto_switch: bool,
) -> Result<PinnedEndpoint, ()> {
    if endpoints.is_empty() {
        return Err(());
    }
    if !auto_switch {
        return Ok(PinnedEndpoint::from_endpoint(&endpoints[0]));
    }
    let index = pick_index(probes).ok_or(())?;
    let endpoint = endpoints.get(index).ok_or(())?;
    Ok(PinnedEndpoint::from_endpoint(endpoint))
}

/// Index of the server to use. `None` when nothing is running.
pub fn pick_index(probes: &[Probe]) -> Option<usize> {
    let mut best_known: Option<(usize, u32)> = None;
    let mut first_unknown: Option<usize> = None;
    for (index, probe) in probes.iter().enumerate() {
        if !probe.running {
            continue;
        }
        match probe.inflight {
            Inflight::Known(count) => {
                let replace = match best_known {
                    Some((_, best)) => count < best,
                    None => true,
                };
                if replace {
                    best_known = Some((index, count));
                }
            }
            Inflight::Unknown => {
                if first_unknown.is_none() {
                    first_unknown = Some(index);
                }
            }
        }
    }
    if let Some((index, _)) = best_known {
        return Some(index);
    }
    first_unknown
}

/// MTPLX `GET /health` puts `active_requests` at the top of the JSON object.
/// Missing or unreadable means the body did not give a count.
pub fn parse_health_active_requests(body: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(body).ok()?;
    json_count(value.get("active_requests")?)
}

/// llama.cpp `GET /slots`: count objects whose `is_processing` is true.
/// A JSON array is a count, including zero. Anything else is not a slot list.
pub fn parse_slots_inflight(body: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(body).ok()?;
    let slots = value.as_array()?;
    let mut busy = 0u32;
    for slot in slots {
        if slot.get("is_processing").and_then(|flag| flag.as_bool()) == Some(true) {
            busy = busy.saturating_add(1);
        }
    }
    Some(busy)
}

/// Prometheus text. `llamacpp:requests_processing` wins when both names appear.
/// Labeled samples of the chosen name are added together.
pub fn parse_prometheus_inflight(body: &str) -> Option<u32> {
    let mut llama: Option<f64> = None;
    let mut vllm: Option<f64> = None;
    for line in body.lines() {
        let Some((name, value)) = prometheus_sample(line) else {
            continue;
        };
        if name == "llamacpp:requests_processing" {
            llama = Some(llama.unwrap_or(0.0) + value);
        } else if name == "vllm:num_requests_running" {
            vllm = Some(vllm.unwrap_or(0.0) + value);
        }
    }
    let count = llama.or(vllm)?;
    if !count.is_finite() || count < 0.0 {
        return None;
    }
    Some(count.round().clamp(0.0, u32::MAX as f64) as u32)
}

fn prometheus_sample(line: &str) -> Option<(&str, f64)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let name_end = line.find(['{', ' ', '\t'])?;
    let name = &line[..name_end];
    if name.is_empty() {
        return None;
    }
    let mut rest = line[name_end..].trim_start();
    if let Some(after) = rest.strip_prefix('{') {
        let close = after.find('}')?;
        rest = after[close + 1..].trim_start();
    }
    let token = rest.split_whitespace().next()?;
    let value: f64 = token.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    Some((name, value))
}

fn json_count(value: &Value) -> Option<u32> {
    if let Some(count) = value.as_u64() {
        return u32::try_from(count).ok();
    }
    if let Some(count) = value.as_i64() {
        if count < 0 {
            return None;
        }
        return u32::try_from(count).ok();
    }
    if let Some(count) = value.as_f64() {
        if !count.is_finite() || count < 0.0 {
            return None;
        }
        return Some(count.round().clamp(0.0, u32::MAX as f64) as u32);
    }
    None
}

enum Fetch {
    Up(String),
    Status(u16),
    Down,
}

fn probe_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(PROBE_CONNECT)
        .timeout(PROBE_BUDGET)
        .tcp_nodelay(true)
        .build()
        .map_err(|err| err.to_string())
}

async fn fetch(client: &reqwest::Client, url: &str, api_key: &str, deadline: Instant) -> Fetch {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Fetch::Down;
    }
    let request = apply_auth(client.get(url), api_key);
    let response = match tokio::time::timeout(remaining, request.send()).await {
        Ok(Ok(response)) => response,
        _ => return Fetch::Down,
    };
    let status = response.status();
    if !status.is_success() {
        return Fetch::Status(status.as_u16());
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Fetch::Up(String::new());
    }
    match tokio::time::timeout(remaining, response.text()).await {
        Ok(Ok(body)) => Fetch::Up(body),
        _ => Fetch::Up(String::new()),
    }
}

fn denied(status: u16) -> bool {
    status == 401 || status == 403
}

async fn probe_one(client: &reqwest::Client, endpoint: &LlmEndpoint, deadline: Instant) -> Probe {
    let origin = metrics_origin(&endpoint.url);
    if origin.is_empty() {
        return Probe::down();
    }
    let key = endpoint.api_key.as_str();
    let mut running_unknown = false;
    let mut saw_denied = false;

    match fetch(client, &format!("{origin}/health"), key, deadline).await {
        Fetch::Up(body) => {
            if let Some(count) = parse_health_active_requests(&body) {
                return Probe::known(count);
            }
            running_unknown = true;
        }
        Fetch::Status(status) => {
            if denied(status) {
                saw_denied = true;
            }
        }
        Fetch::Down => return Probe::down(),
    }

    match fetch(client, &format!("{origin}/slots"), key, deadline).await {
        Fetch::Up(body) => {
            if let Some(count) = parse_slots_inflight(&body) {
                return Probe::known(count);
            }
        }
        Fetch::Status(status) => {
            if denied(status) {
                saw_denied = true;
            }
        }
        Fetch::Down => {
            if !running_unknown {
                return if saw_denied {
                    Probe::unknown()
                } else {
                    Probe::down()
                };
            }
        }
    }

    match fetch(client, &format!("{origin}/metrics"), key, deadline).await {
        Fetch::Up(body) => {
            if let Some(count) = parse_prometheus_inflight(&body) {
                return Probe::known(count);
            }
        }
        Fetch::Status(status) => {
            if denied(status) {
                saw_denied = true;
            }
        }
        Fetch::Down => {
            if !running_unknown {
                return if saw_denied {
                    Probe::unknown()
                } else {
                    Probe::down()
                };
            }
        }
    }

    if running_unknown {
        return Probe::unknown();
    }

    let models = join_url(&endpoint.url, "models");
    match fetch(client, &models, key, deadline).await {
        Fetch::Up(_) => Probe::unknown(),
        Fetch::Status(status) if denied(status) => Probe::unknown(),
        _ => {
            if saw_denied {
                Probe::unknown()
            } else {
                Probe::down()
            }
        }
    }
}

pub async fn probe_all(endpoints: &[LlmEndpoint]) -> Vec<Probe> {
    if endpoints.is_empty() {
        return Vec::new();
    }
    let client = match probe_client() {
        Ok(client) => client,
        Err(_) => return endpoints.iter().map(|_| Probe::down()).collect(),
    };
    let deadline = Instant::now() + PROBE_BUDGET;
    let probes = endpoints.iter().map(|endpoint| {
        let client = client.clone();
        async move { probe_one(&client, endpoint, deadline).await }
    });
    futures_util::future::join_all(probes).await
}

/// When automatic switching is off, the first endpoint is applied and nothing
/// is contacted. When it is on, a running server is chosen. If none are
/// running, the error is the same connection failure a send would show.
pub async fn pin_settings(settings: &mut Settings) -> Result<(), String> {
    let endpoints = resolved_endpoints(settings);
    let probes = if settings.llm_auto_switch {
        probe_all(&endpoints).await
    } else {
        Vec::new()
    };
    let pinned = choose_pinned(&endpoints, &probes, settings.llm_auto_switch)
        .map_err(|_| UNREACHABLE_MESSAGE.to_string())?;
    pinned.apply(settings);
    Ok(())
}

/// Copy one row onto the three single fields. The connection test and the
/// model list use this so they talk to the row being edited.
pub fn apply_endpoint(settings: &mut Settings, endpoint: &LlmEndpoint) {
    PinnedEndpoint::from_endpoint(endpoint).apply(settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(url: &str, model: &str) -> LlmEndpoint {
        LlmEndpoint {
            url: url.into(),
            api_key: String::new(),
            model: model.into(),
        }
    }

    fn known(count: u32) -> Probe {
        Probe::known(count)
    }

    fn unknown() -> Probe {
        Probe::unknown()
    }

    fn down() -> Probe {
        Probe::down()
    }

    #[test]
    fn ranking_prefers_a_known_idle_server() {
        let probes = [known(2), known(0), unknown()];
        assert_eq!(pick_index(&probes), Some(1));
    }

    #[test]
    fn ranking_uses_the_least_busy_known_count_before_an_unknown() {
        let probes = [unknown(), known(4), known(1), down()];
        assert_eq!(pick_index(&probes), Some(2));
    }

    #[test]
    fn ranking_keeps_the_earlier_server_when_the_counts_match() {
        let probes = [known(3), known(3), unknown()];
        assert_eq!(pick_index(&probes), Some(0));
        let idle = [known(0), known(0)];
        assert_eq!(pick_index(&idle), Some(0));
    }

    #[test]
    fn ranking_uses_an_unknown_count_only_when_no_known_count_is_running() {
        let mixed = [down(), unknown(), known(9)];
        assert_eq!(pick_index(&mixed), Some(2));
        let only_unknown = [down(), unknown(), unknown()];
        assert_eq!(pick_index(&only_unknown), Some(1));
    }

    #[test]
    fn ranking_is_none_when_nothing_is_running() {
        assert_eq!(pick_index(&[]), None);
        assert_eq!(pick_index(&[down(), down()]), None);
        let stopped = Probe {
            running: false,
            inflight: Inflight::Known(0),
        };
        assert_eq!(pick_index(&[stopped]), None);
    }

    #[test]
    fn automatic_switching_off_keeps_the_first_endpoint_even_when_it_is_down() {
        let endpoints = [
            endpoint("http://127.0.0.1:1/v1", "first"),
            endpoint("http://127.0.0.1:2/v1", "second"),
        ];
        let probes = [down(), known(0)];
        let pinned = choose_pinned(&endpoints, &probes, false).unwrap();
        assert_eq!(pinned.url, "http://127.0.0.1:1/v1");
        assert_eq!(pinned.model, "first");
    }

    #[test]
    fn pinned_endpoint_stays_when_a_later_probe_would_pick_another() {
        let endpoints = [
            endpoint("http://127.0.0.1:1/v1", "first"),
            endpoint("http://127.0.0.1:2/v1", "second"),
        ];
        let first = choose_pinned(&endpoints, &[known(0), known(2)], true).unwrap();
        let mut settings = Settings::default();
        settings.llm_auto_switch = true;
        settings.llm_endpoints = endpoints.to_vec();
        first.apply(&mut settings);
        let later = choose_pinned(&endpoints, &[known(5), known(0)], true).unwrap();
        assert_eq!(later.url, "http://127.0.0.1:2/v1");
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:1/v1");
        assert_eq!(settings.llm_model, "first");
        assert_eq!(settings.llm_api_key, "");
        assert_eq!(settings.llm_endpoints.len(), 2);
        assert!(settings.llm_auto_switch);
    }

    #[test]
    fn sync_turns_the_single_fields_into_the_first_endpoint() {
        let mut settings = Settings::default();
        settings.llm_base_url = "http://127.0.0.1:8000".into();
        settings.llm_model = "local".into();
        sync_settings_endpoints(&mut settings);
        assert_eq!(settings.llm_endpoints.len(), 1);
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:8000/v1");
        assert_eq!(settings.llm_endpoints[0].url, settings.llm_base_url);
        assert_eq!(settings.llm_endpoints[0].model, "local");
        assert_eq!(settings.llm_model, "local");
    }

    #[test]
    fn sync_points_the_single_fields_at_the_first_saved_endpoint() {
        let mut settings = Settings::default();
        settings.llm_base_url = "http://127.0.0.1:9/v1".into();
        settings.llm_model = "stale".into();
        settings.llm_endpoints = vec![
            endpoint("", "blank"),
            endpoint("http://127.0.0.1:8080", "first"),
            endpoint("http://127.0.0.1:1234/v1", "second"),
        ];
        sync_settings_endpoints(&mut settings);
        assert_eq!(settings.llm_endpoints.len(), 2);
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:8080/v1");
        assert_eq!(settings.llm_model, "first");
        assert_eq!(settings.llm_endpoints[1].model, "second");
    }

    #[test]
    fn health_parser_reads_only_the_top_level_count() {
        assert_eq!(
            parse_health_active_requests(r#"{"active_requests":0}"#),
            Some(0)
        );
        assert_eq!(
            parse_health_active_requests(r#"{"active_requests":3}"#),
            Some(3)
        );
        assert_eq!(
            parse_health_active_requests(r#"{"active_requests":1.0,"status":"ok"}"#),
            Some(1)
        );
        assert_eq!(parse_health_active_requests(r#"{"status":"ok"}"#), None);
        assert_eq!(
            parse_health_active_requests(r#"{"load":{"active_requests":4}}"#),
            None
        );
        assert_eq!(
            parse_health_active_requests(r#"{"active_requests":-1}"#),
            None
        );
        assert_eq!(parse_health_active_requests("ok"), None);
    }

    #[test]
    fn slots_parser_counts_processing_slots() {
        let body = r#"[{"id":0,"is_processing":true},{"id":1,"is_processing":false}]"#;
        assert_eq!(parse_slots_inflight(body), Some(1));
        assert_eq!(
            parse_slots_inflight(r#"[{"id":0,"is_processing":false}]"#),
            Some(0)
        );
        assert_eq!(parse_slots_inflight("[]"), Some(0));
        assert_eq!(parse_slots_inflight(r#"{"slots":[]}"#), None);
        assert_eq!(parse_slots_inflight("nope"), None);
    }

    #[test]
    fn prometheus_parser_reads_llama_and_vllm_samples() {
        let llama = "\
# HELP llamacpp:requests_processing processing
# TYPE llamacpp:requests_processing gauge
llamacpp:requests_processing 2
";
        assert_eq!(parse_prometheus_inflight(llama), Some(2));
        let labeled = "\
vllm:num_requests_running{model=\"a\"} 1
vllm:num_requests_running{model=\"b\"} 3
";
        assert_eq!(parse_prometheus_inflight(labeled), Some(4));
        let both = "\
vllm:num_requests_running 9
llamacpp:requests_processing{slot=\"0\"} 1
llamacpp:requests_processing{slot=\"1\"} 1
";
        assert_eq!(parse_prometheus_inflight(both), Some(2));
        assert_eq!(parse_prometheus_inflight("# just a comment\n"), None);
        assert_eq!(parse_prometheus_inflight("other_metric 5\n"), None);
    }

    fn serve(routes: &[(&'static str, u16, &'static str)]) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let routes: Vec<(String, u16, String)> = routes
            .iter()
            .map(|(path, status, body)| ((*path).to_string(), *status, (*body).to_string()))
            .collect();
        std::thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut sock, _)) = listener.accept() else {
                    break;
                };
                let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                let path = loop {
                    match std::io::Read::read(&mut sock, &mut tmp) {
                        Ok(0) => break String::new(),
                        Ok(n) => {
                            buf.extend_from_slice(&tmp[..n]);
                            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                let text = String::from_utf8_lossy(&buf);
                                let line = text.lines().next().unwrap_or("");
                                let path = line.split_whitespace().nth(1).unwrap_or("");
                                break path.to_string();
                            }
                        }
                        Err(_) => break String::new(),
                    }
                };
                let (status, body) = routes
                    .iter()
                    .find(|(route, _, _)| route == &path)
                    .map(|(_, status, body)| (*status, body.as_str()))
                    .unwrap_or((404, ""));
                let reason = if status == 200 { "OK" } else { "No" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut sock, resp.as_bytes());
            }
        });
        port
    }

    async fn probe_port(port: u16) -> Probe {
        let client = probe_client().unwrap();
        let endpoint = endpoint(&format!("http://127.0.0.1:{port}/v1"), "m");
        probe_one(&client, &endpoint, Instant::now() + PROBE_BUDGET).await
    }

    #[tokio::test]
    async fn probe_reads_active_requests_from_health() {
        let port = serve(&[("/health", 200, r#"{"active_requests":0}"#)]);
        assert_eq!(probe_port(port).await, known(0));
    }

    #[tokio::test]
    async fn probe_counts_slots_when_health_has_no_count() {
        let port = serve(&[
            ("/health", 200, r#"{"status":"ok"}"#),
            (
                "/slots",
                200,
                r#"[{"id":0,"is_processing":true},{"id":1,"is_processing":false}]"#,
            ),
        ]);
        assert_eq!(probe_port(port).await, known(1));
    }

    #[tokio::test]
    async fn probe_falls_back_to_prometheus_then_to_models() {
        let metrics = serve(&[
            ("/health", 404, ""),
            ("/slots", 404, ""),
            ("/metrics", 200, "llamacpp:requests_processing 4\n"),
        ]);
        assert_eq!(probe_port(metrics).await, known(4));

        let models = serve(&[
            ("/health", 404, ""),
            ("/slots", 404, ""),
            ("/metrics", 404, ""),
            ("/v1/models", 200, r#"{"data":[]}"#),
        ]);
        assert_eq!(probe_port(models).await, unknown());
    }

    #[tokio::test]
    async fn probe_marks_a_closed_port_as_not_running() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let started = Instant::now();
        let probe = probe_port(port).await;
        assert!(!probe.running);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn probe_does_not_send_an_authorization_header_without_a_key() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let slot = seen.clone();
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            loop {
                match std::io::Read::read(&mut sock, &mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            *slot.lock().unwrap() = String::from_utf8_lossy(&buf).to_string();
            let body = r#"{"active_requests":1}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut sock, resp.as_bytes());
        });
        assert_eq!(probe_port(port).await, known(1));
        let raw = seen.lock().unwrap().clone();
        assert!(raw.to_ascii_lowercase().contains("get /health"));
        assert!(!raw.to_ascii_lowercase().contains("authorization"));
    }
}
