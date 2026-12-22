//! Local-time schedule math for 行動予定.
//! Missed slots collapse to a single due run. The next slot is always computed
//! from "now", never by replaying every interval that passed while the PC slept.

use chrono::{
    DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Weekday,
};

/// How a routine repeats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Schedule {
    Daily {
        hour: u32,
        minute: u32,
    },
    Weekly {
        hour: u32,
        minute: u32,
        /// ISO weekday numbers: 1 = Monday … 7 = Sunday.
        weekdays: Vec<u32>,
    },
    Interval {
        minutes: u32,
    },
    Once {
        at: NaiveDateTime,
    },
}

impl Schedule {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Schedule::Daily { .. } => "daily",
            Schedule::Weekly { .. } => "weekly",
            Schedule::Interval { .. } => "interval",
            Schedule::Once { .. } => "once",
        }
    }
}

/// Parse `HH:MM` in 24-hour local time.
pub fn parse_hhmm(raw: &str) -> Result<(u32, u32), String> {
    let text = raw.trim();
    let Some((h, m)) = text.split_once(':') else {
        return Err("時刻は HH:MM で指定してください。".into());
    };
    let hour: u32 = h
        .trim()
        .parse()
        .map_err(|_| "時刻は HH:MM で指定してください。".to_string())?;
    let minute: u32 = m
        .trim()
        .parse()
        .map_err(|_| "時刻は HH:MM で指定してください。".to_string())?;
    if hour > 23 || minute > 59 {
        return Err("時刻は 00:00 から 23:59 までです。".into());
    }
    Ok((hour, minute))
}

pub fn format_hhmm(hour: u32, minute: u32) -> String {
    format!("{hour:02}:{minute:02}")
}

/// Next occurrence strictly after `after`. `None` when a one-shot is already past
/// and the caller should treat it as due-or-expired separately.
pub fn next_run_after(schedule: &Schedule, after: DateTime<Local>) -> Option<DateTime<Local>> {
    match schedule {
        Schedule::Daily { hour, minute } => Some(next_daily(after, *hour, *minute)),
        Schedule::Weekly {
            hour,
            minute,
            weekdays,
        } => next_weekly(after, *hour, *minute, weekdays),
        Schedule::Interval { minutes } => {
            let mins = i64::from((*minutes).max(1));
            Some(after + Duration::minutes(mins))
        }
        Schedule::Once { at } => {
            let slot = local_from_naive(*at)?;
            if slot > after {
                Some(slot)
            } else {
                None
            }
        }
    }
}

/// First `next_run_at` when a routine is created or re-enabled.
/// Daily / weekly / one-shot that already passed today wait for the next slot,
/// except a one-shot whose time is already past, which is due immediately.
pub fn initial_next_run(schedule: &Schedule, now: DateTime<Local>) -> DateTime<Local> {
    match schedule {
        Schedule::Once { at } => local_from_naive(*at).unwrap_or(now),
        Schedule::Interval { minutes } => now + Duration::minutes(i64::from((*minutes).max(1))),
        other => next_run_after(other, now).unwrap_or(now),
    }
}

/// After a run (scheduled or 今すぐ実行), the following automatic slot.
/// A one-shot whose time is still ahead stays scheduled.
pub fn next_after_run(schedule: &Schedule, now: DateTime<Local>) -> Option<DateTime<Local>> {
    match schedule {
        Schedule::Once { at } => {
            let slot = local_from_naive(*at)?;
            (slot > now).then_some(slot)
        }
        other => next_run_after(other, now),
    }
}

/// True when an enabled routine should enter the queue.
/// A stored `next_run_at` in the past is due once. Several missed slots still
/// produce a single due, because the next stamp is rewritten from now after the run.
pub fn is_due(enabled: bool, next_run_at: i64, now_ts: i64) -> bool {
    enabled && next_run_at > 0 && now_ts >= next_run_at
}

/// Collapse a backlog: given the stored next stamp and now, return whether to
/// fire once. The caller then writes `next_after_run`. Never returns a count > 1.
pub fn missed_run_fires_once(enabled: bool, next_run_at: i64, now_ts: i64) -> bool {
    is_due(enabled, next_run_at, now_ts)
}

fn next_daily(after: DateTime<Local>, hour: u32, minute: u32) -> DateTime<Local> {
    let today = slot_on(after.date_naive(), hour, minute);
    if today > after {
        today
    } else {
        slot_on(after.date_naive() + Duration::days(1), hour, minute)
    }
}

