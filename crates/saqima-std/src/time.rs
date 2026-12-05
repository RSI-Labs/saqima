//! Real `std.time` helpers.

use std::thread;
use std::time::{Duration as StdDuration, Instant, SystemTime, UNIX_EPOCH};

/// Wall-clock time in nanoseconds since the Unix epoch.
pub fn now_ns() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos().min(i64::MAX as u128) as i64,
        Err(_) => 0,
    }
}

/// Wall-clock time in milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    now_ns() / 1_000_000
}

/// Milliseconds elapsed since `start_ns`.
pub fn elapsed_ms(start_ns: i64) -> i64 {
    now_ns().saturating_sub(start_ns) / 1_000_000
}

/// A deadline `ms` milliseconds from now, in nanoseconds.
pub fn deadline_after_ms(ms: i64) -> i64 {
    now_ns().saturating_add(ms.max(0).saturating_mul(1_000_000))
}

/// Whether the deadline has passed.
pub fn is_past(deadline_ns: i64) -> bool {
    now_ns() >= deadline_ns
}

/// Block the current OS thread for `ms` milliseconds.
pub fn sleep_ms(ms: u64) {
    thread::sleep(StdDuration::from_millis(ms));
}

/// Seconds since the Unix epoch.
pub fn epoch_secs() -> i64 {
    now_ns() / 1_000_000_000
}

/// A span of time in nanoseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Duration {
    pub nanos: i64,
}

impl Duration {
    pub fn zero() -> Self {
        Self::default()
    }

    pub fn from_ns(nanos: i64) -> Self {
        Self {
            nanos: nanos.max(0),
        }
    }

    pub fn from_ms(ms: i64) -> Self {
        Self::from_ns(ms.max(0).saturating_mul(1_000_000))
    }

    pub fn from_secs(secs: i64) -> Self {
        Self::from_ns(secs.max(0).saturating_mul(1_000_000_000))
    }

    pub fn as_ns(&self) -> i64 {
        self.nanos
    }

    pub fn as_ms(&self) -> i64 {
        self.nanos / 1_000_000
    }

    pub fn as_secs(&self) -> i64 {
        self.nanos / 1_000_000_000
    }

    pub fn is_zero(&self) -> bool {
        self.nanos == 0
    }

    pub fn add(&self, other: &Self) -> Self {
        Self {
            nanos: self.nanos.saturating_add(other.nanos),
        }
    }

    pub fn saturating_sub(&self, other: &Self) -> Self {
        Self {
            nanos: self.nanos.saturating_sub(other.nanos).max(0),
        }
    }
}

/// A calendar date in the proleptic Gregorian calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date {
    pub year: i32,
    pub month: i32,
    pub day: i32,
}

/// A wall-clock time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Time {
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
    pub nanos: i32,
}

/// A date and time with a fixed UTC offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTime {
    pub date: Date,
    pub time: Time,
    pub offset_secs: i32,
}

/// A fixed UTC offset in seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timezone {
    pub offset_secs: i32,
}

pub fn timezone_utc() -> Timezone {
    Timezone::default()
}

pub fn timezone_local() -> Timezone {
    // Rust's standard library does not expose the local UTC offset portably.
    Timezone::default()
}

pub fn timezone_from_hours(hours: i32) -> Timezone {
    Timezone {
        offset_secs: hours * 3600,
    }
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn days_in_month(year: i32, month: i32) -> i32 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    }
}

/// Convert days since 1970-01-01 into a calendar date.
pub fn date_from_days(days: i64) -> Date {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    Date {
        year: year as i32,
        month: month as i32,
        day: day as i32,
    }
}

