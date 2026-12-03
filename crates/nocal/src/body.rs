//! `-F key=value` and `-f key=value` fields (port of `src/body.ts`), shared
//! by `nocal api` and the generated commands.
//!
//! - `-F` (typed) turns `true`, `false`, `null` and integers into JSON
//!   values. `-f` (raw) always sends a string.
//! - A key ending in `[]` builds an array: `-F ids[]=1 -F ids[]=2`.

use crate::errors::{Result, usage_error};
use serde_json::{Map, Value};

pub fn parse_field(raw: &str, typed: bool) -> Result<(String, Value)> {
    let Some(eq) = raw.find('=').filter(|&i| i > 0) else {
        return Err(usage_error(format!(
            "Field \"{raw}\" must look like key=value."
        )));
    };
    let value = &raw[eq + 1..];
    let value = if typed {
        convert_value(value)
    } else {
        Value::String(value.into())
    };
    Ok((raw[..eq].to_string(), value))
}

/// `^-?(0|[1-9]\d{0,14})$` is a number; `true`, `false`, `null` are JSON.
fn convert_value(value: &str) -> Value {
    match value {
        "true" => return Value::Bool(true),
        "false" => return Value::Bool(false),
        "null" => return Value::Null,
        _ => {}
    }
    let digits = value.strip_prefix('-').unwrap_or(value);
    let is_int = digits == "0"
        || (!digits.is_empty()
            && digits.len() <= 15
            && !digits.starts_with('0')
            && digits.bytes().all(|b| b.is_ascii_digit()));
    if is_int {
        let n: i64 = value.parse().unwrap_or(0);
        // Number("-0") is -0, which JSON.stringify writes as 0.
        return Value::from(n);
    }
    Value::String(value.into())
}

/// A JSON object from parsed fields. `key[]` fields collect into an array.
pub fn build_body(fields: &[(String, Value)]) -> Result<Map<String, Value>> {
    let mut body = Map::new();
    for (key, value) in fields {
        if let Some(name) = key.strip_suffix("[]") {
            match body.get_mut(name) {
                Some(Value::Array(items)) => items.push(value.clone()),
                Some(_) => {
                    return Err(usage_error(format!(
                        "Field \"{name}\" is set both as a value and as an array."
                    )));
                }
                None => {
                    body.insert(name.to_string(), Value::Array(vec![value.clone()]));
                }
            }
        } else {
            if body.contains_key(key) {
                return Err(usage_error(format!(
                    "Field \"{key}\" is set more than once. Use {key}[]=... for an array."
                )));
            }
            body.insert(key.clone(), value.clone());
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn typed(raw: &str) -> Value {
        parse_field(raw, true).unwrap().1
    }

    #[test]
    fn typed_values() {
        assert_eq!(typed("a=true"), json!(true));
        assert_eq!(typed("a=null"), json!(null));
        assert_eq!(typed("a=12"), json!(12));
        assert_eq!(typed("a=-3"), json!(-3));
        assert_eq!(typed("a=0"), json!(0));
        assert_eq!(typed("a=-0"), json!(0));
        assert_eq!(typed("a=012"), json!("012"));
        assert_eq!(typed("a=1.5"), json!("1.5"));
        assert_eq!(typed("a=1234567890123456"), json!("1234567890123456"));
        assert_eq!(typed("a=b=c"), json!("b=c"));
        assert_eq!(parse_field("a=true", false).unwrap().1, json!("true"));
        assert_eq!(
            parse_field("=x", true).unwrap_err().message,
            "Field \"=x\" must look like key=value."
        );
        assert_eq!(
            parse_field("x", true).unwrap_err().message,
            "Field \"x\" must look like key=value."
        );
    }

    #[test]
    fn bodies() {
        let f = |pairs: &[&str]| -> Vec<(String, Value)> {
            pairs
                .iter()
                .map(|p| parse_field(p, true).unwrap())
                .collect()
        };
        assert_eq!(
            Value::Object(build_body(&f(&["ids[]=1", "ids[]=x", "a=1"])).unwrap()),
            json!({"ids": [1, "x"], "a": 1})
        );
        assert_eq!(
            build_body(&f(&["a=1", "a=2"])).unwrap_err().message,
            "Field \"a\" is set more than once. Use a[]=... for an array."
        );
        assert_eq!(
            build_body(&f(&["a=1", "a[]=2"])).unwrap_err().message,
            "Field \"a\" is set both as a value and as an array."
        );
    }
}
