//! Counters and timings of one chat turn or routine run, appended as one JSON line
//! to `<data_dir>/logs/harness-metrics.jsonl`.
//!
//! Only numbers, the outcome, the source, the time, the model name, known tool
//! names, and batch sizes are written. No prompt, answer, document text, file
//! name, search term, path, id, or other argument text goes into this log.
//! A tool name the app does not recognise is counted as `unknown`.

use std::collections::BTreeMap;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;

pub const LOG_FILE: &str = "harness-metrics.jsonl";
/// Past this size the file moves to `.1`, so both together stay near twice this.
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

pub const SOURCE_CHAT: &str = "chat";
pub const SOURCE_ROUTINE: &str = "routine";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Ok,
    Stopped,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub prompt: Option<u64>,
    pub cached: Option<u64>,
    pub completion: Option<u64>,
}

impl TokenUsage {
    /// OpenAI-compatible `usage`. A missing or null field stays `None`.
    pub fn from_payload(value: &Value) -> Self {
        let read = |pointer: &str| value.pointer(pointer).and_then(Value::as_u64);
        Self {
            prompt: read("/usage/prompt_tokens").filter(|&n| n > 0),
            cached: read("/usage/prompt_tokens_details/cached_tokens"),
            completion: read("/usage/completion_tokens"),
        }
    }

    /// Later chunks of one stream repeat or complete earlier ones.
    pub fn update(&mut self, newer: Self) {
        self.prompt = newer.prompt.or(self.prompt);
        self.cached = newer.cached.or(self.cached);
        self.completion = newer.completion.or(self.completion);
    }

    fn add(&mut self, other: Self) {
        let sum = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (a, b) => a.or(b),
        };
        self.prompt = sum(self.prompt, other.prompt);
        self.cached = sum(self.cached, other.cached);
        self.completion = sum(self.completion, other.completion);
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Counters {
    /// Completions asked of the model. Transport retries of one request are not counted.
    pub llm_calls: u32,
    /// Replies of the main loop whose tool calls were run.
    pub tool_rounds: u32,
    pub structured_tool_calls: u32,
    pub embedded_tool_calls: u32,
    pub calls_with_tools: u32,
    pub calls_without_tools: u32,
    /// The citation retry was removed, so this stays 0.
    pub citation_retry_count: u32,
    pub incomplete_rewrite_count: u32,
    pub foreign_script_rewrite_count: u32,
    pub thinking_cut_count: u32,
    pub thinking_cut_tool_recovered_count: u32,
    pub tool_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RoundRecord {
    /// Known tool names in call order. Anything else is `unknown`.
    pub tools: Vec<String>,
    /// Keywords accepted in each `search_index` call of this round.
    pub query_counts: Vec<u32>,
    /// Fixed result codes, one per tool call.
    pub result_codes: Vec<String>,
    pub hits_new: u32,
    pub hits_seen: u32,
    /// Tokens added to the tool-result total this round.
    pub result_tokens: u64,
    pub tool_ms: u64,
}

#[derive(Default)]
struct Inner {
    started_turn: bool,
    model: String,
    counters: Counters,
    usage: TokenUsage,
    tool_call_counts: BTreeMap<String, u32>,
    search_index_query_counts: Vec<u32>,
    search_index_match_paragraphs: Vec<Option<u32>>,
    search_index_match_files: Vec<Option<u32>>,
    search_index_shown_paragraphs: Vec<Option<u32>>,
    search_index_match_at_limit: Vec<Option<bool>>,
    read_unit_unit_counts: Vec<u32>,
    stop_reason: String,
    tool_budget_tokens: u64,
    tool_used_tokens: u64,
    post_budget_rounds: u32,
    rounds: Vec<RoundRecord>,
}

#[derive(Serialize)]
struct Record<'a> {
    timestamp: String,
    source: &'a str,
    model: &'a str,
    outcome: Outcome,
    zero_tool_turn: bool,
    #[serde(flatten)]
    counters: &'a Counters,
    elapsed_ms: u64,
    prompt_tokens: Option<u64>,
    cached_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    /// Calls per known tool name. Unrecognised names share the `unknown` bucket.
    tool_call_counts: &'a BTreeMap<String, u32>,
    /// Keywords accepted in each `search_index` call, in call order.
    search_index_query_counts: &'a [u32],
    /// Matching paragraphs of each local `search_index` call, before the display limit.
    search_index_match_paragraphs: &'a [Option<u32>],
    /// Matching files of each local `search_index` call, before the display limit.
    search_index_match_files: &'a [Option<u32>],
    /// Local paragraphs shown by each `search_index` call.
    search_index_shown_paragraphs: &'a [Option<u32>],
    /// True when that search stopped at its retrieval limit.
    search_index_match_at_limit: &'a [Option<bool>],
    /// Units requested in each `read_unit` call, in call order.
    read_unit_unit_counts: &'a [u32],
    stop_reason: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_budget_tokens: Option<u64>,
    tool_used_tokens: u64,
    post_budget_rounds: u32,
    rounds: &'a [RoundRecord],
}

pub struct TurnMetrics {
    source: &'static str,
    started: Instant,
    inner: Mutex<Inner>,
}

tokio::task_local! {
    static CURRENT: Arc<TurnMetrics>;
}

impl TurnMetrics {
    pub fn new(source: &'static str) -> Arc<Self> {
        Arc::new(Self {
            source,
            started: Instant::now(),
            inner: Mutex::new(Inner::default()),
        })
    }

