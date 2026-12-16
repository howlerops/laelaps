//! Schedules: five-field cron expressions in UTC, the next time one matches, and a stable
//! jitter per trigger and time.
//!
//! The fields are minute (0-59), hour (0-23), day of month (1-31), month (1-12) and day of
//! week (0-7, 0 and 7 are Sunday). Each is `*`, a number, a range `a-b`, a step `*/n` or
//! `a-b/n`, or a comma list of those. As in classic cron, when both the day of month and the
//! day of week are restricted, a day matching either one matches.

use sha2::{Digest, Sha256};

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;
/// How far ahead [`Cron::next_after`] looks before it gives up (a `30 2 31 2 *` never matches).
const HORIZON_DAYS: i64 = 4 * 366;
/// The longest jitter a schedule may ask for.
pub const MAX_JITTER_SECS: u64 = 3600;

/// A parsed cron expression: the allowed values of each field as bit sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u32,
    days: u32,
    months: u16,
    weekdays: u8,
    any_day: bool,
    any_weekday: bool,
}

fn field(text: &str, name: &str, min: u32, max: u32) -> Result<(u64, bool), String> {
    let mut bits = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => {
                let step: u32 = step
                    .parse()
                    .ok()
                    .filter(|s| *s > 0)
                    .ok_or_else(|| format!("{name}: `{part}` has a bad step"))?;
                (range, step)
            }
            None => (part, 1),
        };
        let (from, to) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            let a = number(a, name, min, max)?;
            let b = number(b, name, min, max)?;
            if a > b {
                return Err(format!("{name}: `{part}` runs backwards"));
            }
            (a, b)
        } else {
            let a = number(range, name, min, max)?;
            (a, if part.contains('/') { max } else { a })
        };
        let mut value = from;
        while value <= to {
            bits |= 1 << value;
            value += step;
        }
    }
    Ok((bits, text == "*"))
}

fn number(text: &str, name: &str, min: u32, max: u32) -> Result<u32, String> {
    text.parse::<u32>()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("{name}: `{text}` is not a number from {min} to {max}"))
}

impl Cron {
    pub fn parse(text: &str) -> Result<Self, String> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields.as_slice() else {
            return Err(format!(
                "a schedule has five fields (minute hour day month weekday), this has {}",
                fields.len()
            ));
        };
        let (minutes, _) = field(minute, "minute", 0, 59)?;
        let (hours, _) = field(hour, "hour", 0, 23)?;
        let (days, any_day) = field(day, "day of month", 1, 31)?;
        let (months, _) = field(month, "month", 1, 12)?;
        let (mut weekdays, any_weekday) = field(weekday, "day of week", 0, 7)?;
        if weekdays & (1 << 7) != 0 {
            weekdays |= 1;
        }
        Ok(Self {
            minutes,
            hours: hours as u32,
            days: days as u32,
            months: months as u16,
            weekdays: (weekdays & 0x7f) as u8,
            any_day,
            any_weekday,
        })
    }

    fn day_matches(&self, day_ms: i64) -> bool {
        let (_, month, day) = civil(day_ms.div_euclid(DAY_MS));
        if self.months & (1 << month) == 0 {
            return false;
        }
        // 1970-01-01 was a Thursday (4).
        let weekday = (day_ms.div_euclid(DAY_MS) + 4).rem_euclid(7) as u32;
        let by_day = self.days & (1 << day) != 0;
        let by_weekday = u32::from(self.weekdays) & (1 << weekday) != 0;
        match (self.any_day, self.any_weekday) {
            (true, true) => true,
            (false, true) => by_day,
            (true, false) => by_weekday,
            (false, false) => by_day || by_weekday,
        }
    }

    /// The first matching minute strictly after `after_ms` (Unix ms, UTC), or `None` when
    /// nothing matches in the next four years.
    pub fn next_after(&self, after_ms: i64) -> Option<i64> {
        let start = (after_ms.div_euclid(MINUTE_MS) + 1) * MINUTE_MS;
        let mut day = start.div_euclid(DAY_MS) * DAY_MS;
        for _ in 0..HORIZON_DAYS {
            if self.day_matches(day) {
                for hour in 0..24 {
                    if self.hours & (1 << hour) == 0 {
                        continue;
                    }
                    for minute in 0..60 {
                        let at = day + (hour * 60 + minute) * MINUTE_MS;
                        if at >= start && self.minutes & (1 << minute) != 0 {
                            return Some(at);
                        }
                    }
                }
            }
            day += DAY_MS;
        }
        None
    }
}

