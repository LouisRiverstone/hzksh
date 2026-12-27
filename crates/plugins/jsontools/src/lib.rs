//! `jsontools`: JSON helpers that read standard input.
//!
//! - `pp_json`: prints the JSON indented, colored on a terminal
//!   (`curl -s api | pp_json`).
//! - `is_json`: prints `true` or `false`; the exit status says the same.
//! - `urlencode_json` / `urldecode_json`: percent-encode or decode the input
//!   for a query string.
//! - `json [-r] [-c] [PATH | keys | length] [FILE]`: a value out of the
//!   document (`json .items[0].name < data.json`).
//! - `table [-s SEP] [FILE]`: text, CSV or JSON lined up in columns.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::ui::{Colors, Role};
use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};
use serde_json::Value;

mod query;
pub mod table;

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
        registry.command("json", Query);
        registry.command("table", Table);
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
fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

fn write_value(out: &mut String, value: &Value, depth: usize, c: &Colors) {
    let pad = |level: usize| "  ".repeat(level);
    match value {
        Value::Null => out.push_str(&c.paint(Role::Keyword, "null")),
        Value::Bool(b) => out.push_str(&c.paint(Role::Keyword, &b.to_string())),
        Value::Number(n) => out.push_str(&c.paint(Role::Variable, &n.to_string())),
        Value::String(s) => out.push_str(&c.paint(Role::String, &quoted(s))),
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
                    "{}{}: ",
                    pad(depth + 1),
                    c.paint(Role::Option, &quoted(key))
                ));
                write_value(out, item, depth + 1, c);
                out.push_str(if i + 1 < map.len() { ",\n" } else { "\n" });
            }
            out.push_str(&format!("{}}}", pad(depth)));
        }
    }
}

/// `input` indented by two spaces, keys in their original order, in the
/// theme's colors.
pub fn pretty(input: &str, colors: &Colors) -> Result<String, PluginError> {
    let value: Value = serde_json::from_str(input).map_err(|error| {
        PluginError::new(JSON_INVALID, format!("pp_json: invalid JSON: {error}"))
    })?;
    Ok(pretty_value(&value, colors))
}

