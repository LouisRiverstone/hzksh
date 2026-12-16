//! `jsontools`: JSON helpers that read standard input.
//!
//! - `pp_json`: prints the JSON indented, colored on a terminal
//!   (`curl -s api | pp_json`).
//! - `is_json`: prints `true` or `false`; the exit status says the same.
//! - `urlencode_json` / `urldecode_json`: percent-encode or decode the input
//!   for a query string.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};
use serde_json::Value;

const JSON_INVALID: &str = "JSON_INVALID";

pub struct JsonTools;

impl Plugin for JsonTools {
    fn name(&self) -> &'static str {
        "jsontools"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("pp_json", Tool::Pretty);
        registry.command("is_json", Tool::Check);
        registry.command("urlencode_json", Tool::Encode);
        registry.command("urldecode_json", Tool::Decode);
        Ok(())
    }
}

enum Tool {
    Pretty,
    Check,
    Encode,
    Decode,
}

/// Colors from the terminal's own 16, so they follow its palette: keys
/// blue, strings green, numbers yellow, `true`/`false`/`null` magenta.
struct Colors {
    key: &'static str,
    string: &'static str,
    number: &'static str,
    literal: &'static str,
    reset: &'static str,
}

const COLORED: Colors = Colors {
    key: "\x1b[34m",
    string: "\x1b[32m",
    number: "\x1b[33m",
    literal: "\x1b[35m",
    reset: "\x1b[0m",
};
const PLAIN: Colors = Colors {
    key: "",
    string: "",
    number: "",
    literal: "",
    reset: "",
};

fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

fn write_value(out: &mut String, value: &Value, depth: usize, c: &Colors) {
    let pad = |level: usize| "  ".repeat(level);
    match value {
        Value::Null => out.push_str(&format!("{}null{}", c.literal, c.reset)),
        Value::Bool(b) => out.push_str(&format!("{}{b}{}", c.literal, c.reset)),
        Value::Number(n) => out.push_str(&format!("{}{n}{}", c.number, c.reset)),
        Value::String(s) => out.push_str(&format!("{}{}{}", c.string, quoted(s), c.reset)),
        Value::Array(items) if items.is_empty() => out.push_str("[]"),
        Value::Object(map) if map.is_empty() => out.push_str("{}"),
        Value::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                out.push_str(&pad(depth + 1));
                write_value(out, item, depth + 1, c);
                out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
            }
            out.push_str(&format!("{}]", pad(depth)));
        }
        Value::Object(map) => {
            out.push_str("{\n");
            for (i, (key, item)) in map.iter().enumerate() {
                out.push_str(&format!(
                    "{}{}{}{}: ",
                    pad(depth + 1),
                    c.key,
                    quoted(key),
                    c.reset
                ));
                write_value(out, item, depth + 1, c);
                out.push_str(if i + 1 < map.len() { ",\n" } else { "\n" });
            }
            out.push_str(&format!("{}}}", pad(depth)));
        }
    }
}

/// `input` indented by two spaces, keys in their original order.
pub fn pretty(input: &str, color: bool) -> Result<String, PluginError> {
    let value: Value = serde_json::from_str(input).map_err(|error| {
        PluginError::new(JSON_INVALID, format!("pp_json: invalid JSON: {error}"))
    })?;
    let mut out = String::new();
    write_value(&mut out, &value, 0, if color { &COLORED } else { &PLAIN });
    out.push('\n');
    Ok(out)
}

/// Percent-encoding as `encodeURIComponent`: letters, digits and
/// `-_.!~*'()` stay.
pub fn url_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' => char::from(b).to_string(),
            b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Undoes `url_encode`; `+` also reads as a space. A `%` not followed by
/// two hex digits stays as it is.
pub fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Command for Tool {
    fn run(&self, _: &[String], io: &mut Io<'_>, _: &mut dyn Shell) -> Result<i32, PluginError> {
        let mut input = String::new();
        io.stdin.read_to_string(&mut input)?;
        let (text, status) = match self {
            Tool::Pretty => (pretty(&input, io.color)?, 0),
            Tool::Check => match serde_json::from_str::<Value>(&input) {
                Ok(_) => ("true\n".to_owned(), 0),
                Err(_) => ("false\n".to_owned(), 1),
            },
            Tool::Encode => (format!("{}\n", url_encode(input.trim_end_matches('\n'))), 0),
            Tool::Decode => (format!("{}\n", url_decode(input.trim_end_matches('\n'))), 0),
        };
        io.stdout.write_all(text.as_bytes())?;
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_keeps_order_and_colors_on_request() {
        let input = r#"{"z":1,"a":[true,null,"x\"y"],"e":{},"l":[]}"#;
        assert_eq!(
            pretty(input, false).unwrap(),
            "{\n  \"z\": 1,\n  \"a\": [\n    true,\n    null,\n    \"x\\\"y\"\n  ],\n  \"e\": {},\n  \"l\": []\n}\n"
        );
        let colored = pretty(r#"{"k":"v"}"#, true).unwrap();
        assert_eq!(
            colored,
            "{\n  \x1b[34m\"k\"\x1b[0m: \x1b[32m\"v\"\x1b[0m\n}\n"
        );
        let error = pretty("{oops", false).unwrap_err();
        assert_eq!(error.code, JSON_INVALID);
        assert!(error.message.starts_with("pp_json: invalid JSON"));
    }

    #[test]
    fn url_encoding_round_trips() {
        let json = r#"{"q":"a b&c=d/é"}"#;
        let encoded = url_encode(json);
        assert_eq!(encoded, "%7B%22q%22%3A%22a%20b%26c%3Dd%2F%C3%A9%22%7D");
        assert_eq!(url_decode(&encoded), json);
        assert_eq!(url_decode("a+b%2"), "a b%2");
    }
}
