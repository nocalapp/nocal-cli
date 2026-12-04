//! `--from`, `--to` and `--until` (dates are local days) and one-day flags
//! such as `--week` (port of `src/dates.ts`), plus the bits of JavaScript's
//! `Date` the curated commands use: `toISOString()`, `Date.parse()` of an
//! ISO string and the local date and time of an instant.
//!
//! Times are milliseconds since the Unix epoch, as in JavaScript. The local
//! time zone comes from the C library (`localtime_r` on Unix, the CRT's
//! `_localtime64_s` on Windows), so it follows `TZ` like Node does on Unix.
//! No date crate: the CLI needs only these few conversions.

use crate::errors::{Result, usage_error};
use serde_json::Value;

/// The first and last day the API takes for a date.
const FIRST_DAY: &str = "1900-01-01";
const LAST_DAY: &str = "9998-12-31";

const MS_PER_DAY: i64 = 86_400_000;

/// Which edge of a day a `YYYY-MM-DD` value stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

/// A calendar date and time of day, with milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fields {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub ms: u32,
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`). `month` may run past 12 or below 1 only through
/// `day`; callers pass a real month.
pub fn days_from_civil(year: i64, month: u32, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date for a count of days since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The UTC date and time of an instant.
pub fn utc_fields(ms: i64) -> Fields {
    let days = ms.div_euclid(MS_PER_DAY);
    let rest = ms.rem_euclid(MS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    Fields {
        year,
        month,
        day,
        hour: (rest / 3_600_000) as u32,
        minute: (rest / 60_000 % 60) as u32,
        second: (rest / 1000 % 60) as u32,
        ms: (rest % 1000) as u32,
    }
}

/// The instant of a date and time read as UTC. Day and time may overflow,
/// as with `Date.UTC`.
pub fn utc_ms(
    year: i64,
    month: u32,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    ms: i64,
) -> i64 {
    days_from_civil(year, month, day) * MS_PER_DAY
        + hour * 3_600_000
        + minute * 60_000
        + second * 1000
        + ms
}

/// `new Date(ms).toISOString()`: years outside 0 to 9999 get a sign and six digits.
pub fn iso_string(ms: i64) -> String {
    let f = utc_fields(ms);
    let year = if (0..=9999).contains(&f.year) {
        format!("{:04}", f.year)
    } else if f.year < 0 {
        format!("-{:06}", -f.year)
    } else {
        format!("+{:06}", f.year)
    };
    format!(
        "{year}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        f.month, f.day, f.hour, f.minute, f.second, f.ms
    )
}

/// Now, in milliseconds since the epoch.
pub fn now_ms() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

// ---- The local time zone -------------------------------------------------

/// The local date and time of a second since the epoch, from the C library.
#[cfg(unix)]
fn local_tm(secs: i64) -> Option<(i64, u32, u32, u32, u32, u32)> {
    // time_t is 32 bits on some targets.
    #[allow(clippy::useless_conversion)]
    let t: libc::time_t = secs.try_into().ok()?;
    // SAFETY: localtime_r fills the tm we own and returns null on failure.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return None;
    }
    Some(tm_fields(
        tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec,
    ))
}

#[cfg(windows)]
#[repr(C)]
struct WinTm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
}

#[cfg(windows)]
unsafe extern "C" {
    /// The C runtime's thread-safe localtime (UCRT and MSVCRT both have it).
    fn _localtime64_s(tm: *mut WinTm, time: *const i64) -> i32;
}

/// The local date and time of a second since the epoch, from the C runtime.
#[cfg(windows)]
fn local_tm(secs: i64) -> Option<(i64, u32, u32, u32, u32, u32)> {
    let mut tm = WinTm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
    };
    // SAFETY: _localtime64_s fills the struct we own; non-zero is an error
    // (a time before 1970 or past 3000).
    if unsafe { _localtime64_s(&mut tm, &secs) } != 0 {
        return None;
    }
    Some(tm_fields(
        tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec,
    ))
}

#[cfg(any(unix, windows))]
fn tm_fields(
    year: i32,
    mon: i32,
    mday: i32,
    hour: i32,
    min: i32,
    sec: i32,
) -> (i64, u32, u32, u32, u32, u32) {
    (
        i64::from(year) + 1900,
        (mon + 1) as u32,
        mday as u32,
        hour as u32,
        min as u32,
        sec as u32,
    )
}

#[cfg(not(any(unix, windows)))]
fn local_tm(_secs: i64) -> Option<(i64, u32, u32, u32, u32, u32)> {
    None
}

/// The local time zone's offset from UTC at an instant, in milliseconds
/// (UTC+2 is +7,200,000). 0 when the C library cannot say.
pub fn offset_ms(ms: i64) -> i64 {
    let secs = ms.div_euclid(1000);
    match local_tm(secs) {
        Some((y, mo, d, h, mi, s)) => {
            let local = utc_ms(
                y,
                mo,
                i64::from(d),
                i64::from(h),
                i64::from(mi),
                i64::from(s),
                0,
            );
            local - secs * 1000
        }
        None => 0,
    }
}

/// The local date and time of an instant (`getFullYear()`, `getHours()`, ...).
pub fn local_fields(ms: i64) -> Fields {
    utc_fields(ms + offset_ms(ms))
}

/// The instant of a local date and time, as `new Date(y, m - 1, d, h, mi)`
/// does it: in a gap (clocks go forward) the time is read with the offset
/// from before the change; when a time happens twice, the first one wins.
pub fn local_to_ms(local: i64) -> i64 {
    let before = offset_ms(local - MS_PER_DAY);
    let first = local - before;
    if offset_ms(first) == before {
        return first;
    }
    let after = offset_ms(first);
    let second = local - after;
    if offset_ms(second) == after {
        return second;
    }
    first
}

// ---- Parsing -------------------------------------------------------------

/// `^(\d{4})-(\d{2})-(\d{2})` at the start of `value`: year, month and day.
fn date_part(value: &str) -> Option<(i64, u32, u32)> {
    let b = value.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let digits = |r: std::ops::Range<usize>| -> Option<u32> {
        let s = value.get(r)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
    };
    Some((i64::from(digits(0..4)?), digits(5..7)?, digits(8..10)?))
}

/// `Date.UTC` rolls an impossible day over, and maps years 0 to 99 to
/// 1900 to 1999, so the TS check refuses those years too.
fn real_day(year: i64, month: u32, day: u32) -> bool {
    if year < 100 || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let days = days_from_civil(year, month, i64::from(day));
    civil_from_days(days) == (year, month, day)
}

fn check_day(year: i64, month: u32, day: u32, value: &str, flag: &str) -> Result<()> {
    if real_day(year, month, day) {
        Ok(())
    } else {
        Err(usage_error(format!(
            "{flag} {} is not a real date.",
            quote(value)
        )))
    }
}

fn quote(value: &str) -> String {
    crate::js::stringify(&Value::String(value.to_string()))
}

/// A date and time after the `YYYY-MM-DD`: `Thh:mm[:ss[.f{1,9}]][Z|±hh[:]mm]`,
/// case blind. Returns (hour, minute, second, fraction digits, offset in
/// minutes). `None` when it does not match the TS pattern.
struct TimePart<'a> {
    hour: u32,
    minute: u32,
    second: Option<u32>,
    fraction: &'a str,
    /// (sign, hours, minutes) of the offset, if any.
    offset: Option<(i64, u32, u32)>,
}

fn time_part(rest: &str) -> Option<TimePart<'_>> {
    let b = rest.as_bytes();
    let two = |i: usize| -> Option<u32> {
        let s = rest.get(i..i + 2)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
    };
    if b.first().map(u8::to_ascii_uppercase) != Some(b'T') || b.get(3) != Some(&b':') {
        return None;
    }
    let hour = two(1)?;
    let minute = two(4)?;
    let mut i = 6;
    let mut second = None;
    let mut fraction = "";
    if b.get(i) == Some(&b':') {
        second = Some(two(i + 1)?);
        i += 3;
        if b.get(i) == Some(&b'.') {
            let start = i + 1;
            let mut end = start;
            while end < b.len() && b[end].is_ascii_digit() {
                end += 1;
            }
            if end == start || end - start > 9 {
                return None;
            }
            fraction = &rest[start..end];
            i = end;
        }
    }
    let tail = &rest[i..];
    let offset = if tail.is_empty() {
        None
    } else if tail.eq_ignore_ascii_case("z") {
        Some((1, 0, 0))
    } else {
        let sign = match tail.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let body = &tail[1..];
        let body = match body.len() {
            4 => body.to_string(),
            5 if body.as_bytes()[2] == b':' => format!("{}{}", &body[..2], &body[3..]),
            _ => return None,
        };
        if !body.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some((sign, body[..2].parse().ok()?, body[2..].parse().ok()?))
    };
    Some(TimePart {
        hour,
        minute,
        second,
        fraction,
        offset,
    })
}

/// `new Date(value)` for a string that matched the TS date-time pattern and
/// passed the day check. `None` is an Invalid Date.
fn date_time_ms(year: i64, month: u32, day: u32, t: &TimePart) -> Option<i64> {
    let second = t.second.unwrap_or(0);
    // V8 reads the fraction to milliseconds, cutting the rest.
    let ms: u32 = format!("{:0<3}", t.fraction)[..3].parse().unwrap_or(0);
    let all_zero_fraction = t.fraction.bytes().all(|c| c == b'0');
    let valid_time = if t.hour == 24 {
        t.minute == 0 && second == 0 && all_zero_fraction
    } else {
        t.hour < 24 && t.minute < 60 && second < 60
    };
    if !valid_time {
        return None;
    }
    if let Some((_, oh, om)) = t.offset
        && (oh > 23 || om > 59)
    {
        return None;
    }
    let wall = utc_ms(
        year,
        month,
        i64::from(day),
        i64::from(t.hour),
        i64::from(t.minute),
        i64::from(second),
        i64::from(ms),
    );
    Some(match t.offset {
        Some((sign, oh, om)) => wall - sign * (i64::from(oh) * 3_600_000 + i64::from(om) * 60_000),
        None => local_to_ms(wall),
    })
}

/// Parse `--from`, `--to` or `--until` into an instant. `--until` uses the
/// start edge.
///
/// - `YYYY-MM-DD` is a whole day in the local time zone. For `--from` it is
///   the start of that day; for `--to` it is the end (the next day's start).
/// - A date and time with an offset is that exact instant.
/// - A date and time without an offset is local time.
pub fn parse_time_bound(value: &str, flag: &str, edge: Edge) -> Result<i64> {
    let not_date = || {
        usage_error(format!(
            "{flag} must be a date (YYYY-MM-DD) or an ISO 8601 date and time, not {}.",
            quote(value)
        ))
    };
    let not_real = || {
        usage_error(format!(
            "{flag} {} is not a real date and time.",
            quote(value)
        ))
    };
    let (year, month, day) = date_part(value).ok_or_else(not_date)?;
    let ms = if value.len() == 10 {
        check_day(year, month, day, value, flag)?;
        let extra = i64::from(edge == Edge::End);
        local_to_ms(utc_ms(year, month, i64::from(day) + extra, 0, 0, 0, 0))
    } else {
        let t = time_part(&value[10..]).ok_or_else(not_date)?;
        check_day(year, month, day, value, flag)?;
        date_time_ms(year, month, day, &t).ok_or_else(not_real)?
    };
    // JavaScript's Date holds up to 8.64e15 ms either side of the epoch.
    if ms.abs() > 8_640_000_000_000_000 {
        return Err(not_real());
    }
    Ok(ms)
}

/// Check a flag that takes one calendar day, such as `--week`. It must be
/// `YYYY-MM-DD`, a real date, and from 1900-01-01 to 9998-12-31 (the API's
/// range). Returns the value unchanged.
pub fn parse_day<'a>(value: &'a str, flag: &str) -> Result<&'a str> {
    let day = (value.len() == 10).then(|| date_part(value)).flatten();
    let Some((year, month, d)) = day else {
        return Err(usage_error(format!(
            "{flag} must be a date (YYYY-MM-DD), not {}.",
            quote(value)
        )));
    };
    check_day(year, month, d, value, flag)?;
    if !(FIRST_DAY..=LAST_DAY).contains(&value) {
        return Err(usage_error(format!(
            "{flag} must be from {FIRST_DAY} to {LAST_DAY}, not {}.",
            quote(value)
        )));
    }
    Ok(value)
}

/// `Date.parse(text)` for the ISO forms: `YYYY`, `YYYY-MM` and
/// `YYYY-MM-DD`, read as UTC, or a date and time with an optional offset
/// (a space may stand for the `T`). `None` for anything else, as NaN.
///
/// Known differences from V8: RFC 2822 and other legacy forms, extended
/// years (`+002025`), a year or year-month with a time, and trailing text
/// all give `None` here, where V8 may read a date.
pub fn parse_iso(text: &str) -> Option<i64> {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    match if text.is_ascii() { text.len() } else { 0 } {
        4 if digits(text) => {
            let year: i64 = text.parse().ok()?;
            return Some(utc_ms(year, 1, 1, 0, 0, 0, 0));
        }
        7 if digits(&text[..4]) && &text[4..5] == "-" && digits(&text[5..]) => {
            let year: i64 = text[..4].parse().ok()?;
            let month: u32 = text[5..].parse().ok()?;
            if !(1..=12).contains(&month) {
                return None;
            }
            return Some(utc_ms(year, month, 1, 0, 0, 0, 0));
        }
        _ => {}
    }
    let (year, month, day) = date_part(text)?;
    if !(1..=12).contains(&month) || day == 0 || day > 31 {
        return None;
    }
    if text.len() == 10 {
        return Some(utc_ms(year, month, i64::from(day), 0, 0, 0, 0));
    }
    let rest = &text[10..];
    let rest = match rest.strip_prefix(' ') {
        Some(r) => format!("T{r}"),
        None => rest.to_string(),
    };
    let t = time_part(&rest)?;
    // V8 rolls a day past the month's end over (Feb 30 is March 2).
    date_time_ms(year, month, day, &t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn with_tz<T>(tz: &str, f: impl FnOnce() -> T) -> T {
        // Tests that read the local zone share TZ, so they hold one lock.
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var("TZ").ok();
        // SAFETY: the lock keeps other tests in this module from reading
        // the environment at the same time.
        unsafe { std::env::set_var("TZ", tz) };
        unsafe extern "C" {
            fn tzset();
        }
        unsafe { tzset() };
        let out = f();
        match old {
            Some(v) => unsafe { std::env::set_var("TZ", v) },
            None => unsafe { std::env::remove_var("TZ") },
        }
        unsafe { tzset() };
        out
    }

    fn bound(value: &str, edge: Edge) -> String {
        iso_string(parse_time_bound(value, "--from", edge).unwrap())
    }

    #[test]
    fn civil_round_trip() {
        for days in [-800_000, -1, 0, 1, 59, 365, 20_000, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, i64::from(d)), days);
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }

    #[test]
    fn iso_strings() {
        assert_eq!(iso_string(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_string(-1), "1969-12-31T23:59:59.999Z");
        assert_eq!(iso_string(1_791_536_400_000), "2026-10-09T09:00:00.000Z");
        assert_eq!(
            iso_string(utc_ms(10000, 1, 1, 0, 0, 0, 0)),
            "+010000-01-01T00:00:00.000Z"
        );
        assert_eq!(
            iso_string(utc_ms(-1, 1, 1, 0, 0, 0, 0)),
            "-000001-01-01T00:00:00.000Z"
        );
    }

    #[cfg(unix)]
    #[test]
    fn days_are_local() {
        with_tz("UTC", || {
            assert_eq!(bound("2026-10-09", Edge::Start), "2026-10-09T00:00:00.000Z");
            assert_eq!(bound("2026-10-09", Edge::End), "2026-10-10T00:00:00.000Z");
            assert_eq!(bound("2026-12-31", Edge::End), "2027-01-01T00:00:00.000Z");
            assert_eq!(
                bound("2026-10-09T09:00", Edge::Start),
                "2026-10-09T09:00:00.000Z"
            );
        });
        with_tz("America/New_York", || {
            assert_eq!(bound("2026-10-09", Edge::Start), "2026-10-09T04:00:00.000Z");
            assert_eq!(bound("2026-10-09", Edge::End), "2026-10-10T04:00:00.000Z");
            assert_eq!(
                bound("2026-10-09T09:00:00", Edge::Start),
                "2026-10-09T13:00:00.000Z"
            );
            // A gap: read with the offset from before the change.
            assert_eq!(
                bound("2026-03-08T02:30", Edge::Start),
                "2026-03-08T07:30:00.000Z"
            );
            // Twice: the first one.
            assert_eq!(
                bound("2026-11-01T01:30", Edge::Start),
                "2026-11-01T05:30:00.000Z"
            );
            assert_eq!(bound("2026-11-01", Edge::End), "2026-11-02T05:00:00.000Z");
            let f = local_fields(parse_iso("2026-10-09T13:05:00Z").unwrap());
            assert_eq!(
                (f.year, f.month, f.day, f.hour, f.minute),
                (2026, 10, 9, 9, 5)
            );
        });
        with_tz("Asia/Kolkata", || {
            assert_eq!(bound("2026-10-09", Edge::Start), "2026-10-08T18:30:00.000Z");
        });
    }

    #[test]
    fn date_times_with_offsets() {
        assert_eq!(
            bound("2026-10-09T09:00:00Z", Edge::End),
            "2026-10-09T09:00:00.000Z"
        );
        assert_eq!(
            bound("2026-10-09t09:00z", Edge::Start),
            "2026-10-09T09:00:00.000Z"
        );
        assert_eq!(
            bound("2026-10-09T09:00-0400", Edge::Start),
            "2026-10-09T13:00:00.000Z"
        );
        assert_eq!(
            bound("2026-10-09T09:00+05:30", Edge::Start),
            "2026-10-09T03:30:00.000Z"
        );
        assert_eq!(
            bound("2026-10-09T09:00:00.123456789Z", Edge::Start),
            "2026-10-09T09:00:00.123Z"
        );
        assert_eq!(
            bound("2026-10-09T09:00:00.1Z", Edge::Start),
            "2026-10-09T09:00:00.100Z"
        );
        assert_eq!(
            bound("2026-10-09T24:00Z", Edge::Start),
            "2026-10-10T00:00:00.000Z"
        );
        assert_eq!(
            bound("2026-10-09T09:00+23:59", Edge::Start),
            "2026-10-08T09:01:00.000Z"
        );
    }

    #[test]
    fn bad_bounds() {
        let err = |v: &str| parse_time_bound(v, "--to", Edge::End).unwrap_err().message;
        assert_eq!(
            err("tomorrow"),
            "--to must be a date (YYYY-MM-DD) or an ISO 8601 date and time, not \"tomorrow\"."
        );
        assert_eq!(err("2026-02-30"), "--to \"2026-02-30\" is not a real date.");
        assert_eq!(
            err("2026-02-30T09:00"),
            "--to \"2026-02-30T09:00\" is not a real date."
        );
        assert_eq!(err("0050-01-01"), "--to \"0050-01-01\" is not a real date.");
        for v in [
            "2026-10-09T25:00",
            "2026-10-09T23:60",
            "2026-10-09T09:00:60",
            "2026-10-09T24:00:00.5",
            "2026-10-09T09:00+2400",
            "2026-10-09T09:00+0060",
        ] {
            assert_eq!(
                err(v),
                format!("--to \"{v}\" is not a real date and time."),
                "{v}"
            );
        }
        for v in [
            "2026-10-09T09",
            "2026-10-09T09:00:00.",
            "2026-10-09T09:00:00.1234567890",
            "2026-10-09T09:00+05",
            "2026-10-09 09:00",
            "2026-1-09",
            "2026-10-09x",
        ] {
            assert!(err(v).contains("must be a date"), "{v}");
        }
    }

    #[test]
    fn days() {
        assert_eq!(parse_day("2026-10-05", "--week").unwrap(), "2026-10-05");
        assert_eq!(
            parse_day("2026-10-5", "--week").unwrap_err().message,
            "--week must be a date (YYYY-MM-DD), not \"2026-10-5\"."
        );
        assert_eq!(
            parse_day("2026-13-01", "--week").unwrap_err().message,
            "--week \"2026-13-01\" is not a real date."
        );
        assert_eq!(
            parse_day("1899-12-31", "--week").unwrap_err().message,
            "--week must be from 1900-01-01 to 9998-12-31, not \"1899-12-31\"."
        );
        assert!(parse_day("9999-01-01", "--week").is_err());
    }

    #[test]
    fn date_parse() {
        assert_eq!(parse_iso("2026-10-09"), Some(1_791_504_000_000));
        assert_eq!(
            parse_iso("2026-10-09T09:00:00.000000Z"),
            Some(1_791_536_400_000)
        );
        assert_eq!(
            parse_iso("2026-10-09 09:00:00+00:00"),
            Some(1_791_536_400_000)
        );
        // Year and year-month forms are UTC, as V8 reads them.
        assert_eq!(parse_iso("2025"), Some(1_735_689_600_000));
        assert_eq!(parse_iso("2025-03"), Some(1_740_787_200_000));
        assert_eq!(parse_iso("0099"), Some(-59_042_995_200_000));
        assert_eq!(parse_iso("2025-13"), None);
        assert_eq!(parse_iso("2025-00"), None);
        assert_eq!(parse_iso("20é5"), None);
        assert_eq!(parse_iso("garbage"), None);
        assert_eq!(parse_iso(""), None);
    }
}
