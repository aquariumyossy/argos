use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::db::{Db, Settings};
use crate::search::{
    assemble_search_scopes, build_search_filter, filter_hits_by_exts, filter_hits_by_path_prefix,
    filter_out_email_hits, parse_date_range, run_local_search_multi, run_path_matches, run_preview,
    run_preview_file, DateFilter, PreviewFile, RemoteShareSnapshot, ScopeListOpts, SearchBackend,
    SearchHit, SearchOpts, SearchScopesResult, TantivyBackend, UserDictMatcher,
    MAX_SEARCH_PREFIXES,
};

#[derive(Clone)]
struct ServerState {
    backend: Arc<TantivyBackend>,
    mail_backend: Arc<TantivyBackend>,
    db: Arc<Db>,
    token: Arc<String>,
    share: Arc<Mutex<RemoteShareSnapshot>>,
    settings: Arc<RwLock<Settings>>,
    user_dict: Arc<RwLock<UserDictMatcher>>,
    /// True when the listener is bound on all interfaces for LAN sharing.
    lan: bool,
}

#[derive(Serialize)]
struct HealthResponse {
    ok: bool,
    name: &'static str,
}

#[derive(Deserialize)]
struct SearchRequest {
    query: String,
    limit: Option<usize>,
    #[serde(default)]
    path_prefix: Option<String>,
    #[serde(default, rename = "pathPrefixes", alias = "path_prefixes")]
    path_prefixes: Option<Vec<String>>,
    #[serde(default)]
    exts: Option<Vec<String>>,
    /// Chat asks for the same retrieval as `SearchOpts::for_llm`. Absent means popup retrieval.
    #[serde(default)]
    precision: bool,
    #[serde(default, rename = "perFileUnits", alias = "per_file_units")]
    per_file_units: Option<usize>,
    #[serde(default, rename = "pathBoost", alias = "path_boost")]
    path_boost: bool,
    /// Inclusive local dates (`YYYY-MM-DD`). Applied to this host's file mtimes.
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    before: Option<String>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct SearchResponse {
    hits: Vec<SearchHit>,
    /// True when `perFileUnits` was honored (paragraph hits, not one unit per file).
    #[serde(default, skip_serializing_if = "is_false")]
    unit_retrieval: bool,
    /// True when `after` / `before` was applied on this host. Omitted means the client
    /// must drop the hits for a dated query.
    #[serde(default, skip_serializing_if = "is_false")]
    date_applied: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Deserialize)]
struct PreviewRequest {
    id: String,
}

#[derive(Serialize)]
struct PreviewResponse {
    hit: Option<SearchHit>,
}

#[derive(Deserialize)]
struct ScopesQuery {
    query: Option<String>,
}

fn unauthorized() -> (StatusCode, String) {
    (StatusCode::UNAUTHORIZED, "unauthorized".into())
}

fn check_bearer(headers: &HeaderMap, expected: &str) -> Result<(), (StatusCode, String)> {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return Err(unauthorized());
    };
    let Ok(raw) = value.to_str() else {
        return Err(unauthorized());
    };
    let Some(token) = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
    else {
        return Err(unauthorized());
    };
    if token != expected || expected.is_empty() {
        return Err(unauthorized());
    }
    Ok(())
}

fn is_loopback_addr(addr: SocketAddr) -> bool {
    addr.ip().is_loopback()
}

fn require_auth(
    headers: &HeaderMap,
    token: &str,
    loopback: bool,
) -> Result<(), (StatusCode, String)> {
    if loopback {
        return Ok(());
    }
    check_bearer(headers, token)
}

fn local_settings(settings: &Settings) -> Settings {
    let mut s = settings.clone();
    s.search_mode = "local".into();
    s
}

fn origin_host_is_loopback(origin: &HeaderValue) -> bool {
    origin_is_trusted(origin)
}

fn host_without_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host)
}

fn host_is_loopback_name(host: &str) -> bool {
    let host = host_without_brackets(host);
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

fn authority_has_invalid_port(authority: &str) -> bool {
    let port = if let Some(rest) = authority.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return true;
        };
        match rest[end + 1..].strip_prefix(':') {
            Some(port) => Some(port),
            None if rest[end + 1..].is_empty() => None,
            None => return true,
        }
    } else {
        authority.rsplit_once(':').map(|(_, port)| port)
    };
    match port {
        Some(port) => port.parse::<u16>().is_err(),
        None => false,
    }
}

/// `http::Uri` reports `/` even when the input had no path, so require the raw
/// value to be exactly `scheme://authority` with no path, query, or fragment.
fn raw_is_scheme_authority(raw: &str, uri: &axum::http::Uri) -> bool {
    if raw.contains('@') || raw.contains('?') || raw.contains('#') {
        return false;
    }
    let Some(scheme) = uri.scheme_str() else {
        return false;
    };
    let Some(authority) = uri.authority() else {
        return false;
    };
    if authority.as_str().contains('@') || authority_has_invalid_port(authority.as_str()) {
        return false;
    }
    let Some((raw_scheme, rest)) = raw.split_once("://") else {
        return false;
    };
    raw_scheme.eq_ignore_ascii_case(scheme) && rest.eq_ignore_ascii_case(authority.as_str())
}

