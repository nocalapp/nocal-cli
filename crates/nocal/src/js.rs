//! Small helpers that give JavaScript's answers, so output stays the same
//! as earlier releases: `Number()`, `String(number)`, `encodeURIComponent` and
//! UTF-16 lengths.

use serde_json::{Number, Value};

/// `Number(text)` for a string: whitespace trimmed, empty is 0, hex, octal
/// and binary prefixes, decimal and exponent forms. `None` is NaN.
pub fn number(text: &str) -> Option<f64> {
    let t = trim(text);
    if t.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = t.strip_prefix(prefix) {
            if digits.is_empty() {
                return None;
            }
            let mut value = 0f64;
            for c in digits.chars() {
                value = value * radix as f64 + c.to_digit(radix)? as f64;
            }
            return Some(value);
        }
    }
    let unsigned = t.trim_start_matches(['+', '-']);
    if unsigned == "Infinity" {
        return Some(if t.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    // Rust takes "inf" and "nan", which JS does not.
    if !unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        || t.len() - unsigned.len() > 1
    {
        return None;
    }
    if !unsigned
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
    {
        return None;
    }
    t.parse::<f64>().ok()
}

/// A JSON number as JavaScript would write it: whole numbers without `.0`.
pub fn json_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

/// `String(value)` for a JSON scalar, as JavaScript writes it.
pub fn to_js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => number_string(n),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// JavaScript's `\s` (and what `trim()` drops): Unicode white space and
/// line breaks, plus U+FEFF, but not U+0085.
pub fn is_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// `text.trim()`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `${value}` in a template string: `undefined` for a missing value.
pub fn template(value: Option<&Value>) -> String {
    value
        .map(to_js_string)
        .unwrap_or_else(|| "undefined".into())
}

/// `String(n)` for a JSON number. JS holds every number as a double, so
/// integers above 2^53 print rounded, as JS prints them.
pub fn number_string(n: &Number) -> String {
    if let Some(i) = n.as_i64()
        && i.unsigned_abs() <= 1 << 53
    {
        return i.to_string();
    }
    if let Some(u) = n.as_u64()
        && u <= 1 << 53
    {
        return u.to_string();
    }
    f64_string(n.as_f64().unwrap_or(0.0))
}

/// `Number.prototype.toString()` for a finite double (ECMAScript
/// Number::toString): the shortest digits that round-trip, then plain or
/// exponent form by the size of the exponent.
pub fn f64_string(f: f64) -> String {
    if f == 0.0 {
        return "0".into();
    }
    if !f.is_finite() {
        return "null".into();
    }
    // `{:e}` gives the shortest round-trip digits: "1.2345e20".
    let sci = format!("{:e}", f.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let n = exp.parse::<i32>().unwrap_or(0) + 1;
    let sign = if f < 0.0 { "-" } else { "" };
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let e = if e < 0 {
            format!("-{}", -e)
        } else {
            format!("+{e}")
        };
        if k == 1 {
            format!("{digits}e{e}")
        } else {
            format!("{}.{}e{e}", &digits[..1], &digits[1..])
        }
    };
    format!("{sign}{body}")
}

/// `encodeURIComponent`.
pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The length of a string in UTF-16 code units, as `text.length`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, n)` in UTF-16 code units.
pub fn utf16_prefix(text: &str, n: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

/// `JSON.stringify(value)`: compact.
pub fn stringify(value: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, value, None, 0);
    out
}

/// `JSON.stringify(value, null, 2)`.
pub fn stringify_pretty(value: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, value, Some(2), 0);
    out
}

/// The deepest nesting `parse` takes. `JSON.stringify` in Node runs out of
/// stack between 5,000 and 10,000 levels, so this is past what earlier
/// releases could print. Deeper bodies count as not JSON.
pub const MAX_JSON_DEPTH: usize = 10_000;

/// `JSON.parse(text)`, as far as a `Value` can hold it. No 128-level
/// limit as serde_json has by default; see `MAX_JSON_DEPTH`.
pub fn parse(text: &str) -> Option<Value> {
    if json_depth(text) > MAX_JSON_DEPTH {
        return None;
    }
    let mut de = serde_json::Deserializer::from_str(text);
    de.disable_recursion_limit();
    let value = serde::Deserialize::deserialize(&mut de).ok()?;
    de.end().ok()?;
    Some(value)
}

/// The deepest nesting of `[` and `{` outside strings.
fn json_depth(text: &str) -> usize {
    let (mut depth, mut max, mut in_string, mut escaped) = (0usize, 0usize, false, false);
    for b in text.bytes() {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                max = max.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// A key JS orders first: an array index, "0" or a number without a
/// leading zero below 2^32 - 1.
fn index_key(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = key.parse().ok()?;
    (n < u64::from(u32::MAX)).then_some(n as u32)
}

/// Object entries in JS property order: index keys ascending, then the
/// rest in insertion order.
pub fn js_entries(map: &serde_json::Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut index: Vec<(u32, (&String, &Value))> = Vec::new();
    let mut rest = Vec::with_capacity(map.len());
    for entry in map {
        match index_key(entry.0) {
            Some(n) => index.push((n, entry)),
            None => rest.push(entry),
        }
    }
    if index.is_empty() {
        return rest;
    }
    index.sort_by_key(|(n, _)| *n);
    index.into_iter().map(|(_, e)| e).chain(rest).collect()
}

fn write_json(out: &mut String, value: &Value, indent: Option<usize>, level: usize) {
    let newline = |out: &mut String, level: usize| {
        if let Some(step) = indent {
            out.push('\n');
            out.push_str(&" ".repeat(step * level));
        }
    };
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number_string(n)),
        Value::String(s) => out.push_str(&serde_json::to_string(s).unwrap_or_default()),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, level + 1);
                write_json(out, item, indent, level + 1);
            }
            newline(out, level);
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (key, item)) in js_entries(map).into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, level + 1);
                out.push_str(&serde_json::to_string(key).unwrap_or_default());
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                write_json(out, item, indent, level + 1);
            }
            newline(out, level);
            out.push('}');
        }
    }
}

/// Is this value a "truthy" JS value? Used for `filter(Boolean)` and `||`.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(_) => true,
    }
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// `Buffer.from(bytes).toString("base64url")`: no padding.
pub fn base64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        let count = chunk.len() + 1;
        for i in 0..count {
            out.push(B64URL[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// `Buffer.from(text, "base64url")`: lenient like Node. Characters outside
/// the alphabet are skipped, and a last lone character is dropped.
pub fn base64url_decode(text: &str) -> Vec<u8> {
    let values: Vec<u32> = text
        .bytes()
        .filter_map(|c| match c {
            b'A'..=b'Z' => Some(u32::from(c - b'A')),
            b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
            b'-' | b'+' => Some(62),
            b'_' | b'/' => Some(63),
            _ => None,
        })
        .collect();
    let mut out = Vec::with_capacity(values.len() * 3 / 4);
    for chunk in values.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, v)| acc | (v << (18 - 6 * i)));
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn number_trims_as_javascript_does() {
        assert_eq!(super::number("\u{feff} 5\u{3000}"), Some(5.0));
        assert_eq!(super::number("\u{85}5"), None);
        assert_eq!(super::number("\u{85}"), None);
    }

    #[test]
    fn base64url_round_trip() {
        for text in [
            "",
            "a",
            "ab",
            "abc",
            "abcd",
            "{\"v\":1,\"page\":2,\"per_page\":null}",
        ] {
            let encoded = base64url_encode(text.as_bytes());
            assert!(!encoded.contains('='));
            assert_eq!(base64url_decode(&encoded), text.as_bytes());
        }
        assert_eq!(
            base64url_encode(b"{\"v\":1,\"page\":2,\"per_page\":null}"),
            "eyJ2IjoxLCJwYWdlIjoyLCJwZXJfcGFnZSI6bnVsbH0"
        );
        assert_eq!(base64url_decode("YWJjZA="), b"abcd");
        assert_eq!(base64url_decode("YWJjZ"), b"abc");
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn number_follows_js() {
        assert_eq!(number(" 12 "), Some(12.0));
        assert_eq!(number(""), Some(0.0));
        assert_eq!(number("0x10"), Some(16.0));
        assert_eq!(number("1e3"), Some(1000.0));
        assert_eq!(number(".5"), Some(0.5));
        assert_eq!(number("-2.5"), Some(-2.5));
        assert_eq!(number("abc"), None);
        assert_eq!(number("inf"), None);
        assert_eq!(number("nan"), None);
        assert_eq!(number("--1"), None);
        assert_eq!(number("Infinity"), Some(f64::INFINITY));
    }

    #[test]
    fn numbers_print_like_js() {
        assert_eq!(json_number(30.0), json!(30));
        assert_eq!(json_number(2.5), json!(2.5));
        assert_eq!(to_js_string(&json!(1.0)), "1");
        assert_eq!(to_js_string(&json!(0.25)), "0.25");
        assert_eq!(to_js_string(&json!(true)), "true");
    }

    fn round_trip(text: &str) -> String {
        stringify(&parse(text).unwrap())
    }

    #[test]
    fn json_numbers_print_like_js() {
        for (input, want) in [
            ("1.0", "1"),
            ("-0", "0"),
            ("-0.0", "0"),
            ("1.5", "1.5"),
            ("-2.25", "-2.25"),
            ("1.2345678901234568e+20", "123456789012345680000"),
            ("123456789012345680000", "123456789012345680000"),
            ("-123456789012345680000", "-123456789012345680000"),
            ("12345678901234567890", "12345678901234567000"),
            ("-9007199254740993", "-9007199254740992"),
            ("9007199254740993", "9007199254740992"),
            ("9007199254740992", "9007199254740992"),
            ("1e21", "1e+21"),
            ("1.5e300", "1.5e+300"),
            ("1e-7", "1e-7"),
            ("1.25e-7", "1.25e-7"),
            ("0.000001", "0.000001"),
            ("123e-20", "1.23e-18"),
            ("0.1", "0.1"),
            ("100", "100"),
        ] {
            assert_eq!(round_trip(input), want, "{input}");
        }
    }

    #[test]
    fn json_keys_in_js_order() {
        let text = r#"{"b":1,"2":1,"1":1,"01":1,"4294967295":1,"4294967294":1,"a":{"10":1,"9":1}}"#;
        assert_eq!(
            round_trip(text),
            r#"{"1":1,"2":1,"4294967294":1,"b":1,"01":1,"4294967295":1,"a":{"9":1,"10":1}}"#
        );
        assert_eq!(
            stringify_pretty(&parse(r#"{"z":[1,{}],"0":[]}"#).unwrap()),
            "{\n  \"0\": [],\n  \"z\": [\n    1,\n    {}\n  ]\n}"
        );
    }

    #[test]
    fn deep_json_parses_and_prints() {
        // A thread with room for the recursion, as main.rs gives the CLI.
        std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(|| {
                let deep = format!("{}{}", "[".repeat(5000), "]".repeat(5000));
                assert_eq!(round_trip(&deep), deep);
                let too_deep = MAX_JSON_DEPTH + 1;
                let text = format!("{}{}", "[".repeat(too_deep), "]".repeat(too_deep));
                assert!(parse(&text).is_none());
                assert!(parse(r#"["[[[", "\"{{"]"#).is_some());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn strings_escape_like_js() {
        assert_eq!(
            stringify(&json!("a\"b\\c\n\u{1}\u{7f}\u{2028}é")),
            "\"a\\\"b\\\\c\\n\\u0001\u{7f}\u{2028}é\""
        );
        assert!(parse("[1] x").is_none());
    }

    #[test]
    fn encode_component() {
        assert_eq!(encode_uri_component("a b/c?d"), "a%20b%2Fc%3Fd");
        assert_eq!(encode_uri_component("é"), "%C3%A9");
        assert_eq!(encode_uri_component("A-z_.!~*'()"), "A-z_.!~*'()");
    }

    #[test]
    fn utf16_helpers() {
        assert_eq!(utf16_len("a😀"), 3);
        assert_eq!(utf16_prefix("abc", 2), "ab");
    }
}
