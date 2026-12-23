use std::time::Duration;

use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};

use crate::db::Settings;

use super::{
    filter_hits_by_exts, filter_hits_by_path_prefix, PreviewFile, SearchBackend, SearchHit,
    SearchOpts,
};

#[derive(Serialize)]
struct SearchRequest<'a> {
    query: &'a str,
    limit: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    path_prefix: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exts: Option<&'a [String]>,
}

#[derive(Serialize)]
struct PathMatchesRequest<'a> {
    query: &'a str,
    path: &'a str,
    limit: usize,
}

#[derive(Serialize)]
struct PreviewFileRequest<'a> {
    query: &'a str,
    path: &'a str,
}

/// Returned when the host has no `POST /preview_file` (v1.46.x and older).
pub const REMOTE_PREVIEW_FILE_UNSUPPORTED: &str =
    "REMOTE_PREVIEW_UNSUPPORTED:ホストを更新するとファイル全体のプレビューが使えます";

/// Host or network failure while loading a remote file preview.
pub const REMOTE_PREVIEW_FILE_FAILED: &str = "REMOTE_PREVIEW_FAILED:";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResponse {
    hits: Vec<SearchHit>,
    #[serde(default)]
    unit_retrieval: bool,
    #[serde(default)]
    date_applied: bool,
}

/// Chat retrieval against a host. Popup search does not use this.
#[derive(Debug)]
pub struct RemoteChatSearch {
    pub hits: Vec<SearchHit>,
    pub unit_retrieval: bool,
    pub date_applied: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatSearchRequest<'a> {
    query: &'a str,
    limit: usize,
    #[serde(skip_serializing_if = "slice_is_empty")]
    path_prefixes: &'a [String],
    precision: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    per_file_units: Option<usize>,
    path_boost: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exts: Option<&'a [String]>,
}

fn slice_is_empty(prefixes: &[String]) -> bool {
    prefixes.is_empty()
}

#[derive(Serialize)]
struct PreviewRequest<'a> {
    id: &'a str,
}

#[derive(Deserialize)]
struct PreviewResponse {
    hit: Option<SearchHit>,
}

#[derive(Deserialize)]
struct HealthResponse {
    ok: bool,
    #[allow(dead_code)]
    name: Option<String>,
}

pub struct RemoteArgosBackend {
    base_url: String,
    token: String,
    client: Client,
}

