//! YAML as configuration files write it, read into and written from JSON
//! values: block mappings and sequences, plain and quoted scalars, `|` and
//! `>` blocks, one-line `[...]` and `{...}`, and comments. Anchors,
//! aliases, tags and multi-document streams are refused with their line
//! and column.

use serde_json::{Map, Number, Value};

/// Where a YAML text goes wrong: line and column from 1, and why.
#[derive(Debug, PartialEq, Eq)]
pub struct YamlError {
    pub line: usize,
    pub column: usize,
    pub reason: &'static str,
}

struct Line {
    /// Spaces before the text.
    indent: usize,
    /// The text after the indentation, as written.
    text: String,
}

struct Parser {
    lines: Vec<Line>,
    at: usize,
}

type Parsed<T> = Result<T, YamlError>;

fn fail<T>(line: usize, column: usize, reason: &'static str) -> Parsed<T> {
    Err(YamlError {
        line: line + 1,
        column: column + 1,
        reason,
    })
}

/// The byte where a comment starts in `text`, outside quotes: a `#` at the
/// start or after a space.
fn comment_start(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut escaped = false;
    let mut previous = ' ';
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some('"'), '\\') if !escaped => {
                escaped = true;
                previous = c;
                continue;
            }
            (Some(open), c) if c == open && !escaped => quote = None,
            (None, '"' | '\'') if previous == ' ' || "[{,:".contains(previous) => quote = Some(c),
            (None, '#') if previous == ' ' => return Some(at),
            _ => {}
        }
        escaped = false;
        previous = c;
    }
    None
}

fn without_comment(text: &str) -> &str {
    comment_start(text)
        .map_or(text, |at| &text[..at])
        .trim_end()
}

/// The byte of the `:` that ends a mapping key in `text`: outside quotes
/// and brackets, followed by a space or the end.
fn key_end(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut depth = 0usize;
    let bytes = text.as_bytes();
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') if at == 0 => quote = Some(c),
            (None, '[' | '{') if at == 0 => depth += 1,
            (None, '#') if at == 0 || bytes[at - 1] == b' ' => return None,
            (None, ':') if depth == 0 && matches!(bytes.get(at + 1), None | Some(b' ')) => {
                return Some(at);
            }
            _ => {}
        }
    }
    None
}

fn is_item(text: &str) -> bool {
    text == "-" || text.starts_with("- ")
}

/// A plain scalar's value: null, a boolean, a number or a string.
fn plain(text: &str) -> Value {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Value::Null,
        "true" | "True" | "TRUE" => return Value::Bool(true),
        "false" | "False" | "FALSE" => return Value::Bool(false),
        _ => {}
    }
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && let Ok(number) = text.trim_start_matches('+').parse::<i64>()
    {
        return Value::Number(number.into());
    }
    if let Some(hex) = text.strip_prefix("0x")
        && let Ok(number) = i64::from_str_radix(hex, 16)
    {
        return Value::Number(number.into());
    }
    let looks_float = digits.bytes().any(|b| b.is_ascii_digit())
        && digits
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'-' | b'+'));
    if looks_float
        && let Ok(number) = text.parse::<f64>()
        && let Some(number) = Number::from_f64(number)
    {
        return Value::Number(number);
    }
    Value::String(text.to_owned())
}

/// A `"..."` string starting at `text`, and the bytes it took.
fn double_quoted(text: &str, line: usize, column: usize) -> Parsed<(String, usize)> {
    let mut out = String::new();
    let mut chars = text.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Ok((out, at + 1)),
            '\\' => {
                let Some((_, escaped)) = chars.next() else {
                    break;
                };
                match escaped {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '0' => out.push('\0'),
                    'u' => {
                        let code: String = chars.by_ref().take(4).map(|(_, c)| c).collect();
                        let Some(c) = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32)
                        else {
                            return fail(line, column + at, "bad \\u escape");
                        };
                        out.push(c);
                    }
                    other => out.push(other),
                }
            }
            c => out.push(c),
        }
    }
    fail(line, column, "unclosed quote")
}

