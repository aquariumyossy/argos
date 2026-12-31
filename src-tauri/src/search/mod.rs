use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

pub mod date;
pub mod history;
pub mod legal_ref;
pub mod morph;
pub mod remote_backend;
pub mod remote_share;
pub mod scopes;
pub mod tantivy_backend;

pub use date::{format_unix_ymd, parse_date_range, today_ymd, DateFilter};
pub use history::{extract_search_terms, suggest_from_history, SearchTermSuggestion};
pub use morph::{apply_user_dictionary, is_noise_highlight_term, MorphAnalyzer, UserDictMatcher};
pub use remote_backend::{hybrid_search, RemoteArgosBackend};
pub use remote_share::{filter_hits_by_share, path_is_remotely_shared, RemoteShareSnapshot};
pub use scopes::{
    assemble_search_scopes, collect_search_scopes, ScopeListOpts, SearchScopeRow,
    SearchScopesResult,
};
pub use tantivy_backend::{
    begin_match_count, match_counting, note_count_omitted, note_match_hits_owned, note_match_paths,
    note_match_search, parse_query_syntax, set_count_skip_chatwork_files, set_match_count_enabled,
    set_match_path_gate, take_match_count, MatchCountAcc, MatchPathGate, TantivyBackend,
};

use crate::db::{Db, Settings};
use crate::pathutil;

/// Max paths fetched from SQLite for a date/from allowlist.
const SQL_PATH_CAP: usize = 10_000;

/// Candidate paths fetched for one date or sender filter.
pub const SEARCH_SQL_PATH_CAP: usize = SQL_PATH_CAP;

/// Normalized search hit shared by all backends (Tantivy / remote Argos).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub snippet: String,
    pub path: String,
    pub page: Option<u32>,
    pub chunk_id: Option<u32>,
    pub score: f32,
    pub source: String,
    pub preview_text: String,
    /// Morphological / matched terms to highlight in UI.
    pub highlight_terms: Vec<String>,
    /// Number of matching paragraph units in this file (list aggregation).
    #[serde(default)]
    pub match_count: u32,
    /// Nested matching paragraphs (top N for list UI). Empty when unknown/compat.
    #[serde(default)]
    pub paragraphs: Vec<ParagraphHit>,
    /// Best-effort unit label for the primary (best) paragraph.
    #[serde(default)]
    pub unit_label: String,
    /// Email sender display (empty for files).
    #[serde(default)]
    pub mail_from: String,
    /// Email date as unix seconds string (empty for files).
    #[serde(default)]
    pub mail_date: String,
    /// Outlook ConversationID (empty when unknown / files).
    #[serde(default)]
    pub mail_conversation_id: String,
    /// Outlook folder display name.
    #[serde(default)]
    pub mail_folder: String,
    /// `file` | `email` (empty treated as file for older hits).
    #[serde(default)]
    pub doc_kind: String,
}

/// One matching paragraph nested under a file hit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParagraphHit {
    pub id: String,
    pub label: String,
    pub snippet: String,
    pub score: f32,
    pub page: Option<u32>,
}

/// Thread and popup scope that means "the other PC's shared files only".
/// Not a filesystem path. Strip it before sending `path_prefixes` to the host.
pub const REMOTE_ONLY_SCOPE: &str = "source:remote";

pub fn is_remote_only_scope(path: &str) -> bool {
    path.trim() == REMOTE_ONLY_SCOPE
}

/// Retrieval tuning that differs between the popup and the LLM tool.
///
/// The popup searches a sentence the user selected and wants recall: one matching noun
/// is a useful hit. The LLM tool asks a question and wants precision, and it needs
/// paragraph-level results because a statute file holds hundreds of articles.
#[derive(Debug, Clone, Copy, Default)]
pub struct SearchOpts {
    /// Require a share of the query's search units to match, and drop question boilerplate.
    pub precision: bool,
    /// `Some(n)`: return units directly, at most `n` per file. `None`: one best unit per file.
    pub per_file_units: Option<usize>,
    /// Score a hit up when its parent folders carry a query unit. Directory names are the
    /// one signal the query side cannot supply: two cases match `解除 通知` equally well,
    /// and only the folder says which case is meant. Off for the popup, whose ranking is
    /// covered by existing tests.
    pub path_boost: bool,
}

impl SearchOpts {
    /// Settings used by the chat tool.
    pub fn for_llm(per_file_units: usize) -> Self {
        Self {
            precision: true,
            per_file_units: Some(per_file_units.max(1)),
            path_boost: true,
        }
    }
}

/// Optional hard filters that sit beside [`SearchOpts`] (which stays `Copy`).
#[derive(Debug, Clone, Default)]
pub struct SearchFilter {
    pub date: DateFilter,
    pub mail_from: Option<String>,
    pub sort_date: bool,
    /// Outlook paths for mail-index date/sender filters (`None` = unconstrained for Outlook).
    pub outlook_mail_paths: Option<Vec<String>>,
    /// Chatwork paths for mail-index date/sender filters (`None` = unconstrained for Chatwork).
    pub chatwork_mail_paths: Option<Vec<String>>,
    pub file_paths: Option<Vec<String>>,
    /// A date or sender allowlist was cut at the SQL path cap, so a match count
    /// for this filter would not be exact.
    pub allowlist_truncated: bool,
}

impl SearchFilter {
    pub fn mail_paths_union(&self) -> Option<Vec<String>> {
        match (&self.outlook_mail_paths, &self.chatwork_mail_paths) {
            (None, None) => None,
            (Some(a), None) => Some(a.clone()),
            (None, Some(b)) => Some(b.clone()),
            (Some(a), Some(b)) => {
                let mut v = a.clone();
                v.extend(b.iter().cloned());
                Some(v)
            }
        }
    }

    fn mail_index_constrained_empty(&self, settings: &Settings) -> bool {
        if !self.is_constrained() {
            return false;
        }
        let outlook_ok = !settings.mail_enabled
            || self
                .outlook_mail_paths
                .as_ref()
                .is_some_and(|p| !p.is_empty());
        let chatwork_ok = !settings.chatwork_enabled
            || self
                .chatwork_mail_paths
                .as_ref()
                .is_some_and(|p| !p.is_empty());
        !(outlook_ok || chatwork_ok)
    }
    pub fn skip_files(&self) -> bool {
        self.mail_from
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
    }

    pub fn skip_remote(&self) -> bool {
        self.date.is_active() || self.skip_files()
    }

    pub fn is_constrained(&self) -> bool {
        self.date.is_active() || self.skip_files()
    }
}

/// Resolve SQLite path allowlists for a date / sender filter.
pub fn build_search_filter(
    db: &Db,
    date: DateFilter,
    mail_from: Option<&str>,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    sort_date: bool,
) -> Result<SearchFilter, String> {
    let from = mail_from.map(str::trim).filter(|s| !s.is_empty());
    let prefix = path_prefix.map(str::trim).filter(|s| !s.is_empty());
    let skip_files = from.is_some();
    let need_paths = date.is_active() || from.is_some();
    if !need_paths {
        return Ok(SearchFilter {
            date,
            mail_from: from.map(|s| s.to_string()),
            sort_date,
            outlook_mail_paths: None,
            chatwork_mail_paths: None,
            file_paths: None,
            allowlist_truncated: false,
        });
    }

    let mail_folder = prefix.and_then(|p| p.strip_prefix("mailfolder:"));
    let fs_prefix = prefix.filter(|p| !p.starts_with("mailfolder:"));

    let mut allowlist_truncated = false;
    let (outlook_mail_paths, chatwork_mail_paths) =
        if skip_files || mail_folder.is_some() || fs_prefix.is_none() {
            let outlook = db
                .list_indexed_email_paths_in_range(
                    date.after_unix,
                    date.before_unix,
                    from,
                    mail_folder,
                    SQL_PATH_CAP,
                )
                .map_err(|e| e.to_string())?;
            if outlook.len() >= SQL_PATH_CAP {
                let total = db
                    .count_indexed_email_paths_in_range(
                        date.after_unix,
                        date.before_unix,
                        from,
                        mail_folder,
                    )
                    .map_err(|e| e.to_string())?;
                allowlist_truncated |= total > SQL_PATH_CAP as i64;
            }
            let chatwork = db
                .list_indexed_chatwork_paths_in_range(
                    date.after_unix,
                    date.before_unix,
                    from,
                    mail_folder,
                    SQL_PATH_CAP,
                )
                .map_err(|e| e.to_string())?;
            if chatwork.len() >= SQL_PATH_CAP {
                let total = db
                    .count_indexed_chatwork_paths_in_range(
                        date.after_unix,
                        date.before_unix,
                        from,
                        mail_folder,
                    )
                    .map_err(|e| e.to_string())?;
                allowlist_truncated |= total > SQL_PATH_CAP as i64;
            }
            (Some(outlook), Some(chatwork))
        } else {
            // Filesystem folder scope: mail index is not queried.
            (Some(Vec::new()), Some(Vec::new()))
        };

    let file_paths = if skip_files || mail_folder.is_some() {
        Some(Vec::new())
    } else if date.is_active() {
        let mut paths = db
            .list_ok_file_paths_in_range(date.after_unix, date.before_unix, SQL_PATH_CAP)
            .map_err(|e| e.to_string())?;
        if paths.len() >= SQL_PATH_CAP {
            let total = db
                .count_ok_file_paths_in_range(date.after_unix, date.before_unix)
                .map_err(|e| e.to_string())?;
            allowlist_truncated |= total > SQL_PATH_CAP as i64;
        }
        if let Some(p) = fs_prefix {
            paths.retain(|path| pathutil::path_starts_with(path, p));
        }
        if let Some(list) = exts.filter(|e| !e.is_empty()) {
            paths.retain(|path| {
                let ext = path_extension(path);
                list.iter().any(|e| e == &ext)
            });
        }
        Some(paths)
    } else {
        None
    };

    Ok(SearchFilter {
        date,
        mail_from: from.map(|s| s.to_string()),
        sort_date,
        outlook_mail_paths,
        chatwork_mail_paths,
        file_paths,
        allowlist_truncated,
    })
}