impl RemoteArgosBackend {
    pub fn from_settings(settings: &Settings) -> Result<Self, String> {
        let base = settings.remote_url.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            return Err("ホスト URL が未設定です".into());
        }
        if settings.remote_token.trim().is_empty() {
            return Err("接続トークンが未設定です".into());
        }
        let timeout = Duration::from_millis(settings.remote_timeout_ms.max(500) as u64);
        let client = Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            base_url: base,
            token: settings.remote_token.trim().to_string(),
            client,
        })
    }

    pub fn test_connection(settings: &Settings) -> Result<String, String> {
        let backend = Self::from_settings(settings)?;
        let url = format!("{}/health", backend.base_url);
        let resp = backend
            .client
            .get(&url)
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", backend.token),
            )
            .send()
            .map_err(|e| format!("接続失敗: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("接続失敗: HTTP {}", resp.status()));
        }
        let body: HealthResponse = resp
            .json()
            .map_err(|e| format!("応答の解析に失敗: {e}"))?;
        if !body.ok {
            return Err("ヘルスチェックが失敗しました".into());
        }
        Ok(format!("{} に接続できました", backend.base_url))
    }

    fn auth_header(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// Matching units for one remote file (host `/path_matches`).
    pub fn path_matches(
        &self,
        query: &str,
        path: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, String> {
        let path = path.trim();
        if path.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/path_matches", self.base_url);
        let limit = limit.clamp(1, 50);
        let resp = self
            .client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .json(&PathMatchesRequest {
                query,
                path,
                limit,
            })
            .send()
            .map_err(|e| format!("リモート段落の取得に失敗: {e}"))?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err("リモート認証に失敗しました（トークンを確認）".into());
        }
        if resp.status() == reqwest::StatusCode::NOT_FOUND
            || resp.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED
        {
            return Err(
                "ホストを同じバージョンに更新してください（段落の追加取得に未対応）".into(),
            );
        }
        if !resp.status().is_success() {
            return Err(format!(
                "リモート段落の取得に失敗: HTTP {}",
                resp.status()
            ));
        }
        let body: SearchResponse = resp
            .json()
            .map_err(|e| format!("リモート段落の解析に失敗: {e}"))?;
        let want = crate::pathutil::simplify_windows_path(path);
        let mut hits = body.hits;
        hits.retain(|h| {
            crate::pathutil::simplify_windows_path(&h.path).eq_ignore_ascii_case(&want)
        });
        for hit in &mut hits {
            hit.source = "remote".into();
        }
        hits.truncate(limit);
        Ok(hits)
    }

    /// Indexed units for one remote file (host `POST /preview_file`).
    pub fn preview_file(&self, query: &str, path: &str) -> Result<PreviewFile, String> {
        let path = path.trim();
        if path.is_empty() {
            return Ok(PreviewFile {
                units: Vec::new(),
                excerpt: false,
                match_ids: Vec::new(),
            });
        }
        let url = format!("{}/preview_file", self.base_url);
        let resp = self
            .client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .json(&PreviewFileRequest { query, path })
            .send()
            .map_err(|e| format!("{REMOTE_PREVIEW_FILE_FAILED}{e}"))?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err("リモート認証に失敗しました（トークンを確認）".into());
        }
        if resp.status() == reqwest::StatusCode::NOT_FOUND
            || resp.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED
        {
            return Err(REMOTE_PREVIEW_FILE_UNSUPPORTED.into());
        }
        if !resp.status().is_success() {
            return Err(format!(
                "{REMOTE_PREVIEW_FILE_FAILED}HTTP {}",
                resp.status()
            ));
        }
        let mut body: PreviewFile = resp
            .json()
            .map_err(|e| format!("{REMOTE_PREVIEW_FILE_FAILED}{e}"))?;
        let want = crate::pathutil::simplify_windows_path(path);
        body.units
            .retain(|h| crate::pathutil::simplify_windows_path(&h.path).eq_ignore_ascii_case(&want));
        for unit in &mut body.units {
            unit.source = "remote".into();
        }
        Ok(body)
    }

    fn post_search(&self, body: &impl Serialize) -> Result<SearchResponse, String> {
        let url = format!("{}/search", self.base_url);
        let resp = self
            .client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .json(body)
            .send()
            .map_err(|e| format!("リモート検索に失敗: {e}"))?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err("リモート認証に失敗しました（トークンを確認）".into());
        }
        if !resp.status().is_success() {
            return Err(format!("リモート検索に失敗: HTTP {}", resp.status()));
        }
        resp.json()
            .map_err(|e| format!("リモート検索結果の解析に失敗: {e}"))
    }

    /// Paragraph search for chat. `limit` is the maximum number of units to keep.
    /// The query should already include this PC's user-dictionary quoting.
    pub fn search_chat(
        &self,
        query: &str,
        limit: usize,
        prefixes: &[String],
        opts: SearchOpts,
        after: Option<&str>,
        before: Option<&str>,
        exts: Option<&[String]>,
    ) -> Result<RemoteChatSearch, String> {
        let limit = limit.clamp(1, 50);
        let after = after.map(str::trim).filter(|s| !s.is_empty());
        let before = before.map(str::trim).filter(|s| !s.is_empty());
        let ext_list = exts.filter(|e| !e.is_empty());
        let request_limit = if prefixes.is_empty() && ext_list.is_none() {
            limit
        } else {
            (limit * 4).clamp(limit, 50)
        };
        let body = self.post_search(&ChatSearchRequest {
            query,
            limit: request_limit,
            path_prefixes: prefixes,
            precision: opts.precision,
            per_file_units: opts.per_file_units,
            path_boost: opts.path_boost,
            after,
            before,
            exts: ext_list,
        })?;
        let mut hits = body.hits;
        for hit in &mut hits {
            hit.source = "remote".into();
        }
        hits = filter_hits_by_prefixes(hits, prefixes);
        hits = filter_hits_by_exts(hits, ext_list);
        hits.truncate(limit);
        Ok(RemoteChatSearch {
            hits,
            unit_retrieval: body.unit_retrieval,
            date_applied: body.date_applied,
        })
    }
}

fn filter_hits_by_prefixes(hits: Vec<SearchHit>, prefixes: &[String]) -> Vec<SearchHit> {
    let prefs: Vec<&str> = prefixes
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if prefs.is_empty() {
        return hits;
    }
    hits.into_iter()
        .filter(|h| {
            prefs.iter()
                .any(|p| crate::pathutil::path_starts_with(&h.path, p))
        })
        .collect()
}

