//! Pick one OpenAI-compatible endpoint for a job and keep it for that job.
//!
//! Automatic switching probes every registered server once, in parallel, then
//! ranks them. The caller writes the winner onto `llm_base_url`, `llm_api_key`,
//! and `llm_model` and does not probe again until the next job.
//!
//! A priority endpoint is used when automatic switching is on and the server
//! answers, including while it is busy. If that probe says it is down, the
//! least-busy other server is used. Switching off pins the priority endpoint
//! and does not probe it. A later unreachable failure from that request is
//! reported as the priority message, and no other server is contacted.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::db::{LlmEndpoint, Settings, DEFAULT_LLM_BASE_URL};

use super::http_error::UNREACHABLE_MESSAGE;

/// Shown when switching is off and the priority endpoint does not answer.
/// Other endpoints are not contacted. The chat shows this under the input.
pub const PRIORITY_UNREACHABLE_MESSAGE: &str =
    "優先の接続先に接続できないため、接続しませんでした。サーバが起動していることと、設定の URL が正しいことを確認してください。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PinError {
    Unreachable,
}

impl PinError {
    fn message(self) -> &'static str {
        match self {
            Self::Unreachable => UNREACHABLE_MESSAGE,
        }
    }
}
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
            priority: endpoint.priority,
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
            priority: false,
        });
    }
    out
}

/// Make the single fields match the first usable row.
/// Blank rows stay in place so a settings editor can keep its row indexes.
pub fn sync_settings_endpoints(settings: &mut Settings) {
    let mut list: Vec<LlmEndpoint> = settings
        .llm_endpoints
        .iter()
        .map(|endpoint| LlmEndpoint {
            url: normalize_base_url(&endpoint.url),
            api_key: endpoint.api_key.clone(),
            model: endpoint.model.trim().to_string(),
            priority: endpoint.priority,
        })
        .collect();
    if !list.iter().any(|endpoint| !endpoint.url.is_empty()) {
        let url = normalize_base_url(&settings.llm_base_url);
        let url = if url.is_empty() {
            DEFAULT_LLM_BASE_URL.to_string()
        } else {
            url
        };
        list = vec![LlmEndpoint {
            url,
            api_key: settings.llm_api_key.clone(),
            model: settings.llm_model.trim().to_string(),
            priority: false,
        }];
    }
    crate::db::normalize_endpoint_priority(&mut list);
    if let Some(first) = list.iter().find(|endpoint| !endpoint.url.is_empty()) {
        settings.llm_base_url = first.url.clone();
        settings.llm_api_key = first.api_key.clone();
        settings.llm_model = first.model.clone();
    }
    settings.llm_endpoints = list;
}

/// Probe only when switching is on and there is more than one usable server.
/// One server is used as-is, the same as switching off.
pub fn should_probe(auto_switch: bool, usable: usize) -> bool {
    auto_switch && usable > 1
}

/// True when a job might send to a machine other than this one.
/// With automatic switching, any registered server counts.
/// Off, a priority endpoint is the only one that counts. With no priority, only the first.
pub fn may_send_off_machine(settings: &Settings) -> bool {
    let mut view = settings.clone();
    crate::db::normalize_endpoint_priority(&mut view.llm_endpoints);
    let endpoints = resolved_endpoints(&view);
    if settings.llm_auto_switch {
        return endpoints
            .iter()
            .any(|endpoint| !crate::llm::is_loopback_url(&endpoint.url));
    }
    if let Some(priority) = endpoints.iter().find(|endpoint| endpoint.priority) {
        return !crate::llm::is_loopback_url(&priority.url);
    }
    !crate::llm::is_loopback_url(&settings.llm_base_url)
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
    /// The TCP connection was not established (refused, DNS, connect timeout).
    Unreachable,
    /// The connection succeeded and then the reply did not arrive in time.
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransportFail {
    Unreachable,
    TimedOut,
}

fn detail_is_refused_or_dns(detail: &str) -> bool {
    let detail = detail.to_ascii_lowercase();
    detail.contains("connection refused")
        || detail.contains("actively refused")
        || detail.contains("10061")
        || detail.contains("name or service not known")
        || detail.contains("nodename nor servname")
        || detail.contains("no such host")
        || detail.contains("failed to lookup")
        || detail.contains("temporary failure in name resolution")
        || detail.contains("dns")
}

/// Connection refused and DNS failure mean the server is not running.
/// A timeout after TCP connected means it is up, with no request count.
/// A connect timeout never established TCP, so it is not running.
fn classify_transport(is_timeout: bool, is_connect: bool, detail: &str) -> TransportFail {
    if detail_is_refused_or_dns(detail) {
        return TransportFail::Unreachable;
    }
    if is_connect {
        return TransportFail::Unreachable;
    }
    if is_timeout {
        return TransportFail::TimedOut;
    }
    TransportFail::Unreachable
}

fn transport_detail(err: &reqwest::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur = std::error::Error::source(err);
    while let Some(source) = cur {
        parts.push(source.to_string());
        cur = source.source();
    }
    parts.join(" ")
}

fn classify_reqwest(err: &reqwest::Error) -> TransportFail {
    classify_transport(err.is_timeout(), err.is_connect(), &transport_detail(err))
}

fn probe_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(PROBE_CONNECT)
        .timeout(PROBE_BUDGET)
        .tcp_nodelay(true)
        .build()
        .map_err(|err| err.to_string())
}

async fn fetch(client: &reqwest::Client, url: &str, api_key: &str, deadline: Instant) -> Fetch {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Fetch::Unreachable;
    }
    let request = apply_auth(client.get(url).timeout(remaining), api_key);
    let response = match request.send().await {
        Ok(response) => response,
        Err(err) => {
            return match classify_reqwest(&err) {
                TransportFail::TimedOut => Fetch::TimedOut,
                TransportFail::Unreachable => Fetch::Unreachable,
            };
        }
    };
    let status = response.status();
    if !status.is_success() {
        return Fetch::Status(status.as_u16());
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Fetch::TimedOut;
    }
    match tokio::time::timeout(remaining, response.text()).await {
        Ok(Ok(body)) => Fetch::Up(body),
        Ok(Err(_)) => Fetch::TimedOut,
        Err(_) => Fetch::TimedOut,
    }
}