/// A `'...'` string starting at `text` (`''` is a quote), and the bytes it
/// took.
fn single_quoted(text: &str, line: usize, column: usize) -> Parsed<(String, usize)> {
    let mut out = String::new();
    let mut rest = &text[1..];
    let mut taken = 1;
    while let Some(at) = rest.find('\'') {
        out.push_str(&rest[..at]);
        if rest[at + 1..].starts_with('\'') {
            out.push('\'');
            rest = &rest[at + 2..];
            taken += at + 2;
            continue;
        }
        return Ok((out, taken + at + 1));
    }
    fail(line, column, "unclosed quote")
}

/// Refuses what this reader does not take, at the start of a value.
fn refuse(text: &str, line: usize, column: usize) -> Parsed<()> {
    match text.chars().next() {
        Some('&' | '*') => fail(line, column, "anchors and aliases are not supported"),
        Some('!') => fail(line, column, "tags are not supported"),
        Some('?') if text.len() == 1 || text.starts_with("? ") => {
            fail(line, column, "complex keys are not supported")
        }
        _ => Ok(()),
    }
}

/// One-line `[a, b]` and `{a: 1}`.
struct Flow<'a> {
    text: &'a str,
    at: usize,
    line: usize,
    column: usize,
}

impl Flow<'_> {
    fn spaces(&mut self) {
        while self.text[self.at..].starts_with(' ') {
            self.at += 1;
        }
    }

    fn fail<T>(&self, reason: &'static str) -> Parsed<T> {
        fail(self.line, self.column + self.at, reason)
    }

    fn value(&mut self) -> Parsed<Value> {
        self.spaces();
        let rest = &self.text[self.at..];
        refuse(rest, self.line, self.column + self.at)?;
        match rest.chars().next() {
            Some('[') => self.sequence(),
            Some('{') => self.mapping(),
            Some('"') => {
                let (text, taken) = double_quoted(rest, self.line, self.column + self.at)?;
                self.at += taken;
                Ok(Value::String(text))
            }
            Some('\'') => {
                let (text, taken) = single_quoted(rest, self.line, self.column + self.at)?;
                self.at += taken;
                Ok(Value::String(text))
            }
            _ => {
                let end = rest.find([',', ']', '}']).unwrap_or(rest.len());
                let end = rest[..end].find(": ").unwrap_or(end);
                self.at += end;
                Ok(plain(rest[..end].trim()))
            }
        }
    }

    fn sequence(&mut self) -> Parsed<Value> {
        self.at += 1;
        let mut items = Vec::new();
        loop {
            self.spaces();
            if self.text[self.at..].starts_with(']') {
                self.at += 1;
                return Ok(Value::Array(items));
            }
            items.push(self.value()?);
            self.spaces();
            match self.text[self.at..].chars().next() {
                Some(',') => self.at += 1,
                Some(']') => {}
                _ => return self.fail("expected , or ]"),
            }
        }
    }

    fn mapping(&mut self) -> Parsed<Value> {
        self.at += 1;
        let mut map = Map::new();
        loop {
            self.spaces();
            if self.text[self.at..].starts_with('}') {
                self.at += 1;
                return Ok(Value::Object(map));
            }
            let key = match self.value()? {
                Value::String(key) => key,
                other => other.to_string(),
            };
            self.spaces();
            let value = match self.text[self.at..].chars().next() {
                Some(':') => {
                    self.at += 1;
                    self.value()?
                }
                Some(',' | '}') => Value::Null,
                _ => return self.fail("expected : in a {...} mapping"),
            };
            map.insert(key, value);
            self.spaces();
            match self.text[self.at..].chars().next() {
                Some(',') => self.at += 1,
                Some('}') => {}
                _ => return self.fail("expected , or }"),
            }
        }
    }
}

/// A value written on one line.
fn scalar(text: &str, line: usize, column: usize) -> Parsed<Value> {
    refuse(text, line, column)?;
    let quoted = match text.chars().next() {
        Some('"') => Some(double_quoted(text, line, column)?),
        Some('\'') => Some(single_quoted(text, line, column)?),
        _ => None,
    };
    if let Some((value, taken)) = quoted {
        if !text[taken..].trim().is_empty() {
            return fail(line, column + taken, "text after a quoted string");
        }
        return Ok(Value::String(value));
    }
    if text.starts_with(['[', '{']) {
        let mut flow = Flow {
            text,
            at: 0,
            line,
            column,
        };
        let value = flow.value()?;
        if !text[flow.at..].trim().is_empty() {
            return fail(line, column + flow.at, "text after the closing bracket");
        }
        return Ok(value);
    }
    Ok(plain(text))
}

