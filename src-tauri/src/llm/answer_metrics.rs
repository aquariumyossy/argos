//! Elapsed time and generated-token counts for one finished chat answer.

use serde_json::Value;

use crate::llm::context::estimate_tokens;
use crate::llm::{StreamOutcome, ToolCall};

/// Token counts and the generated text of every kept model round in one send.
#[derive(Debug, Clone, Default)]
pub struct AnswerTokenTally {
    rounds: Vec<Option<u32>>,
    generated: String,
}

impl AnswerTokenTally {
    pub fn record_outcome(&mut self, outcome: &StreamOutcome) {
        self.record_round(
            outcome.completion_tokens,
            &outcome.reasoning,
            &outcome.content,
            &outcome.tool_calls,
        );
    }

    pub fn record_round(
        &mut self,
        completion_tokens: Option<u32>,
        reasoning: &str,
        content: &str,
        tool_calls: &[ToolCall],
    ) {
        self.rounds.push(completion_tokens);
        self.generated.push_str(reasoning);
        self.generated.push_str(content);
        for call in tool_calls {
            self.generated.push_str(&call.name);
            self.generated.push_str(&call.arguments);
        }
    }

    /// Actual server counts only when every kept round reported `completion_tokens`.
    /// Otherwise the whole send is estimated from the generated text.
    pub fn finish(&self) -> (u32, bool) {
        if !self.rounds.is_empty() && self.rounds.iter().all(Option::is_some) {
            let total = self
                .rounds
                .iter()
                .map(|count| count.unwrap_or(0))
                .fold(0u32, u32::saturating_add);
            (total, false)
        } else {
            (estimate_generated_tokens(&self.generated), true)
        }
    }
}

/// `usage.completion_tokens` from an OpenAI-compatible payload. `null` usage is missing.
pub fn completion_tokens_from_payload(value: &Value) -> Option<u32> {
    let usage = value.get("usage")?;
    if usage.is_null() {
        return None;
    }
    json_u32(usage.get("completion_tokens")?).filter(|&n| n > 0)
}

fn json_u32(value: &Value) -> Option<u32> {
    if let Some(n) = value.as_u64() {
        return u32::try_from(n).ok();
    }
    if let Some(n) = value.as_i64() {
        return u32::try_from(n).ok();
    }
    None
}

/// Japanese text is about 1.6 characters per token, same as the context meter.
pub fn estimate_generated_tokens(text: &str) -> u32 {
    u32::try_from(estimate_tokens(text)).unwrap_or(u32::MAX)
}

/// Tokens per second. `None` when elapsed time is 0 or the result is not finite.
pub fn average_tps(tokens: u32, elapsed_ms: u64) -> Option<f64> {
    if elapsed_ms == 0 || tokens == 0 {
        return None;
    }
    let tps = (tokens as f64) / (elapsed_ms as f64 / 1000.0);
    tps.is_finite().then_some(tps)
}

/// Footer line such as `1分23秒 ・ 42.5 tok/s`. Empty when metrics cannot be shown.
pub fn format_answer_metrics(elapsed_ms: u64, tokens: u32, estimated: bool) -> String {
    let Some(tps) = average_tps(tokens, elapsed_ms) else {
        return String::new();
    };
    let seconds_total = elapsed_ms.saturating_add(500) / 1000;
    let seconds_total = seconds_total.max(1);
    let time = if seconds_total < 60 {
        format!("{seconds_total}秒")
    } else {
        format!("{}分{}秒", seconds_total / 60, seconds_total % 60)
    };
    let prefix = if estimated { "約" } else { "" };
    format!("{time} ・ {prefix}{tps:.1} tok/s")
}

