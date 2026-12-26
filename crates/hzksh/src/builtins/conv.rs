//! `conv [-f FORMAT] -t FORMAT [FILE]`: the same data in another format:
//! JSON, TOML, YAML (as configuration files write it) or `.env`. The
//! input's format comes from `-f` or the file's name; a text that does not
//! parse says the line and column.

use std::io::{Read, Write};

use hzksh_api::ui::Colors;
use serde_json::{Map, Value};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const USAGE: &str = "usage: conv [-f json|toml|yaml|env] -t json|toml|yaml|env [FILE]";

/// Configuration files are small; anything past this is not one.
const LIMIT: u64 = 16 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Json,
    Toml,
    Yaml,
    Env,
}

impl Format {
    fn named(name: &str) -> Option<Format> {
        match name.to_ascii_lowercase().as_str() {
            "json" => Some(Format::Json),
            "toml" => Some(Format::Toml),
            "yaml" | "yml" => Some(Format::Yaml),
            "env" | "dotenv" => Some(Format::Env),
            _ => None,
        }
    }

    /// By the file's name: `x.json`, `x.yml`, `.env`, `.env.local`.
    fn of_path(path: &str) -> Option<Format> {
        let name = path.rsplit('/').next().unwrap_or(path);
        if name == ".env" || name.starts_with(".env.") {
            return Some(Format::Env);
        }
        Format::named(name.rsplit_once('.')?.1)
    }
}

fn error(message: String) -> ShellError {
    ShellError::new("BUILTIN_USAGE", message)
}

/// Line and column (from 1) of byte `offset` of `text`.
fn place(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    (line, before[start..].chars().count() + 1)
}

/// A parse error, as `conv: NAME:LINE:COLUMN: REASON`.
fn at(name: &str, (line, column): (usize, usize), reason: &str) -> ShellError {
    error(format!("conv: {name}:{line}:{column}: {reason}"))
}

/// A TOML value as JSON. `toml::Table` sorts its keys; the spans of the
/// parsed document put them back in the order they were written.
fn from_toml(value: toml::de::DeValue<'_>) -> Value {
    use toml::de::DeValue;
    match value {
        DeValue::String(text) => Value::String(text.into_owned()),
        DeValue::Integer(number) => i64::from_str_radix(number.as_str(), number.radix())
            .map_or_else(|_| Value::String(number.to_string()), Value::from),
        DeValue::Float(number) => number
            .as_str()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map_or_else(|| Value::String(number.to_string()), Value::Number),
        DeValue::Boolean(flag) => Value::Bool(flag),
        DeValue::Datetime(when) => Value::String(when.to_string()),
        DeValue::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| from_toml(item.into_inner()))
                .collect(),
        ),
        DeValue::Table(table) => {
            let mut entries: Vec<_> = table.into_iter().collect();
            entries.sort_by_key(|(key, _)| key.span().start);
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, item)| {
                        (key.into_inner().into_owned(), from_toml(item.into_inner()))
                    })
                    .collect(),
            )
        }
    }
}

/// The lines of a `.env` text that are not assignments are errors.
fn parse_env(name: &str, text: &str) -> Result<Value, ShellError> {
    let mut map = Map::new();
    for (number, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = hzksh_plugin_dotenv::parse(line).into_iter().next() else {
            let column = line.len() - line.trim_start().len() + 1;
            return Err(at(name, (number + 1, column), "expected NAME=value"));
        };
        map.insert(key, Value::String(value));
    }
    Ok(Value::Object(map))
}

fn parse(format: Format, name: &str, text: &str) -> Result<Value, ShellError> {
    match format {
        Format::Json => serde_json::from_str(text).map_err(|problem| {
            let reason = problem.to_string();
            let reason = reason
                .split(" at line ")
                .next()
                .unwrap_or_default()
                .to_owned();
            at(name, (problem.line(), problem.column()), &reason)
        }),
        Format::Toml => toml::de::DeTable::parse(text)
            .map(|table| from_toml(toml::de::DeValue::Table(table.into_inner())))
            .map_err(|problem| {
                let offset = problem.span().map_or(0, |span| span.start);
                at(name, place(text, offset), problem.message().trim())
            }),
        Format::Yaml => crate::yaml::parse(text)
            .map_err(|problem| at(name, (problem.line, problem.column), problem.reason)),
        Format::Env => parse_env(name, text),
    }
}