/// Narrow an existing filter to a preferred folder, for the scoped half of a folder-biased
/// search.
///
/// A path allowlist reaches the retrieval query as a `Must` clause of exact paths. That
/// matters when a date filter already produced an allowlist: intersecting it keeps the
/// date window inside the folder. Folder scope itself is a path-prefix clause on the
/// retrieval query (see `path_prefix_query`), so a document outside the global top-N
/// is still found. This returns the filter unchanged when the folder holds more files
/// than [`tantivy_backend::PATH_OR_CAP`]; the prefix clause covers that case.
pub fn narrow_filter_to_prefix(
    db: &Db,
    base: &SearchFilter,
    prefix: &str,
) -> Result<SearchFilter, String> {
    let prefix = prefix.trim();
    let mut out = base.clone();
    if prefix.is_empty() || prefix.starts_with("mailfolder:") || base.skip_files() {
        return Ok(out);
    }
    match base.file_paths.as_ref() {
        // A date filter already produced an allowlist. Intersect it: two path `Must`
        // clauses in one query would require a path to equal two different values.
        Some(list) => {
            out.file_paths = Some(
                list.iter()
                    .filter(|p| pathutil::path_starts_with(p, prefix))
                    .cloned()
                    .collect(),
            );
        }
        None => {
            let paths = db
                .list_ok_file_paths_under_prefix(prefix, tantivy_backend::PATH_OR_CAP + 1)
                .map_err(|e| e.to_string())?;
            if paths.len() <= tantivy_backend::PATH_OR_CAP {
                out.file_paths = Some(paths);
            }
        }
    }
    Ok(out)
}

pub trait SearchBackend: Send + Sync {
    fn search(
        &self,
        query: &str,
        limit: usize,
        path_prefix: Option<&str>,
        exts: Option<&[String]>,
        pos_filter_enabled: bool,
    ) -> Result<Vec<SearchHit>, String>;

    /// Backends that cannot honour `opts` fall back to the default retrieval.
    fn search_opts(
        &self,
        query: &str,
        limit: usize,
        path_prefix: Option<&str>,
        exts: Option<&[String]>,
        pos_filter_enabled: bool,
        opts: SearchOpts,
    ) -> Result<Vec<SearchHit>, String> {
        let _ = opts;
        self.search(query, limit, path_prefix, exts, pos_filter_enabled)
    }

    fn preview(&self, hit_id: &str) -> Result<Option<SearchHit>, String>;
}

/// Keep hits whose path is under `path_prefix` (Windows-aware). Empty/None = no filter.
/// Outlook virtual paths are never matched by filesystem prefixes.
pub fn filter_hits_by_path_prefix(
    hits: Vec<SearchHit>,
    path_prefix: Option<&str>,
) -> Vec<SearchHit> {
    let Some(prefix) = path_prefix.map(str::trim).filter(|s| !s.is_empty()) else {
        return hits;
    };
    // Mail-folder scope uses a special prefix.
    if let Some(folder) = prefix.strip_prefix("mailfolder:") {
        let folder = folder.trim();
        return hits
            .into_iter()
            .filter(|h| h.doc_kind == "email" && h.mail_folder.eq_ignore_ascii_case(folder))
            .collect();
    }
    hits.into_iter()
        .filter(|h| {
            if crate::chatwork::uses_mail_index(&h.path) {
                return false;
            }
            pathutil::path_starts_with(&h.path, prefix)
        })
        .collect()
}

/// Drop email documents (for LAN remote responses).
pub fn filter_out_email_hits(hits: Vec<SearchHit>) -> Vec<SearchHit> {
    hits.into_iter()
        .filter(|h| h.doc_kind != "email" && !crate::chatwork::uses_mail_index(&h.path))
        .collect()
}

/// Drop shared mail-index hits that the current settings should not expose.
pub fn filter_shared_mail_index_hits(hits: Vec<SearchHit>, settings: &Settings) -> Vec<SearchHit> {
    hits.into_iter()
        .filter(|h| {
            if crate::mail::is_outlook_path(&h.path) {
                return settings.mail_enabled;
            }
            if crate::chatwork::is_chatwork_path(&h.path) {
                if !settings.chatwork_enabled {
                    return false;
                }
                if !settings.chatwork_index_attachments
                    && crate::chatwork::is_chatwork_file_path(&h.path)
                {
                    return false;
                }
            }
            true
        })
        .collect()
}

/// Collapse email hits that share a conversation id, keeping the newest by mail_date.
pub fn collapse_email_threads(hits: Vec<SearchHit>) -> Vec<SearchHit> {
    let mut out: Vec<SearchHit> = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for hit in hits {
        if hit.doc_kind != "email"
            || hit.mail_conversation_id.is_empty()
            || crate::chatwork::is_chatwork_path(&hit.path)
        {
            out.push(hit);
            continue;
        }
        let key = hit.mail_conversation_id.clone();
        if let Some(&idx) = seen.get(&key) {
            let old_date: i64 = out[idx].mail_date.parse().unwrap_or(0);
            let new_date: i64 = hit.mail_date.parse().unwrap_or(0);
            let same_path = hit.path == out[idx].path;
            // Same-date units of one email arrive best-first. Keep the higher score.
            let replace =
                new_date > old_date || (new_date == old_date && hit.score > out[idx].score);
            // Each unit already carries that email's match_count. Sum only across emails.
            let match_count = if same_path {
                out[idx].match_count.max(hit.match_count)
            } else if replace {
                out[idx].match_count.saturating_add(hit.match_count.max(1))
            } else {
                out[idx].match_count.saturating_add(1)
            };
            if replace {
                let mut merged = hit;
                merged.match_count = match_count;
                out[idx] = merged;
            } else {
                out[idx].match_count = match_count;
            }
        } else {
            seen.insert(key, out.len());
            out.push(hit);
        }
    }
    out
}

/// Extension from a file path (lowercase, no leading dot). Empty if none.
pub fn path_extension(path: &str) -> String {
    let base = path.replace('\\', "/");
    let file = base.rsplit('/').next().unwrap_or("");
    let Some(i) = file.rfind('.') else {
        return String::new();
    };
    if i == 0 || i + 1 >= file.len() {
        return String::new();
    }
    file[i + 1..].to_lowercase()
}

/// Keep hits whose path extension is in `exts` (lowercase). Empty/None = no filter.
pub fn filter_hits_by_exts(hits: Vec<SearchHit>, exts: Option<&[String]>) -> Vec<SearchHit> {
    let Some(list) = exts.filter(|e| !e.is_empty()) else {
        return hits;
    };
    hits.into_iter()
        .filter(|h| {
            let ext = path_extension(&h.path);
            list.iter().any(|e| e == &ext)
        })
        .collect()
}

