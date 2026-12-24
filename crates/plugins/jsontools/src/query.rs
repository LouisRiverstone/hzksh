//! `json [-r] [-c] [PATH | keys | length] [FILE]`: a value out of a JSON
//! document. Paths read as `.a.b[0]`, `.["a key"]`, `.items[].name`
//! (every item), `[-1]` (the last).

use hzksh_api::PluginError;
use serde_json::Value;

pub const JSON_PATH: &str = "JSON_PATH";

/// One step of a path.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Key(String),
    Index(i64),
    Every,
}

fn path_error(path: &str, why: &str) -> PluginError {
    PluginError::new(JSON_PATH, format!("json: {path}: {why}"))
}

/// The steps of `path`; `.` alone is the whole document.
pub fn parse(path: &str) -> Result<Vec<Step>, PluginError> {
    let chars: Vec<char> = path.chars().collect();
    let mut steps = Vec::new();
    let mut at = 0;
    if chars.first() != Some(&'.') && chars.first() != Some(&'[') {
        return Err(path_error(
            path,
            "a path starts with `.` (`.name`, `.items[0]`)",
        ));
    }
    while at < chars.len() {
        match chars[at] {
            '.' if chars.get(at + 1) == Some(&'[') => at += 1,
            '.' => {
                let start = at + 1;
                let mut end = start;
                while end < chars.len() && !matches!(chars[end], '.' | '[') {
                    end += 1;
                }
                if end > start {
                    steps.push(Step::Key(chars[start..end].iter().collect()));
                }
                at = end;
            }
            '[' => {
                let close = chars[at..]
                    .iter()
                    .position(|c| *c == ']')
                    .map(|offset| at + offset)
                    .ok_or_else(|| path_error(path, "a `[` is not closed"))?;
                let inner: String = chars[at + 1..close].iter().collect();
                let inner = inner.trim();
                let step = match inner {
                    "" => Step::Every,
                    quoted
                        if quoted.len() >= 2
                            && quoted.starts_with('"')
                            && quoted.ends_with('"') =>
                    {
                        Step::Key(
                            serde_json::from_str(quoted)
                                .map_err(|_| path_error(path, "the key in quotes is not valid"))?,
                        )
                    }
                    number => Step::Index(number.parse().map_err(|_| {
                        path_error(
                            path,
                            &format!(
                                "`[{number}]` is not an index; keys go in quotes: `[\"{number}\"]`"
                            ),
                        )
                    })?),
                };
                steps.push(step);
                at = close + 1;
            }
            other => return Err(path_error(path, &format!("unexpected `{other}`"))),
        }
    }
    Ok(steps)
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// The values `steps` reach in `root`; a key or index that is not there
/// gives `null`, as a missing field reads.
pub fn select(root: &Value, steps: &[Step], path: &str) -> Result<Vec<Value>, PluginError> {
    let mut current = vec![root.clone()];
    for step in steps {
        let mut next = Vec::new();
        for value in current {
            match (step, &value) {
                (_, Value::Null) => next.push(Value::Null),
                (Step::Key(key), Value::Object(map)) => {
                    next.push(map.get(key).cloned().unwrap_or(Value::Null))
                }
                (Step::Index(index), Value::Array(items)) => {
                    let at = match *index < 0 {
                        true => i64::try_from(items.len()).unwrap_or(i64::MAX) + index,
                        false => *index,
                    };
                    let item = usize::try_from(at).ok().and_then(|at| items.get(at));
                    next.push(item.cloned().unwrap_or(Value::Null));
                }
                (Step::Every, Value::Array(items)) => next.extend(items.iter().cloned()),
                (Step::Every, Value::Object(map)) => next.extend(map.values().cloned()),
                (Step::Key(key), other) => {
                    return Err(path_error(
                        path,
                        &format!("`.{key}` needs an object, this is {}", kind(other)),
                    ));
                }
                (Step::Index(index), other) => {
                    return Err(path_error(
                        path,
                        &format!("`[{index}]` needs an array, this is {}", kind(other)),
                    ));
                }
                (Step::Every, other) => {
                    return Err(path_error(
                        path,
                        &format!("`[]` needs an array or an object, this is {}", kind(other)),
                    ));
                }
            }
        }
        current = next;
    }
    Ok(current)
}

/// `keys`: an object's keys, an array's indices.
pub fn keys(value: &Value) -> Result<Vec<Value>, PluginError> {
    match value {
        Value::Object(map) => Ok(map.keys().map(|key| Value::String(key.clone())).collect()),
        Value::Array(items) => Ok((0..items.len()).map(Value::from).collect()),
        other => Err(PluginError::new(
            JSON_PATH,
            format!(
                "json keys: needs an object or an array, this is {}",
                kind(other)
            ),
        )),
    }
}

/// `length`: items of an array or object, characters of a string.
pub fn length(value: &Value) -> Result<Value, PluginError> {
    match value {
        Value::Object(map) => Ok(Value::from(map.len())),
        Value::Array(items) => Ok(Value::from(items.len())),
        Value::String(text) => Ok(Value::from(text.chars().count())),
        Value::Null => Ok(Value::from(0)),
        other => Err(PluginError::new(
            JSON_PATH,
            format!(
                "json length: needs an array, an object or a string, this is {}",
                kind(other)
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(document: &str, path: &str) -> Vec<Value> {
        let root: Value = serde_json::from_str(document).unwrap();
        select(&root, &parse(path).unwrap(), path).unwrap()
    }

    #[test]
    fn paths_reach_keys_indices_and_every_item() {
        let document = r#"{"a":{"b":[10,20,30]},"items":[{"name":"x"},{"name":"y"}],"odd key":1}"#;
        assert_eq!(run(document, ".a.b[0]"), [Value::from(10)]);
        assert_eq!(run(document, ".a.b[-1]"), [Value::from(30)]);
        assert_eq!(
            run(document, ".items[].name"),
            [Value::from("x"), Value::from("y")]
        );
        assert_eq!(run(document, r#".["odd key"]"#), [Value::from(1)]);
        assert_eq!(run(document, ".missing.deeper"), [Value::Null]);
        assert_eq!(run(document, ".").len(), 1);
    }

    #[test]
    fn wrong_paths_say_what_they_met() {
        let root: Value = serde_json::from_str(r#"{"a":3}"#).unwrap();
        let error = select(&root, &parse(".a.b").unwrap(), ".a.b").unwrap_err();
        assert_eq!(
            error.message,
            "json: .a.b: `.b` needs an object, this is a number"
        );
        assert!(
            parse("a.b")
                .unwrap_err()
                .message
                .contains("starts with `.`")
        );
        assert!(parse(".a[x]").unwrap_err().message.contains(r#"`["x"]`"#));
    }

    #[test]
    fn keys_and_length() {
        let root: Value = serde_json::from_str(r#"{"z":1,"a":2}"#).unwrap();
        assert_eq!(keys(&root).unwrap(), [Value::from("z"), Value::from("a")]);
        assert_eq!(length(&root).unwrap(), Value::from(2));
        assert_eq!(length(&Value::from("ação")).unwrap(), Value::from(4));
    }
}