/// The first value TOML cannot hold (a null), named by its path.
fn check_toml(value: &Value, path: &str) -> Result<(), ShellError> {
    match value {
        Value::Null => Err(error(format!("conv: TOML has no null: {path}"))),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .try_for_each(|(index, item)| check_toml(item, &format!("{path}[{index}]"))),
        Value::Object(map) => map.iter().try_for_each(|(key, item)| {
            let inner = match path.is_empty() {
                true => key.clone(),
                false => format!("{path}.{key}"),
            };
            check_toml(item, &inner)
        }),
        _ => Ok(()),
    }
}

/// A value of a `.env` line, quoted when the shell would split it.
fn env_value(text: &str) -> String {
    let plain = text
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_./:@%+,-=".contains(&byte));
    if plain {
        return text.to_owned();
    }
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '$' => out.push_str("\\$"),
            '`' => out.push_str("\\`"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn to_env(value: &Value) -> Result<String, ShellError> {
    let Value::Object(map) = value else {
        return Err(error(
            "conv: env needs NAME=value pairs at the top".to_owned(),
        ));
    };
    let mut out = String::new();
    for (key, item) in map {
        let valid = key
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(error(format!(
                "conv: {key}: not a name an environment variable can have"
            )));
        }
        let text = match item {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            Value::Bool(_) | Value::Number(_) => item.to_string(),
            Value::Array(_) | Value::Object(_) => {
                return Err(error(format!("conv: env holds only plain values: {key}")));
            }
        };
        out.push_str(&format!("{key}={}\n", env_value(&text)));
    }
    Ok(out)
}

fn write_out(format: Format, value: &Value, colors: &Colors) -> Result<String, ShellError> {
    match format {
        Format::Json => Ok(hzksh_plugin_jsontools::pretty_value(value, colors)),
        Format::Toml => {
            if !value.is_object() {
                return Err(error("conv: TOML needs a table at the top".to_owned()));
            }
            check_toml(value, "")?;
            // From the JSON value itself, so the keys keep their order.
            toml::to_string(value).map_err(|problem| error(format!("conv: {problem}")))
        }
        Format::Yaml => Ok(crate::yaml::to_string(value)),
        Format::Env => to_env(value),
    }
}

struct Request {
    from: Option<Format>,
    to: Format,
    file: Option<String>,
    color: bool,
}

fn parse_args(args: &[String]) -> Result<Request, ShellError> {
    let mut from = None;
    let mut to = None;
    let mut file = None;
    let mut color = false;
    let mut rest = args.iter().skip(1);
    let format = |name: Option<&String>| -> Result<Format, ShellError> {
        let Some(name) = name else {
            return Err(error(USAGE.to_owned()));
        };
        Format::named(name).ok_or_else(|| {
            error(format!(
                "conv: {name}: not a format; json, toml, yaml and env are"
            ))
        })
    };
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-f" | "--from" => from = Some(format(rest.next())?),
            "-t" | "--to" => to = Some(format(rest.next())?),
            "--color" => color = true,
            "-" if file.is_none() => file = Some("-".to_owned()),
            flag if flag.starts_with('-') => return Err(error(USAGE.to_owned())),
            path if file.is_none() => file = Some(path.to_owned()),
            _ => return Err(error(USAGE.to_owned())),
        }
    }
    let Some(to) = to else {
        return Err(error(USAGE.to_owned()));
    };
    let file = file.filter(|path| path != "-");
    Ok(Request {
        from,
        to,
        file,
        color,
    })
}

fn read_input(shell: &Shell, file: Option<&str>, io: &mut StdIo) -> Result<String, ShellError> {
    let mut text = String::new();
    let read = match file {
        Some(path) => {
            let full = shell.cwd.join(path);
            std::fs::File::open(&full)
                .and_then(|handle| handle.take(LIMIT + 1).read_to_string(&mut text))
                .map_err(|problem| error(format!("conv: {path}: {problem}")))?
        }
        None => (&mut io.stdin)
            .take(LIMIT + 1)
            .read_to_string(&mut text)
            .map_err(|problem| error(format!("conv: {problem}")))?,
    };
    if read as u64 > LIMIT {
        let name = file.unwrap_or("stdin");
        return Err(error(format!(
            "conv: {name}: too big to convert (over 16 MiB)"
        )));
    }
    Ok(text)
}