fn origin_is_trusted(origin: &HeaderValue) -> bool {
    let Ok(raw) = origin.to_str() else {
        return false;
    };
    if raw.eq_ignore_ascii_case("null") {
        return false;
    }
    let Ok(uri) = raw.parse::<axum::http::Uri>() else {
        return false;
    };
    if !raw_is_scheme_authority(raw, &uri) {
        return false;
    }
    let Some(scheme) = uri.scheme_str() else {
        return false;
    };
    let Some(host) = uri.host() else {
        return false;
    };
    match scheme {
        "http" | "https" if host_is_loopback_name(host) => true,
        "http" | "https" if host.eq_ignore_ascii_case("tauri.localhost") => uri.port().is_none(),
        "tauri" if host_is_loopback_name(host) && host.eq_ignore_ascii_case("localhost") => {
            uri.port().is_none()
        }
        _ => false,
    }
}

fn parse_host_header(value: &HeaderValue) -> Option<String> {
    let raw = value.to_str().ok()?;
    if raw.is_empty()
        || raw.contains('/')
        || raw.contains('@')
        || raw.contains('?')
        || raw.contains('#')
        || raw.contains(' ')
        || authority_has_invalid_port(raw)
    {
        return None;
    }
    let uri: axum::http::Uri = format!("http://{raw}").parse().ok()?;
    let authority = uri.authority()?.as_str();
    if authority != raw || uri.query().is_some() {
        return None;
    }
    uri.host()
        .map(|host| host_without_brackets(host).to_ascii_lowercase())
}

fn is_hostname_label(label: &str) -> bool {
    !label.is_empty()
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

fn host_is_lan_name(host: &str) -> bool {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    if let Some(prefix) = host.strip_suffix(".local") {
        return !prefix.is_empty()
            && prefix.split('.').all(is_hostname_label)
            && !prefix.starts_with('.')
            && !prefix.ends_with('.');
    }
    is_hostname_label(host)
}

fn host_is_allowed(value: &HeaderValue, lan: bool, loopback_conn: bool) -> bool {
    let Some(host) = parse_host_header(value) else {
        return false;
    };
    if loopback_conn || !lan {
        return host_is_loopback_name(&host);
    }
    host_is_loopback_name(&host) || host_is_lan_name(&host)
}

fn header_count(headers: &HeaderMap, name: header::HeaderName) -> usize {
    headers.get_all(name).iter().count()
}

async fn validate_origin_and_host(
    State(state): State<ServerState>,
    request: Request,
    next: Next,
) -> Response {
    let Some(ConnectInfo(addr)) = request.extensions().get::<ConnectInfo<SocketAddr>>().copied()
    else {
        return (StatusCode::FORBIDDEN, "forbidden host").into_response();
    };
    let loopback_conn = is_loopback_addr(addr);
    if header_count(request.headers(), header::ORIGIN) > 1 {
        return (StatusCode::FORBIDDEN, "forbidden origin").into_response();
    }
    if let Some(origin) = request.headers().get(header::ORIGIN) {
        if !origin_is_trusted(origin) {
            return (StatusCode::FORBIDDEN, "forbidden origin").into_response();
        }
    }
    if header_count(request.headers(), header::HOST) > 1 {
        return (StatusCode::FORBIDDEN, "forbidden host").into_response();
    }
    if let Some(host) = request.headers().get(header::HOST) {
        if !host_is_allowed(host, state.lan, loopback_conn) {
            return (StatusCode::FORBIDDEN, "forbidden host").into_response();
        }
    }
    next.run(request).await
}

fn loopback_cors() -> CorsLayer {
    CorsLayer::new()
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
        .allow_origin(AllowOrigin::predicate(|origin, _parts| {
            origin_host_is_loopback(origin)
        }))
}

fn request_prefixes(body: &SearchRequest) -> Vec<String> {
    let raw = match &body.path_prefixes {
        Some(list) => list.clone(),
        None => body
            .path_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| vec![s.to_string()])
            .unwrap_or_default(),
    };
    crate::pathutil::collapse_path_prefixes(&raw)
        .into_iter()
        .take(MAX_SEARCH_PREFIXES)
        .collect()
}

fn merge_lan_hits(mut hits: Vec<SearchHit>, limit: usize, collapse_paths: bool) -> Vec<SearchHit> {
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut seen = std::collections::HashSet::new();
    if collapse_paths {
        hits.retain(|h| seen.insert(h.path.to_ascii_lowercase()));
    } else {
        hits.retain(|h| seen.insert(h.id.to_ascii_lowercase()));
    }
    hits.truncate(limit);
    hits
}

fn retrieval_from_request(body: &SearchRequest) -> (SearchOpts, bool) {
    let per = body.per_file_units.filter(|n| *n > 0);
    let unit = per.is_some();
    (
        SearchOpts {
            precision: body.precision,
            per_file_units: per,
            path_boost: body.path_boost,
        },
        unit,
    )
}

/// Files on this host whose mtime falls in `date`, optionally under one prefix.
fn dated_file_allowlist(
    db: &Db,
    date: DateFilter,
    prefix: Option<&str>,
    exts: Option<&[String]>,
) -> Result<Vec<String>, String> {
    let filter = build_search_filter(db, date, None, prefix, exts, false)?;
    Ok(filter.file_paths.unwrap_or_default())
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        name: "argos",
    })
}