/// Convert a calendar date into days since 1970-01-01.
pub fn days_from_date(date: &Date) -> i64 {
    let year = i64::from(date.year) - i64::from(if date.month <= 2 { 1 } else { 0 });
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = i64::from(date.month);
    let day = i64::from(date.day);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Split an epoch timestamp into a date, time and offset.
pub fn datetime_from_epoch(epoch_secs: i64, offset_secs: i32) -> DateTime {
    let local = epoch_secs + i64::from(offset_secs);
    let days = local.div_euclid(86_400);
    let seconds = local.rem_euclid(86_400);
    let date = date_from_days(days);
    let time = Time {
        hour: (seconds / 3600) as i32,
        minute: ((seconds % 3600) / 60) as i32,
        second: (seconds % 60) as i32,
        nanos: 0,
    };
    DateTime {
        date,
        time,
        offset_secs,
    }
}

/// Convert a date/time back into epoch seconds.
pub fn epoch_from_datetime(value: &DateTime) -> i64 {
    let days = days_from_date(&value.date);
    days * 86_400
        + i64::from(value.time.hour) * 3600
        + i64::from(value.time.minute) * 60
        + i64::from(value.time.second)
        - i64::from(value.offset_secs)
}

/// Day of week, where 0 is Sunday.
pub fn day_of_week(epoch_secs: i64) -> i32 {
    (epoch_secs.div_euclid(86_400) + 4).rem_euclid(7) as i32
}

/// Format an epoch timestamp with a strftime-style format string.
pub fn format_epoch(epoch_secs: i64, offset_secs: i32, format: &str) -> String {
    let value = datetime_from_epoch(epoch_secs, offset_secs);
    let mut output = String::new();
    let mut characters = format.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '%' {
            output.push(character);
            continue;
        }
        match characters.next() {
            Some('Y') => output.push_str(&format!("{:04}", value.date.year)),
            Some('m') => output.push_str(&format!("{:02}", value.date.month)),
            Some('d') => output.push_str(&format!("{:02}", value.date.day)),
            Some('H') => output.push_str(&format!("{:02}", value.time.hour)),
            Some('M') => output.push_str(&format!("{:02}", value.time.minute)),
            Some('S') => output.push_str(&format!("{:02}", value.time.second)),
            Some('%') => output.push('%'),
            Some(other) => {
                output.push('%');
                output.push(other);
            }
            None => output.push('%'),
        }
    }
    output
}

/// Format the current local time.
pub fn format_now(format: &str) -> String {
    format_epoch(epoch_secs(), timezone_local().offset_secs, format)
}

/// Measure the duration of a closure in nanoseconds.
pub fn measure_ns<T>(body: impl FnOnce() -> T) -> (T, i64) {
    let start = Instant::now();
    let value = body();
    (
        value,
        start.elapsed().as_nanos().min(i64::MAX as u128) as i64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_advance_and_deadlines_expire() {
        let start = now_ns();
        assert!(start > 0);
        sleep_ms(15);
        assert!(elapsed_ms(start) >= 10);
        let deadline = deadline_after_ms(5);
        assert!(!is_past(deadline + 1_000_000));
        sleep_ms(10);
        assert!(is_past(deadline));
    }

    #[test]
    fn calendar_and_duration_helpers_work() {
        let date = date_from_days(0);
        assert_eq!(
            date,
            Date {
                year: 1970,
                month: 1,
                day: 1
            }
        );
        assert_eq!(days_from_date(&date), 0);
        let value = datetime_from_epoch(0, 0);
        assert_eq!(value.date.year, 1970);
        assert_eq!(value.time.hour, 0);
        assert_eq!(epoch_from_datetime(&value), 0);
        assert!(is_leap_year(2024));
        assert!(!is_leap_year(2023));
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(day_of_week(0), 4);
        assert_eq!(format_epoch(0, 0, "%Y-%m-%d"), "1970-01-01");

        let duration = Duration::from_secs(2);
        let half = Duration::from_ms(500);
        assert_eq!(duration.as_ns(), 2_000_000_000);
        assert_eq!(half.as_ms(), 500);
        assert_eq!(duration.add(&half).as_ms(), 2500);
        assert!(duration.saturating_sub(&Duration::from_secs(3)).is_zero());
    }

    #[test]
    fn measure_reports_elapsed_time() {
        let (value, elapsed) = measure_ns(|| {
            sleep_ms(5);
            42
        });
        assert_eq!(value, 42);
        assert!(elapsed >= 3_000_000);
    }
}

pub fn monotonic_ns() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_nanos().min(u64::MAX as u128) as u64
}