impl SearchBackend for RemoteArgosBackend {
    fn search(
        &self,
        query: &str,
        limit: usize,
        path_prefix: Option<&str>,
        exts: Option<&[String]>,
        _pos_filter_enabled: bool,
    ) -> Result<Vec<SearchHit>, String> {
        let scope = path_prefix.map(str::trim).filter(|s| !s.is_empty());
        let ext_list = exts.filter(|e| !e.is_empty());
        // Ask remote for more when scoping; older servers ignore filters so we post-filter.
        let request_limit = if scope.is_some() || ext_list.is_some() {
            (limit * 4).max(limit)
        } else {
            limit
        };
        let body = self.post_search(&SearchRequest {
            query,
            limit: request_limit,
            path_prefix: scope,
            exts: ext_list,
        })?;
        let mut hits = body.hits;
        for hit in &mut hits {
            hit.source = "remote".into();
        }
        // Always post-filter: covers old remotes that ignore path_prefix / exts.
        let mut hits = filter_hits_by_path_prefix(hits, scope);
        hits = filter_hits_by_exts(hits, ext_list);
        hits.truncate(limit);
        Ok(hits)
    }

    fn preview(&self, hit_id: &str) -> Result<Option<SearchHit>, String> {
        let url = format!("{}/preview", self.base_url);
        let resp = self
            .client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .json(&PreviewRequest { id: hit_id })
            .send()
            .map_err(|e| format!("リモートプレビューに失敗: {e}"))?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err("リモート認証に失敗しました（トークンを確認）".into());
        }
        if !resp.status().is_success() {
            return Err(format!("リモートプレビューに失敗: HTTP {}", resp.status()));
        }
        let body: PreviewResponse = resp
            .json()
            .map_err(|e| format!("リモートプレビューの解析に失敗: {e}"))?;
        let mut hit = body.hit;
        if let Some(ref mut h) = hit {
            h.source = "remote".into();
        }
        Ok(hit)
    }
}

/// Merge local and remote results: alternate by rank within each source, then trim to limit.
pub fn hybrid_search(
    local: &dyn SearchBackend,
    remote: &RemoteArgosBackend,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    pos_filter_enabled: bool,
) -> Result<Vec<SearchHit>, String> {
    let (local_res, remote_res) = std::thread::scope(|scope| {
        let local_handle =
            scope.spawn(|| local.search(query, limit, path_prefix, exts, pos_filter_enabled));
        let remote_handle =
            scope.spawn(|| remote.search(query, limit, path_prefix, exts, pos_filter_enabled));
        (local_handle.join(), remote_handle.join())
    });

    let local_res = local_res.map_err(|_| "ローカル検索スレッドが失敗しました".to_string())?;
    let remote_res = remote_res.map_err(|_| "リモート検索スレッドが失敗しました".to_string())?;

    let (local_hits, local_err) = match local_res {
        Ok(h) => (h, None),
        Err(e) => {
            eprintln!("argos: hybrid local search failed: {e}");
            (Vec::new(), Some(e))
        }
    };
    let (remote_hits, remote_err) = match remote_res {
        Ok(h) => (h, None),
        Err(e) => {
            eprintln!("argos: hybrid remote search failed: {e}");
            (Vec::new(), Some(e))
        }
    };

    if local_hits.is_empty() && remote_hits.is_empty() {
        // Only fail hard when *both* sides error. A successful empty local result
        // plus an unreachable remote must still open the popup (empty query case).
        if let (Some(le), Some(re)) = (&local_err, &remote_err) {
            return Err(format!("ローカル・リモートとも失敗: {le} / {re}"));
        }
        return Ok(Vec::new());
    }

    let mut out = Vec::with_capacity(local_hits.len() + remote_hits.len());
    out.extend(local_hits);
    out.extend(remote_hits);
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(limit);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::ChatSearchRequest;

    #[test]
    fn chat_search_request_sends_precision_units_and_dates() {
        let prefixes = vec![r"C:\cases".to_string()];
        let body = ChatSearchRequest {
            query: "解雇 有効性",
            limit: 4,
            path_prefixes: &prefixes,
            precision: true,
            per_file_units: Some(3),
            path_boost: true,
            after: Some("2026-01-01"),
            before: Some("2026-01-31"),
            exts: None,
        };
        let v = serde_json::to_value(&body).unwrap();
        assert_eq!(v["precision"], true);
        assert_eq!(v["perFileUnits"], 3);
        assert_eq!(v["pathBoost"], true);
        assert_eq!(v["after"], "2026-01-01");
        assert_eq!(v["before"], "2026-01-31");
        assert_eq!(v["pathPrefixes"][0], r"C:\cases");
    }
}