/// Days since 1970-01-01 to (year, month 1-12, day 1-31) (Howard Hinnant's civil_from_days).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A delay in `0..=jitter_secs` seconds (as ms) that is the same for the same trigger and
/// time, so a retried sweep agrees with the first one and schedules spread out.
pub fn jitter_ms(trigger_id: &str, at_ms: i64, jitter_secs: u64) -> i64 {
    if jitter_secs == 0 {
        return 0;
    }
    let digest = Sha256::digest(format!("{trigger_id}:{at_ms}").as_bytes());
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest[..8]);
    let span = jitter_secs.min(MAX_JITTER_SECS) * 1000 + 1;
    (u64::from_be_bytes(first) % span) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-16T00:00:00Z, a Wednesday.
    const WED: i64 = 1_797_379_200_000;
    const HOUR: i64 = 60 * MINUTE_MS;

    fn next(cron: &str, after: i64) -> i64 {
        Cron::parse(cron).unwrap().next_after(after).unwrap()
    }

    #[test]
    fn the_calendar_is_right() {
        assert_eq!(civil(WED / DAY_MS), (2026, 12, 16));
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_782), (2024, 2, 29));
    }

    #[test]
    fn every_minute_is_the_next_whole_minute() {
        assert_eq!(next("* * * * *", WED), WED + MINUTE_MS);
        assert_eq!(next("* * * * *", WED + 1), WED + MINUTE_MS);
        assert_eq!(next("* * * * *", WED + MINUTE_MS - 1), WED + MINUTE_MS);
    }

    #[test]
    fn steps_ranges_and_lists() {
        assert_eq!(next("*/15 * * * *", WED + MINUTE_MS), WED + 15 * MINUTE_MS);
        assert_eq!(next("5,40 9 * * *", WED), WED + 9 * HOUR + 5 * MINUTE_MS);
        assert_eq!(
            next("5,40 9 * * *", WED + 9 * HOUR + 5 * MINUTE_MS),
            WED + 9 * HOUR + 40 * MINUTE_MS
        );
        assert_eq!(next("0 9-17/4 * * *", WED + 10 * HOUR), WED + 13 * HOUR);
        assert_eq!(next("30 2/12 * * *", WED), WED + 2 * HOUR + 30 * MINUTE_MS);
    }

    #[test]
    fn weekdays_and_days_of_month() {
        // Weekdays at 9: Wednesday after 9 is Thursday; Friday after 9 is Monday.
        assert_eq!(
            next("0 9 * * 1-5", WED + 10 * HOUR),
            WED + DAY_MS + 9 * HOUR
        );
        assert_eq!(
            next("0 9 * * 1-5", WED + 2 * DAY_MS + 10 * HOUR),
            WED + 5 * DAY_MS + 9 * HOUR
        );
        // Sunday is 0 and 7.
        assert_eq!(next("0 0 * * 0", WED), WED + 4 * DAY_MS);
        assert_eq!(next("0 0 * * 7", WED), WED + 4 * DAY_MS);
        // The first of the month: 2027-01-01.
        assert_eq!(next("0 0 1 * *", WED), WED + 16 * DAY_MS);
        // Day of month OR day of week when both are set: the 20th or a Friday.
        assert_eq!(next("0 0 20 * 5", WED), WED + 2 * DAY_MS);
        // Leap day.
        let feb28_2028 = WED + (365 + 74) * DAY_MS;
        assert_eq!(civil(feb28_2028 / DAY_MS), (2028, 2, 28));
        assert_eq!(next("0 0 29 2 *", WED), feb28_2028 + DAY_MS);
    }

    #[test]
    fn bad_expressions_say_what_is_wrong() {
        let problem = |text: &str| Cron::parse(text).unwrap_err();
        assert!(problem("* * * *").contains("five fields"));
        assert!(problem("60 * * * *").contains("minute"));
        assert!(problem("* 24 * * *").contains("hour"));
        assert!(problem("* * 0 * *").contains("day of month"));
        assert!(problem("*/0 * * * *").contains("step"));
        assert!(problem("5-1 * * * *").contains("backwards"));
        assert!(problem("* * * jan *").contains("month"));
        assert_eq!(Cron::parse("0 0 31 2 *").unwrap().next_after(WED), None);
    }

    #[test]
    fn jitter_is_stable_and_bounded() {
        assert_eq!(jitter_ms("trg_a", WED, 0), 0);
        let a = jitter_ms("trg_a", WED, 300);
        assert_eq!(a, jitter_ms("trg_a", WED, 300));
        assert!((0..=300_000).contains(&a));
        let spread: std::collections::BTreeSet<i64> = (0..20)
            .map(|i| jitter_ms(&format!("trg_{i}"), WED, 300))
            .collect();
        assert!(spread.len() > 15, "different triggers spread out");
        assert!(jitter_ms("trg_a", WED, 100_000) <= MAX_JITTER_SECS as i64 * 1000);
    }
}
