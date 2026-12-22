//! Elapsed time and generated-token counts for one finished chat answer.

use serde_json::Value;

use crate::llm::context::estimate_tokens;
use crate::llm::{StreamOutcome, ToolCall};

/// Token counts and the generated text of every kept model round in one send.
#[derive(Debug, Clone, Default)]
pub struct AnswerTokenTally {
    rounds: Vec<Option<u32>>,
    generated: String,
    predicted_ms: Vec<Option<f64>>,
    measured_decode_ms: Vec<Option<u64>>,
}

impl AnswerTokenTally {
    pub fn record_outcome(&mut self, outcome: &StreamOutcome) {
        self.record_round(
            outcome.completion_tokens,
            &outcome.reasoning,
            &outcome.content,
            &outcome.tool_calls,
        );
        if let Some(last) = self.predicted_ms.last_mut() {
            *last = outcome.predicted_ms.filter(|ms| ms.is_finite() && *ms > 0.0);
        }
        if let Some(last) = self.measured_decode_ms.last_mut() {
            *last = outcome.decode_ms.filter(|ms| *ms > 0);
        }
    }

    pub fn record_round(
        &mut self,
        completion_tokens: Option<u32>,
        reasoning: &str,
        content: &str,
        tool_calls: &[ToolCall],
    ) {
        self.rounds.push(completion_tokens);
        self.predicted_ms.push(None);
        self.measured_decode_ms.push(None);
        self.generated.push_str(reasoning);
        self.generated.push_str(content);
        for call in tool_calls {
            self.generated.push_str(&call.name);
            self.generated.push_str(&call.arguments);
        }
    }

    /// Server `timings.predicted_ms` when every kept round reported it.
    /// Otherwise the sum of first-chunk-to-end measurements. `None` when neither
    /// source produced a positive duration, so the footer falls back to elapsed.
    pub fn finish_decode_ms(&self) -> Option<i64> {
        if self.rounds.is_empty() {
            return None;
        }
        if self.predicted_ms.iter().all(Option::is_some) {
            let total: f64 = self.predicted_ms.iter().map(|ms| ms.unwrap_or(0.0)).sum();
            return positive_ms(total.round() as i64);
        }
        let mut total = 0u64;
        let mut any = false;
        for ms in &self.measured_decode_ms {
            if let Some(value) = ms {
                total = total.saturating_add(*value);
                any = true;
            }
        }
        if !any {
            return None;
        }
        positive_ms(i64::try_from(total).unwrap_or(i64::MAX))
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

fn positive_ms(ms: i64) -> Option<i64> {
    (ms > 0).then_some(ms)
}

/// llama.cpp / OpenAI-compatible `timings.predicted_ms` (decode only).
pub fn predicted_ms_from_payload(value: &Value) -> Option<f64> {
    let raw = value
        .pointer("/timings/predicted_ms")
        .or_else(|| value.pointer("/usage/timings/predicted_ms"))
        .or_else(|| value.get("predicted_ms"))?;
    json_f64(raw).filter(|ms| ms.is_finite() && *ms > 0.0)
}

fn json_f64(value: &Value) -> Option<f64> {
    if let Some(n) = value.as_f64() {
        return Some(n);
    }
    if let Some(n) = value.as_u64() {
        return Some(n as f64);
    }
    if let Some(n) = value.as_i64() {
        return Some(n as f64);
    }
    None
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

/// Duration used for tok/s. Prefer decode time; fall back to wall-clock elapsed.
pub fn tps_duration_ms(elapsed_ms: u64, decode_ms: Option<u64>) -> u64 {
    match decode_ms {
        Some(ms) if ms > 0 => ms,
        _ => elapsed_ms,
    }
}

/// Footer line such as `1分23秒 ・ 42.5 tok/s`. Empty when metrics cannot be shown.
/// The left time is always wall-clock elapsed. tok/s uses decode time when present.
pub fn format_answer_metrics(elapsed_ms: u64, tokens: u32, estimated: bool) -> String {
    format_answer_metrics_with_decode(elapsed_ms, None, tokens, estimated)
}

pub fn format_answer_metrics_with_decode(
    elapsed_ms: u64,
    decode_ms: Option<u64>,
    tokens: u32,
    estimated: bool,
) -> String {
    let Some(tps) = average_tps(tokens, tps_duration_ms(elapsed_ms, decode_ms)) else {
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
    fn tok_s_uses_decode_time_and_keeps_wall_clock_on_the_left() {
        assert_eq!(
            format_answer_metrics_with_decode(14_000, Some(4_000), 128, false),
            "14秒 ・ 32.0 tok/s"
        );
        assert_eq!(
            format_answer_metrics_with_decode(14_000, None, 128, false),
            format_answer_metrics(14_000, 128, false)
        );
        assert_eq!(tps_duration_ms(14_000, Some(0)), 14_000);
        assert_eq!(tps_duration_ms(14_000, None), 14_000);
    }

    #[test]
    fn predicted_ms_is_preferred_when_every_round_reports_it() {
        let payload = json!({
            "timings": { "prompt_ms": 800.0, "predicted_ms": 1500.5, "predicted_n": 40 }
        });
        assert_eq!(predicted_ms_from_payload(&payload), Some(1500.5));
        assert_eq!(
            predicted_ms_from_payload(&json!({ "usage": { "timings": { "predicted_ms": 20 } } })),
            Some(20.0)
        );
        assert_eq!(predicted_ms_from_payload(&json!({ "choices": [] })), None);

        let mut tally = AnswerTokenTally::default();
        tally.record_round(Some(10), "考え", "", &[]);
        tally.predicted_ms[0] = Some(1_000.0);
        tally.measured_decode_ms[0] = Some(1_200);
        tally.record_round(Some(7), "", "答え", &[]);
        tally.predicted_ms[1] = Some(500.4);
        tally.measured_decode_ms[1] = Some(800);
        assert_eq!(tally.finish_decode_ms(), Some(1_500));
    }

    #[test]
    fn missing_predicted_ms_falls_back_to_first_chunk_measurements() {
        let mut tally = AnswerTokenTally::default();
        tally.record_round(Some(10), "", "途中", &[]);
        tally.measured_decode_ms[0] = Some(400);
        tally.record_round(Some(8), "", "答え", &[]);
        tally.predicted_ms[1] = Some(900.0);
        tally.measured_decode_ms[1] = Some(600);
        assert_eq!(tally.finish_decode_ms(), Some(1_000));
    }

    #[test]
    fn decode_ms_is_absent_when_no_round_measured_it() {
        let mut tally = AnswerTokenTally::default();
        tally.record_round(None, "", "答え", &[]);
        assert_eq!(tally.finish_decode_ms(), None);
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