impl Parser {
    /// The next line with something on it, skipping blanks and comments.
    fn next(&mut self) -> Option<usize> {
        while self.at < self.lines.len() {
            let text = without_comment(&self.lines[self.at].text);
            if !text.is_empty() {
                return Some(self.at);
            }
            self.at += 1;
        }
        None
    }

    fn node(&mut self, indent: usize) -> Parsed<Value> {
        let Some(at) = self.next() else {
            return Ok(Value::Null);
        };
        let line = &self.lines[at];
        if line.indent < indent {
            return Ok(Value::Null);
        }
        let indent = line.indent;
        let text = without_comment(&line.text).to_owned();
        if is_item(&text) {
            return self.sequence(indent);
        }
        if key_end(&text).is_some() {
            return self.mapping(indent);
        }
        self.at += 1;
        let value = scalar(&text, at, indent)?;
        if let Some(next) = self.next()
            && self.lines[next].indent >= indent
            && self.lines[next].indent > 0
        {
            return fail(
                next,
                self.lines[next].indent,
                "a value spread over lines is not supported",
            );
        }
        Ok(value)
    }

    /// What follows `key:` or `-` with nothing after it on the line.
    fn nested(&mut self, indent: usize, item_allowed: bool) -> Parsed<Value> {
        let Some(next) = self.next() else {
            return Ok(Value::Null);
        };
        let line = &self.lines[next];
        if line.indent > indent {
            return self.node(indent + 1);
        }
        if item_allowed && line.indent == indent && is_item(without_comment(&line.text)) {
            return self.sequence(indent);
        }
        Ok(Value::Null)
    }

    fn sequence(&mut self, indent: usize) -> Parsed<Value> {
        let mut items = Vec::new();
        while let Some(at) = self.next() {
            let line = &self.lines[at];
            let text = without_comment(&line.text);
            if line.indent != indent || !is_item(text) {
                break;
            }
            let rest = text[1..].trim_start();
            if rest.is_empty() {
                self.at += 1;
                items.push(self.nested(indent, false)?);
                continue;
            }
            // `- key: value` and `- - x`: the rest is a node indented to
            // where it starts.
            let offset = line.text.len() - line.text[1..].trim_start().len();
            let rest = line.text[offset..].to_owned();
            self.lines[at] = Line {
                indent: indent + offset,
                text: rest,
            };
            items.push(self.node(indent + offset)?);
        }
        Ok(Value::Array(items))
    }

    fn mapping(&mut self, indent: usize) -> Parsed<Value> {
        let mut map = Map::new();
        while let Some(at) = self.next() {
            let line = &self.lines[at];
            if line.indent < indent {
                break;
            }
            let text = without_comment(&line.text).to_owned();
            if line.indent > indent {
                return fail(at, line.indent, "unexpected indentation");
            }
            if is_item(&text) {
                break;
            }
            let Some(end) = key_end(&text) else {
                return fail(at, indent, "expected key: value");
            };
            let raw_key = text[..end].trim_end();
            refuse(raw_key, at, indent)?;
            let key = match scalar(raw_key, at, indent)? {
                Value::String(key) => key,
                Value::Null => "null".to_owned(),
                other => other.to_string(),
            };
            if map.contains_key(&key) {
                return fail(at, indent, "duplicate key");
            }
            let value_text = text[end + 1..].trim_start();
            let column = indent + text.len() - value_text.len();
            self.at += 1;
            let value = match value_text {
                "" => self.nested(indent, true)?,
                block if block.starts_with(['|', '>']) => self.block(block, indent, at, column)?,
                value => scalar(value, at, column)?,
            };
            map.insert(key, value);
        }
        Ok(Value::Object(map))
    }