/// Trim, strip leading dots, lowercase, drop empties. None if nothing left.
pub fn normalize_exts(exts: Option<Vec<String>>) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for raw in exts.unwrap_or_default() {
        let e = raw.trim().trim_start_matches('.').to_lowercase();
        if e.is_empty() {
            continue;
        }
        if !out.iter().any(|x| x == &e) {
            out.push(e);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Apply client user-dictionary quoting, then route by `search_mode`.
///
/// Dictionary rewrite runs on the client so remote hosts receive `"phrase"` syntax
/// without needing the client's word list. POS filtering uses each side's local index
/// tokenizer (host settings for remote hits).
///
/// When `mail` is provided and mail indexing is enabled, local/hybrid searches may
/// also query the dedicated mail index (never exposed on remote-only mode).
pub fn run_search(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    statute: Option<&TantivyBackend>,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    user_dict: &UserDictMatcher,
) -> Result<Vec<SearchHit>, String> {
    run_search_with_opts(
        settings,
        local,
        mail,
        statute,
        query,
        limit,
        path_prefix,
        exts,
        user_dict,
        SearchOpts::default(),
        &SearchFilter::default(),
    )
}

/// `run_search` with retrieval tuning.
///
/// `opts` only reaches backends this process owns. Remote and hybrid file search keeps
/// the default retrieval, because mixing paragraph-level local hits with file-level
/// remote hits would make the merged ranking meaningless.
#[allow(clippy::too_many_arguments)]
pub fn run_search_with_opts(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    statute: Option<&TantivyBackend>,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    user_dict: &UserDictMatcher,
    opts: SearchOpts,
    filter: &SearchFilter,
) -> Result<Vec<SearchHit>, String> {
    let rewritten = apply_user_dictionary(query, user_dict);
    let pos_filter = settings.pos_filter_enabled;
    let local_only = filter.skip_remote()
        || path_prefix
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|p| p.starts_with("mailfolder:"));
    match settings.search_mode.as_str() {
        "remote" if !local_only => {
            let remote = RemoteArgosBackend::from_settings(settings)?;
            let mut hits = remote.search(&rewritten, limit, path_prefix, exts, pos_filter)?;
            if should_query_mail(settings, path_prefix, exts, filter) {
                if let Some(mail_be) = mail {
                    let mail_hits = search_mail(
                        settings,
                        mail_be,
                        &rewritten,
                        limit,
                        None,
                        pos_filter,
                        mail_opts(opts),
                        filter,
                    )?;
                    hits = merge_hits_by_score(hits, mail_hits, limit);
                }
            }
            Ok(hits)
        }
        "hybrid" if !local_only => {
            let remote = RemoteArgosBackend::from_settings(settings)?;
            let mut hits = hybrid_search(
                local,
                &remote,
                &rewritten,
                limit,
                path_prefix,
                exts,
                pos_filter,
            )?;
            if should_query_mail(settings, path_prefix, exts, filter) {
                if let Some(mail_be) = mail {
                    let mail_hits = search_mail(
                        settings,
                        mail_be,
                        &rewritten,
                        limit,
                        None,
                        pos_filter,
                        mail_opts(opts),
                        filter,
                    )?;
                    hits = merge_hits_by_score(hits, mail_hits, limit);
                }
            }
            hits = merge_builtin_statutes(
                hits,
                statute,
                &rewritten,
                limit,
                path_prefix,
                exts,
                pos_filter,
                opts,
                filter,
            )?;
            Ok(hits)
        }
        _ => search_local_with_mail(
            settings,
            local,
            mail,
            statute,
            &rewritten,
            limit,
            path_prefix,
            exts,
            pos_filter,
            opts,
            filter,
        ),
    }
}

/// One email is one unit, so paragraph-level fan-out only duplicates long messages.
fn mail_opts(opts: SearchOpts) -> SearchOpts {
    SearchOpts {
        per_file_units: None,
        ..opts
    }
}

fn should_query_mail(
    settings: &Settings,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    filter: &SearchFilter,
) -> bool {
    if !settings.mail_enabled && !settings.chatwork_enabled {
        return false;
    }
    if filter.mail_index_constrained_empty(settings) {
        return false;
    }
    if let Some(p) = path_prefix.map(str::trim).filter(|s| !s.is_empty()) {
        return p.starts_with("mailfolder:");
    }
    if filter.skip_files() {
        return true;
    }
    // Extension filters are file-oriented; skip mail when an ext filter is set.
    exts.map(|e| e.is_empty()).unwrap_or(true)
}

fn mail_index_scheme_prefixes(settings: &Settings) -> Vec<&'static str> {
    let mut schemes = Vec::with_capacity(2);
    if settings.mail_enabled {
        schemes.push(crate::mail::OUTLOOK_SCHEME);
    }
    if settings.chatwork_enabled {
        schemes.push(crate::chatwork::CHATWORK_SCHEME);
    }
    schemes
}

fn merge_mail_hits_truncated(mut hits: Vec<SearchHit>, limit: usize) -> Vec<SearchHit> {
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(limit);
    hits
}

fn search_mail(
    settings: &Settings,
    mail: &TantivyBackend,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    pos_filter: bool,
    opts: SearchOpts,
    filter: &SearchFilter,
) -> Result<Vec<SearchHit>, String> {
    let schemes = mail_index_scheme_prefixes(settings);
    if schemes.is_empty() {
        return Ok(Vec::new());
    }
    let fetch = limit.saturating_mul(8).max(limit).min(400);
    let unconstrained = filter.outlook_mail_paths.is_none() && filter.chatwork_mail_paths.is_none();
    let mut hits = if unconstrained {
        mail.search_filtered_schemes(
            query,
            fetch,
            path_prefix,
            None,
            pos_filter,
            opts,
            None,
            &schemes,
        )?
    } else {
        let mut merged = Vec::new();
        if settings.mail_enabled {
            if let Some(paths) = filter.outlook_mail_paths.as_deref() {
                if !paths.is_empty() {
                    merged.extend(mail.search_filtered_schemes(
                        query,
                        fetch,
                        path_prefix,
                        None,
                        pos_filter,
                        opts,
                        Some(paths),
                        &[crate::mail::OUTLOOK_SCHEME],
                    )?);
                }
            }
        }
        if settings.chatwork_enabled {
            if let Some(paths) = filter.chatwork_mail_paths.as_deref() {
                if !paths.is_empty() {
                    merged.extend(mail.search_filtered_schemes(
                        query,
                        fetch,
                        path_prefix,
                        None,
                        pos_filter,
                        opts,
                        Some(paths),
                        &[crate::chatwork::CHATWORK_SCHEME],
                    )?);
                }
            }
        }
        merged
    };
    hits = filter_shared_mail_index_hits(hits, settings);
    Ok(merge_mail_hits_truncated(hits, limit))
}

fn search_files(
    local: &TantivyBackend,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    pos_filter: bool,
    opts: SearchOpts,
    filter: &SearchFilter,
) -> Result<Vec<SearchHit>, String> {
    if filter.skip_files() {
        note_match_search(false);
        return Ok(Vec::new());
    }
    if let Some(paths) = filter.file_paths.as_ref() {
        if paths.is_empty() && filter.date.is_active() {
            note_match_search(false);
            return Ok(Vec::new());
        }
    }
    local.search_filtered(
        query,
        limit,
        path_prefix,
        exts,
        pos_filter,
        opts,
        filter.file_paths.as_deref(),
    )
}

#[allow(clippy::too_many_arguments)]
fn search_local_with_mail(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    statute: Option<&TantivyBackend>,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    pos_filter: bool,
    opts: SearchOpts,
    filter: &SearchFilter,
) -> Result<Vec<SearchHit>, String> {
    let prefix = path_prefix.map(str::trim).filter(|s| !s.is_empty());
    if let Some(p) = prefix {
        if p.starts_with("mailfolder:") {
            if !settings.mail_enabled && !settings.chatwork_enabled {
                return Ok(Vec::new());
            }
            let Some(mail_be) = mail else {
                return Ok(Vec::new());
            };
            return search_mail(
                settings,
                mail_be,
                query,
                limit,
                Some(p),
                pos_filter,
                mail_opts(opts),
                filter,
            );
        }
        if filter.skip_files() {
            // Filesystem folder scope does not apply to Outlook paths.
            if !should_query_mail(settings, None, exts, filter) {
                return Ok(Vec::new());
            }
            let Some(mail_be) = mail else {
                return Ok(Vec::new());
            };
            return search_mail(
                settings,
                mail_be,
                query,
                limit,
                None,
                pos_filter,
                mail_opts(opts),
                filter,
            );
        }
        return search_files(local, query, limit, Some(p), exts, pos_filter, opts, filter);
    }

    let file_hits = search_files(local, query, limit, None, exts, pos_filter, opts, filter)?;
    let file_hits = merge_builtin_statutes(
        file_hits, statute, query, limit, None, exts, pos_filter, opts, filter,
    )?;
    if !should_query_mail(settings, None, exts, filter) {
        return Ok(file_hits);
    }
    let Some(mail_be) = mail else {
        return Ok(file_hits);
    };
    let mail_hits = search_mail(
        settings,
        mail_be,
        query,
        limit,
        None,
        pos_filter,
        mail_opts(opts),
        filter,
    )?;
    Ok(merge_hits_by_score(file_hits, mail_hits, limit))
}

/// Built-in statute articles stay out of popup, folder, and remote search.
/// The statute database is only for `law_article`. A later option may turn this on.
pub fn include_builtin_statutes(
    _path_prefix: Option<&str>,
    _exts: Option<&[String]>,
    _filter: &SearchFilter,
) -> bool {
    false
}

fn merge_builtin_statutes(
    hits: Vec<SearchHit>,
    statute: Option<&TantivyBackend>,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    pos_filter: bool,
    opts: SearchOpts,
    filter: &SearchFilter,
) -> Result<Vec<SearchHit>, String> {
    let Some(index) = statute else {
        return Ok(hits);
    };
    if !include_builtin_statutes(path_prefix, exts, filter) {
        return Ok(hits);
    }
    let mut extra = index.search_opts(query, limit, None, None, pos_filter, opts)?;
    for hit in &mut extra {
        if hit.path.starts_with("statute:") {
            hit.doc_kind = "statute".into();
            hit.source = "statute".into();
        }
    }
    Ok(merge_hits_by_score(hits, extra, limit))
}