fn denied(status: u16) -> bool {
    status == 401 || status == 403
}

fn combine_fetches(health: Fetch, slots: Fetch, metrics: Fetch, models: Fetch) -> Probe {
    if let Fetch::Up(body) = &health {
        if let Some(count) = parse_health_active_requests(body) {
            return Probe::known(count);
        }
    }
    if let Fetch::Up(body) = &slots {
        if let Some(count) = parse_slots_inflight(body) {
            return Probe::known(count);
        }
    }
    if let Fetch::Up(body) = &metrics {
        if let Some(count) = parse_prometheus_inflight(body) {
            return Probe::known(count);
        }
    }
    let parts = [&health, &slots, &metrics, &models];
    let alive = parts.iter().any(|part| {
        matches!(part, Fetch::Up(_) | Fetch::TimedOut)
            || matches!(part, Fetch::Status(status) if denied(*status))
    });
    if alive {
        Probe::unknown()
    } else {
        Probe::down()
    }
}

async fn probe_one(client: &reqwest::Client, endpoint: &LlmEndpoint, deadline: Instant) -> Probe {
    let origin = metrics_origin(&endpoint.url);
    if origin.is_empty() {
        return Probe::down();
    }
    let key = endpoint.api_key.as_str();
    let health_url = format!("{origin}/health");
    let slots_url = format!("{origin}/slots");
    let metrics_url = format!("{origin}/metrics");
    let models_url = join_url(&endpoint.url, "models");
    // Count paths and /models run together. A slow Tailscale hop is one budget,
    // not one budget per path.
    let (health, slots, metrics, models) = tokio::join!(
        fetch(client, &health_url, key, deadline),
        fetch(client, &slots_url, key, deadline),
        fetch(client, &metrics_url, key, deadline),
        fetch(client, &models_url, key, deadline),
    );
    combine_fetches(health, slots, metrics, models)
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

fn thread_endpoints() -> &'static Mutex<HashMap<String, String>> {
    static MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Remember which base URL answered in this thread, for the thinking-budget read.
pub fn remember_thread_endpoint(thread_id: &str, base: &str) {
    let thread_id = thread_id.trim();
    let base = normalize_base_url(base);
    if thread_id.is_empty() || base.is_empty() {
        return;
    }
    if let Ok(mut map) = thread_endpoints().lock() {
        map.insert(thread_id.to_string(), base);
    }
}

pub fn remembered_thread_endpoint(thread_id: &str) -> Option<String> {
    let thread_id = thread_id.trim();
    if thread_id.is_empty() {
        return None;
    }
    thread_endpoints()
        .lock()
        .ok()
        .and_then(|map| map.get(thread_id).cloned())
}

/// Point `settings` at the endpoint a thinking-budget read should use.
/// `thread_id` none is the same as an empty id: switching off still uses the
/// priority endpoint, and switching on keeps the first row.
pub fn apply_budget_target(settings: &mut Settings, thread_id: Option<&str>) {
    apply_remembered_thread(settings, thread_id.unwrap_or(""));
}

/// Point `settings` at the endpoint a read should use.
/// Automatic switching uses the endpoint that last answered in this thread,
/// when that URL is still registered. Switching off uses the priority endpoint
/// when one is set, and otherwise leaves the first endpoint, including its key
/// and model.
pub fn apply_remembered_thread(settings: &mut Settings, thread_id: &str) {
    if !settings.llm_auto_switch {
        apply_priority_if_set(settings);
        return;
    }
    let Some(base) = remembered_thread_endpoint(thread_id) else {
        return;
    };
    if let Some(endpoint) = resolved_endpoints(settings)
        .into_iter()
        .find(|endpoint| endpoint.url == base)
    {
        apply_endpoint(settings, &endpoint);
    }
}

async fn wait_until_cancelled(cancel: &AtomicBool) {
    loop {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Indexes to probe. `None` means pin without contacting anyone.
/// Switching off never probes, including when a priority endpoint is set.
/// Switching on probes every row when a priority endpoint is set, so a down
/// priority server can fall back. With no priority, more than one row is probed.
fn probe_plan(endpoints: &[LlmEndpoint], auto_switch: bool) -> Option<Vec<usize>> {
    if endpoints.is_empty() || !auto_switch {
        return None;
    }
    if endpoints.iter().any(|endpoint| endpoint.priority) || endpoints.len() > 1 {
        return Some((0..endpoints.len()).collect());
    }
    None
}

async fn probe_indexes(endpoints: &[LlmEndpoint], indexes: &[usize]) -> Vec<Probe> {
    let mut probes = vec![Probe::down(); endpoints.len()];
    let selected: Vec<LlmEndpoint> = indexes
        .iter()
        .filter_map(|index| endpoints.get(*index).cloned())
        .collect();
    let found = probe_all(&selected).await;
    for (index, probe) in indexes.iter().zip(found) {
        if let Some(slot) = probes.get_mut(*index) {
            *slot = probe;
        }
    }
    probes
}

/// `pick_index` over every probe except `skip`, keeping the original indexes.
fn pick_index_except(probes: &[Probe], skip: usize) -> Option<usize> {
    let kept: Vec<(usize, Probe)> = probes
        .iter()
        .copied()
        .enumerate()
        .filter(|(index, _)| *index != skip)
        .collect();
    let ranked: Vec<Probe> = kept.iter().map(|(_, probe)| *probe).collect();
    let picked = pick_index(&ranked)?;
    kept.get(picked).map(|(index, _)| *index)
}

/// Choose the endpoint for one job from probes that already line up with `endpoints`.
/// No priority matches `choose_pinned`: switching off, or a single server, uses the
/// first row and ignores probes. Switching off with a priority row uses that row
/// and ignores probes. Switching on uses a priority row that answered, even when
/// its count is high or unknown, and otherwise ranks the other rows with `pick_index`.
fn choose_job_endpoint(
    endpoints: &[LlmEndpoint],
    probes: &[Probe],
    auto_switch: bool,
) -> Result<PinnedEndpoint, PinError> {
    if endpoints.is_empty() {
        return Err(PinError::Unreachable);
    }
    let Some(priority_index) = endpoints.iter().position(|endpoint| endpoint.priority) else {
        let probe = should_probe(auto_switch, endpoints.len());
        return choose_pinned(endpoints, probes, probe).map_err(|_| PinError::Unreachable);
    };
    if !auto_switch {
        return Ok(PinnedEndpoint::from_endpoint(&endpoints[priority_index]));
    }
    if probes
        .get(priority_index)
        .is_some_and(|probe| probe.running)
    {
        return Ok(PinnedEndpoint::from_endpoint(&endpoints[priority_index]));
    }
    let Some(index) = pick_index_except(probes, priority_index) else {
        return Err(PinError::Unreachable);
    };
    endpoints
        .get(index)
        .map(PinnedEndpoint::from_endpoint)
        .ok_or(PinError::Unreachable)
}

/// Rewrite one already-classified transport failure for a pinned job.
/// Dropped connections stay retryable on every path. A connect timeout
/// (`is_connect` and `is_timeout`) or an unreachable server becomes the
/// priority message only when this job is pinned to the priority endpoint and
/// switching is off. A timeout after TCP is up stays a timeout. Every other
/// job, including the settings connection test, keeps the original class.
pub fn map_pinned_transport(
    settings: &Settings,
    is_connect: bool,
    is_timeout: bool,
    classified: crate::llm::http_error::ClassifiedFailure,
) -> crate::llm::http_error::ClassifiedFailure {
    use crate::llm::http_error::{ClassifiedFailure, FailureClass};
    if !priority_job_is_pinned(settings)
        || matches!(
            classified.class,
            FailureClass::DroppedBeforeText | FailureClass::DroppedMidAnswer
        )
    {
        return classified;
    }
    if (is_connect && is_timeout) || classified.class == FailureClass::Unreachable {
        return ClassifiedFailure {
            class: FailureClass::Unreachable,
            message: PRIORITY_UNREACHABLE_MESSAGE.to_string(),
            retry_after: None,
        };
    }
    classified
}

fn priority_job_is_pinned(settings: &Settings) -> bool {
    if settings.llm_auto_switch {
        return false;
    }
    let pinned = normalize_base_url(&settings.llm_base_url);
    resolved_endpoints(settings)
        .into_iter()
        .any(|endpoint| endpoint.priority && endpoint.url == pinned)
}

/// The message a pinned job should show. Switching off uses only the priority
/// endpoint, so an unreachable failure from that request names the priority
/// endpoint. A timeout after the socket is up, and a real HTTP status including
/// 503, stay as the caller wrote them.
pub fn failure_for_pinned_job(settings: &Settings, message: &str) -> String {
    if settings.llm_auto_switch || message != UNREACHABLE_MESSAGE {
        return message.to_string();
    }
    let pinned = normalize_base_url(&settings.llm_base_url);
    let priority = resolved_endpoints(settings)
        .into_iter()
        .find(|endpoint| endpoint.priority);
    if priority.is_some_and(|endpoint| endpoint.url == pinned) {
        return PRIORITY_UNREACHABLE_MESSAGE.to_string();
    }
    message.to_string()
}

/// URL and model a non-probing reader should use. Switching off follows the
/// priority row. Otherwise the single fields, which stay on the first row.
pub fn saved_job_target(settings: &Settings) -> (String, String) {
    let (url, model) = crate::db::job_context_target(settings);
    let priority = !settings.llm_auto_switch
        && settings
            .llm_endpoints
            .iter()
            .any(|endpoint| endpoint.priority && !endpoint.url.trim().is_empty());
    if priority {
        return (normalize_base_url(&url), model.trim().to_string());
    }
    (url, model)
}

/// With no priority, switching off or a single server is applied and nothing is
/// contacted. Switching off with a priority endpoint applies that row and does
/// not probe. Switching on probes, keeps a priority row that answers, and
/// otherwise ranks the other running servers. If none are running, the error is
/// the same connection failure a send would show. `cancel` aborts the probe.
pub async fn pin_settings(settings: &mut Settings) -> Result<(), String> {
    pin_settings_stopping(settings, None).await
}

pub async fn pin_settings_stopping(
    settings: &mut Settings,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err("cancelled".into());
    }
    crate::db::normalize_endpoint_priority(&mut settings.llm_endpoints);
    let endpoints = resolved_endpoints(settings);
    let auto_switch = settings.llm_auto_switch;
    let probes = if let Some(indexes) = probe_plan(&endpoints, auto_switch) {
        let probed = if let Some(flag) = cancel {
            tokio::select! {
                _ = wait_until_cancelled(flag) => return Err("cancelled".into()),
                probed = probe_indexes(&endpoints, &indexes) => probed,
            }
        } else {
            probe_indexes(&endpoints, &indexes).await
        };
        if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            return Err("cancelled".into());
        }
        probed
    } else {
        Vec::new()
    };
    let pinned = choose_job_endpoint(&endpoints, &probes, auto_switch)
        .map_err(|err| err.message().to_string())?;
    pinned.apply(settings);
    Ok(())
}

/// Copy one row onto the three single fields. The connection test and the
/// model list use this so they talk to the row being edited.
pub fn apply_endpoint(settings: &mut Settings, endpoint: &LlmEndpoint) {
    PinnedEndpoint::from_endpoint(endpoint).apply(settings);
}

/// Model name shown beside the chat input.
pub fn displayed_model(settings: &Settings, thread_id: &str) -> String {
    displayed_target(settings, thread_id).1
}

/// URL and model shown beside the chat input. Nothing is contacted. With
/// automatic switching and no reply in this thread yet, the priority row is shown.
pub fn displayed_target(settings: &Settings, thread_id: &str) -> (String, String) {
    let mut view = settings.clone();
    if view.llm_auto_switch && remembered_thread_endpoint(thread_id).is_none() {
        apply_priority_if_set(&mut view);
    } else {
        apply_remembered_thread(&mut view, thread_id);
    }
    (
        normalize_base_url(&view.llm_base_url),
        view.llm_model.trim().to_string(),
    )
}

/// Make `model` on the row at `index` the one the next job uses. With several
/// servers the row is marked 優先 when it would not otherwise be picked.
/// `url` guards against the list having changed since it was shown.
pub fn select_model(
    settings: &mut Settings,
    index: usize,
    url: &str,
    model: &str,
) -> Result<(), String> {
    let url = normalize_base_url(url);
    let model = model.trim();
    // Settings that only set the single fields get their row, as the list showed it.
    sync_settings_endpoints(settings);
    let same_row = !url.is_empty()
        && settings
            .llm_endpoints
            .get(index)
            .is_some_and(|row| normalize_base_url(&row.url) == url);
    if !same_row || model.is_empty() {
        return Err("接続先の設定が変わりました。一覧を開き直して選んでください。".into());
    }
    let usable = |row: &LlmEndpoint| !row.url.trim().is_empty();
    let rows = &mut settings.llm_endpoints;
    let used = rows
        .iter()
        .position(|row| row.priority && usable(row))
        .or_else(|| rows.iter().position(usable));
    let several = rows.iter().filter(|row| usable(row)).count() > 1;
    if several && (settings.llm_auto_switch || used != Some(index)) {
        for (at, row) in rows.iter_mut().enumerate() {
            row.priority = at == index;
        }
    }
    rows[index].model = model.to_string();
    sync_settings_endpoints(settings);
    Ok(())
}

/// Drop what threads remember about these servers, so every thread follows the
/// selection that was just saved.
pub fn forget_thread_endpoints(settings: &Settings) {
    let urls: Vec<String> = resolved_endpoints(settings)
        .into_iter()
        .map(|endpoint| endpoint.url)
        .collect();
    if let Ok(mut map) = thread_endpoints().lock() {
        map.retain(|_, base| !urls.contains(base));
    }
}

fn apply_priority_if_set(settings: &mut Settings) {
    crate::db::normalize_endpoint_priority(&mut settings.llm_endpoints);
    if let Some(endpoint) = resolved_endpoints(settings)
        .into_iter()
        .find(|endpoint| endpoint.priority)
    {
        apply_endpoint(settings, &endpoint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(url: &str, model: &str) -> LlmEndpoint {
        LlmEndpoint {
            url: url.into(),
            model: model.into(),
            ..LlmEndpoint::default()
        }
    }

    fn priority_endpoint(url: &str, model: &str) -> LlmEndpoint {
        LlmEndpoint {
            url: url.into(),
            model: model.into(),
            priority: true,
            ..LlmEndpoint::default()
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
    fn no_priority_keeps_the_existing_choice() {
        let endpoints = [
            endpoint("http://127.0.0.1:1/v1", "first"),
            endpoint("http://127.0.0.1:2/v1", "second"),
        ];
        let off = choose_job_endpoint(&endpoints, &[down(), known(0)], false).unwrap();
        assert_eq!(off.model, "first");
        let on = choose_job_endpoint(&endpoints, &[known(2), known(0)], true).unwrap();
        assert_eq!(on.model, "second");
        let single = [endpoint("http://127.0.0.1:1/v1", "only")];
        let kept = choose_job_endpoint(&single, &[down()], true).unwrap();
        assert_eq!(kept.model, "only");
        assert_eq!(probe_plan(&endpoints, false), None);
        assert_eq!(probe_plan(&endpoints, true), Some(vec![0, 1]));
        assert_eq!(probe_plan(&single, true), None);
    }

    #[test]
    fn priority_is_used_while_busy_when_switching_is_on() {
        let endpoints = [
            endpoint("http://127.0.0.1:1/v1", "idle"),
            priority_endpoint("http://127.0.0.1:2/v1", "priority"),
        ];
        let busy = choose_job_endpoint(&endpoints, &[known(0), known(4)], true).unwrap();
        assert_eq!(busy.model, "priority");
        assert_eq!(busy.url, "http://127.0.0.1:2/v1");
        let tied = choose_job_endpoint(&endpoints, &[known(0), known(0)], true).unwrap();
        assert_eq!(tied.model, "priority");
        let unknown_count = choose_job_endpoint(&endpoints, &[known(0), unknown()], true).unwrap();
        assert_eq!(unknown_count.model, "priority");
        assert_eq!(probe_plan(&endpoints, true), Some(vec![0, 1]));
    }

    #[test]
    fn priority_down_falls_back_to_the_least_busy_other_server() {
        let endpoints = [
            priority_endpoint("http://127.0.0.1:1/v1", "priority"),
            endpoint("http://127.0.0.1:2/v1", "busy"),
            endpoint("http://127.0.0.1:3/v1", "idle"),
        ];
        let pinned = choose_job_endpoint(&endpoints, &[down(), known(3), known(1)], true).unwrap();
        assert_eq!(pinned.model, "idle");
        let err = choose_job_endpoint(&endpoints, &[down(), down(), down()], true).unwrap_err();
        assert_eq!(err, PinError::Unreachable);
        assert_eq!(err.message(), UNREACHABLE_MESSAGE);
    }

    #[test]
    fn priority_with_switching_off_is_pinned_without_a_probe() {
        let endpoints = [
            endpoint("http://127.0.0.1:1/v1", "other"),
            priority_endpoint("http://127.0.0.1:2/v1", "priority"),
        ];
        let down_probe = choose_job_endpoint(&endpoints, &[known(0), down()], false).unwrap();
        assert_eq!(down_probe.model, "priority");
        let no_probe = choose_job_endpoint(&endpoints, &[], false).unwrap();
        assert_eq!(no_probe.model, "priority");
        assert_eq!(no_probe.url, "http://127.0.0.1:2/v1");
        assert_eq!(probe_plan(&endpoints, false), None);
        let only = [priority_endpoint("http://127.0.0.1:2/v1", "priority")];
        let alone = choose_job_endpoint(&only, &[down()], true).unwrap_err();
        assert_eq!(alone, PinError::Unreachable);
        assert_eq!(probe_plan(&only, false), None);
        assert_eq!(probe_plan(&only, true), Some(vec![0]));
    }

    #[test]
    fn an_unreachable_priority_request_is_named_when_switching_is_off() {
        let mut settings = Settings::default();
        settings.llm_auto_switch = false;
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:1/v1", "other"),
            priority_endpoint("http://127.0.0.1:2/v1", "priority"),
        ];
        settings.llm_base_url = "http://127.0.0.1:2/v1".into();
        settings.llm_model = "priority".into();
        assert_eq!(
            failure_for_pinned_job(&settings, UNREACHABLE_MESSAGE),
            PRIORITY_UNREACHABLE_MESSAGE
        );
        assert!(crate::llm::http_error::is_connection_message(
            PRIORITY_UNREACHABLE_MESSAGE
        ));
        let busy = "LLM サーバが混雑しています。しばらくしてからもう一度送ってください。";
        assert_eq!(failure_for_pinned_job(&settings, busy), busy);
        let connect_timeout = crate::llm::http_error::classify_transport(
            "error sending request: operation timed out",
            false,
        );
        assert_eq!(connect_timeout.class, crate::llm::http_error::FailureClass::Timeout);
        assert_eq!(connect_timeout.message, crate::llm::http_error::TIMEOUT_MESSAGE);
        let named = map_pinned_transport(&settings, true, true, connect_timeout.clone());
        assert_eq!(named.class, crate::llm::http_error::FailureClass::Unreachable);
        assert_eq!(named.message, PRIORITY_UNREACHABLE_MESSAGE);
        let read_timeout = crate::llm::http_error::classify_transport(
            "operation timed out: os error 10060",
            false,
        );
        let read = map_pinned_transport(&settings, false, true, read_timeout);
        assert_eq!(read.class, crate::llm::http_error::FailureClass::Timeout);
        assert_eq!(read.message, crate::llm::http_error::TIMEOUT_MESSAGE);
        let reset = crate::llm::http_error::classify_transport("connection reset by peer", false);
        let kept = map_pinned_transport(&settings, true, false, reset);
        assert_eq!(kept.class, crate::llm::http_error::FailureClass::DroppedBeforeText);
        assert_eq!(kept.message, crate::llm::http_error::DROPPED_BEFORE_MESSAGE);
        assert_eq!(
            crate::llm::http_error::retry_plan(kept.class, 1, None),
            crate::llm::http_error::RetryPlan::Wait(std::time::Duration::from_secs(1))
        );
        let mut plain = settings.clone();
        plain.llm_endpoints[1].priority = false;
        let unchanged = map_pinned_transport(&plain, true, true, connect_timeout.clone());
        assert_eq!(unchanged.class, crate::llm::http_error::FailureClass::Timeout);
        assert_eq!(unchanged.message, crate::llm::http_error::TIMEOUT_MESSAGE);
        settings.llm_auto_switch = true;
        let switching = map_pinned_transport(&settings, true, true, connect_timeout);
        assert_eq!(switching.message, crate::llm::http_error::TIMEOUT_MESSAGE);
        settings.llm_auto_switch = true;
        assert_eq!(
            failure_for_pinned_job(&settings, UNREACHABLE_MESSAGE),
            UNREACHABLE_MESSAGE
        );
        settings.llm_auto_switch = false;
        settings.llm_base_url = "http://127.0.0.1:1/v1".into();
        assert_eq!(
            failure_for_pinned_job(&settings, UNREACHABLE_MESSAGE),
            UNREACHABLE_MESSAGE
        );
    }

    #[test]
    fn saved_job_target_follows_priority_only_when_switching_is_off() {
        let mut settings = Settings::default();
        settings.llm_auto_switch = false;
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:1/v1", "first"),
            priority_endpoint("http://127.0.0.1:2/v1", "priority"),
        ];
        settings.llm_base_url = "http://127.0.0.1:1/v1".into();
        settings.llm_model = "first".into();
        assert_eq!(
            saved_job_target(&settings),
            ("http://127.0.0.1:2/v1".into(), "priority".into())
        );
        settings.llm_auto_switch = true;
        assert_eq!(
            saved_job_target(&settings),
            ("http://127.0.0.1:1/v1".into(), "first".into())
        );
    }

    #[test]
    fn the_first_priority_flag_wins_when_more_than_one_was_stored() {
        let endpoints = [
            priority_endpoint("http://127.0.0.1:1/v1", "first"),
            priority_endpoint("http://127.0.0.1:2/v1", "second"),
        ];
        let pinned = choose_job_endpoint(&endpoints, &[known(5), known(0)], true).unwrap();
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
        assert_eq!(settings.llm_endpoints.len(), 3);
        assert!(settings.llm_endpoints[0].url.is_empty());
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:8080/v1");
        assert_eq!(settings.llm_model, "first");
        assert_eq!(settings.llm_endpoints[1].model, "first");
        assert_eq!(settings.llm_endpoints[2].model, "second");
        assert!(settings
            .llm_endpoints
            .iter()
            .all(|endpoint| !endpoint.priority));
    }

    #[test]
    fn sync_keeps_one_priority_and_the_first_usable_url() {
        let mut settings = Settings::default();
        settings.llm_endpoints = vec![
            endpoint("", "blank"),
            priority_endpoint("http://127.0.0.1:8080", "first"),
            priority_endpoint("http://127.0.0.1:1234/v1", "second"),
        ];
        sync_settings_endpoints(&mut settings);
        assert_eq!(settings.llm_endpoints.len(), 3);
        assert!(!settings.llm_endpoints[0].priority);
        assert!(settings.llm_endpoints[1].priority);
        assert!(!settings.llm_endpoints[2].priority);
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:8080/v1");
        assert_eq!(settings.llm_model, "first");
        assert_eq!(settings.llm_api_key, "");
    }

    #[test]
    fn removing_the_priority_endpoint_leaves_none() {
        let mut settings = Settings::default();
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:1/v1", "first"),
            priority_endpoint("http://127.0.0.1:2/v1", "priority"),
            endpoint("http://127.0.0.1:3/v1", "third"),
        ];
        settings.llm_endpoints.remove(1);
        sync_settings_endpoints(&mut settings);
        assert_eq!(settings.llm_endpoints.len(), 2);
        assert!(settings
            .llm_endpoints
            .iter()
            .all(|endpoint| !endpoint.priority));
        assert_eq!(settings.llm_endpoints[0].model, "first");
        assert_eq!(settings.llm_endpoints[1].model, "third");
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:1/v1");
        assert_eq!(settings.llm_model, "first");
    }

    #[test]
    fn one_usable_endpoint_is_not_probed() {
        assert!(!should_probe(true, 0));
        assert!(!should_probe(true, 1));
        assert!(!should_probe(false, 4));
        assert!(should_probe(true, 2));
    }

    #[test]
    fn transport_timeout_after_connect_is_not_a_refusal() {
        assert_eq!(
            classify_transport(true, false, "operation timed out"),
            TransportFail::TimedOut
        );
        assert_eq!(
            classify_transport(true, true, "connection timed out"),
            TransportFail::Unreachable
        );
        assert_eq!(
            classify_transport(false, true, "connection refused"),
            TransportFail::Unreachable
        );
        assert_eq!(
            classify_transport(false, false, "failed to lookup address"),
            TransportFail::Unreachable
        );
    }

    #[test]
    fn off_machine_notice_sees_every_server_only_when_switching() {
        let mut settings = Settings::default();
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:11434/v1", "local"),
            endpoint("http://10.0.0.8:8080/v1", "remote"),
        ];
        settings.llm_base_url = settings.llm_endpoints[0].url.clone();
        settings.llm_auto_switch = false;
        assert!(!may_send_off_machine(&settings));
        settings.llm_auto_switch = true;
        assert!(may_send_off_machine(&settings));
        settings.llm_endpoints.pop();
        assert!(!may_send_off_machine(&settings));
    }

    #[test]
    fn off_machine_notice_follows_the_priority_endpoint_when_switching_is_off() {
        let mut settings = Settings::default();
        settings.llm_auto_switch = false;
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:11434/v1", "local"),
            priority_endpoint("http://10.0.0.8:8080/v1", "remote"),
        ];
        settings.llm_base_url = settings.llm_endpoints[0].url.clone();
        assert!(may_send_off_machine(&settings));
        settings.llm_endpoints[1].priority = false;
        settings.llm_endpoints[0].priority = true;
        assert!(!may_send_off_machine(&settings));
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
            for _ in 0..4 {
                let Ok((mut sock, _)) = listener.accept() else {
                    break;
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
                slot.lock().unwrap().push_str(&String::from_utf8_lossy(&buf));
                slot.lock().unwrap().push('\n');
                let text = String::from_utf8_lossy(&buf);
                let path = text
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("");
                let body = if path == "/health" {
                    r#"{"active_requests":1}"#
                } else {
                    ""
                };
                let status = if path == "/health" { 200 } else { 404 };
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut sock, resp.as_bytes());
            }
        });
        assert_eq!(probe_port(port).await, known(1));
        let raw = seen.lock().unwrap().clone();
        assert!(raw.to_ascii_lowercase().contains("get /health"));
        assert!(!raw.to_ascii_lowercase().contains("authorization"));
    }

    #[tokio::test]
    async fn a_connected_server_that_does_not_answer_stays_usable() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut sock, _)) = listener.accept() else {
                    break;
                };
                let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
                let mut tmp = [0u8; 1024];
                let _ = std::io::Read::read(&mut sock, &mut tmp);
                std::thread::sleep(Duration::from_secs(3));
            }
        });
        let started = Instant::now();
        let probe = probe_port(port).await;
        assert!(probe.running, "a timeout after connect is still running");
        assert_eq!(probe.inflight, Inflight::Unknown);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[tokio::test]
    async fn probes_do_not_follow_a_redirect() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let slot = seen.clone();
        std::thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut sock, _)) = listener.accept() else {
                    break;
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
                let text = String::from_utf8_lossy(&buf);
                let path = text
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_string();
                slot.lock().unwrap().push_str(&path);
                slot.lock().unwrap().push('\n');
                let (status, extra, body) = if path == "/landed" {
                    (200, String::new(), r#"{"active_requests":7}"#)
                } else {
                    (
                        302,
                        format!("Location: http://127.0.0.1:{port}/landed\r\n"),
                        "",
                    )
                };
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut sock, resp.as_bytes());
            }
        });
        let probe = probe_port(port).await;
        let raw = seen.lock().unwrap().clone();
        assert!(!raw.contains("/landed"), "{raw}");
        assert!(!probe.running || probe.inflight != Inflight::Known(7));
    }

    #[tokio::test]
    async fn pin_with_one_endpoint_does_not_contact_it() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut settings = Settings::default();
        settings.llm_auto_switch = true;
        settings.llm_endpoints = vec![endpoint(&format!("http://127.0.0.1:{port}/v1"), "only")];
        pin_settings(&mut settings)
            .await
            .expect("a single endpoint is used without a probe");
        assert_eq!(settings.llm_model, "only");
        assert!(settings.llm_base_url.contains(&port.to_string()));
    }

    fn answering_server(body: &str) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_thread = hits.clone();
        let body = body.to_string();
        std::thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut sock, _)) = listener.accept() else {
                    break;
                };
                hits_thread.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 2048];
                let _ = std::io::Read::read(&mut sock, &mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut sock, resp.as_bytes());
            }
        });
        (port, hits)
    }

    #[tokio::test]
    async fn priority_that_is_busy_is_pinned_and_other_servers_are_left_alone_when_switching_is_off(
    ) {
        let priority_port = serve(&[("/health", 200, r#"{"active_requests":4}"#)]);
        let (other_port, hits) = answering_server(r#"{"active_requests":0}"#);
        let mut settings = Settings::default();
        settings.llm_auto_switch = false;
        settings.llm_endpoints = vec![
            endpoint(&format!("http://127.0.0.1:{other_port}/v1"), "other"),
            priority_endpoint(&format!("http://127.0.0.1:{priority_port}/v1"), "priority"),
        ];
        settings.llm_base_url = settings.llm_endpoints[0].url.clone();
        settings.llm_model = "other".into();
        pin_settings(&mut settings).await.unwrap();
        assert_eq!(settings.llm_model, "priority");
        assert_eq!(
            settings.llm_base_url,
            format!("http://127.0.0.1:{priority_port}/v1")
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn priority_with_switching_off_is_pinned_without_contacting_any_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let down = listener.local_addr().unwrap().port();
        drop(listener);
        let (other_port, hits) = answering_server(r#"{"active_requests":0}"#);
        let mut priority = priority_endpoint(&format!("http://127.0.0.1:{down}/v1"), "priority");
        priority.api_key = "prio-key".into();
        let mut settings = Settings::default();
        settings.llm_auto_switch = false;
        settings.llm_endpoints = vec![
            endpoint(&format!("http://127.0.0.1:{other_port}/v1"), "other"),
            priority,
        ];
        settings.llm_base_url = settings.llm_endpoints[0].url.clone();
        settings.llm_model = "other".into();
        let started = Instant::now();
        pin_settings(&mut settings)
            .await
            .expect("switching off pins the priority endpoint without a probe");
        assert!(started.elapsed() < Duration::from_millis(700));
        assert_eq!(settings.llm_model, "priority");
        assert_eq!(settings.llm_api_key, "prio-key");
        assert_eq!(settings.llm_base_url, format!("http://127.0.0.1:{down}/v1"));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn priority_down_with_switching_on_pins_the_least_busy_other() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let down = listener.local_addr().unwrap().port();
        drop(listener);
        let idle = serve(&[("/health", 200, r#"{"active_requests":0}"#)]);
        let busy = serve(&[("/health", 200, r#"{"active_requests":2}"#)]);
        let mut settings = Settings::default();
        settings.llm_auto_switch = true;
        settings.llm_endpoints = vec![
            priority_endpoint(&format!("http://127.0.0.1:{down}/v1"), "priority"),
            endpoint(&format!("http://127.0.0.1:{busy}/v1"), "busy"),
            endpoint(&format!("http://127.0.0.1:{idle}/v1"), "idle"),
        ];
        pin_settings(&mut settings).await.unwrap();
        assert_eq!(settings.llm_model, "idle");
        assert_eq!(settings.llm_base_url, format!("http://127.0.0.1:{idle}/v1"));
    }

    #[tokio::test]
    async fn priority_that_is_busy_is_pinned_when_switching_is_on() {
        let priority_port = serve(&[("/health", 200, r#"{"active_requests":4}"#)]);
        let idle_port = serve(&[("/health", 200, r#"{"active_requests":0}"#)]);
        let mut priority =
            priority_endpoint(&format!("http://127.0.0.1:{priority_port}/v1"), "priority");
        priority.api_key = "secret".into();
        let mut settings = Settings::default();
        settings.llm_auto_switch = true;
        settings.llm_endpoints = vec![
            endpoint(&format!("http://127.0.0.1:{idle_port}/v1"), "idle"),
            priority,
        ];
        pin_settings(&mut settings).await.unwrap();
        assert_eq!(settings.llm_model, "priority");
        assert_eq!(settings.llm_api_key, "secret");
        assert_eq!(
            settings.llm_base_url,
            format!("http://127.0.0.1:{priority_port}/v1")
        );
    }

    #[test]
    fn remembered_thread_endpoint_is_the_one_used_for_the_budget() {
        let thread = format!(
            "thread-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let mut settings = Settings::default();
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:1/v1", "first"),
            endpoint("http://127.0.0.1:2/v1", "second"),
        ];
        settings.llm_auto_switch = true;
        settings.llm_base_url = settings.llm_endpoints[0].url.clone();
        settings.llm_model = "first".into();
        remember_thread_endpoint(&thread, "http://127.0.0.1:2/v1");
        apply_remembered_thread(&mut settings, &thread);
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:2/v1");
        assert_eq!(settings.llm_model, "second");
    }

    #[test]
    fn a_remembered_url_that_left_the_list_keeps_the_first_endpoint() {
        let thread = format!(
            "gone-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let mut settings = Settings::default();
        settings.llm_auto_switch = true;
        let mut first = endpoint("http://127.0.0.1:1/v1", "first");
        first.api_key = "kept".into();
        settings.llm_endpoints = vec![first];
        settings.llm_base_url = "http://127.0.0.1:1/v1".into();
        settings.llm_api_key = "kept".into();
        settings.llm_model = "first".into();
        remember_thread_endpoint(&thread, "http://127.0.0.1:9/v1");
        apply_remembered_thread(&mut settings, &thread);
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:1/v1");
        assert_eq!(settings.llm_api_key, "kept");
        assert_eq!(settings.llm_model, "first");
    }

    #[test]
    fn auto_switch_off_points_the_budget_read_at_the_priority_endpoint() {
        let thread = format!(
            "priority-off-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let mut settings = Settings::default();
        settings.llm_auto_switch = false;
        let mut priority = priority_endpoint("http://127.0.0.1:2/v1", "priority");
        priority.api_key = "prio-key".into();
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:1/v1", "first"),
            priority,
        ];
        settings.llm_base_url = "http://127.0.0.1:1/v1".into();
        settings.llm_api_key = "first-key".into();
        settings.llm_model = "first".into();
        remember_thread_endpoint(&thread, "http://127.0.0.1:9/v1");
        apply_remembered_thread(&mut settings, &thread);
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:2/v1");
        assert_eq!(settings.llm_api_key, "prio-key");
        assert_eq!(settings.llm_model, "priority");
    }

    #[test]
    fn budget_read_without_a_thread_uses_the_priority_endpoint() {
        let mut settings = Settings::default();
        settings.llm_auto_switch = false;
        let mut priority = priority_endpoint("http://127.0.0.1:2/v1", "priority");
        priority.api_key = "prio-key".into();
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:1/v1", "first"),
            priority,
        ];
        settings.llm_base_url = "http://127.0.0.1:1/v1".into();
        settings.llm_api_key = "first-key".into();
        settings.llm_model = "first".into();
        apply_budget_target(&mut settings, None);
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:2/v1");
        assert_eq!(settings.llm_api_key, "prio-key");
        assert_eq!(settings.llm_model, "priority");

        settings.llm_endpoints[1].priority = false;
        settings.llm_base_url = "http://127.0.0.1:1/v1".into();
        settings.llm_api_key = "first-key".into();
        settings.llm_model = "first".into();
        apply_budget_target(&mut settings, None);
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:1/v1");
        assert_eq!(settings.llm_api_key, "first-key");
        assert_eq!(settings.llm_model, "first");
    }

    #[test]
    fn auto_switch_off_ignores_the_remembered_endpoint() {
        let thread = format!(
            "off-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let mut settings = Settings::default();
        settings.llm_auto_switch = false;
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:1/v1", "first"),
            endpoint("http://127.0.0.1:2/v1", "second"),
        ];
        settings.llm_base_url = "http://127.0.0.1:1/v1".into();
        settings.llm_model = "first".into();
        remember_thread_endpoint(&thread, "http://127.0.0.1:2/v1");
        apply_remembered_thread(&mut settings, &thread);
        assert_eq!(settings.llm_base_url, "http://127.0.0.1:1/v1");
        assert_eq!(settings.llm_model, "first");
    }

    #[test]
    fn displayed_model_follows_the_endpoint_the_thread_used() {
        let mut settings = Settings::default();
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:1/v1", "first"),
            priority_endpoint("http://127.0.0.1:2/v1", "preferred"),
        ];
        sync_settings_endpoints(&mut settings);
        assert_eq!(displayed_model(&settings, "model-a"), "preferred");
        settings.llm_auto_switch = true;
        assert_eq!(displayed_model(&settings, "model-a"), "preferred");
        remember_thread_endpoint("model-a", "http://127.0.0.1:1/v1");
        assert_eq!(displayed_model(&settings, "model-a"), "first");
        settings.llm_auto_switch = false;
        assert_eq!(displayed_model(&settings, "model-a"), "preferred");
        let mut unset = Settings::default();
        unset.llm_model = "  ".into();
        assert_eq!(displayed_model(&unset, ""), "");
    }

    fn two_servers(auto_switch: bool) -> Settings {
        let mut settings = Settings::default();
        settings.llm_endpoints = vec![
            endpoint("http://127.0.0.1:41001/v1", "first"),
            endpoint("http://127.0.0.1:41002/v1", "second"),
        ];
        settings.llm_auto_switch = auto_switch;
        sync_settings_endpoints(&mut settings);
        settings
    }

    fn priorities(settings: &Settings) -> Vec<bool> {
        settings
            .llm_endpoints
            .iter()
            .map(|row| row.priority)
            .collect()
    }

    #[test]
    fn selecting_a_model_marks_a_row_only_when_it_would_not_be_used() {
        let mut settings = two_servers(false);
        select_model(&mut settings, 0, "http://127.0.0.1:41001/v1", "other").unwrap();
        assert_eq!(priorities(&settings), [false, false]);
        assert_eq!(settings.llm_model, "other");

        select_model(&mut settings, 1, "http://127.0.0.1:41002/v1", "picked").unwrap();
        assert_eq!(priorities(&settings), [false, true]);
        assert_eq!(displayed_model(&settings, ""), "picked");

        let mut auto = two_servers(true);
        select_model(&mut auto, 0, "http://127.0.0.1:41001/v1", "first").unwrap();
        assert_eq!(priorities(&auto), [true, false]);

        let mut one = Settings::default();
        one.llm_endpoints = vec![endpoint("http://127.0.0.1:41001/v1", "first")];
        one.llm_auto_switch = true;
        select_model(&mut one, 0, "http://127.0.0.1:41001/v1", "next").unwrap();
        assert_eq!(priorities(&one), [false]);
        assert_eq!(one.llm_model, "next");
    }

    #[test]
    fn a_selection_for_a_changed_row_is_refused() {
        let mut settings = two_servers(false);
        let before = settings.llm_endpoints.clone();
        for (index, url, model) in [
            (1, "http://127.0.0.1:41001/v1", "x"),
            (2, "http://127.0.0.1:41002/v1", "x"),
            (1, "http://127.0.0.1:41002/v1", " "),
        ] {
            assert!(select_model(&mut settings, index, url, model).is_err());
        }
        assert_eq!(settings.llm_endpoints, before);
    }
}