/// `value` indented by two spaces, in the theme's colors.
pub fn pretty_value(value: &Value, colors: &Colors) -> String {
    let mut out = String::new();
    write_value(&mut out, value, 0, colors);
    out.push('\n');
    out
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
            .filter(|pair| pair.iter().all(u8::is_ascii_hexdigit))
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
    fn run(
        &self,
        _: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let mut bytes = Vec::new();
        io.stdin.read_to_end(&mut bytes)?;
        let input = match (self, String::from_utf8(bytes)) {
            (_, Ok(input)) => input,
            // Bytes that are not text are not JSON either.
            (Tool::Check, Err(_)) => String::new(),
            (_, Err(_)) => return Err(not_text("jsontools")),
        };
        let (text, status) = match self {
            Tool::Pretty => (pretty(&input, &Colors::new(shell, io.color))?, 0),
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

fn not_text(name: &str) -> PluginError {
    let message = hzksh_api::ui::tr(&format!("{name}: the input is not UTF-8 text"));
    PluginError::new("JSON_INPUT", message)
}

fn usage(code: &'static str, text: &str) -> PluginError {
    PluginError::new(code, text.to_owned())
}

/// The input: the file named, or standard input.
fn input(
    file: Option<&String>,
    io: &mut Io<'_>,
    shell: &dyn Shell,
    name: &str,
) -> Result<String, PluginError> {
    let Some(file) = file else {
        let mut bytes = Vec::new();
        io.stdin.read_to_end(&mut bytes)?;
        return String::from_utf8(bytes).map_err(|_| not_text(name));
    };
    let path = shell.cwd().join(file);
    std::fs::read_to_string(&path)
        .map_err(|error| PluginError::new("JSON_FILE", format!("{name}: {file}: {error}")))
}

fn parse_json(text: &str, name: &str) -> Result<Value, PluginError> {
    serde_json::from_str(text)
        .map_err(|error| PluginError::new(JSON_INVALID, format!("{name}: invalid JSON: {error}")))
}

struct Query;

impl Command for Query {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let mut raw = false;
        let mut compact = false;
        let mut words = Vec::new();
        for arg in &args[1..] {
            match arg.as_str() {
                "-r" | "--raw" => raw = true,
                "-c" | "--compact" => compact = true,
                flag if flag.starts_with('-') && flag.len() > 1 => {
                    return Err(usage(
                        "JSON_USAGE",
                        "usage: json [-r] [-c] [PATH | keys | length] [FILE]",
                    ));
                }
                _ => words.push(arg),
            }
        }
        let (what, file) = match words.as_slice() {
            [] => (".", None),
            [one] if one.starts_with(['.', '[']) || matches!(one.as_str(), "keys" | "length") => {
                (one.as_str(), None)
            }
            [file] => (".", Some(*file)),
            [what, file] => (what.as_str(), Some(*file)),
            _ => {
                return Err(usage(
                    "JSON_USAGE",
                    "usage: json [-r] [-c] [PATH | keys | length] [FILE]",
                ));
            }
        };
        let root = parse_json(&input(file, io, shell, "json")?, "json")?;
        let values = match what {
            "keys" => query::keys(&root)?,
            "length" => vec![query::length(&root)?],
            path => query::select(&root, &query::parse(path)?, path)?,
        };
        let colors = Colors::new(shell, io.color);
        let mut out = String::new();
        for value in &values {
            match (value, raw || what == "keys") {
                (Value::String(text), true) => {
                    out.push_str(text);
                    out.push('\n');
                }
                (value, _) if compact => {
                    out.push_str(&value.to_string());
                    out.push('\n');
                }
                (value, _) => {
                    write_value(&mut out, value, 0, &colors);
                    out.push('\n');
                }
            }
        }
        io.stdout.write_all(out.as_bytes())?;
        // A path that reached nothing says so in the status, for `if`.
        Ok(i32::from(
            values.iter().all(Value::is_null) && !values.is_empty(),
        ))
    }
}

struct Table;

impl Command for Table {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let table_usage = || {
            usage(
                "TABLE_USAGE",
                "usage: table [-s SEPARATOR] [--no-header] [FILE]",
            )
        };
        let mut separator = None;
        let mut header = true;
        let mut file = None;
        let mut rest = args[1..].iter();
        while let Some(arg) = rest.next() {
            match arg.as_str() {
                "-s" | "--separator" => {
                    separator = Some(rest.next().ok_or_else(table_usage)?.clone())
                }
                "-H" | "--no-header" => header = false,
                flag if flag.starts_with('-') && flag.len() > 1 => return Err(table_usage()),
                _ if file.is_some() => return Err(table_usage()),
                _ => file = Some(arg),
            }
        }
        let text = input(file, io, shell, "table")?;
        let trimmed = text.trim_start();
        let rows = match trimmed.starts_with(['[', '{']) && separator.is_none() {
            true => {
                let value = parse_json(trimmed, "table")?;
                // Header only when the JSON gave column names.
                header &= matches!(&value, Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_object));
                table::from_json(&value)
            }
            false => table::from_text(&text, separator.as_deref()),
        };
        let colors = Colors::new(shell, io.color);
        let out = table::render(&rows, header, &|cell| colors.paint(Role::Accent, cell));
        io.stdout.write_all(out.as_bytes())?;
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_keeps_order_and_colors_on_request() {
        let input = r#"{"z":1,"a":[true,null,"x\"y"],"e":{},"l":[]}"#;
        assert_eq!(
            pretty(input, &Colors::default()).unwrap(),
            "{\n  \"z\": 1,\n  \"a\": [\n    true,\n    null,\n    \"x\\\"y\"\n  ],\n  \"e\": {},\n  \"l\": []\n}\n"
        );
        let colored = pretty(r#"{"k":"v"}"#, &Colors::fallback()).unwrap();
        assert_eq!(
            colored,
            "{\n  \x1b[38;5;110m\"k\"\x1b[0m: \x1b[38;5;178m\"v\"\x1b[0m\n}\n"
        );
        let error = pretty("{oops", &Colors::default()).unwrap_err();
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

    fn run_on(tool: Tool, input: &[u8]) -> (Result<i32, PluginError>, Vec<u8>) {
        let mut stdin = input;
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut io = Io {
            stdin: &mut stdin,
            stdout: &mut out,
            stderr: &mut err,
            color: false,
        };
        let mut shell = hzksh_api::testing::FakeShell::new(std::path::Path::new("/"), &[]);
        let status = tool.run(&["pp_json".to_owned()], &mut io, &mut shell);
        (status, out)
    }

    #[test]
    fn binary_input_and_signed_escapes() {
        let error = run_on(Tool::Pretty, b"\xff").0.unwrap_err();
        assert_eq!(error.code, "JSON_INPUT");
        assert_eq!(url_decode("%+f"), "% f");
    }
}