fn merge_hits_by_score(
    mut a: Vec<SearchHit>,
    mut b: Vec<SearchHit>,
    limit: usize,
) -> Vec<SearchHit> {
    a.append(&mut b);
    a.sort_by(|x, y| y.score.total_cmp(&x.score));
    a.truncate(limit);
    a
}

/// Local search with optional email thread collapse from settings.
pub fn run_search_with_mail_options(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    statute: Option<&TantivyBackend>,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    user_dict: &UserDictMatcher,
    filter: &SearchFilter,
) -> Result<Vec<SearchHit>, String> {
    run_search_with_mail_opts(
        settings,
        local,
        mail,
        statute,
        query,
        limit,
        path_prefix,
        exts,
        user_dict,
        SearchOpts::default(),
        filter,
    )
}

/// Retrieval for the chat tool: precision-first, paragraph-level.
#[allow(clippy::too_many_arguments)]
pub fn run_search_precise(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    statute: Option<&TantivyBackend>,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    user_dict: &UserDictMatcher,
    per_file_units: usize,
    filter: &SearchFilter,
) -> Result<Vec<SearchHit>, String> {
    run_search_with_mail_opts(
        settings,
        local,
        mail,
        statute,
        query,
        limit,
        path_prefix,
        exts,
        user_dict,
        SearchOpts::for_llm(per_file_units),
        filter,
    )
}

/// Cap on simultaneous folder prefixes (each prefix is a separate index search).
pub const MAX_SEARCH_PREFIXES: usize = 8;
const LOCAL_MULTI_UNITS_PER_FILE: usize = 3;

/// Local chat-like retrieval over one or more folder prefixes. Forces `search_mode=local`.
pub fn run_local_search_multi(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    statute: Option<&TantivyBackend>,
    query: &str,
    prefixes: &[String],
    limit: usize,
    exts: Option<&[String]>,
    user_dict: &UserDictMatcher,
) -> Result<Vec<SearchHit>, String> {
    let mut settings = settings.clone();
    settings.search_mode = "local".into();
    let collapsed: Vec<String> = crate::pathutil::collapse_path_prefixes(prefixes)
        .into_iter()
        .take(MAX_SEARCH_PREFIXES)
        .collect();
    let prefix_opts: Vec<Option<&str>> = if collapsed.is_empty() {
        vec![None]
    } else {
        collapsed.iter().map(|p| Some(p.as_str())).collect()
    };
    let unit_limit = (limit * LOCAL_MULTI_UNITS_PER_FILE).clamp(limit, 48);
    let mut all = Vec::new();
    for prefix in prefix_opts {
        all.extend(run_search_precise(
            &settings,
            local,
            mail,
            statute,
            query,
            unit_limit,
            prefix,
            exts,
            user_dict,
            LOCAL_MULTI_UNITS_PER_FILE,
            &SearchFilter::default(),
        )?);
    }
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut seen = HashSet::new();
    all.retain(|h| seen.insert(h.path.to_ascii_lowercase()));
    all.truncate(limit);
    Ok(all)
}

#[allow(clippy::too_many_arguments)]
pub fn run_search_with_mail_opts(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    statute: Option<&TantivyBackend>,
    query: &str,
    limit: usize,
    path_prefix: Option<&str>,
    exts: Option<&[String]>,
    user_dict: &UserDictMatcher,
    opts: SearchOpts,
    filter: &SearchFilter,
) -> Result<Vec<SearchHit>, String> {
    let fetch = if settings.mail_thread_collapse {
        (limit * 3).max(limit)
    } else {
        limit
    };
    let mut hits = run_search_with_opts(
        settings,
        local,
        mail,
        statute,
        query,
        fetch,
        path_prefix,
        exts,
        user_dict,
        opts,
        filter,
    )?;
    if settings.mail_thread_collapse {
        hits = collapse_email_threads(hits);
    }
    if filter.sort_date {
        sort_hits_by_mail_date(&mut hits);
    }
    hits.truncate(limit);
    Ok(hits)
}

/// Load mail documents for already-filtered paths (sender listing).
pub fn list_mail_hits(
    mail: &TantivyBackend,
    paths: &[String],
    limit: usize,
    collapse: bool,
) -> Result<Vec<SearchHit>, String> {
    let fetch = if collapse {
        (limit * 3).max(limit)
    } else {
        limit
    };
    let mut hits = mail.hits_for_paths(paths, fetch)?;
    if collapse {
        hits = collapse_email_threads(hits);
    }
    sort_hits_by_mail_date(&mut hits);
    hits.truncate(limit);
    Ok(hits)
}

fn list_mail_paths_for_source(paths: &[String], settings: &Settings, outlook: bool) -> Vec<String> {
    if outlook {
        if !settings.mail_enabled {
            return Vec::new();
        }
        return paths
            .iter()
            .filter(|p| crate::mail::is_outlook_path(p))
            .cloned()
            .collect();
    }
    if !settings.chatwork_enabled {
        return Vec::new();
    }
    paths
        .iter()
        .filter(|p| {
            crate::chatwork::is_chatwork_path(p)
                && (settings.chatwork_index_attachments
                    || !crate::chatwork::is_chatwork_file_path(p))
        })
        .cloned()
        .collect()
}

/// Sender listing: respect disabled sources and fetch each enabled source up to `fetch`.
pub fn list_mail_hits_for_filter(
    mail: &TantivyBackend,
    settings: &Settings,
    filter: &SearchFilter,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let collapse = settings.mail_thread_collapse;
    let fetch = if collapse {
        (limit * 3).max(limit)
    } else {
        limit
    };
    let mut merged = Vec::new();
    let mut listed_paths = Vec::new();
    if let Some(ref outlook_paths) = filter.outlook_mail_paths {
        let paths = list_mail_paths_for_source(outlook_paths, settings, true);
        listed_paths.extend(paths.iter().cloned());
        if !paths.is_empty() {
            merged.extend(mail.hits_for_paths(&paths, fetch)?);
        }
    }
    if let Some(ref chatwork_paths) = filter.chatwork_mail_paths {
        let paths = list_mail_paths_for_source(chatwork_paths, settings, false);
        listed_paths.extend(paths.iter().cloned());
        if !paths.is_empty() {
            merged.extend(mail.hits_for_paths(&paths, fetch)?);
        }
    }
    merged = filter_shared_mail_index_hits(merged, settings);
    // Count every listed path before the fetch window and the display limit.
    // One indexed mail path is one unit, so the path list is the exact total.
    note_match_search(false);
    note_match_paths(&listed_paths);
    if collapse {
        merged = collapse_email_threads(merged);
    }
    sort_hits_by_mail_date(&mut merged);
    merged.truncate(limit);
    Ok(merged)
}

fn sort_hits_by_mail_date(hits: &mut [SearchHit]) {
    hits.sort_by(|a, b| {
        let da: i64 = a.mail_date.parse().unwrap_or(0);
        let db: i64 = b.mail_date.parse().unwrap_or(0);
        db.cmp(&da).then_with(|| b.score.total_cmp(&a.score))
    });
}

/// Route preview; for hybrid, try local then remote. Outlook ids use the mail index.
pub fn run_preview(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    hit_id: &str,
) -> Result<Option<SearchHit>, String> {
    run_preview_inner(settings, local, mail, hit_id, false)
}

/// Same as [`run_preview`], and in local search mode a miss still asks the host.
/// Used when the hit is already remote, or the thread scope is remote-only.
pub fn run_preview_also_remote(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    hit_id: &str,
) -> Result<Option<SearchHit>, String> {
    run_preview_inner(settings, local, mail, hit_id, true)
}

fn run_preview_inner(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    hit_id: &str,
    also_remote: bool,
) -> Result<Option<SearchHit>, String> {
    let prefer_mail = crate::chatwork::uses_mail_index(hit_id);
    if prefer_mail {
        if crate::chatwork::is_chatwork_path(hit_id) && !settings.chatwork_enabled {
            return Ok(None);
        }
        if crate::mail::is_outlook_path(hit_id) && !settings.mail_enabled {
            return Ok(None);
        }
        if let Some(mail_be) = mail {
            if let Some(hit) = mail_be.preview(hit_id)? {
                return Ok(Some(hit));
            }
        }
    }
    match settings.search_mode.as_str() {
        "remote" => {
            let remote = RemoteArgosBackend::from_settings(settings)?;
            remote.preview(hit_id)
        }
        "hybrid" => {
            if let Some(hit) = local.preview(hit_id)? {
                return Ok(Some(hit));
            }
            if let Some(mail_be) = mail {
                if let Some(hit) = mail_be.preview(hit_id)? {
                    return Ok(Some(hit));
                }
            }
            let remote = RemoteArgosBackend::from_settings(settings)?;
            remote.preview(hit_id)
        }
        _ => {
            if let Some(hit) = local.preview(hit_id)? {
                return Ok(Some(hit));
            }
            if let Some(mail_be) = mail {
                if let Some(hit) = mail_be.preview(hit_id)? {
                    return Ok(Some(hit));
                }
                if !also_remote {
                    return Ok(None);
                }
            }
            if also_remote {
                let remote = RemoteArgosBackend::from_settings(settings)?;
                return remote.preview(hit_id);
            }
            Ok(None)
        }
    }
}