async fn scopes(
    State(state): State<ServerState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<ScopesQuery>,
) -> Result<Json<SearchScopesResult>, (StatusCode, String)> {
    let loopback = is_loopback_addr(addr);
    require_auth(&headers, &state.token, loopback)?;
    let settings = local_settings(&state.settings.read());
    let user_dict = state.user_dict.read().clone();
    let db = state.db.clone();
    let backend = state.backend.clone();
    let mail_backend = state.mail_backend.clone();
    let share = if loopback {
        None
    } else {
        Some(state.share.lock().clone())
    };
    let query = q.query.clone();
    let include_mail = loopback;
    let result = tokio::task::spawn_blocking(move || {
        assemble_search_scopes(
            &db,
            query.as_deref(),
            &settings,
            backend.as_ref(),
            Some(mail_backend.as_ref()),
            &user_dict,
            ScopeListOpts {
                include_mail,
                share,
            },
        )
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(result))
}

async fn search(
    State(state): State<ServerState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<SearchRequest>,
) -> Result<Json<SearchResponse>, (StatusCode, String)> {
    let loopback = is_loopback_addr(addr);
    require_auth(&headers, &state.token, loopback)?;
    let prefixes = request_prefixes(&body);
    let limit = body.limit.unwrap_or(10).clamp(1, 50);
    let (opts, unit_retrieval) = retrieval_from_request(&body);
    let date = parse_date_range(body.after.as_deref(), body.before.as_deref())
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let date_applied = date.is_active();
    let query = body.query;
    let exts = crate::search::normalize_exts(body.exts);
    let backend = state.backend.clone();
    let mail_backend = state.mail_backend.clone();
    let settings = local_settings(&state.settings.read());
    let user_dict = state.user_dict.read().clone();

    if loopback {
        let hits = tokio::task::spawn_blocking(move || {
            let hits = run_local_search_multi(
                &settings,
                backend.as_ref(),
                Some(mail_backend.as_ref()),
                None,
                &query,
                &prefixes,
                limit,
                exts.as_deref(),
                &user_dict,
            )?;
            Ok(hits)
        })
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        // Flags stay unset. A client that asked for a date treats that as "not applied".
        return Ok(Json(SearchResponse {
            hits,
            ..SearchResponse::default()
        }));
    }

    let share = state.share.lock().clone();
    if !share.has_shared_folders() {
        return Ok(Json(SearchResponse {
            hits: Vec::new(),
            unit_retrieval,
            date_applied,
        }));
    }
    let fetch_limit = (limit * 4).clamp(1, 50);
    let prefix_for_filter = if prefixes.len() == 1 {
        prefixes.first().cloned()
    } else {
        None
    };
    let searches: Vec<Option<String>> = if prefixes.is_empty() {
        vec![None]
    } else {
        prefixes.into_iter().map(Some).collect()
    };
    let pos_filter = settings.pos_filter_enabled;
    let share_for_search = share.clone();
    let exts_for_search = exts.clone();
    let db = state.db.clone();
    let mut hits = tokio::task::spawn_blocking(move || {
        let mut all = Vec::new();
        for prefix in searches {
            let allowlist = if date.is_active() {
                Some(dated_file_allowlist(
                    db.as_ref(),
                    date,
                    prefix.as_deref(),
                    exts_for_search.as_deref(),
                )?)
            } else {
                None
            };
            if allowlist.as_ref().is_some_and(|paths| paths.is_empty()) {
                continue;
            }
            all.extend(backend.search_for_remote(
                &query,
                fetch_limit,
                prefix.as_deref(),
                exts_for_search.as_deref(),
                pos_filter,
                opts,
                allowlist.as_deref(),
                &share_for_search,
            )?);
        }
        Ok::<Vec<SearchHit>, String>(all)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    hits = filter_hits_by_path_prefix(hits, prefix_for_filter.as_deref());
    hits = filter_hits_by_exts(hits, exts.as_deref());
    hits = filter_out_email_hits(hits);
    hits = share.filter_hits(hits);
    // Paragraph mode keeps several units of one file. Popup mode stays one path each.
    hits = merge_lan_hits(hits, limit, !unit_retrieval);
    for hit in &mut hits {
        hit.source = "remote".into();
    }
    Ok(Json(SearchResponse {
        hits,
        unit_retrieval,
        date_applied,
    }))
}

async fn preview(
    State(state): State<ServerState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<PreviewRequest>,
) -> Result<Json<PreviewResponse>, (StatusCode, String)> {
    let loopback = is_loopback_addr(addr);
    require_auth(&headers, &state.token, loopback)?;
    let backend = state.backend.clone();
    let mail_backend = state.mail_backend.clone();
    let id = body.id;
    if loopback {
        let settings = local_settings(&state.settings.read());
        let hit = tokio::task::spawn_blocking(move || {
            run_preview(
                &settings,
                backend.as_ref(),
                Some(mail_backend.as_ref()),
                &id,
            )
        })
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        return Ok(Json(PreviewResponse { hit }));
    }

    let share = state.share.lock().clone();
    let mut hit = tokio::task::spawn_blocking(move || backend.as_ref().preview(&id))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if let Some(ref mut h) = hit {
        if h.doc_kind == "email"
            || crate::chatwork::uses_mail_index(&h.path)
            || !share.path_is_shared(&h.path)
        {
            return Ok(Json(PreviewResponse { hit: None }));
        }
        h.source = "remote".into();
    }
    Ok(Json(PreviewResponse { hit }))
}

#[derive(Deserialize)]
struct PreviewFileHttpRequest {
    query: String,
    path: String,
}

fn empty_preview_file() -> PreviewFile {
    PreviewFile {
        units: Vec::new(),
        excerpt: false,
        match_ids: Vec::new(),
    }
}

async fn preview_file(
    State(state): State<ServerState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<PreviewFileHttpRequest>,
) -> Result<Json<PreviewFile>, (StatusCode, String)> {
    let loopback = is_loopback_addr(addr);
    require_auth(&headers, &state.token, loopback)?;
    let path = body.path.trim().to_string();
    if path.is_empty() || !crate::indexed_read::preview_path_syntax_ok(&path) {
        return Ok(Json(empty_preview_file()));
    }
    if !loopback {
        if crate::mail::is_outlook_path(&path) {
            return Ok(Json(empty_preview_file()));
        }
        let share = state.share.lock().clone();
        if !share.path_is_shared(&path) {
            return Ok(Json(empty_preview_file()));
        }
    }

    let backend = state.backend.clone();
    let mail_backend = state.mail_backend.clone();
    let settings = local_settings(&state.settings.read());
    let loopback_dict = state.user_dict.read().clone();
    let query = body.query;
    let lan = !loopback;
    let mut preview = tokio::task::spawn_blocking(move || {
        let user_dict = if lan {
            UserDictMatcher::from_words(Vec::<String>::new())
        } else {
            loopback_dict
        };
        run_preview_file(
            &settings,
            backend.as_ref(),
            Some(mail_backend.as_ref()),
            &query,
            &path,
            &user_dict,
        )
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !loopback {
        for unit in &mut preview.units {
            unit.source = "remote".into();
        }
    }
    Ok(Json(preview))
}

#[derive(Deserialize)]
struct PathMatchesRequest {
    query: String,
    path: String,
    limit: Option<usize>,
}

/// Matching units for one file (not aggregated). Used by the client's "show more".
async fn path_matches(
    State(state): State<ServerState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<PathMatchesRequest>,
) -> Result<Json<SearchResponse>, (StatusCode, String)> {
    let loopback = is_loopback_addr(addr);
    require_auth(&headers, &state.token, loopback)?;
    let path = body.path.trim().to_string();
    if path.is_empty() {
        return Ok(Json(SearchResponse {
            hits: Vec::new(),
            ..SearchResponse::default()
        }));
    }

    if loopback {
        let backend = state.backend.clone();
        let mail_backend = state.mail_backend.clone();
        let settings = local_settings(&state.settings.read());
        let user_dict = state.user_dict.read().clone();
        let query = body.query;
        let mut hits = tokio::task::spawn_blocking(move || {
            run_path_matches(
                &settings,
                backend.as_ref(),
                Some(mail_backend.as_ref()),
                &query,
                &path,
                &user_dict,
            )
        })
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let limit = body.limit.unwrap_or(50).clamp(1, 50);
        hits.truncate(limit);
        return Ok(Json(SearchResponse {
            hits,
            ..SearchResponse::default()
        }));
    }

    if crate::chatwork::uses_mail_index(&path) {
        return Ok(Json(SearchResponse {
            hits: Vec::new(),
            ..SearchResponse::default()
        }));
    }
    let share = state.share.lock().clone();
    if !share.path_is_shared(&path) {
        return Ok(Json(SearchResponse {
            hits: Vec::new(),
            ..SearchResponse::default()
        }));
    }
    let limit = body.limit.unwrap_or(50).clamp(1, 50);
    let backend = state.backend.clone();
    let query = body.query;
    let pos_filter = state.settings.read().pos_filter_enabled;
    let mut hits = tokio::task::spawn_blocking(move || {
        backend.matches_for_path(&query, &path, limit, pos_filter)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    hits = filter_out_email_hits(hits);
    hits = share.filter_hits(hits);
    for hit in &mut hits {
        hit.source = "remote".into();
    }
    Ok(Json(SearchResponse {
        hits,
        ..SearchResponse::default()
    }))
}

#[derive(Deserialize)]
struct CalendarQuery {
    after: Option<String>,
    before: Option<String>,
    q: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CalendarHttpResponse {
    events: Vec<crate::mail::calendar::CalendarEventView>,
    truncated: bool,
    window_after: String,
    window_before: String,
}

/// LAN callers get 404 even with a bearer token. Loopback is open.
pub fn calendar_off_machine_status(loopback: bool) -> Result<(), StatusCode> {
    if loopback {
        Ok(())
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}

async fn calendar(
    State(state): State<ServerState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<CalendarQuery>,
) -> Result<Json<CalendarHttpResponse>, StatusCode> {
    calendar_off_machine_status(is_loopback_addr(addr))?;
    let settings = state.settings.read().clone();
    if !settings.calendar_enabled {
        let synced = crate::mail::calendar::sync_window_filter(
            settings.calendar_days_back,
            settings.calendar_days_ahead,
            chrono::Local::now(),
        );
        return Ok(Json(CalendarHttpResponse {
            events: Vec::new(),
            truncated: false,
            window_after: synced
                .after_unix
                .map(crate::mail::calendar::ymd_of_unix)
                .unwrap_or_default(),
            window_before: synced
                .before_unix
                .map(crate::mail::calendar::ymd_of_unix)
                .unwrap_or_default(),
        }));
    }
    let now = chrono::Local::now();
    let synced = crate::mail::calendar::sync_window_filter(
        settings.calendar_days_back,
        settings.calendar_days_ahead,
        now,
    );
    let requested = if q.after.as_deref().unwrap_or("").trim().is_empty()
        && q.before.as_deref().unwrap_or("").trim().is_empty()
    {
        crate::mail::calendar::default_list_filter(now)
    } else {
        crate::search::parse_date_range(q.after.as_deref(), q.before.as_deref())
            .map_err(|_| StatusCode::BAD_REQUEST)?
    };
    let terms = crate::mail::calendar::whitespace_terms(q.q.as_deref().unwrap_or(""));
    let db = state.db.clone();
    let events = tokio::task::spawn_blocking(move || db.list_calendar_events())
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut views: Vec<_> = events
        .into_iter()
        .map(|row| {
            let appt = crate::mail::calendar::OutlookAppointment {
                store_id: row.store_id,
                entry_id: row.entry_id,
                folder_entry_id: row.folder_entry_id,
                calendar_name: row.calendar_name,
                subject: row.subject,
                location: row.location,
                organizer: row.organizer,
                attendees: row.attendees,
                categories: row.categories,
                body: row.body,
                start_unix: row.start_unix,
                end_unix: row.end_unix,
                all_day: row.all_day,
                busy_status: row.busy_status,
                private: row.private,
            };
            crate::mail::calendar::to_view(&appt)
        })
        .filter(|v| crate::mail::calendar::in_date_filter(v.start_unix, requested))
        .filter(|v| crate::mail::calendar::event_matches_terms(v, &terms))
        .collect();
    views = crate::mail::calendar::sort_by_start(views);
    Ok(Json(CalendarHttpResponse {
        events: views,
        truncated: settings.calendar_truncated,
        window_after: synced
            .after_unix
            .map(crate::mail::calendar::ymd_of_unix)
            .unwrap_or_default(),
        window_before: synced
            .before_unix
            .map(crate::mail::calendar::ymd_of_unix)
            .unwrap_or_default(),
    }))
}

fn router(state: ServerState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/scopes", get(scopes))
        .route("/search", post(search))
        .route("/path_matches", post(path_matches))
        .route("/preview", post(preview))
        .route("/preview_file", post(preview_file))
        .route("/calendar", get(calendar))
        .layer(loopback_cors())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            validate_origin_and_host,
        ))
        .with_state(state)
}

/// Manages the lifecycle of the LAN / local-search HTTP server.
pub struct RemoteServerHandle {
    shutdown: Mutex<Option<oneshot::Sender<()>>>,
    /// Active server identity so unrelated settings saves do not bounce the bind.
    running: Arc<Mutex<Option<RunningServer>>>,
    share: Arc<Mutex<RemoteShareSnapshot>>,
}

struct RunningServer {
    port: u32,
    token: String,
    lan: bool,
}

impl RemoteServerHandle {
    pub fn new() -> Self {
        Self {
            shutdown: Mutex::new(None),
            running: Arc::new(Mutex::new(None)),
            share: Arc::new(Mutex::new(RemoteShareSnapshot::default())),
        }
    }

    pub fn set_share(&self, snap: RemoteShareSnapshot) {
        *self.share.lock() = snap;
    }

    pub fn stop(&self) {
        if let Some(tx) = self.shutdown.lock().take() {
            let _ = tx.send(());
        }
        *self.running.lock() = None;
    }

    /// Apply settings: restart only when LAN/port/token change.
    pub fn sync(
        &self,
        enabled: bool,
        port: u32,
        token: &str,
        backend: Arc<TantivyBackend>,
        mail_backend: Arc<TantivyBackend>,
        db: Arc<Db>,
        settings: Arc<RwLock<Settings>>,
        user_dict: Arc<RwLock<UserDictMatcher>>,
    ) {
        if !(1..=65535).contains(&port) {
            eprintln!("argos: remote server not started (invalid port {port})");
            self.stop();
            return;
        }

        let lan = enabled && !token.trim().is_empty();
        if enabled && token.trim().is_empty() {
            eprintln!("argos: LAN share not started (token empty); local search API on 127.0.0.1");
        }

        {
            let running = self.running.lock();
            if let Some(cfg) = running.as_ref() {
                if cfg.port == port && cfg.token == token && cfg.lan == lan {
                    return;
                }
            }
        }

        self.stop();

        let (tx, rx) = oneshot::channel::<()>();
        *self.shutdown.lock() = Some(tx);
        *self.running.lock() = Some(RunningServer {
            port,
            token: token.to_string(),
            lan,
        });

        let state = ServerState {
            backend,
            mail_backend,
            db,
            token: Arc::new(token.to_string()),
            share: self.share.clone(),
            settings,
            user_dict,
            lan,
        };
        let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
        let addr = if lan {
            SocketAddr::from(([0, 0, 0, 0], port as u16))
        } else {
            SocketAddr::from(([127, 0, 0, 1], port as u16))
        };
        let running = self.running.clone();
        let expected_port = port;
        let expected_token = token.to_string();
        let expected_lan = lan;
        tauri::async_runtime::spawn(async move {
            let listener = match tokio::net::TcpListener::bind(addr).await {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("argos: remote server bind failed on {addr}: {e}");
                    let mut slot = running.lock();
                    if let Some(cfg) = slot.as_ref() {
                        if cfg.port == expected_port
                            && cfg.token == expected_token
                            && cfg.lan == expected_lan
                        {
                            *slot = None;
                        }
                    }
                    return;
                }
            };
            if lan {
                eprintln!("argos: remote search server listening on http://0.0.0.0:{port}");
            } else {
                eprintln!("argos: local search API listening on http://127.0.0.1:{port}");
            }
            let server = axum::serve(listener, app).with_graceful_shutdown(async {
                let _ = rx.await;
            });
            if let Err(e) = server.await {
                eprintln!("argos: remote server error: {e}");
            } else if lan {
                eprintln!("argos: remote search server stopped");
            } else {
                eprintln!("argos: local search API stopped");
            }
        });
    }
}

impl Default for RemoteServerHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// Best-effort LAN IPv4 for connection hints in the settings UI.
pub fn guess_lan_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    if ip.is_loopback() {
        return None;
    }
    Some(ip.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    fn loopback_info() -> ConnectInfo<SocketAddr> {
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1)))
    }

    fn lan_info() -> ConnectInfo<SocketAddr> {
        ConnectInfo(SocketAddr::from(([192, 168, 1, 10], 1)))
    }

    #[test]
    fn calendar_lan_is_not_found() {
        assert!(calendar_off_machine_status(true).is_ok());
        assert_eq!(
            calendar_off_machine_status(false).unwrap_err(),
            StatusCode::NOT_FOUND
        );
    }

    fn temp_dir() -> std::path::PathBuf {
        // Windows file time can repeat across parallel tests. A shared directory
        // makes Tantivy fail with LockBusy on the index writer.
        let dir = std::env::temp_dir().join(format!("argos-remote-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_state(token: &str) -> (std::path::PathBuf, ServerState) {
        let dir = temp_dir();
        let backend = Arc::new(
            TantivyBackend::open(&dir.join("index"))
                .expect("open index")
                .backend,
        );
        let mail_backend = Arc::new(
            TantivyBackend::open_mail(&dir.join("mail"))
                .expect("open mail")
                .backend,
        );
        let db = Arc::new(Db::open(&dir.join("argos.db")).unwrap());
        let state = ServerState {
            backend,
            mail_backend,
            db,
            token: Arc::new(token.to_string()),
            share: Arc::new(Mutex::new(RemoteShareSnapshot::default())),
            settings: Arc::new(RwLock::new(Settings::default())),
            user_dict: Arc::new(RwLock::new(UserDictMatcher::from_words(
                Vec::<String>::new(),
            ))),
            lan: false,
        };
        (dir, state)
    }

    async fn oneshot(
        app: Router,
        mut req: Request<Body>,
        info: ConnectInfo<SocketAddr>,
    ) -> axum::http::Response<axum::body::Body> {
        req.extensions_mut().insert(info);
        ServiceExt::oneshot(app, req).await.unwrap()
    }

    async fn body_json(resp: axum::http::Response<axum::body::Body>) -> serde_json::Value {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn health_ok_without_auth() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let resp = oneshot(
            app,
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert_eq!(v["ok"], true);
        assert_eq!(v["name"], "argos");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn loopback_scopes_ok_without_auth() {
        let (dir, state) = test_state("");
        let app = router(state);
        let resp = oneshot(
            app,
            Request::builder()
                .uri("/scopes")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert!(v["recent"].is_array());
        assert!(v["scopes"].is_array());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn loopback_search_path_prefixes_without_auth() {
        let (dir, state) = test_state("");
        let app = router(state);
        let body = serde_json::json!({
            "query": "民法 555条",
            "limit": 8,
            "pathPrefixes": [r"C:\案件A", r"C:\案件B"]
        });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/search")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert!(v["hits"].is_array());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn loopback_search_single_path_prefix_ok() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let body = serde_json::json!({
            "query": "契約",
            "limit": 5,
            "path_prefix": r"C:\案件A"
        });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/search")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert!(v["hits"].is_array());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn non_loopback_search_without_token_is_401() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let body = serde_json::json!({ "query": "契約", "limit": 5 });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/search")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn share_state(token: &str, folder_path: &str) -> (std::path::PathBuf, ServerState) {
        let (dir, state) = test_state(token);
        let row = state.db.add_folder(folder_path, "").unwrap();
        let mut folder = state.db.get_folder(row.id).unwrap().unwrap();
        folder.share_remote = true;
        *state.share.lock() = RemoteShareSnapshot::from_folders(&[folder]);
        (dir, state)
    }

    #[tokio::test]
    async fn loopback_preview_file_ok_without_auth() {
        let (dir, state) = test_state("");
        let app = router(state);
        let body = serde_json::json!({
            "query": "契約",
            "path": r"C:\cases\memo.txt"
        });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/preview_file")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert!(v["units"].is_array());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn non_loopback_preview_file_without_token_is_401() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let body = serde_json::json!({
            "query": "契約",
            "path": r"C:\cases\memo.txt"
        });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/preview_file")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_preview_file_rejects_outlook_and_traversal_with_empty_units() {
        let (dir, state) = share_state("secret", r"C:\Share");
        let app = router(state);
        for path in ["outlook:item/1", r"C:\Share\..\secret.txt"] {
            let body = serde_json::json!({ "query": "q", "path": path });
            let resp = oneshot(
                app.clone(),
                Request::builder()
                    .method("POST")
                    .uri("/preview_file")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
                lan_info(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK, "{path}");
            let v = body_json(resp).await;
            assert_eq!(v["units"].as_array().map(|a| a.len()), Some(0), "{path}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_preview_file_non_shared_path_returns_empty_units() {
        let (dir, state) = share_state("secret", r"C:\Share");
        let app = router(state);
        let body = serde_json::json!({
            "query": "契約",
            "path": r"C:\Other\memo.txt"
        });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/preview_file")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, "Bearer secret")
                .body(Body::from(body.to_string()))
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert_eq!(v["units"].as_array().map(|a| a.len()), Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_preview_file_shared_path_ok_with_token() {
        let (dir, state) = share_state("secret", r"C:\Share");
        let app = router(state);
        let body = serde_json::json!({
            "query": "契約",
            "path": r"C:\Share\memo.txt"
        });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/preview_file")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, "Bearer secret")
                .body(Body::from(body.to_string()))
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert!(v["units"].is_array());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn non_loopback_scopes_without_token_is_401() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let resp = oneshot(
            app,
            Request::builder()
                .uri("/scopes")
                .body(Body::empty())
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_chat_search_sets_retrieval_flags_without_shared_folders() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let body = serde_json::json!({
            "query": "契約",
            "limit": 4,
            "precision": true,
            "perFileUnits": 3,
            "pathBoost": true,
            "after": "2024-01-01"
        });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/search")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, "Bearer secret")
                .body(Body::from(body.to_string()))
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert_eq!(v["unitRetrieval"], true);
        assert_eq!(v["dateApplied"], true);
        assert_eq!(v["hits"].as_array().map(|h| h.len()), Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn loopback_chat_search_omits_date_flag() {
        let (dir, state) = test_state("");
        let app = router(state);
        let body = serde_json::json!({
            "query": "契約",
            "limit": 4,
            "precision": true,
            "perFileUnits": 3,
            "after": "2024-01-01"
        });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/search")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert!(v["hits"].is_array());
        assert!(v.get("dateApplied").is_none() || v["dateApplied"] == false);
        assert!(v.get("unitRetrieval").is_none() || v["unitRetrieval"] == false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_search_rejects_a_bad_date() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let body = serde_json::json!({
            "query": "契約",
            "after": "yesterday"
        });
        let resp = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/search")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, "Bearer secret")
                .body(Body::from(body.to_string()))
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dated_file_allowlist_keeps_the_mtime_window() {
        let (dir, state) = test_state("secret");
        let folder = state.db.add_folder(r"C:\cases", "").unwrap();
        state
            .db
            .upsert_file(folder.id, r"C:\cases\old.txt", "txt", 1, 1_600_000_000, "h")
            .unwrap();
        state
            .db
            .upsert_file(folder.id, r"C:\cases\new.txt", "txt", 1, 1_700_000_100, "h")
            .unwrap();
        let date = DateFilter {
            after_unix: Some(1_700_000_000),
            before_unix: Some(1_700_000_200),
        };
        let paths = dated_file_allowlist(state.db.as_ref(), date, Some(r"C:\cases"), None).unwrap();
        assert_eq!(paths, vec![r"C:\cases\new.txt".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_disabled_still_serves_loopback_health() {
        let dir = temp_dir();
        let backend = Arc::new(
            TantivyBackend::open(&dir.join("index"))
                .expect("open index")
                .backend,
        );
        let mail_backend = Arc::new(
            TantivyBackend::open_mail(&dir.join("mail"))
                .expect("open mail")
                .backend,
        );
        let db = Arc::new(Db::open(&dir.join("argos.db")).unwrap());
        let settings = Arc::new(RwLock::new(Settings::default()));
        let user_dict = Arc::new(RwLock::new(UserDictMatcher::from_words(
            Vec::<String>::new(),
        )));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port() as u32;
        drop(listener);

        let handle = RemoteServerHandle::new();
        handle.sync(
            false,
            port,
            "",
            backend,
            mail_backend,
            db,
            settings,
            user_dict,
        );

        let url = format!("http://127.0.0.1:{port}/health");
        let mut last_status = None;
        for _ in 0..40 {
            let url = url.clone();
            let result = tokio::task::spawn_blocking(move || reqwest::blocking::get(&url)).await;
            if let Ok(Ok(resp)) = result {
                last_status = Some(resp.status());
                if resp.status().is_success() {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        handle.stop();
        assert_eq!(
            last_status.map(|s| s.as_u16()),
            Some(200),
            "loopback /health should be 200 when LAN is off"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn lan_state(token: &str) -> (std::path::PathBuf, ServerState) {
        let (dir, mut state) = test_state(token);
        state.lan = true;
        (dir, state)
    }

    #[tokio::test]
    async fn disallowed_origin_is_403() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let resp = oneshot(
            app,
            Request::builder()
                .uri("/health")
                .header(header::ORIGIN, "https://evil.example")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn loopback_origin_and_missing_origin_are_allowed() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        for origin in [
            None,
            Some("http://localhost:1420"),
            Some("http://127.0.0.1:17890"),
            Some("http://[::1]:17890"),
            Some("tauri://localhost"),
            Some("http://tauri.localhost"),
            Some("https://tauri.localhost"),
        ] {
            let mut builder = Request::builder().uri("/health");
            if let Some(origin) = origin {
                builder = builder.header(header::ORIGIN, origin);
            }
            let resp = oneshot(
                app.clone(),
                builder.body(Body::empty()).unwrap(),
                loopback_info(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK, "{origin:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn loopback_bind_rejects_non_loopback_host() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let resp = oneshot(
            app,
            Request::builder()
                .uri("/health")
                .header(header::HOST, "evil.example.com")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn loopback_host_values_are_allowed() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        for host in [
            "localhost",
            "localhost:17890",
            "127.0.0.1:17890",
            "[::1]:17890",
        ] {
            let resp = oneshot(
                app.clone(),
                Request::builder()
                    .uri("/health")
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap(),
                loopback_info(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK, "{host}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_bind_allows_ip_literal_and_local_hosts() {
        let (dir, state) = lan_state("secret");
        let app = router(state);
        for host in [
            "192.168.1.10:17890",
            "100.64.0.10:17890",
            "[fd00::10]:17890",
            "argos-host",
            "argos-host.local:17890",
            "localhost:17890",
        ] {
            let resp = oneshot(
                app.clone(),
                Request::builder()
                    .uri("/health")
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap(),
                lan_info(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK, "{host}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_bind_rejects_external_hostname() {
        let (dir, state) = lan_state("secret");
        let app = router(state);
        let resp = oneshot(
            app,
            Request::builder()
                .uri("/health")
                .header(header::HOST, "evil.example.com")
                .body(Body::empty())
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_request_without_origin_still_requires_bearer() {
        let (dir, state) = lan_state("secret");
        let app = router(state);
        let body = serde_json::json!({ "query": "契約", "limit": 5 });
        let denied = oneshot(
            app.clone(),
            Request::builder()
                .method("POST")
                .uri("/search")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::HOST, "192.168.1.10:17890")
                .body(Body::from(body.to_string()))
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

        let allowed = oneshot(
            app,
            Request::builder()
                .method("POST")
                .uri("/search")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::HOST, "192.168.1.10:17890")
                .header(header::AUTHORIZATION, "Bearer secret")
                .body(Body::from(body.to_string()))
                .unwrap(),
            lan_info(),
        )
        .await;
        assert_eq!(allowed.status(), StatusCode::OK);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lan_loopback_connection_rejects_non_loopback_host() {
        let (dir, state) = lan_state("secret");
        let app = router(state);
        for host in [
            "evil.example.com",
            "argos-host.local",
            "argos-host",
            "192.168.1.10:17890",
            "0.0.0.0:17890",
        ] {
            let resp = oneshot(
                app.clone(),
                Request::builder()
                    .uri("/scopes")
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap(),
                loopback_info(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{host}");
        }

        let allowed = oneshot(
            app.clone(),
            Request::builder()
                .uri("/scopes")
                .header(header::HOST, "127.0.0.1:17890")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(allowed.status(), StatusCode::OK);

        let calendar = oneshot(
            app,
            Request::builder()
                .uri("/calendar")
                .header(header::HOST, "printer.local")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(calendar.status(), StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn untrusted_origin_shapes_are_403() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        for origin in [
            "htmlpreview://localhost",
            "evil://localhost",
            "file://localhost",
            "javascript://localhost",
            "http://evil.example@localhost",
            "http://localhost/evil?x=1",
            "localhost",
            "http://tauri.localhost:9999",
            "tauri://localhost:80",
            "http://localhost:99999",
            "http://localhost:abc",
        ] {
            let resp = oneshot(
                app.clone(),
                Request::builder()
                    .uri("/health")
                    .header(header::ORIGIN, origin)
                    .body(Body::empty())
                    .unwrap(),
                loopback_info(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{origin}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn duplicate_origin_or_host_headers_are_403() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let dup_origin = oneshot(
            app.clone(),
            Request::builder()
                .uri("/health")
                .header(header::ORIGIN, "http://localhost")
                .header(header::ORIGIN, "https://evil.example")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(dup_origin.status(), StatusCode::FORBIDDEN);

        let dup_host = oneshot(
            app,
            Request::builder()
                .uri("/health")
                .header(header::HOST, "localhost")
                .header(header::HOST, "evil.example.com")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(dup_host.status(), StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn malformed_host_headers_are_403() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        for host in [
            "localhost?x=1",
            "localhost#x",
            "localhost:99999",
            "localhost:abc",
            "evil.example@localhost",
        ] {
            let resp = oneshot(
                app.clone(),
                Request::builder()
                    .uri("/health")
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap(),
                loopback_info(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{host}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn disallowed_preflight_is_403() {
        let (dir, state) = test_state("secret");
        let app = router(state);
        let bad_origin = oneshot(
            app.clone(),
            Request::builder()
                .method("OPTIONS")
                .uri("/search")
                .header(header::ORIGIN, "https://evil.example")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

        let bad_host = oneshot(
            app.clone(),
            Request::builder()
                .method("OPTIONS")
                .uri("/search")
                .header(header::ORIGIN, "http://localhost")
                .header(header::HOST, "evil.example.com")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert_eq!(bad_host.status(), StatusCode::FORBIDDEN);

        let allowed = oneshot(
            app,
            Request::builder()
                .method("OPTIONS")
                .uri("/search")
                .header(header::ORIGIN, "http://localhost")
                .header(header::HOST, "localhost:17890")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap(),
            loopback_info(),
        )
        .await;
        assert!(
            allowed.status().is_success(),
            "allowed preflight status {}",
            allowed.status()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