fn next_weekly(
    after: DateTime<Local>,
    hour: u32,
    minute: u32,
    weekdays: &[u32],
) -> Option<DateTime<Local>> {
    let days = normalize_weekdays(weekdays);
    if days.is_empty() {
        return None;
    }
    for offset in 0..8 {
        let date = after.date_naive() + Duration::days(offset);
        let iso = iso_weekday(date);
        if !days.contains(&iso) {
            continue;
        }
        let slot = slot_on(date, hour, minute);
        if slot > after {
            return Some(slot);
        }
    }
    None
}

pub fn normalize_weekdays(weekdays: &[u32]) -> Vec<u32> {
    let mut days: Vec<u32> = weekdays
        .iter()
        .copied()
        .filter(|d| (1..=7).contains(d))
        .collect();
    days.sort_unstable();
    days.dedup();
    days
}

fn iso_weekday(date: NaiveDate) -> u32 {
    match date.weekday() {
        Weekday::Mon => 1,
        Weekday::Tue => 2,
        Weekday::Wed => 3,
        Weekday::Thu => 4,
        Weekday::Fri => 5,
        Weekday::Sat => 6,
        Weekday::Sun => 7,
    }
}

fn slot_on(date: NaiveDate, hour: u32, minute: u32) -> DateTime<Local> {
    let time = NaiveTime::from_hms_opt(hour.min(23), minute.min(59), 0).unwrap_or(NaiveTime::MIN);
    first_valid_local(date, time)
}

/// Walk forward on `date` until the local clock accepts the time.
/// A skipped DST hour must not fall back to `Local::now()`, which can be in the past.
fn first_valid_local(date: NaiveDate, start: NaiveTime) -> DateTime<Local> {
    let naive = first_valid_naive(date, start, |candidate| {
        local_from_naive(candidate).is_some()
    });
    local_from_naive(naive).unwrap_or_else(|| {
        local_from_naive(NaiveDateTime::new(date + Duration::days(1), NaiveTime::MIN))
            .unwrap_or_else(|| Local.from_utc_datetime(&date.and_time(NaiveTime::MIN)))
    })
}

pub fn first_valid_naive(
    date: NaiveDate,
    start: NaiveTime,
    valid: impl Fn(NaiveDateTime) -> bool,
) -> NaiveDateTime {
    let mut time = start;
    for _ in 0..(24 * 60) {
        let candidate = NaiveDateTime::new(date, time);
        if valid(candidate) {
            return candidate;
        }
        let (next, overflow_days) = time.overflowing_add_signed(Duration::minutes(1));
        if overflow_days != 0 {
            break;
        }
        time = next;
    }
    NaiveDateTime::new(date + Duration::days(1), NaiveTime::MIN)
}

fn local_from_naive(naive: NaiveDateTime) -> Option<DateTime<Local>> {
    naive
        .and_local_timezone(Local)
        .single()
        .or_else(|| naive.and_local_timezone(Local).earliest())
}

pub fn parse_once_at(raw: &str) -> Result<NaiveDateTime, String> {
    let text = raw.trim().replace('T', " ");
    NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M:%S"))
        .map_err(|_| "日時は YYYY-MM-DD HH:MM で指定してください。".into())
}