    /// A `|` (lines kept) or `>` (lines folded) block under a key.
    fn block(&mut self, head: &str, indent: usize, line: usize, column: usize) -> Parsed<Value> {
        let folded = head.starts_with('>');
        let chomp = &head[1..];
        if !matches!(chomp, "" | "-" | "+") {
            return fail(
                line,
                column + 1,
                "block indentation numbers are not supported",
            );
        }
        let mut body: Vec<String> = Vec::new();
        let mut inner = None;
        while self.at < self.lines.len() {
            let raw = &self.lines[self.at];
            if raw.text.trim().is_empty() {
                body.push(String::new());
                self.at += 1;
                continue;
            }
            if raw.indent <= indent {
                break;
            }
            let inner = *inner.get_or_insert(raw.indent);
            if raw.indent < inner {
                return fail(self.at, raw.indent, "less indented than the block");
            }
            // The text keeps the spaces past the block's own indentation.
            body.push(" ".repeat(raw.indent - inner) + &raw.text);
            self.at += 1;
        }
        Ok(Value::String(join_block(&body, folded, chomp)))
    }
}

/// The text of a block from its lines, past the block's indentation.
fn join_block(lines: &[String], folded: bool, chomp: &str) -> String {
    let mut end = lines.len();
    while end > 0 && lines[end - 1].is_empty() {
        end -= 1;
    }
    let kept = &lines[..end];
    let mut out = String::new();
    for (at, line) in kept.iter().enumerate() {
        if at > 0 {
            // Folded, a line break between two lines of text is a space
            // and each blank line one line break.
            let joiner = match (folded, kept[at - 1].is_empty(), line.is_empty()) {
                (false, _, _) | (true, _, true) => "\n",
                (true, false, false) => " ",
                (true, true, false) => "",
            };
            out.push_str(joiner);
        }
        out.push_str(line);
    }
    match chomp {
        "-" => out,
        "+" => out + &"\n".repeat(lines.len() - end + usize::from(end > 0)),
        _ if out.is_empty() => out,
        _ => out + "\n",
    }
}

/// The value of a YAML text: one document.
pub fn parse(text: &str) -> Result<Value, YamlError> {
    let mut lines = Vec::new();
    let mut started = false;
    for (at, raw) in text.lines().enumerate() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let body = raw.trim_start_matches(' ');
        let indent = raw.len() - body.len();
        if body.starts_with('\t') && !without_comment(body).is_empty() {
            return fail(at, indent, "tabs cannot indent YAML");
        }
        let bare = without_comment(body);
        let mut line = Line {
            indent,
            text: body.to_owned(),
        };
        if indent == 0 && (bare == "---" || bare.starts_with("--- ")) {
            if started {
                return fail(at, 0, "only one document is supported");
            }
            let rest = bare[3..].trim_start();
            line.indent = bare.len() - rest.len();
            line.text = rest.to_owned();
        }
        if indent == 0 && bare == "..." {
            break;
        }
        if indent == 0 && bare.starts_with('%') && !started {
            line.text.clear();
        }
        started |= !without_comment(&line.text).is_empty() || bare.starts_with("---");
        lines.push(line);
    }
    let mut parser = Parser { lines, at: 0 };
    let value = parser.node(0)?;
    if let Some(at) = parser.next() {
        return fail(at, parser.lines[at].indent, "unexpected indentation");
    }
    Ok(value)
}

/// Whether `text` can go out without quotes and read back as the same
/// string.
fn bare(text: &str) -> bool {
    !text.is_empty()
        && plain(text) == Value::String(text.to_owned())
        && !text.starts_with([
            ' ', '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"',
            '%', '@', '`',
        ])
        && !text.ends_with([' ', ':'])
        && !text.contains(": ")
        && !text.contains(" #")
        && !text.contains(['\n', '\t', '\r'])
        && text != "---"
}

fn write_scalar(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::String(text) if bare(text) => text.clone(),
        // A JSON string is a YAML double-quoted string.
        other => other.to_string(),
    }
}

fn write_key(key: &str) -> String {
    match bare(key) {
        true => key.to_owned(),
        false => Value::String(key.to_owned()).to_string(),
    }
}

fn is_leaf(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => true,
    }
}

fn leaf(value: &Value) -> String {
    match value {
        Value::Array(_) => "[]".to_owned(),
        Value::Object(_) => "{}".to_owned(),
        other => write_scalar(other),
    }
}