pub fn conv(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let request = parse_args(args)?;
    let from = request
        .from
        .or_else(|| request.file.as_deref().and_then(Format::of_path));
    let Some(from) = from else {
        return Err(error(
            "conv: say the input's format with -f json, toml, yaml or env".to_owned(),
        ));
    };
    let text = read_input(shell, request.file.as_deref(), io)?;
    let name = request.file.as_deref().unwrap_or("stdin");
    let value = parse(from, name, &text)?;
    let color = request.color || (io.tty() && crate::error::no_color_unset());
    let colors = Colors::new(&*shell, color && request.to == Format::Json);
    let out = write_out(request.to, &value, &colors)?;
    match io.stdout.write_all(out.as_bytes()) {
        Err(problem) if problem.kind() != std::io::ErrorKind::BrokenPipe => Err(io_error(problem)),
        _ => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn convert(from: Format, to: Format, text: &str) -> Result<String, String> {
        let value = parse(from, "in", text).map_err(|problem| problem.message)?;
        write_out(to, &value, &Colors::default()).map_err(|problem| problem.message)
    }

    #[test]
    fn toml_and_json_both_ways() {
        let toml = "title = \"x\"\nwhen = 2026-12-26\n\n[server]\nport = 80\nratio = 0.5\nhosts = [\"a\", \"b\"]\n\n[[users]]\nname = \"ana\"\n";
        let json = convert(Format::Toml, Format::Json, toml).unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            value,
            json!({"title": "x", "when": "2026-12-26", "server": {"port": 80, "ratio": 0.5, "hosts": ["a", "b"]}, "users": [{"name": "ana"}]})
        );
        let back = convert(Format::Json, Format::Toml, &json).unwrap();
        let table: toml::Table = back.parse().unwrap();
        assert_eq!(table["server"]["port"].as_integer(), Some(80));
        assert_eq!(table["users"][0]["name"].as_str(), Some("ana"));
        // Keys keep their order.
        assert!(
            json.find("title").unwrap() < json.find("server").unwrap(),
            "{json}"
        );
    }

    #[test]
    fn yaml_and_env_in_and_out() {
        let yaml = "name: web # the app\nports:\n  - 80\n  - 443\n";
        assert_eq!(
            convert(Format::Yaml, Format::Json, yaml).unwrap(),
            "{\n  \"name\": \"web\",\n  \"ports\": [\n    80,\n    443\n  ]\n}\n"
        );
        assert_eq!(
            convert(Format::Json, Format::Yaml, "{\"a\": [1, {\"b\": null}]}").unwrap(),
            "a:\n- 1\n- b: null\n"
        );
        let env = "# config\nexport HOST=localhost\nGREETING=\"hi there\"\n";
        assert_eq!(
            convert(Format::Env, Format::Json, env).unwrap(),
            "{\n  \"HOST\": \"localhost\",\n  \"GREETING\": \"hi there\"\n}\n"
        );
        assert_eq!(
            convert(
                Format::Json,
                Format::Env,
                "{\"A\": \"x y\", \"B\": 2, \"C\": \"$HOME\"}"
            )
            .unwrap(),
            "A=\"x y\"\nB=2\nC=\"\\$HOME\"\n"
        );
    }

    #[test]
    fn errors_say_line_and_column() {
        assert_eq!(
            convert(Format::Json, Format::Toml, "{\n  \"a\": 1,\n  oops\n}").unwrap_err(),
            "conv: in:3:3: key must be a string"
        );
        let toml = convert(Format::Toml, Format::Json, "a = 1\nb = = 2\n").unwrap_err();
        assert!(toml.starts_with("conv: in:2:5: "), "{toml}");
        assert_eq!(
            convert(Format::Yaml, Format::Json, "a: 1\nb: *x\n").unwrap_err(),
            "conv: in:2:4: anchors and aliases are not supported"
        );
        assert_eq!(
            convert(Format::Env, Format::Json, "A=1\n  not an assignment\n").unwrap_err(),
            "conv: in:2:3: expected NAME=value"
        );
        assert_eq!(
            convert(Format::Json, Format::Toml, "{\"a\": {\"b\": null}}").unwrap_err(),
            "conv: TOML has no null: a.b"
        );
        assert_eq!(
            convert(Format::Json, Format::Toml, "[1]").unwrap_err(),
            "conv: TOML needs a table at the top"
        );
        assert!(convert(Format::Json, Format::Env, "{\"a\": [1]}").is_err());
    }

    #[test]
    fn formats_by_name_and_arguments() {
        assert_eq!(Format::of_path("dir/config.yml"), Some(Format::Yaml));
        assert_eq!(Format::of_path(".env.local"), Some(Format::Env));
        assert_eq!(Format::of_path("Cargo.toml"), Some(Format::Toml));
        assert_eq!(Format::of_path("notes.txt"), None);
        let words = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
        let request = parse_args(&words("conv -f json -t toml")).unwrap();
        assert_eq!(
            (request.from, request.to, request.file),
            (Some(Format::Json), Format::Toml, None)
        );
        assert!(parse_args(&words("conv x.toml")).is_err());
        assert!(parse_args(&words("conv -t xml x")).is_err());
        assert!(parse_args(&words("conv -t json a b")).is_err());
    }
}
