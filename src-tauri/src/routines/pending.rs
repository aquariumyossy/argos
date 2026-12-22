//! Pending / unread routine results and the shared badge count.

/// Quiet-mode sentinel. The model writes this when nothing changed.
pub const QUIET_SENTINEL: &str = "【該当なし】";

pub const PENDING_ALWAYS: &str = "always";
pub const PENDING_ON_FINDINGS: &str = "on_findings";

pub fn normalize_pending_mode(raw: &str) -> &'static str {
    match raw.trim() {
        PENDING_ON_FINDINGS | "findings" | "quiet" => PENDING_ON_FINDINGS,
        _ => PENDING_ALWAYS,
    }
}

/// Whether a finished run should wait for the user to open it.
pub fn should_mark_pending(mode: &str, result: &str, failed: bool) -> bool {
    if failed {
        return true;
    }
    if normalize_pending_mode(mode) == PENDING_ALWAYS {
        return true;
    }
    !is_quiet_result(result)
}

pub fn is_quiet_result(result: &str) -> bool {
    let trimmed = result.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed == QUIET_SENTINEL {
        return true;
    }
    trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .all(|line| line == QUIET_SENTINEL)
}

/// Strip the sentinel from text shown to the user. Empty after stripping stays empty.
pub fn display_result(result: &str) -> String {
    let mut lines: Vec<&str> = result
        .lines()
        .filter(|line| line.trim() != QUIET_SENTINEL)
        .collect();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n").trim().to_string()
}

/// Taskbar overlay text. Empty when the count is 0. `9+` from 10 up.
pub fn badge_label(count: u32) -> String {
    match count {
        0 => String::new(),
        1..=9 => count.to_string(),
        _ => "9+".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_mode_marks_every_success_pending() {
        assert!(should_mark_pending(PENDING_ALWAYS, "新着が2件あります。", false));
        assert!(should_mark_pending(PENDING_ALWAYS, QUIET_SENTINEL, false));
    }

    #[test]
    fn findings_mode_stays_quiet_on_the_sentinel() {
        assert!(!should_mark_pending(
            PENDING_ON_FINDINGS,
            QUIET_SENTINEL,
            false
        ));
        assert!(!should_mark_pending(PENDING_ON_FINDINGS, "  【該当なし】\n", false));
        assert!(should_mark_pending(
            PENDING_ON_FINDINGS,
            "未読メールが1件あります。",
            false
        ));
        assert!(should_mark_pending(PENDING_ON_FINDINGS, "", true));
    }

    #[test]
    fn badge_label_caps_at_nine_plus() {
        assert_eq!(badge_label(0), "");
        assert_eq!(badge_label(1), "1");
        assert_eq!(badge_label(9), "9");
        assert_eq!(badge_label(10), "9+");
        assert_eq!(badge_label(42), "9+");
    }

    #[test]
    fn display_result_drops_the_sentinel_line() {
        assert_eq!(display_result("まとめです。\n【該当なし】"), "まとめです。");
        assert_eq!(display_result(QUIET_SENTINEL), "");
    }
}