    /// Run `future` so that the record calls in this module count toward this turn.
    pub async fn scope<F: Future>(self: &Arc<Self>, future: F) -> F::Output {
        CURRENT.scope(Arc::clone(self), future).await
    }

    /// Append the line. A send that never became a turn writes nothing, and a
    /// write failure never fails the turn.
    pub fn write(&self, data_dir: &Path, outcome: Outcome) {
        let inner = self.inner.lock();
        if !inner.started_turn {
            return;
        }
        let record = Record {
            timestamp: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
            source: self.source,
            model: model_label(&inner.model),
            outcome,
            zero_tool_turn: inner.counters.tool_rounds == 0,
            counters: &inner.counters,
            elapsed_ms: elapsed_ms(self.started),
            prompt_tokens: inner.usage.prompt,
            cached_tokens: inner.usage.cached,
            completion_tokens: inner.usage.completion,
            tool_call_counts: &inner.tool_call_counts,
            search_index_query_counts: &inner.search_index_query_counts,
            search_index_match_paragraphs: &inner.search_index_match_paragraphs,
            search_index_match_files: &inner.search_index_match_files,
            search_index_shown_paragraphs: &inner.search_index_shown_paragraphs,
            search_index_match_at_limit: &inner.search_index_match_at_limit,
            read_unit_unit_counts: &inner.read_unit_unit_counts,
            stop_reason: stop_reason_or_outcome(&inner.stop_reason, outcome),
            tool_budget_tokens: (self.source != SOURCE_ROUTINE).then_some(inner.tool_budget_tokens),
            tool_used_tokens: inner.tool_used_tokens,
            post_budget_rounds: inner.post_budget_rounds,
            rounds: &inner.rounds,
        };
        let Ok(line) = serde_json::to_string(&record) else {
            return;
        };
        if let Err(err) = append_line(&log_path(data_dir), &line, MAX_LOG_BYTES) {
            eprintln!("argos: harness metrics write failed: {err}");
        }
    }
}

pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join(LOG_FILE)
}