const PATH_MATCHES_LIMIT: usize = 50;
/// Full bodies are loaded only when the file has at most this many units.
const PREVIEW_FILE_UNIT_CAP: usize = 200;
const PREVIEW_FILE_CHAR_CAP: usize = 50_000;
const PREVIEW_FILE_CONTEXT: usize = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewFile {
    pub units: Vec<SearchHit>,
    /// True when only a window around matches is returned.
    pub excerpt: bool,
    pub match_ids: Vec<String>,
}

/// Matching chunks for one file (local index only). Used by preview occurrence navigation.
pub fn run_path_matches(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    query: &str,
    path: &str,
    user_dict: &UserDictMatcher,
) -> Result<Vec<SearchHit>, String> {
    let rewritten = apply_user_dictionary(query, user_dict);
    if crate::chatwork::uses_mail_index(path) {
        let Some(mail_be) = mail else {
            return Ok(Vec::new());
        };
        return mail_be.matches_for_path(
            &rewritten,
            path,
            PATH_MATCHES_LIMIT,
            settings.pos_filter_enabled,
        );
    }
    local.matches_for_path(
        &rewritten,
        path,
        PATH_MATCHES_LIMIT,
        settings.pos_filter_enabled,
    )
}

/// List "show more": remote hits go to the host; local/mail stay on this machine.
pub fn run_list_path_matches(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    query: &str,
    path: &str,
    source: Option<&str>,
    user_dict: &UserDictMatcher,
) -> Result<Vec<SearchHit>, String> {
    if source.is_some_and(|s| s.eq_ignore_ascii_case("remote")) {
        let rewritten = apply_user_dictionary(query, user_dict);
        let remote = RemoteArgosBackend::from_settings(settings)?;
        return remote.path_matches(&rewritten, path, PATH_MATCHES_LIMIT);
    }
    run_path_matches(settings, local, mail, query, path, user_dict)
}

/// Full-file preview: remote hits use the host `/preview_file`.
pub fn run_list_preview_file(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    query: &str,
    path: &str,
    source: Option<&str>,
    user_dict: &UserDictMatcher,
) -> Result<PreviewFile, String> {
    if source.is_some_and(|s| s.eq_ignore_ascii_case("remote")) {
        let rewritten = apply_user_dictionary(query, user_dict);
        let remote = RemoteArgosBackend::from_settings(settings)?;
        return remote.preview_file(&rewritten, path);
    }
    run_preview_file(settings, local, mail, query, path, user_dict)
}

/// Indexed units for one file in document order, optionally trimmed to a match window.
pub fn run_preview_file(
    settings: &Settings,
    local: &TantivyBackend,
    mail: Option<&TantivyBackend>,
    query: &str,
    path: &str,
    user_dict: &UserDictMatcher,
) -> Result<PreviewFile, String> {
    let matches = run_path_matches(settings, local, mail, query, path, user_dict)?;
    let backend = if crate::chatwork::uses_mail_index(path) {
        mail.ok_or_else(|| "メールインデックスがありません".to_string())?
    } else {
        local
    };
    let addrs = backend.unit_addrs_for_path(path)?;
    if addrs.len() <= PREVIEW_FILE_UNIT_CAP {
        let all = backend.hits_from_addrs(addrs)?;
        return Ok(assemble_preview_file(all, matches));
    }
    let chunk_ids =
        preview_chunk_window(&matches, PREVIEW_FILE_CONTEXT, PREVIEW_FILE_UNIT_CAP as u32);
    let window = backend.units_for_path_chunk_ids(path, &chunk_ids)?;
    let mut preview = assemble_preview_file(window, matches);
    preview.excerpt = true;
    Ok(preview)
}

/// chunk_id ± context around matches. If none have a chunk_id, take the file head.
fn preview_chunk_window(matches: &[SearchHit], context: usize, fallback_cap: u32) -> Vec<u32> {
    let ctx = context as u32;
    let mut ids = BTreeSet::new();
    for m in matches {
        let Some(c) = m.chunk_id else {
            continue;
        };
        let from = c.saturating_sub(ctx);
        let to = c.saturating_add(ctx);
        for id in from..=to {
            ids.insert(id);
        }
    }
    if ids.is_empty() {
        return (0..fallback_cap).collect();
    }
    ids.into_iter().collect()
}