pub fn format_once_at(at: NaiveDateTime) -> String {
    at.format("%Y-%m-%dT%H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn local(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(y, m, d, hh, mm, 0)
            .single()
            .expect("local datetime")
    }

    #[test]
    fn daily_next_is_today_when_the_clock_has_not_reached_it() {
        let now = local(2026, 12, 22, 7, 0);
        let next = next_run_after(&Schedule::Daily { hour: 8, minute: 0 }, now).unwrap();
        assert_eq!(next, local(2026, 12, 22, 8, 0));
    }

    #[test]
    fn daily_next_is_tomorrow_after_the_slot() {
        let now = local(2026, 12, 22, 8, 0);
        let next = next_run_after(&Schedule::Daily { hour: 8, minute: 0 }, now).unwrap();
        assert_eq!(next, local(2026, 12, 23, 8, 0));
    }

    #[test]
    fn weekly_skips_days_that_are_not_listed() {
        // 2026-12-22 is a Tuesday.
        let now = local(2026, 12, 22, 9, 0);
        let schedule = Schedule::Weekly {
            hour: 8,
            minute: 30,
            weekdays: vec![1, 5],
        };
        let next = next_run_after(&schedule, now).unwrap();
        assert_eq!(next, local(2026, 12, 25, 8, 30));
    }

    #[test]
    fn weekly_uses_today_when_the_weekday_matches_and_time_is_ahead() {
        let now = local(2026, 12, 22, 7, 0);
        let schedule = Schedule::Weekly {
            hour: 8,
            minute: 0,
            weekdays: vec![2],
        };
        let next = next_run_after(&schedule, now).unwrap();
        assert_eq!(next, local(2026, 12, 22, 8, 0));
    }

    #[test]
    fn interval_adds_minutes_from_the_anchor() {
        let now = local(2026, 12, 22, 10, 0);
        let next = next_run_after(&Schedule::Interval { minutes: 30 }, now).unwrap();
        assert_eq!(next, local(2026, 12, 22, 10, 30));
    }

    #[test]
    fn once_in_the_future_is_that_instant() {
        let now = local(2026, 12, 22, 10, 0);
        let at = NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2026, 12, 23).unwrap(),
            NaiveTime::from_hms_opt(9, 15, 0).unwrap(),
        );
        let next = next_run_after(&Schedule::Once { at }, now).unwrap();
        assert_eq!(next, local(2026, 12, 23, 9, 15));
    }

    #[test]
    fn once_still_ahead_stays_scheduled_after_an_early_run() {
        let now = local(2026, 12, 22, 10, 0);
        let at = NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2026, 12, 23).unwrap(),
            NaiveTime::from_hms_opt(9, 15, 0).unwrap(),
        );
        let next = next_after_run(&Schedule::Once { at }, now).unwrap();
        assert_eq!(next, local(2026, 12, 23, 9, 15));
    }

    #[test]
    fn skipped_local_minute_advances_on_the_same_date() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        let start = NaiveTime::from_hms_opt(2, 30, 0).unwrap();
        let found = first_valid_naive(date, start, |candidate| {
            candidate.time() >= NaiveTime::from_hms_opt(3, 0, 0).unwrap()
        });
        assert_eq!(found.date(), date);
        assert_eq!(found.time(), NaiveTime::from_hms_opt(3, 0, 0).unwrap());
        assert_ne!(found, Local::now().naive_local());
    }

    #[test]
    fn once_in_the_past_has_no_later_slot() {
        let now = local(2026, 12, 22, 10, 0);
        let at = NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2026, 12, 22).unwrap(),
            NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
        );
        assert!(next_run_after(&Schedule::Once { at }, now).is_none());
        assert_eq!(
            initial_next_run(&Schedule::Once { at }, now),
            local(2026, 12, 22, 9, 0)
        );
    }

    #[test]
    fn missed_daily_slots_are_due_once_not_once_per_day() {
        let monday_slot = local(2026, 12, 21, 8, 0).timestamp();
        let wednesday_morning = local(2026, 12, 23, 10, 0);
        assert!(missed_run_fires_once(
            true,
            monday_slot,
            wednesday_morning.timestamp()
        ));
        let next =
            next_after_run(&Schedule::Daily { hour: 8, minute: 0 }, wednesday_morning).unwrap();
        assert_eq!(next, local(2026, 12, 24, 8, 0));
        assert!(!missed_run_fires_once(
            true,
            next.timestamp(),
            wednesday_morning.timestamp()
        ));
    }

    #[test]
    fn missed_interval_does_not_replay_every_gap() {
        let stored = local(2026, 12, 22, 8, 0).timestamp();
        let now = local(2026, 12, 22, 10, 5);
        assert!(missed_run_fires_once(true, stored, now.timestamp()));
        let next = next_after_run(&Schedule::Interval { minutes: 30 }, now).unwrap();
        assert_eq!(next, local(2026, 12, 22, 10, 35));
        let mut fires = 0;
        let mut stamp = stored;
        let mut cursor = now;
        while missed_run_fires_once(true, stamp, cursor.timestamp()) {
            fires += 1;
            stamp = next_after_run(&Schedule::Interval { minutes: 30 }, cursor)
                .unwrap()
                .timestamp();
            cursor += Duration::minutes(1);
            if fires > 3 {
                break;
            }
        }
        assert_eq!(fires, 1);
    }

    #[test]
    fn disabled_routines_are_never_due() {
        assert!(!is_due(false, 1, 100));
        assert!(!missed_run_fires_once(false, 1, 100));
    }

    #[test]
    fn parse_hhmm_rejects_out_of_range() {
        assert_eq!(parse_hhmm("08:05").unwrap(), (8, 5));
        assert!(parse_hhmm("24:00").is_err());
        assert!(parse_hhmm("8").is_err());
    }
}
