//! Turn machine-specific text into placeholders, and placeholders in case
//! inputs into real values.
//!
//! Placeholders:
//! - `{{WORK}}`: the case's work folder (the binary's working directory).
//! - `{{CONFIG_DIR}}`: the case's config folder (`NOCAL_CONFIG_DIR`).
//! - `{{API}}`: the fake API's base URL, such as `http://127.0.0.1:52345`.
//! - `{{DAY+n}}` and `{{DAY-n}}`: today plus or minus n days in UTC, as
//!   `YYYY-MM-DD`, for n from 0 to 14. The binary runs with `TZ=UTC`.
//! - `{{NOW}}`: in output only, an ISO 8601 time on yesterday, today or
//!   tomorrow, such as `2026-12-03T09:41:07.123Z`: the clock at the run.
//!
//! Fixture dates in `routes` should be far from today (2025 or earlier), or
//! written with a `{{DAY...}}` placeholder, so they never collide with a
//! normalized date.

use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

/// How many days on each side of today get a placeholder.
const DAY_SPAN: i64 = 14;

pub struct Normalizer {
    /// (real text, placeholder), longest real text first.
    pairs: Vec<(String, String)>,
}

impl Normalizer {
    pub fn new(work: &str, config_dir: &str, api: &str) -> Normalizer {
        let mut pairs = vec![
            (config_dir.to_string(), "{{CONFIG_DIR}}".to_string()),
            (work.to_string(), "{{WORK}}".to_string()),
            (api.to_string(), "{{API}}".to_string()),
        ];
        let today = today_days();
        for offset in -DAY_SPAN..=DAY_SPAN {
            pairs.push((civil_date(today + offset), day_placeholder(offset)));
        }
        pairs.sort_by_key(|(real, _)| std::cmp::Reverse(real.len()));
        Normalizer { pairs }
    }

    /// Real values to placeholders, for output.
    pub fn to_placeholders(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (real, placeholder) in &self.pairs {
            out = out.replace(real.as_str(), placeholder);
        }
        now_placeholders(&out)
    }

    /// Placeholders to real values, for case inputs.
    pub fn fill(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (real, placeholder) in &self.pairs {
            out = out.replace(placeholder.as_str(), real);
        }
        out
    }

    /// Apply `to_placeholders` to every string (and object key) in a JSON value.
    pub fn value_to_placeholders(&self, value: &Value) -> Value {
        map_strings(value, &|s| self.to_placeholders(s))
    }

    /// Apply `fill` to every string (and object key) in a JSON value.
    pub fn fill_value(&self, value: &Value) -> Value {
        map_strings(value, &|s| self.fill(s))
    }
}

/// Replace `{{DAY-1}}`, `{{DAY+0}}` or `{{DAY+1}}` followed by a time
/// (`THH:MM:SS`, optional fraction, then `Z` or `+HH:MM`/`-HH:MM`) with `{{NOW}}`.
fn now_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    'scan: while !rest.is_empty() {
        for day in ["{{DAY-1}}", "{{DAY+0}}", "{{DAY+1}}"] {
            if let Some(after) = rest.strip_prefix(day)
                && let Some(len) = time_len(after)
            {
                out.push_str("{{NOW}}");
                rest = &after[len..];
                continue 'scan;
            }
        }
        let c = rest.chars().next().expect("char");
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The length of `THH:MM:SS[.fff][Z|+HH:MM|-HH:MM]` at the start of `s`.
fn time_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let base = b.first() == Some(&b'T')
        && digit(1)
        && digit(2)
        && b.get(3) == Some(&b':')
        && digit(4)
        && digit(5)
        && b.get(6) == Some(&b':')
        && digit(7)
        && digit(8);
    if !base {
        return None;
    }
    let mut i = 9;
    if b.get(i) == Some(&b'.') && digit(i + 1) {
        i += 1;
        while digit(i) {
            i += 1;
        }
    }
    match b.get(i) {
        Some(b'Z') => Some(i + 1),
        Some(b'+' | b'-')
            if digit(i + 1)
                && digit(i + 2)
                && b.get(i + 3) == Some(&b':')
                && digit(i + 4)
                && digit(i + 5) =>
        {
            Some(i + 6)
        }
        _ => Some(i),
    }
}

fn map_strings(value: &Value, f: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::String(s) => Value::String(f(s)),
        Value::Array(items) => Value::Array(items.iter().map(|v| map_strings(v, f)).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (f(k), map_strings(v, f))).collect())
        }
        other => other.clone(),
    }
}

fn day_placeholder(offset: i64) -> String {
    if offset >= 0 {
        format!("{{{{DAY+{offset}}}}}")
    } else {
        format!("{{{{DAY{offset}}}}}")
    }
}

/// Days since 1970-01-01 in UTC.
fn today_days() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    secs.div_euclid(86_400)
}

/// `YYYY-MM-DD` for a day count since 1970-01-01 (Howard Hinnant's civil_from_days).
pub fn civil_date(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(20_454), "2026-01-01");
        assert_eq!(civil_date(19_782), "2024-02-29");
    }

    #[test]
    fn round_trip() {
        let n = Normalizer::new("/tmp/w", "/tmp/w/config", "http://127.0.0.1:1");
        let text = "{{CONFIG_DIR}}/x {{WORK}}/y {{API}}/me/ {{DAY+0}} {{DAY-3}}";
        assert_eq!(n.to_placeholders(&n.fill(text)), text);
    }

    #[test]
    fn now_times() {
        assert_eq!(
            now_placeholders("a {{DAY+0}}T09:41:07.123Z b"),
            "a {{NOW}} b"
        );
        assert_eq!(now_placeholders("{{DAY-1}}T23:59:59+00:00"), "{{NOW}}");
        assert_eq!(
            now_placeholders("{{DAY+2}}T09:41:07Z {{DAY+0}}"),
            "{{DAY+2}}T09:41:07Z {{DAY+0}}"
        );
    }
}
