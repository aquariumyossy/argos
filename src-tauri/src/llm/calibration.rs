//! Corrects the default token estimate with the prompt size the server reported.
//!
//! The ratio is real tokens over estimated tokens for the last request of a
//! conversation. `estimate * ratio` is then the reported count for what was
//! already sent, plus a scaled estimate for what was not sent yet.

use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::Mutex;

use crate::llm::context::{meter_request_tokens, ChatTurn};

const MIN_RATIO: f64 = 0.75;
const MAX_RATIO: f64 = 2.0;
/// A report below this is not the whole prompt. Some servers count only the
/// part that was not cached.
const IMPLAUSIBLE_RATIO: f64 = 0.5;
/// Budgets move in steps of this size, so a small change of the ratio does not
/// shorten the same text differently on the next send.
const WINDOW_STEPS_PER_UNIT: f64 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Calibration(f64);

impl Default for Calibration {
    fn default() -> Self {
        Self(1.0)
    }
}

impl Calibration {
    /// Learn from one finished request: the messages sent, the tool schema
    /// (0 when none was sent), and `usage.prompt_tokens`.
    pub fn observe(
        &mut self,
        prompt_tokens: Option<u64>,
        turns: &[ChatTurn],
        schema_tokens: usize,
    ) {
        let Some(real) = prompt_tokens else {
            return;
        };
        // Images are estimated from their byte size and say nothing about text.
        if turns.iter().any(|turn| !turn.images.is_empty()) {
            return;
        }
        let estimated = meter_request_tokens(turns, schema_tokens);
        if estimated == 0 {
            return;
        }
        let ratio = real as f64 / estimated as f64;
        if ratio >= IMPLAUSIBLE_RATIO {
            self.0 = ratio.clamp(MIN_RATIO, MAX_RATIO);
        }
    }

    /// An estimate, in the server's tokens.
    pub fn tokens(self, estimated: usize) -> usize {
        (estimated as f64 * self.0).ceil() as usize
    }

    /// The context limit, in estimated tokens.
    pub fn window(self, limit_tokens: usize) -> usize {
        let ratio = (self.0 * WINDOW_STEPS_PER_UNIT - 1e-9).ceil() / WINDOW_STEPS_PER_UNIT;
        (limit_tokens as f64 / ratio).floor() as usize
    }
}

fn threads() -> &'static Mutex<HashMap<String, Calibration>> {
    static MAP: OnceLock<Mutex<HashMap<String, Calibration>>> = OnceLock::new();
    MAP.get_or_init(Default::default)
}

/// Kept for this run of the app only. Until a reply arrives the ratio is 1.
pub fn for_thread(thread_id: &str) -> Calibration {
    threads().lock().get(thread_id).copied().unwrap_or_default()
}

pub fn remember(thread_id: &str, calibration: Calibration) {
    if !thread_id.is_empty() {
        threads().lock().insert(thread_id.to_string(), calibration);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::context::{ChatImage, ChatTurn};

    fn request() -> Vec<ChatTurn> {
        // 1_000 tokens of text and 4 for the message.
        vec![ChatTurn::text("user", "abc".repeat(1_000))]
    }

    fn observed(prompt_tokens: Option<u64>) -> Calibration {
        let mut calibration = Calibration::default();
        calibration.observe(prompt_tokens, &request(), 996);
        calibration
    }

    #[test]
    fn real_usage_replaces_the_estimate_of_what_was_sent() {
        assert_eq!(meter_request_tokens(&request(), 996), 2_000);
        let calibration = observed(Some(1_600));
        assert_eq!(calibration.tokens(2_000), 1_600);
        // The unsent part is estimated at the same ratio.
        assert_eq!(calibration.tokens(2_500), 2_000);
        assert_eq!(calibration.window(100_000), 125_000);
    }

    #[test]
    fn missing_or_implausible_usage_keeps_the_previous_ratio() {
        assert_eq!(observed(None), Calibration::default());
        assert_eq!(observed(Some(999)), Calibration::default());
        let mut calibration = observed(Some(1_600));
        calibration.observe(None, &request(), 996);
        calibration.observe(Some(40), &request(), 996);
        assert_eq!(calibration.tokens(2_000), 1_600);
    }

    #[test]
    fn the_ratio_is_clamped() {
        assert_eq!(observed(Some(1_100)).tokens(2_000), 1_500);
        assert_eq!(observed(Some(90_000)).tokens(2_000), 4_000);
    }

    #[test]
    fn a_request_with_images_is_not_used() {
        let mut turns = request();
        turns[0].images.push(ChatImage {
            mime: "image/jpeg".into(),
            bytes: vec![0; 96_000],
        });
        let mut calibration = Calibration::default();
        calibration.observe(Some(5_000), &turns, 0);
        assert_eq!(calibration, Calibration::default());
    }

    #[test]
    fn budgets_move_in_steps() {
        assert_eq!(observed(Some(1_610)).window(100_000), 117_647);
        assert_eq!(observed(Some(1_690)).window(100_000), 117_647);
        assert_eq!(Calibration::default().window(100_000), 100_000);
    }

    #[test]
    fn the_summary_trigger_follows_the_real_count() {
        use crate::llm::context::summary_trigger_reached;
        // 80% of the 78_000 denominator at 120_000 is 62_400.
        assert!(summary_trigger_reached(
            Calibration::default().tokens(62_400),
            120_000
        ));
        assert!(!summary_trigger_reached(
            Calibration::default().tokens(62_399),
            120_000
        ));
        assert!(!summary_trigger_reached(
            Calibration(0.8).tokens(77_998),
            120_000
        ));
        assert!(summary_trigger_reached(
            Calibration(0.8).tokens(78_000),
            120_000
        ));
        assert!(!summary_trigger_reached(
            Calibration(1.5).tokens(41_599),
            120_000
        ));
        assert!(summary_trigger_reached(
            Calibration(1.5).tokens(41_600),
            120_000
        ));
    }

    #[test]
    fn each_thread_keeps_its_own_ratio() {
        let id = uuid::Uuid::new_v4().to_string();
        assert_eq!(for_thread(&id), Calibration::default());
        remember(&id, observed(Some(1_600)));
        assert_eq!(for_thread(&id).tokens(2_000), 1_600);
        assert_eq!(for_thread(""), Calibration::default());
    }
}