/// Insert match hits that `units_for_path` missed, then keep document order.
fn merge_missing_match_units(all: &mut Vec<SearchHit>, matches: &[SearchHit]) {
    let have: HashSet<String> = all.iter().map(|h| h.id.clone()).collect();
    for m in matches {
        if !have.contains(&m.id) {
            all.push(m.clone());
        }
    }
    all.sort_by(|a, b| {
        a.chunk_id
            .unwrap_or(0)
            .cmp(&b.chunk_id.unwrap_or(0))
            .then_with(|| a.page.unwrap_or(0).cmp(&b.page.unwrap_or(0)))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn union_highlight_terms(hits: &[SearchHit]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for h in hits {
        for t in &h.highlight_terms {
            if !t.is_empty() && seen.insert(t.clone()) {
                out.push(t.clone());
            }
        }
    }
    out
}

fn stamp_highlight_terms(units: &mut [SearchHit], terms: &[String]) {
    if terms.is_empty() {
        return;
    }
    for unit in units {
        let mut seen: HashSet<String> = unit.highlight_terms.iter().cloned().collect();
        for t in terms {
            if seen.insert(t.clone()) {
                unit.highlight_terms.push(t.clone());
            }
        }
    }
}

fn assemble_preview_file(mut all: Vec<SearchHit>, matches: Vec<SearchHit>) -> PreviewFile {
    let match_ids: Vec<String> = matches.iter().map(|h| h.id.clone()).collect();
    let highlight_terms = union_highlight_terms(&matches);
    merge_missing_match_units(&mut all, &matches);
    let total_chars: usize = all.iter().map(|h| h.preview_text.chars().count()).sum();
    let within_cap = all.len() <= PREVIEW_FILE_UNIT_CAP && total_chars <= PREVIEW_FILE_CHAR_CAP;
    if within_cap {
        stamp_highlight_terms(&mut all, &highlight_terms);
        return PreviewFile {
            units: all,
            excerpt: false,
            match_ids,
        };
    }
    if match_ids.is_empty() {
        let mut units: Vec<SearchHit> = all.into_iter().take(PREVIEW_FILE_UNIT_CAP).collect();
        stamp_highlight_terms(&mut units, &highlight_terms);
        return PreviewFile {
            units,
            excerpt: true,
            match_ids,
        };
    }
    let match_set: HashSet<&str> = match_ids.iter().map(|s| s.as_str()).collect();
    let match_indices: Vec<usize> = all
        .iter()
        .enumerate()
        .filter_map(|(i, unit)| match_set.contains(unit.id.as_str()).then_some(i))
        .collect();
    let keep = preview_keep_mask(all.len(), &match_indices, PREVIEW_FILE_CONTEXT);
    let mut units: Vec<SearchHit> = all
        .into_iter()
        .zip(keep)
        .filter_map(|(u, k)| k.then_some(u))
        .collect();
    stamp_highlight_terms(&mut units, &highlight_terms);
    PreviewFile {
        units,
        excerpt: true,
        match_ids,
    }
}

fn preview_keep_mask(len: usize, match_indices: &[usize], context: usize) -> Vec<bool> {
    let mut keep = vec![false; len];
    for &i in match_indices {
        if i >= len {
            continue;
        }
        let from = i.saturating_sub(context);
        let to = (i + context + 1).min(len);
        for slot in keep.iter_mut().take(to).skip(from) {
            *slot = true;
        }
    }
    keep
}

pub fn normalize_search_mode(mode: &str) -> String {
    match mode {
        "remote" | "hybrid" => mode.into(),
        _ => "local".into(),
    }
}

pub fn ensure_server_token(settings: &mut Settings) {
    if settings.remote_server_enabled && settings.remote_server_token.trim().is_empty() {
        settings.remote_server_token = uuid::Uuid::new_v4().to_string();
    }
}

/// Do not mint a replacement token when the stored value is still an unreadable sealed secret.
pub fn ensure_server_token_for_db(db: &crate::db::Db, settings: &mut Settings) {
    if db.stored_secret_unreadable("remote_server_token") {
        return;
    }
    ensure_server_token(settings);
}

#[cfg(test)]
mod tests {
    use super::SQL_PATH_CAP;
    use super::{
        apply_user_dictionary, assemble_preview_file, build_search_filter, collapse_email_threads,
        filter_shared_mail_index_hits, include_builtin_statutes, list_mail_hits,
        list_mail_hits_for_filter, narrow_filter_to_prefix, preview_chunk_window,
        preview_keep_mask, run_preview, run_preview_file, search_local_with_mail,
        sort_hits_by_mail_date, DateFilter, SearchFilter, SearchHit, SearchOpts, TantivyBackend,
        UserDictMatcher,
    };
    use crate::chatwork::sync::{index_sync_message, SyncMessage};
    use crate::db::{Db, Settings};
    use crate::extractor::segment::SearchUnit;
    use crate::extractor::ExtractedDoc;
    use crate::search::tantivy_backend::EmailDocMeta;

    #[test]
    fn remote_preview_file_query_uses_client_user_dictionary_not_host() {
        let client = UserDictMatcher::from_words(vec!["弁済による代位".to_string()]);
        let host = UserDictMatcher::from_words(vec!["別の語".to_string()]);
        let raw = "契約 弁済による代位";
        let client_sent = apply_user_dictionary(raw, &client);
        let host_only = apply_user_dictionary(raw, &host);
        assert_ne!(client_sent, raw);
        assert_eq!(host_only, raw);
        assert_ne!(client_sent, host_only);
        let no_dict = UserDictMatcher::from_words(Vec::<String>::new());
        assert_eq!(apply_user_dictionary(raw, &no_dict), raw);
    }

    #[test]
    fn builtin_statutes_stay_out_of_normal_search() {
        assert!(!include_builtin_statutes(
            None,
            None,
            &SearchFilter::default()
        ));
        assert!(!include_builtin_statutes(
            Some(r"C:\laws"),
            None,
            &SearchFilter::default()
        ));
        assert!(!include_builtin_statutes(
            Some("mailfolder:受信トレイ"),
            None,
            &SearchFilter::default()
        ));
        assert!(!include_builtin_statutes(
            Some("source:remote"),
            None,
            &SearchFilter::default()
        ));
        assert!(!include_builtin_statutes(
            None,
            Some(&["pdf".into()]),
            &SearchFilter::default()
        ));
        let dated = SearchFilter {
            date: DateFilter {
                after_unix: Some(1),
                before_unix: None,
            },
            ..SearchFilter::default()
        };
        assert!(!include_builtin_statutes(None, None, &dated));
    }

    fn dummy_hit(id: &str, chunk: u32, text: &str) -> SearchHit {
        SearchHit {
            id: id.into(),
            title: "t".into(),
            snippet: text.chars().take(40).collect(),
            path: r"C:\a.md".into(),
            page: Some(1),
            chunk_id: Some(chunk),
            score: 1.0,
            source: "local".into(),
            preview_text: text.into(),
            highlight_terms: vec![],
            match_count: 1,
            paragraphs: vec![],
            unit_label: String::new(),
            mail_from: String::new(),
            mail_date: String::new(),
            mail_conversation_id: String::new(),
            mail_folder: String::new(),
            doc_kind: "file".into(),
        }
    }

    #[test]
    fn preview_keep_mask_includes_match_neighbors() {
        let keep = preview_keep_mask(8, &[3], 2);
        assert_eq!(
            keep,
            vec![false, true, true, true, true, true, false, false]
        );
    }

    #[test]
    fn preview_keep_mask_merges_nearby_windows() {
        let keep = preview_keep_mask(6, &[0, 5], 1);
        assert_eq!(keep, vec![true, true, false, false, true, true]);
    }

    #[test]
    fn assemble_keeps_matches_missing_from_fetched_units() {
        let filler = "あ".repeat(50);
        let all: Vec<SearchHit> = (0..210)
            .map(|i| dummy_hit(&format!("f#{i}"), i, &filler))
            .collect();
        let late = dummy_hit("f#500", 500, "第499条（弁済による代位の要件）");
        let preview = assemble_preview_file(all, vec![late.clone()]);
        assert!(preview.excerpt);
        assert_eq!(preview.match_ids, vec!["f#500".to_string()]);
        assert!(
            preview.units.iter().any(|u| u.id == "f#500"),
            "match outside the fetch window must still appear in the excerpt"
        );
    }

    #[test]
    fn assemble_under_cap_returns_whole_file() {
        let all: Vec<SearchHit> = (0..10)
            .map(|i| dummy_hit(&format!("f#{i}"), i, "短い"))
            .collect();
        let hit = all[3].clone();
        let preview = assemble_preview_file(all, vec![hit]);
        assert!(!preview.excerpt);
        assert_eq!(preview.units.len(), 10);
        assert_eq!(preview.match_ids, vec!["f#3".to_string()]);
    }

    #[test]
    fn assemble_stamps_match_highlight_terms_on_units() {
        let all: Vec<SearchHit> = (0..5)
            .map(|i| dummy_hit(&format!("f#{i}"), i, "短い"))
            .collect();
        let mut hit = all[2].clone();
        hit.highlight_terms = vec!["反社会的勢力".into(), "排除".into()];
        let preview = assemble_preview_file(all, vec![hit]);
        assert!(preview.units.iter().all(|u| u
            .highlight_terms
            .iter()
            .any(|t| t == "反社会的勢力")
            && u.highlight_terms.iter().any(|t| t == "排除")));
    }

    #[test]
    fn preview_chunk_window_expands_neighbors() {
        let hit = dummy_hit("f#10", 10, "x");
        assert_eq!(preview_chunk_window(&[hit], 2, 200), vec![8, 9, 10, 11, 12]);
    }

    #[test]
    fn preview_chunk_window_falls_back_to_file_head() {
        let mut hit = dummy_hit("f#x", 0, "x");
        hit.chunk_id = None;
        assert_eq!(preview_chunk_window(&[hit], 2, 4), vec![0, 1, 2, 3]);
    }

    #[test]
    fn run_preview_file_large_file_returns_late_match_window_only() {
        let dir = std::env::temp_dir().join(format!(
            "argos-preview-window-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let backend = TantivyBackend::open(&dir).expect("open index").backend;

        let mut body = String::new();
        for i in 0..220 {
            body.push_str(&format!(
                "第{i}条 これはプレビュー用のダミー本文を十分長くした段落です。さらに文字数を稼ぐための追記。番号{i:04}。\n\n"
            ));
        }
        body.push_str(
            "第999条 弁済による代位の要件をここに置く。これは末尾ユニットとして独立させる。\n\n",
        );
        let path = dir.join("civil.md");
        let path_str = path.to_str().unwrap().to_string();
        std::fs::write(&path, &body).unwrap();
        let n = backend
            .index_file(
                &path,
                &path_str,
                dir.to_str().unwrap(),
                1,
                body.len() as u64,
                &ExtractedDoc {
                    title: "civil".into(),
                    pages: vec![body],
                },
            )
            .expect("index");
        assert!(
            n > 200,
            "fixture must exceed PREVIEW_FILE_UNIT_CAP, got {n}"
        );

        let preview = run_preview_file(
            &Settings::default(),
            &backend,
            None,
            "弁済による代位",
            &path_str,
            &UserDictMatcher::from_words(Vec::<String>::new()),
        )
        .expect("preview");

        assert!(preview.excerpt, "large file must be an excerpt");
        assert!(
            preview.units.len() < n,
            "must not return every unit: got {} of {n}",
            preview.units.len()
        );
        assert!(
            preview
                .units
                .iter()
                .any(|u| u.preview_text.contains("弁済による代位")),
            "late match must be present: {:?}",
            preview.units.iter().map(|u| &u.id).collect::<Vec<_>>()
        );
        assert!(
            !preview.units.iter().any(|u| u.chunk_id == Some(0)),
            "file head must not be loaded for a late-only match"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn mail_hit(id: &str, path: &str, from: &str, date: &str, conv: &str, score: f32) -> SearchHit {
        SearchHit {
            id: id.into(),
            title: "件名".into(),
            snippet: String::new(),
            path: path.into(),
            page: None,
            chunk_id: Some(0),
            score,
            source: "outlook".into(),
            preview_text: String::new(),
            highlight_terms: vec![],
            match_count: 1,
            paragraphs: vec![],
            unit_label: String::new(),
            mail_from: from.into(),
            mail_date: date.into(),
            mail_conversation_id: conv.into(),
            mail_folder: "受信トレイ".into(),
            doc_kind: "email".into(),
        }
    }

    fn temp_db() -> (std::path::PathBuf, Db) {
        let dir = std::env::temp_dir().join(format!(
            "argos-search-filter-db-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("argos.db")).unwrap();
        (dir, db)
    }

    #[test]
    fn prefix_allowlist_stops_at_the_folder_boundary() {
        let (dir, db) = temp_db();
        let folder = db.add_folder(r"C:\cases", "").unwrap();
        for path in [
            r"C:\cases\alpha\a.txt",
            r"C:\cases\alpha\sub\b.txt",
            // A sibling that shares the prefix as raw text but not as a folder.
            r"C:\cases\alpha2\c.txt",
            r"C:\cases\beta\d.txt",
        ] {
            db.upsert_file(folder.id, path, "txt", 1, 1_700_000_000, "h")
                .unwrap();
        }
        let base = SearchFilter::default();
        let narrowed = narrow_filter_to_prefix(&db, &base, r"C:\cases\alpha").unwrap();
        let mut paths = narrowed.file_paths.expect("allowlist");
        paths.sort();
        assert_eq!(
            paths,
            vec![
                r"C:\cases\alpha\a.txt".to_string(),
                r"C:\cases\alpha\sub\b.txt".to_string(),
            ],
            "alpha2 shares the characters but is a different folder"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefix_intersects_the_date_allowlist_instead_of_adding_a_second_one() {
        // Two path constraints in one query would ask a path to equal two values at once.
        let (dir, db) = temp_db();
        let folder = db.add_folder(r"C:\cases", "").unwrap();
        db.upsert_file(
            folder.id,
            r"C:\cases\alpha\new.txt",
            "txt",
            1,
            1_700_000_100,
            "h",
        )
        .unwrap();
        db.upsert_file(
            folder.id,
            r"C:\cases\alpha\old.txt",
            "txt",
            1,
            1_600_000_000,
            "h",
        )
        .unwrap();
        db.upsert_file(
            folder.id,
            r"C:\cases\beta\new.txt",
            "txt",
            1,
            1_700_000_100,
            "h",
        )
        .unwrap();

        let date = DateFilter {
            after_unix: Some(1_700_000_000),
            before_unix: Some(1_700_000_200),
        };
        let base = build_search_filter(&db, date, None, None, None, false).unwrap();
        assert_eq!(base.file_paths.as_ref().map(Vec::len), Some(2));

        let narrowed = narrow_filter_to_prefix(&db, &base, r"C:\cases\alpha").unwrap();
        assert_eq!(
            narrowed.file_paths.as_deref(),
            Some(&[r"C:\cases\alpha\new.txt".to_string()][..]),
            "the date range and the folder must end up as one list"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefix_allowlist_is_empty_when_the_folder_holds_nothing() {
        // The scoped half legitimately finds nothing; the caller still runs the unscoped
        // half, so this must not read as "no results anywhere".
        let (dir, db) = temp_db();
        let folder = db.add_folder(r"C:\cases", "").unwrap();
        db.upsert_file(
            folder.id,
            r"C:\cases\beta\d.txt",
            "txt",
            1,
            1_700_000_000,
            "h",
        )
        .unwrap();
        let narrowed =
            narrow_filter_to_prefix(&db, &SearchFilter::default(), r"C:\cases\empty").unwrap();
        assert_eq!(narrowed.file_paths.as_deref(), Some(&[][..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefix_allowlist_treats_like_wildcards_literally() {
        let (dir, db) = temp_db();
        let folder = db.add_folder(r"C:\cases", "").unwrap();
        db.upsert_file(
            folder.id,
            r"C:\cases\100%\a.txt",
            "txt",
            1,
            1_700_000_000,
            "h",
        )
        .unwrap();
        db.upsert_file(
            folder.id,
            r"C:\cases\100X\b.txt",
            "txt",
            1,
            1_700_000_000,
            "h",
        )
        .unwrap();
        let narrowed =
            narrow_filter_to_prefix(&db, &SearchFilter::default(), r"C:\cases\100%").unwrap();
        assert_eq!(
            narrowed.file_paths.as_deref(),
            Some(&[r"C:\cases\100%\a.txt".to_string()][..]),
            "a folder named 100% is not a wildcard"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mail_folder_scope_leaves_the_file_allowlist_alone() {
        let (dir, db) = temp_db();
        let base = SearchFilter::default();
        let narrowed = narrow_filter_to_prefix(&db, &base, "mailfolder:受信トレイ").unwrap();
        assert!(narrowed.file_paths.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn from_filter_skips_files_and_remote() {
        let f = SearchFilter {
            mail_from: Some("Aさん".into()),
            ..SearchFilter::default()
        };
        assert!(f.skip_files());
        assert!(f.skip_remote());
        assert!(f.is_constrained());
        let dated = SearchFilter {
            date: DateFilter {
                after_unix: Some(1),
                before_unix: None,
            },
            ..SearchFilter::default()
        };
        assert!(!dated.skip_files());
        assert!(dated.skip_remote());
    }

    #[test]
    fn sort_hits_by_mail_date_newest_first() {
        let mut hits = vec![
            mail_hit("a", "outlook:a", "A", "100", "", 9.0),
            mail_hit("b", "outlook:b", "B", "300", "", 1.0),
            mail_hit("c", "outlook:c", "C", "200", "", 5.0),
        ];
        sort_hits_by_mail_date(&mut hits);
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec!["b", "c", "a"]
        );
    }

    #[test]
    fn collapse_keeps_newest_in_thread() {
        let hits = vec![
            mail_hit("old", "outlook:old", "A", "100", "conv", 9.0),
            mail_hit("new", "outlook:new", "A", "300", "conv", 1.0),
        ];
        let collapsed = collapse_email_threads(hits);
        assert_eq!(collapsed.len(), 1);
        assert_eq!(collapsed[0].id, "new");
    }

    #[test]
    fn collapse_leaves_chatwork_messages_in_same_room() {
        let hits = vec![
            mail_hit("a", "chatwork:99/1", "U", "100", "99", 9.0),
            mail_hit("b", "chatwork:99/2", "U", "200", "99", 8.0),
            mail_hit("c", "chatwork:99/3", "U", "300", "99", 7.0),
        ];
        let collapsed = collapse_email_threads(hits);
        assert_eq!(collapsed.len(), 3);
    }

    #[test]
    fn shared_mail_filter_respects_mail_and_chatwork_toggles() {
        let mut settings = Settings::default();
        let outlook = mail_hit("o", "outlook:a", "A", "1", "", 1.0);
        let chatwork = mail_hit("c", "chatwork:1/2", "U", "1", "", 1.0);
        let hits = vec![outlook.clone(), chatwork.clone()];

        settings.mail_enabled = false;
        settings.chatwork_enabled = true;
        let out = filter_shared_mail_index_hits(hits.clone(), &settings);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, "chatwork:1/2");

        settings.mail_enabled = true;
        settings.chatwork_enabled = false;
        let out = filter_shared_mail_index_hits(hits.clone(), &settings);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, "outlook:a");

        settings.chatwork_enabled = true;
        settings.chatwork_index_attachments = false;
        let file = mail_hit("f", "chatwork:1/f/9", "U", "1", "", 1.0);
        let out = filter_shared_mail_index_hits(vec![chatwork, file], &settings);
        assert_eq!(out.len(), 1);
        assert!(!out[0].path.contains("/f/"));
    }

    #[test]
    fn preview_chatwork_uses_local_mail_index() {
        let dir = std::env::temp_dir().join(format!(
            "argos-cw-preview-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file_index = TantivyBackend::open(&dir.join("files")).unwrap().backend;
        let mail = TantivyBackend::open_mail(&dir.join("mail"))
            .unwrap()
            .backend;
        let msg = SyncMessage {
            room_id: "10".into(),
            message_id: "20".into(),
            room_name: "R".into(),
            account_name: "U".into(),
            body: "本文".into(),
            send_time: 100,
            update_time: 100,
            attachments: vec![],
        };
        index_sync_message(&mail, &msg, false).unwrap();
        let doc_key = "chatwork:10/20#0";
        let mut settings = Settings::default();
        settings.search_mode = "local".into();
        settings.chatwork_enabled = true;
        let hit = run_preview(&settings, &file_index, Some(&mail), doc_key)
            .unwrap()
            .expect("chatwork hit");
        assert_eq!(hit.path, "chatwork:10/20");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn from_filter_includes_chatwork_paths() {
        let (dir, db) = temp_db();
        db.upsert_email_message(
            "outlook:a",
            "s",
            "e",
            "",
            "受信トレイ",
            "Aさん",
            "件名",
            1_700_000_000,
            "h",
            "indexed",
        )
        .unwrap();
        db.upsert_chatwork_message(
            "chatwork:10/1",
            "10",
            "1",
            "Team",
            "Aさん",
            1_700_000_000,
            1_700_000_000,
            "h",
            "indexed",
        )
        .unwrap();
        let filter =
            build_search_filter(&db, DateFilter::default(), Some("Aさん"), None, None, false)
                .unwrap();
        let outlook = filter.outlook_mail_paths.as_ref().unwrap();
        let chatwork = filter.chatwork_mail_paths.as_ref().unwrap();
        assert!(outlook.iter().any(|p| p == "outlook:a"));
        assert!(chatwork.iter().any(|p| p == "chatwork:10/1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collapse_keeps_best_unit_when_one_email_matches_twice() {
        let mut body = mail_hit("body", "outlook:same", "A", "300", "conv", 9.0);
        body.match_count = 2;
        body.unit_label = "本文".into();
        let mut attachment = mail_hit("attach", "outlook:same", "A", "300", "conv", 3.0);
        attachment.match_count = 2;
        attachment.unit_label = "見積.pdf".into();
        let mut older = mail_hit("older", "outlook:older", "A", "100", "conv", 8.0);
        older.match_count = 1;
        let collapsed = collapse_email_threads(vec![body, attachment, older]);
        assert_eq!(collapsed.len(), 1);
        assert_eq!(collapsed[0].id, "body");
        assert_eq!(collapsed[0].score, 9.0);
        assert_eq!(collapsed[0].unit_label, "本文");
        assert_eq!(
            collapsed[0].match_count, 3,
            "same-email units must not double the match count"
        );
    }

    #[test]
    fn sqlite_from_filter_skips_file_paths() {
        let (dir, db) = temp_db();
        let folder = db.add_folder(r"C:\docs", "").unwrap();
        db.upsert_file(folder.id, r"C:\docs\a.txt", "txt", 1, 1_700_000_000, "h")
            .unwrap();
        db.upsert_email_message(
            "outlook:a",
            "s",
            "e",
            "",
            "受信トレイ",
            "Aさん",
            "件名",
            1_700_000_000,
            "h",
            "indexed",
        )
        .unwrap();
        let filter =
            build_search_filter(&db, DateFilter::default(), Some("Aさん"), None, None, false)
                .unwrap();
        assert!(filter.skip_files());
        assert_eq!(filter.file_paths.as_deref(), Some(&[][..]));
        assert_eq!(
            filter.outlook_mail_paths.as_deref(),
            Some(&["outlook:a".to_string()][..])
        );
        assert_eq!(filter.chatwork_mail_paths.as_deref(), Some(&[][..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn date_filter_outlook_paths_not_dropped_when_chatwork_exceeds_path_or_cap() {
        let (dir, db) = temp_db();
        db.upsert_email_message(
            "outlook:ancient",
            "s",
            "e",
            "",
            "受信トレイ",
            "Aさん",
            "最古",
            1_600_000_000,
            "h",
            "indexed",
        )
        .unwrap();
        for i in 0..2051u32 {
            let path = format!("outlook:bulk{i}");
            db.upsert_email_message(
                &path,
                "s",
                "e",
                "",
                "受信トレイ",
                "Aさん",
                "件名",
                1_700_000_000 + i64::from(i),
                "h",
                "indexed",
            )
            .unwrap();
        }
        for i in 0..2100u32 {
            let path = format!("chatwork:99/{i}");
            db.upsert_chatwork_message(
                &path,
                "99",
                &i.to_string(),
                "Team",
                "Aさん",
                1_700_000_000,
                1_700_000_000,
                "h",
                "indexed",
            )
            .unwrap();
        }
        let filter =
            build_search_filter(&db, DateFilter::default(), Some("Aさん"), None, None, false)
                .unwrap();
        let outlook = filter.outlook_mail_paths.as_ref().unwrap();
        assert!(
            outlook.contains(&"outlook:ancient".to_string()),
            "Outlook SQL cap must not drop senders beyond PATH_OR_CAP"
        );
        assert_eq!(outlook.len(), 2052);
        assert!(outlook.len() <= SQL_PATH_CAP);
        let chatwork = filter.chatwork_mail_paths.as_ref().unwrap();
        assert_eq!(chatwork.len(), 2100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn index_mail_keyword(backend: &TantivyBackend, path: &str, score_word: &str) {
        index_mail_keyword_at(backend, path, score_word, 1_700_000_000);
    }

    fn index_mail_keyword_at(
        backend: &TantivyBackend,
        path: &str,
        score_word: &str,
        date_unix: i64,
    ) {
        let body = format!("body contains {score_word} for search");
        backend
            .index_email(
                path,
                "title",
                date_unix.max(0) as u64,
                body.len() as u64,
                &[SearchUnit {
                    text: body,
                    page: None,
                    unit_id: 0,
                    label: "本文".into(),
                    kind: "message".into(),
                }],
                &EmailDocMeta {
                    from: "u".into(),
                    date_unix,
                    conversation_id: String::new(),
                    folder: "f".into(),
                },
            )
            .unwrap();
    }

    #[test]
    fn mail_index_search_does_not_starve_enabled_source() {
        let dir = std::env::temp_dir().join(format!("argos-mail-starve-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mail = TantivyBackend::open_mail(&dir).unwrap().backend;
        let kw = "starveprobe";
        for i in 0..5 {
            index_mail_keyword(&mail, &format!("outlook:o{i}"), kw);
            index_mail_keyword(&mail, &format!("chatwork:1/{i}"), kw);
        }
        let filter = SearchFilter::default();
        let opts = SearchOpts::default();
        let mut settings = Settings::default();
        settings.chatwork_enabled = false;
        settings.mail_enabled = true;
        let file_index = TantivyBackend::open(&dir.join("files")).unwrap().backend;
        let hits = search_local_with_mail(
            &settings,
            &file_index,
            Some(&mail),
            None,
            kw,
            3,
            None,
            None,
            false,
            opts,
            &filter,
        )
        .unwrap();
        assert_eq!(hits.len(), 3);
        assert!(hits.iter().all(|h| h.path.starts_with("outlook:")));

        settings.mail_enabled = false;
        settings.chatwork_enabled = true;
        let hits = search_local_with_mail(
            &settings,
            &file_index,
            Some(&mail),
            None,
            kw,
            3,
            None,
            None,
            false,
            opts,
            &filter,
        )
        .unwrap();
        assert_eq!(hits.len(), 3);
        assert!(hits.iter().all(|h| h.path.starts_with("chatwork:")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn preview_chatwork_hidden_when_disabled() {
        let dir = std::env::temp_dir().join(format!("argos-cw-prev-off-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file_index = TantivyBackend::open(&dir.join("files")).unwrap().backend;
        let mail = TantivyBackend::open_mail(&dir.join("mail"))
            .unwrap()
            .backend;
        let msg = SyncMessage {
            room_id: "10".into(),
            message_id: "20".into(),
            room_name: "R".into(),
            account_name: "U".into(),
            body: "本文".into(),
            send_time: 100,
            update_time: 100,
            attachments: vec![],
        };
        index_sync_message(&mail, &msg, false).unwrap();
        let mut settings = Settings::default();
        settings.chatwork_enabled = false;
        let hit = run_preview(&settings, &file_index, Some(&mail), "chatwork:10/20#0").unwrap();
        assert!(hit.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn from_listing_keeps_mail_without_sender_in_body() {
        let dir = std::env::temp_dir().join(format!(
            "argos-mail-from-list-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mail = TantivyBackend::open_mail(&dir).expect("open mail").backend;
        let body = "打ち合わせの日程を調整いたします。契約書の確認をお願いします。";
        mail.index_email(
            "outlook:from-a",
            "日程",
            1_700_000_000,
            body.len() as u64,
            &[SearchUnit {
                text: body.into(),
                page: None,
                unit_id: 0,
                label: "日程".into(),
                kind: "message".into(),
            }],
            &EmailDocMeta {
                from: "Aさん".into(),
                date_unix: 1_700_000_000,
                conversation_id: String::new(),
                folder: "受信トレイ".into(),
            },
        )
        .expect("index");

        let by_name = mail
            .search_filtered(
                "Aさん",
                8,
                None,
                None,
                false,
                super::SearchOpts::default(),
                None,
            )
            .expect("search name");
        assert!(
            by_name.is_empty(),
            "sender name is not in the body, so BM25 must not be required: {:?}",
            by_name.iter().map(|h| &h.path).collect::<Vec<_>>()
        );

        let listed = list_mail_hits(&mail, &["outlook:from-a".into()], 8, false).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, "outlook:from-a");
        assert_eq!(listed[0].mail_from, "Aさん");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_mail_respects_disabled_sources_and_does_not_starve_chatwork() {
        let dir = std::env::temp_dir().join(format!("argos-list-mail-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mail = TantivyBackend::open_mail(&dir).unwrap().backend;
        let mut outlook_paths = Vec::new();
        for i in 0..20u32 {
            let path = format!("outlook:bulk{i}");
            index_mail_keyword_at(&mail, &path, "listmail", 1_000 + i as i64);
            outlook_paths.push(path);
        }
        let mut chatwork_paths = Vec::new();
        for i in 0..5u32 {
            let path = format!("chatwork:9/{i}");
            index_mail_keyword_at(&mail, &path, "listmail", 9_000 + i as i64);
            chatwork_paths.push(path);
        }
        index_mail_keyword_at(&mail, "chatwork:9/f/1", "listmail", 8_000);

        let filter = SearchFilter {
            outlook_mail_paths: Some(outlook_paths),
            chatwork_mail_paths: Some(chatwork_paths.clone()),
            ..SearchFilter::default()
        };
        let mut settings = Settings::default();
        settings.mail_enabled = true;
        settings.chatwork_enabled = false;
        settings.chatwork_index_attachments = false;

        let listed =
            list_mail_hits_for_filter(&mail, &settings, &filter, 5).expect("list disabled cw");
        assert_eq!(listed.len(), 5);
        assert!(listed.iter().all(|h| h.path.starts_with("outlook:")));

        settings.chatwork_enabled = true;
        let listed =
            list_mail_hits_for_filter(&mail, &settings, &filter, 5).expect("list fair merge");
        assert_eq!(listed.len(), 5);
        assert!(
            listed.iter().any(|h| h.path.starts_with("chatwork:")),
            "newer Chatwork must not be starved by bulk Outlook paths: {:?}",
            listed.iter().map(|h| &h.path).collect::<Vec<_>>()
        );
        assert!(
            !listed.iter().any(|h| h.path.contains("/f/")),
            "attachment paths must be dropped when chatwork_index_attachments is false"
        );

        let _ = std::fs::remove_dir_all(dir);
    }
}