/// Some servers report a local model file as the model name. Keep only its last part.
fn model_label(model: &str) -> &str {
    let model = model.trim();
    let is_path = model.starts_with('/')
        || model.starts_with('~')
        || model.contains('\\')
        || model.get(1..3) == Some(":/");
    if !is_path {
        return model;
    }
    model
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn append_line(path: &Path, line: &str, max_bytes: u64) -> std::io::Result<()> {
    static WRITE: Mutex<()> = Mutex::new(());
    let _guard = WRITE.lock();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    if size > 0 && size + line.len() as u64 + 1 > max_bytes {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        std::fs::rename(path, PathBuf::from(old))?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(format!("{line}\n").as_bytes())
}

/// No-op outside [`TurnMetrics::scope`].
fn with_current(update: impl FnOnce(&mut Inner)) {
    let _ = CURRENT.try_with(|turn| update(&mut turn.inner.lock()));
}

/// The send was accepted, so it is logged however it ends.
pub fn turn_started() {
    with_current(|inner| inner.started_turn = true);
}

pub fn set_model(model: &str) {
    with_current(|inner| inner.model = model.to_string());
}

pub fn llm_call(tools_sent: bool) {
    with_current(|inner| {
        inner.counters.llm_calls += 1;
        if tools_sent {
            inner.counters.calls_with_tools += 1;
        } else {
            inner.counters.calls_without_tools += 1;
        }
    });
}

/// What one completion returned: the calls by delivery, and the reported tokens.
pub fn llm_reply(structured_calls: usize, embedded_calls: usize, usage: TokenUsage) {
    with_current(|inner| {
        inner.counters.structured_tool_calls += structured_calls as u32;
        inner.counters.embedded_tool_calls += embedded_calls as u32;
        inner.usage.add(usage);
    });
}

/// Count the tool calls of one completion. Names and batch sizes only.
pub fn note_tool_calls<'a, I>(calls: I)
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    with_current(|inner| {
        for (name, arguments) in calls {
            let label = crate::llm::tools::metrics_tool_label(name);
            *inner.tool_call_counts.entry(label.to_string()).or_insert(0) += 1;
            if label == crate::llm::tools::TOOL_SEARCH {
                inner
                    .search_index_query_counts
                    .push(crate::llm::tools::metrics_search_query_count(arguments));
            } else if label == crate::llm::tools::TOOL_READ {
                inner
                    .read_unit_unit_counts
                    .push(crate::llm::tools::metrics_read_unit_count(arguments));
            }
        }
    });
}

pub fn tool_round() {
    with_current(|inner| inner.counters.tool_rounds += 1);
}

pub fn incomplete_rewrite() {
    with_current(|inner| inner.counters.incomplete_rewrite_count += 1);
}

pub fn foreign_script_rewrite() {
    with_current(|inner| inner.counters.foreign_script_rewrite_count += 1);
}

pub fn thinking_cut() {
    with_current(|inner| inner.counters.thinking_cut_count += 1);
}

pub fn thinking_cut_tool_recovered() {
    with_current(|inner| inner.counters.thinking_cut_tool_recovered_count += 1);
}

pub fn set_tool_budget(tokens: usize) {
    with_current(|inner| inner.tool_budget_tokens = tokens as u64);
}

pub fn set_tool_used(tokens: usize) {
    with_current(|inner| inner.tool_used_tokens = tokens as u64);
}

pub fn set_post_budget_rounds(rounds: u32) {
    with_current(|inner| inner.post_budget_rounds = rounds);
}

pub fn set_stop_reason(reason: &str) {
    with_current(|inner| {
        if stop_reason_known(reason) {
            inner.stop_reason = reason.to_string();
        }
    });
}

pub fn note_round(record: RoundRecord) {
    with_current(|inner| inner.rounds.push(sanitize_round(record)));
}

/// Local match totals of one `search_index` call. Counts only; no query or path.
pub fn note_search_totals(
    paragraphs: Option<u32>,
    files: Option<u32>,
    shown: Option<u32>,
    at_limit: Option<bool>,
) {
    with_current(|inner| {
        inner.search_index_match_paragraphs.push(paragraphs);
        inner.search_index_match_files.push(files);
        inner.search_index_shown_paragraphs.push(shown);
        inner.search_index_match_at_limit.push(at_limit);
    });
}

fn stop_reason_known(reason: &str) -> bool {
    matches!(
        reason,
        "normal" | "tool_budget" | "round_limit" | "thinking_cut" | "cancelled" | "error"
    )
}

fn stop_reason_or_outcome(reason: &str, outcome: Outcome) -> &str {
    if stop_reason_known(reason) {
        return reason;
    }
    match outcome {
        Outcome::Stopped => "cancelled",
        Outcome::Error => "error",
        Outcome::Ok => "normal",
    }
}

fn sanitize_round(mut record: RoundRecord) -> RoundRecord {
    record.tools = record
        .tools
        .into_iter()
        .map(|name| crate::llm::tools::metrics_tool_label(&name).to_string())
        .collect();
    record.result_codes = record
        .result_codes
        .into_iter()
        .map(|code| {
            if result_code_known(&code) {
                code
            } else {
                "err_runtime".into()
            }
        })
        .collect();
    record
}

fn result_code_known(code: &str) -> bool {
    matches!(
        code,
        "ok" | "ok_empty"
            | "err_empty_query"
            | "err_bad_args"
            | "err_invalid_json"
            | "blocked_budget"
            | "err_runtime"
            | "unclassified"
    )
}

/// Adds the time until it is dropped to the tool execution total.
pub struct ToolTimer(Instant);

impl ToolTimer {
    pub fn start() -> Self {
        Self(Instant::now())
    }
}

impl Drop for ToolTimer {
    fn drop(&mut self) {
        let spent = elapsed_ms(self.0);
        with_current(|inner| inner.counters.tool_ms += spent);
    }
}

#[cfg(test)]
pub(crate) fn read_log(data_dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(log_path(data_dir))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON object per line"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("argos-metrics-{}", uuid::Uuid::new_v4()))
    }

    #[tokio::test]
    async fn one_line_sums_the_calls_of_a_turn() {
        let dir = temp_dir();
        let turn = TurnMetrics::new(SOURCE_CHAT);
        turn.scope(async {
            turn_started();
            set_model("test-model");
            llm_call(true);
            llm_reply(
                2,
                0,
                TokenUsage {
                    prompt: Some(100),
                    cached: None,
                    completion: Some(7),
                },
            );
            tool_round();
            drop(ToolTimer::start());
            llm_call(false);
            llm_reply(
                0,
                1,
                TokenUsage {
                    prompt: Some(150),
                    cached: Some(90),
                    completion: None,
                },
            );
        })
        .await;
        turn.write(&dir, Outcome::Ok);

        let lines = read_log(&dir);
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert_eq!(line["source"], "chat");
        assert_eq!(line["model"], "test-model");
        assert_eq!(line["outcome"], "ok");
        assert_eq!(line["llm_calls"], 2);
        assert_eq!(line["calls_with_tools"], 1);
        assert_eq!(line["calls_without_tools"], 1);
        assert_eq!(line["structured_tool_calls"], 2);
        assert_eq!(line["embedded_tool_calls"], 1);
        assert_eq!(line["tool_rounds"], 1);
        assert_eq!(line["zero_tool_turn"], false);
        assert_eq!(line["citation_retry_count"], 0);
        assert_eq!(line["prompt_tokens"], 250);
        assert_eq!(line["cached_tokens"], 90);
        assert_eq!(line["completion_tokens"], 7);
        assert!(line["timestamp"]
            .as_str()
            .is_some_and(|ts| chrono::DateTime::parse_from_rfc3339(ts).is_ok()));
        assert!(line["elapsed_ms"].is_u64() && line["tool_ms"].is_u64());
        assert_eq!(line["tool_call_counts"], json!({}));
        assert_eq!(line["search_index_query_counts"], json!([]));
        assert_eq!(line["search_index_match_paragraphs"], json!([]));
        assert_eq!(line["search_index_match_files"], json!([]));
        assert_eq!(line["search_index_shown_paragraphs"], json!([]));
        assert_eq!(line["search_index_match_at_limit"], json!([]));
        assert_eq!(line["read_unit_unit_counts"], json!([]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn tool_counts_keep_batch_sizes_and_drop_argument_text() {
        let dir = temp_dir();
        let turn = TurnMetrics::new(SOURCE_CHAT);
        let secret_query = "SecretCaseTermXYZ";
        let secret_path = "Clients/SecretMatter/memo.docx";
        let invented = "invented_search_tool";
        let search_one =
            format!(r#"{{"query":"{secret_query}","path_prefix":"{secret_path}"}}"#);
        let search_many = format!(
            r#"{{"query":"{secret_query}","queries":["AltWordingAAA","AltWordingBBB"]}}"#
        );
        let invented_args = format!(r#"{{"query":"{secret_query}"}}"#);
        turn.scope(async {
            turn_started();
            note_tool_calls([
                ("search_index", search_one.as_str()),
                ("search_index", search_many.as_str()),
                ("read_unit", r#"{"cite_no":3}"#),
                (
                    "read_unit",
                    r#"{"cite_nos":[1,2,4],"paragraph_ids":["para-secret-id"]}"#,
                ),
                ("list_notes", "{}"),
                (invented, invented_args.as_str()),
            ]);
        })
        .await;
        turn.write(&dir, Outcome::Ok);

        let logged = std::fs::read_to_string(log_path(&dir)).unwrap();
        for text in [
            secret_query,
            "AltWordingAAA",
            "AltWordingBBB",
            secret_path,
            "SecretMatter",
            "para-secret-id",
            invented,
            "memo.docx",
        ] {
            assert!(!logged.contains(text), "{text} is in the log: {logged}");
        }
        let line = &read_log(&dir)[0];
        assert_eq!(line["tool_call_counts"]["search_index"], 2);
        assert_eq!(line["tool_call_counts"]["read_unit"], 2);
        assert_eq!(line["tool_call_counts"]["list_notes"], 1);
        assert_eq!(line["tool_call_counts"]["unknown"], 1);
        assert!(line["tool_call_counts"].get(invented).is_none());
        assert_eq!(line["search_index_query_counts"], json!([1, 3]));
        assert_eq!(line["search_index_match_paragraphs"], json!([]));
        assert_eq!(line["read_unit_unit_counts"], json!([1, 4]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn rejected_read_unit_calls_are_logged_as_zero_units() {
        let dir = temp_dir();
        let turn = TurnMetrics::new(SOURCE_CHAT);
        turn.scope(async {
            turn_started();
            note_tool_calls([
                ("read_unit", "{}"),
                ("read_unit", ""),
                ("read_unit", "null"),
                ("read_unit", r#"{"cite_no":0}"#),
                ("read_unit", r#"{"articles":[6,7]}"#),
                ("read_unit", r#"{"cite_no":1}"#),
                ("read_unit", r#"{"cite_no":1,"articles":[6,7]}"#),
                ("read_unit", r#"{"cite_no":1,"articles":"3,5"}"#),
                ("read_unit", r#"{"cite_no":1,"start":20,"end":5}"#),
                ("read_unit", r#"{"cite_nos":[1,2,3,4,5,6,7,8,9]}"#),
                (
                    "read_unit",
                    r#"{"cite_no":1,"start":1,"end":9223372036854775807}"#,
                ),
            ]);
        })
        .await;
        turn.write(&dir, Outcome::Ok);
        let line = &read_log(&dir)[0];
        assert_eq!(
            line["read_unit_unit_counts"],
            json!([0, 0, 0, 0, 0, 1, 1, 0, 0, 8, 1])
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn unreported_tokens_are_null_and_a_refused_send_writes_nothing() {
        let dir = temp_dir();
        let refused = TurnMetrics::new(SOURCE_CHAT);
        refused.scope(async {}).await;
        refused.write(&dir, Outcome::Error);
        assert!(!log_path(&dir).exists());

        let turn = TurnMetrics::new(SOURCE_ROUTINE);
        turn.scope(async { turn_started() }).await;
        turn.write(&dir, Outcome::Stopped);
        let line = &read_log(&dir)[0];
        assert_eq!(line["source"], "routine");
        assert_eq!(line["outcome"], "stopped");
        assert_eq!(line["zero_tool_turn"], true);
        assert!(line["prompt_tokens"].is_null());
        assert!(line["cached_tokens"].is_null());
        assert!(line["completion_tokens"].is_null());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_trailing_zero_prompt_count_keeps_the_real_one() {
        let chunk = |prompt: u64| {
            TokenUsage::from_payload(&serde_json::json!({
                "usage": { "prompt_tokens": prompt, "completion_tokens": 3 }
            }))
        };
        let mut usage = chunk(1_200);
        usage.update(chunk(0));
        assert_eq!(usage.prompt, Some(1_200));
        assert_eq!(chunk(0).prompt, None);
    }

    #[test]
    fn a_full_log_moves_aside_once() {
        let dir = temp_dir();
        let path = log_path(&dir);
        for line in ["aaaa", "bbbb", "cccc", "dddd", "eeee"] {
            append_line(&path, line, 12).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "eeee\n");
        let old = path.with_file_name(format!("{LOG_FILE}.1"));
        assert_eq!(std::fs::read_to_string(old).unwrap(), "cccc\ndddd\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_model_file_path_is_logged_as_its_last_part() {
        assert_eq!(model_label("qwen3-30b"), "qwen3-30b");
        assert_eq!(model_label("Qwen/Qwen3-30B"), "Qwen/Qwen3-30B");
        assert_eq!(model_label("/home/someone/models/q.gguf"), "q.gguf");
        assert_eq!(model_label(r"C:\Users\someone\models\q.gguf"), "q.gguf");
        assert_eq!(model_label("D:/models/q.gguf"), "q.gguf");
    }

    #[test]
    fn usage_reads_the_openai_fields() {
        let usage = TokenUsage::from_payload(&json!({
            "usage": {
                "prompt_tokens": 12,
                "completion_tokens": 3,
                "prompt_tokens_details": { "cached_tokens": 8 }
            }
        }));
        assert_eq!(
            usage,
            TokenUsage {
                prompt: Some(12),
                cached: Some(8),
                completion: Some(3),
            }
        );
        assert_eq!(
            TokenUsage::from_payload(&json!({ "usage": null })),
            TokenUsage::default()
        );
    }

    #[tokio::test]
    async fn round_metrics_keep_fixed_codes_and_drop_argument_text() {
        let dir = temp_dir();
        let turn = TurnMetrics::new(SOURCE_CHAT);
        let secret = "SecretRoundTermXYZ";
        let arguments = format!(r#"{{"query":"{secret}","path":"/private/{secret}.txt"}}"#);
        turn.scope(async {
            turn_started();
            set_tool_budget(100);
            set_tool_used(40);
            set_post_budget_rounds(1);
            set_stop_reason(secret);
            note_tool_calls([
                ("search_index", arguments.as_str()),
                (secret, arguments.as_str()),
            ]);
            note_round(RoundRecord {
                tools: vec!["search_index".into(), secret.into()],
                query_counts: vec![2],
                result_codes: vec!["ok".into(), secret.into(), "not_a_code".into()],
                hits_new: 3,
                hits_seen: 1,
                result_tokens: 12,
                tool_ms: 5,
            });
        })
        .await;
        turn.write(&dir, Outcome::Ok);
        let logged = std::fs::read_to_string(log_path(&dir)).unwrap();
        assert!(!logged.contains(secret), "{logged}");
        assert!(!logged.contains("/private/"), "{logged}");
        assert!(!logged.contains("invented_tool"), "{logged}");
        let line = &read_log(&dir)[0];
        assert_eq!(line["stop_reason"], "normal");
        assert_eq!(line["tool_budget_tokens"], 100);
        assert_eq!(line["tool_used_tokens"], 40);
        assert_eq!(line["post_budget_rounds"], 1);
        assert_eq!(
            line["rounds"][0]["tools"],
            json!(["search_index", "unknown"])
        );
        assert_eq!(line["rounds"][0]["query_counts"], json!([2]));
        assert_eq!(
            line["rounds"][0]["result_codes"],
            json!(["ok", "err_runtime", "err_runtime"])
        );
        assert_eq!(line["rounds"][0]["hits_new"], 3);
        assert_eq!(line["rounds"][0]["hits_seen"], 1);
        assert_eq!(line["rounds"][0]["result_tokens"], 12);
        assert_eq!(line["rounds"][0]["tool_ms"], 5);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn search_totals_are_logged_without_query_or_path() {
        let dir = temp_dir();
        let turn = TurnMetrics::new(SOURCE_CHAT);
        turn.scope(async {
            turn_started();
            note_search_totals(Some(12), Some(4), Some(3), Some(false));
        })
        .await;
        turn.write(&dir, Outcome::Ok);
        let line = &read_log(&dir)[0];
        assert_eq!(line["search_index_match_paragraphs"], json!([12]));
        assert_eq!(line["search_index_match_files"], json!([4]));
        assert_eq!(line["search_index_shown_paragraphs"], json!([3]));
        assert_eq!(line["search_index_match_at_limit"], json!([false]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn unknown_file_count_is_logged_as_null() {
        let dir = temp_dir();
        let turn = TurnMetrics::new(SOURCE_CHAT);
        turn.scope(async {
            turn_started();
            note_search_totals(None, None, None, None);
        })
        .await;
        turn.write(&dir, Outcome::Ok);
        let line = &read_log(&dir)[0];
        assert_eq!(line["search_index_match_paragraphs"], json!([null]));
        assert_eq!(line["search_index_match_files"], json!([null]));
        assert_eq!(line["search_index_shown_paragraphs"], json!([null]));
        assert_eq!(line["search_index_match_at_limit"], json!([null]));
        let _ = std::fs::remove_dir_all(dir);
    }
}