/// Persistable elapsed milliseconds. Caps at `i64::MAX` and keeps a finished
/// answer above 0 ms so a later reopen can still show the footer.
pub fn elapsed_ms_for_store(elapsed: std::time::Duration, tokens: u32) -> i64 {
    let ms = elapsed.as_millis();
    let stored = i64::try_from(ms).unwrap_or(i64::MAX);
    if stored <= 0 && tokens > 0 {
        1
    } else {
        stored
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCall;
    use serde_json::json;

    #[test]
    fn reads_completion_tokens_and_ignores_null_usage() {
        let payload = json!({
            "choices": [],
            "usage": { "prompt_tokens": 10, "completion_tokens": 42, "total_tokens": 52 }
        });
        assert_eq!(completion_tokens_from_payload(&payload), Some(42));
        assert_eq!(
            completion_tokens_from_payload(&json!({ "usage": null })),
            None
        );
        assert_eq!(
            completion_tokens_from_payload(&json!({ "choices": [] })),
            None
        );
        assert_eq!(
            completion_tokens_from_payload(&json!({ "usage": { "prompt_tokens": 3 } })),
            None
        );
    }

    #[test]
    fn zero_completion_tokens_are_missing_and_do_not_replace_a_real_count() {
        assert_eq!(
            completion_tokens_from_payload(&json!({
                "usage": { "completion_tokens": 0 }
            })),
            None
        );
        let mut kept = None;
        for payload in [
            json!({ "usage": { "completion_tokens": 21 } }),
            json!({ "usage": { "completion_tokens": 0 } }),
        ] {
            if let Some(tokens) = completion_tokens_from_payload(&payload) {
                kept = Some(tokens);
            }
        }
        assert_eq!(kept, Some(21));

        let mut tally = AnswerTokenTally::default();
        tally.record_round(
            completion_tokens_from_payload(&json!({ "usage": { "completion_tokens": 0 } })),
            "",
            "あいうえ",
            &[],
        );
        let (tokens, estimated) = tally.finish();
        assert!(estimated);
        assert_eq!(tokens, estimate_generated_tokens("あいうえ"));
    }

    #[test]
    fn actual_counts_require_every_round() {
        let mut tally = AnswerTokenTally::default();
        tally.record_round(Some(10), "考え", "", &[]);
        tally.record_round(
            Some(7),
            "",
            "答え",
            &[ToolCall {
                id: "c1".into(),
                name: "search_index".into(),
                arguments: "{\"query\":\"民法\"}".into(),
            }],
        );
        assert_eq!(tally.finish(), (17, false));

        let mut mixed = AnswerTokenTally::default();
        mixed.record_round(Some(10), "あいうえ", "", &[]);
        mixed.record_round(None, "", "かきくけ", &[]);
        let (tokens, estimated) = mixed.finish();
        assert!(estimated);
        assert_eq!(tokens, estimate_generated_tokens("あいうえかきくけ"));
    }

    #[test]
    fn missing_usage_estimates_reasoning_tools_and_content() {
        let mut tally = AnswerTokenTally::default();
        tally.record_round(
            None,
            "思考",
            "本文",
            &[ToolCall {
                id: "c1".into(),
                name: "read_unit".into(),
                arguments: "{}".into(),
            }],
        );
        let (tokens, estimated) = tally.finish();
        assert!(estimated);
        assert_eq!(tokens, estimate_generated_tokens("思考本文read_unit{}"));
        assert!(tokens > 0);
    }

    #[test]
    fn average_tps_guards_zero_elapsed_and_formats_the_footer() {
        assert_eq!(average_tps(10, 0), None);
        assert_eq!(average_tps(0, 1_000), None);
        let tps = average_tps(85, 2_000).unwrap();
        assert!((tps - 42.5).abs() < 1e-9);

        assert_eq!(
            format_answer_metrics(12_000, 660, false),
            "12秒 ・ 55.0 tok/s"
        );
        assert_eq!(
            format_answer_metrics(83_000, 3_527, false),
            "1分23秒 ・ 42.5 tok/s"
        );
        assert_eq!(
            format_answer_metrics(83_000, 3_527, true),
            "1分23秒 ・ 約42.5 tok/s"
        );
        assert_eq!(format_answer_metrics(0, 10, false), "");
        assert_eq!(format_answer_metrics(1_000, 0, true), "");
    }

    #[test]
    fn stored_elapsed_is_never_zero_when_tokens_exist() {
        assert_eq!(
            elapsed_ms_for_store(std::time::Duration::from_millis(0), 4),
            1
        );
        assert_eq!(
            elapsed_ms_for_store(std::time::Duration::from_millis(0), 0),
            0
        );
        assert_eq!(
            elapsed_ms_for_store(std::time::Duration::from_millis(1_500), 4),
            1_500
        );
    }
}