fn write_node(out: &mut String, value: &Value, indent: usize) {
    let pad = " ".repeat(indent);
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, item) in map {
                out.push_str(&format!("{pad}{}:", write_key(key)));
                match is_leaf(item) {
                    true => out.push_str(&format!(" {}\n", leaf(item))),
                    false => {
                        out.push('\n');
                        let deeper = if item.is_array() { indent } else { indent + 2 };
                        write_node(out, item, deeper);
                    }
                }
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for item in items {
                if is_leaf(item) {
                    out.push_str(&format!("{pad}- {}\n", leaf(item)));
                    continue;
                }
                // The first line of the item goes after `- `.
                let mut inner = String::new();
                write_node(&mut inner, item, indent + 2);
                out.push_str(&format!("{pad}- {}", &inner[indent + 2..]));
            }
        }
        other => out.push_str(&format!("{pad}{}\n", leaf(other))),
    }
}

/// `value` as block YAML.
pub fn to_string(value: &Value) -> String {
    let mut out = String::new();
    write_node(&mut out, value, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_configuration_file() {
        let text = "\
# a comment
---
name: web   # trailing comment
port: 8080
ratio: 0.5
debug: false
nothing: ~
'quoted key': \"a\\tb\"
single: 'it''s'
hash: a#b
services:
  - name: api
    ports: [80, \"443\"]
    env: {A: 1, B: two}
  - db
nested:
  deep:
    list:
    - 1
    - - x
      - y
script: |
  echo one
    indented
  echo two

folded: >-
  one
  two

  three
url: http://x.y/z
empty:
";
        assert_eq!(
            parse(text).unwrap(),
            json!({
                "name": "web", "port": 8080, "ratio": 0.5, "debug": false, "nothing": null,
                "quoted key": "a\tb", "single": "it's", "hash": "a#b",
                "services": [{"name": "api", "ports": [80, "443"], "env": {"A": 1, "B": "two"}}, "db"],
                "nested": {"deep": {"list": [1, ["x", "y"]]}},
                "script": "echo one\n  indented\necho two\n",
                "folded": "one two\nthree",
                "url": "http://x.y/z",
                "empty": null
            })
        );
        assert_eq!(parse("").unwrap(), Value::Null);
        assert_eq!(parse("- a\n- b\n").unwrap(), json!(["a", "b"]));
    }

    #[test]
    fn what_it_refuses_says_where() {
        let error = |text: &str| parse(text).unwrap_err();
        assert_eq!(
            error("a: 1\nb: &anchor 2\n"),
            YamlError {
                line: 2,
                column: 4,
                reason: "anchors and aliases are not supported"
            }
        );
        assert_eq!(
            error("a: *x\n").reason,
            "anchors and aliases are not supported"
        );
        assert_eq!(error("a: !!str 1\n").reason, "tags are not supported");
        assert_eq!(
            error("a: 1\n   b: 2\n"),
            YamlError {
                line: 2,
                column: 4,
                reason: "unexpected indentation"
            }
        );
        assert_eq!(error("a: 1\na: 2\n").reason, "duplicate key");
        assert_eq!(error("a: \"open\n").reason, "unclosed quote");
        assert_eq!(error("a: [1, 2\n").line, 1);
        assert_eq!(
            error("a: 1\n---\nb: 2\n").reason,
            "only one document is supported"
        );
        assert_eq!(error("a:\n\t- 1\n").reason, "tabs cannot indent YAML");
    }

    #[test]
    fn written_and_read_back() {
        let value = json!({
            "name": "web", "port": 8080, "on": true, "none": null, "text": "yes: no",
            "number text": "42", "lines": "a\nb", "empty": [], "map": {},
            "list": [1, {"a": 1, "b": [2, 3]}, [4, 5]],
            "deep": {"x": {"y": "z"}}
        });
        let text = to_string(&value);
        assert_eq!(parse(&text).unwrap(), value, "{text}");
        assert!(
            text.contains("name: web\n") && text.contains("number text: \"42\"\n"),
            "{text}"
        );
        assert!(
            text.contains("list:\n- 1\n- a: 1\n  b:\n  - 2\n  - 3\n- - 4\n  - 5\n"),
            "{text}"
        );
    }
}
