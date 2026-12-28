//! Problems in a config.toml that loads: unknown keys, values of the wrong
//! type or out of their choices, and prompt segments that do not exist.
//! Each one names its line, so a setting that does nothing is never silent.

use std::collections::HashMap;
use std::path::Path;

use toml::Value;

use crate::config::{Config, DEFAULT_CONFIG};
use crate::theme::Paint;

/// One problem, at its line of the file when it can be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub line: Option<usize>,
    pub message: String,
}

/// What a key accepts.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Want {
    Bool,
    Int,
    Text,
    Texts,
    Color,
    OneOf(&'static [&'static str]),
    /// `[prompt] lines`: 1 or 2.
    Lines,
}

const ICON_MODES: &[&str] = &["nerd", "unicode", "ascii"];
const EDIT_MODES: &[&str] = &["emacs", "vi"];
const BLOCKS: &[&str] = &["text", "solid", "rainbow", "pills"];

/// Keys whose documented example does not tell all they accept.
fn explicit(section: &str, key: &str) -> Option<Want> {
    Some(match (section, key) {
        ("", "icons") | ("icons", "mode") => Want::OneOf(ICON_MODES),
        ("editor", "mode") => Want::OneOf(EDIT_MODES),
        ("ai", "harness") => Want::OneOf(hzksh_plugin_ai::HARNESSES),
        ("prompt", "design" | "style") => Want::OneOf(&crate::prompt::style::DESIGNS),
        ("prompt", "blocks") => Want::OneOf(BLOCKS),
        ("prompt", "separator" | "head" | "tail") => Want::OneOf(&crate::prompt::style::SHAPES),
        ("prompt", "lines") => Want::Lines,
        // Written over several lines, so the example does not parse alone.
        ("prompt", "left" | "right") => Want::Texts,
        ("colors", "theme") => Want::Text,
        ("colors" | "colors.segments", _) => Want::Color,
        ("plugins.git-status", "clean" | "dirty" | "conflict") => Want::Color,
        _ => return None,
    })
}

/// What each documented key accepts, from the type of its example value in
/// the default config (`# motion = true` → true or false).
fn documented_wants() -> HashMap<(String, String), Want> {
    let mut wants = HashMap::new();
    let mut section = String::new();
    for line in DEFAULT_CONFIG.lines() {
        let line = line.trim_start_matches('#').trim();
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.split(']').next())
        {
            section = name.to_owned();
            continue;
        }
        let Some((key, _)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let Ok(table) = line.parse::<toml::Table>() else {
            continue;
        };
        let want = match table.get(key) {
            Some(Value::Boolean(_)) => Want::Bool,
            Some(Value::Integer(_)) => Want::Int,
            Some(Value::String(_)) => Want::Text,
            Some(Value::Array(_)) => Want::Texts,
            _ => continue,
        };
        wants.insert((section.clone(), key.to_owned()), want);
    }
    wants
}

/// `text` as a JSON string, quotes included.
fn json(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What a JSON schema says a key accepts.
fn schema_type(want: Want) -> String {
    let names = |choices: &[&str]| {
        choices
            .iter()
            .map(|c| json(c))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match want {
        Want::Bool => r#""type": "boolean""#.to_owned(),
        Want::Int => r#""type": "integer""#.to_owned(),
        Want::Text => r#""type": "string""#.to_owned(),
        Want::Texts => r#""type": "array", "items": {"type": "string"}"#.to_owned(),
        Want::Color => r##""anyOf": [{"type": "integer", "minimum": 0, "maximum": 255}, {"type": "string", "pattern": "^#[0-9a-fA-F]{6}$"}, {"type": "string"}]"##.to_owned(),
        Want::Lines => r#""enum": [1, 2]"#.to_owned(),
        Want::OneOf(choices) => format!(r#""enum": [{}]"#, names(choices)),
    }
}

/// The comment beside each documented key in the default config, for the
/// editor's tooltip.
fn documented_notes() -> HashMap<(String, String), String> {
    let mut notes: HashMap<(String, String), String> = HashMap::new();
    let mut section = String::new();
    let mut last: Option<(String, String)> = None;
    for line in DEFAULT_CONFIG.lines() {
        let line = line.trim_start_matches('#').trim();
        // `#     # more` goes on with the note above.
        if let Some(more) = line.strip_prefix('#')
            && let Some(note) = last.as_ref().and_then(|at| notes.get_mut(at))
        {
            note.push(' ');
            note.push_str(more.trim());
            continue;
        }
        last = None;
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.split(']').next())
        {
            section = name.to_owned();
            continue;
        }
        let (Some((key, _)), Some((_, note))) = (line.split_once('='), line.split_once("  #"))
        else {
            continue;
        };
        let key = key.trim();
        if key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
        {
            notes.insert((section.clone(), key.to_owned()), note.trim().to_owned());
            last = Some((section.clone(), key.to_owned()));
        }
    }
    notes
}

/// A table of the schema: its keys (name → schema) and its tables.
#[derive(Default)]
struct SchemaTable {
    keys: std::collections::BTreeMap<String, String>,
    tables: std::collections::BTreeMap<String, SchemaTable>,
}

impl SchemaTable {
    /// `{"type": "object", "properties": {...}}`, with `extra` as the
    /// schema of keys it does not list.
    fn render(&self, extra: &str) -> String {
        let mut properties: Vec<String> = Vec::new();
        for (key, entry) in &self.keys {
            match self.tables.get(key) {
                // `icons = "nerd"` or an `[icons]` table.
                Some(table) => properties.push(format!(
                    "{}: {{\"anyOf\": [{entry}, {}]}}",
                    json(key),
                    table.render("false")
                )),
                None => properties.push(format!("{}: {entry}", json(key))),
            }
        }
        for (name, table) in self
            .tables
            .iter()
            .filter(|(name, _)| !self.keys.contains_key(*name))
        {
            // `[colors]`, `[plugins]` and `[segments]` also take names of
            // segments and plugins.
            let inner = match name.as_str() {
                "colors" | "segments" | "plugins" | "profiles" => "{}",
                _ => "false",
            };
            properties.push(format!("{}: {}", json(name), table.render(inner)));
        }
        format!(
            "{{\"type\": \"object\", \"properties\": {{{}}}, \"additionalProperties\": {extra}}}",
            properties.join(", ")
        )
    }
}

/// A JSON schema of config.toml, for editors that complete and check TOML
/// keys (taplo, the TOML extensions of VS Code): every documented section
/// and key with what it accepts. Tables it does not know (a plugin's own
/// settings) are allowed.
pub fn schema() -> String {
    let notes = documented_notes();
    let mut root = SchemaTable::default();
    let wants = documented_wants();
    for (section, keys) in crate::config::documented_keys() {
        // `[profiles.<name>]` is named by the user: any table is allowed.
        if section.starts_with("profiles.") {
            continue;
        }
        for key in keys {
            let at = (section.clone(), key.clone());
            let kind = match (
                section.as_str(),
                explicit(&section, &key).or_else(|| wants.get(&at).copied()),
            ) {
                // `[plugins] time = false`, or `[plugins.time]` with its settings.
                ("plugins", _) => {
                    r#""anyOf": [{"type": "boolean"}, {"type": "object"}]"#.to_owned()
                }
                (_, Some(want)) => schema_type(want),
                // Documented, but its example does not say the type.
                (_, None) => String::new(),
            };
            let mut entry = format!("{{{kind}");
            if let Some(note) = notes.get(&at) {
                if !kind.is_empty() {
                    entry.push_str(", ");
                }
                entry.push_str(&format!("\"description\": {}", json(note)));
            }
            entry.push('}');
            let mut table = &mut root;
            for part in section.split('.').filter(|part| !part.is_empty()) {
                table = table.tables.entry(part.to_owned()).or_default();
            }
            table.keys.insert(key, entry);
        }
        // A section without keys is still a table.
        let mut table = &mut root;
        for part in section.split('.').filter(|part| !part.is_empty()) {
            table = table.tables.entry(part.to_owned()).or_default();
        }
    }
    // Tables it does not know are a plugin's own settings.
    let body = root.render("{\"type\": \"object\"}");
    let body = body.strip_prefix('{').unwrap_or(&body);
    format!(
        "{{\"$schema\": \"http://json-schema.org/draft-07/schema#\", \"title\": \"hzksh {} config.toml\", {body}\n",
        env!("CARGO_PKG_VERSION")
    )
}

fn or_list(choices: &[&str]) -> String {
    let quoted: Vec<String> = choices.iter().map(|c| format!("\"{c}\"")).collect();
    match quoted.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// Why `value` does not fit `want`, if it does not.
fn mismatch(want: Want, value: &Value) -> Option<String> {
    let fits = match want {
        Want::Bool => value.is_bool(),
        Want::Int => value.is_integer(),
        Want::Text => value.is_str(),
        Want::Texts => value
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_str)),
        Want::Color => Paint::parse(value).is_some(),
        Want::Lines => matches!(value.as_integer(), Some(1 | 2)),
        Want::OneOf(choices) => value.as_str().is_some_and(|v| choices.contains(&v)),
    };
    if fits {
        return None;
    }
    Some(match want {
        Want::Bool => "expected true or false".to_owned(),
        Want::Int => "expected a whole number, without quotes".to_owned(),
        Want::Text => "expected text in quotes".to_owned(),
        Want::Texts => "expected a list of names, like [\"dir\", \"git\"]".to_owned(),
        Want::Color => "expected a color: 0-255 or \"#rrggbb\"".to_owned(),
        Want::Lines => "expected 1 or 2".to_owned(),
        Want::OneOf(choices) => {
            let near = value
                .as_str()
                .and_then(|v| hzksh_api::fuzzy::closest(v, choices.to_vec()))
                .map(|near| format!(", did you mean \"{near}\"?"))
                .unwrap_or_default();
            format!("expected {}{near}", or_list(choices))
        }
    })
}

/// The line (from 1) where `key` is set in `section` ("" is the top level;
/// an empty `key` finds the section's header).
pub fn locate(source: &str, section: &str, key: &str) -> Option<usize> {
    let mut current = String::new();
    for (index, line) in source.lines().enumerate() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            current = header
                .split(']')
                .next()
                .unwrap_or_default()
                .trim_matches(['[', ' '])
                .to_owned();
            if key.is_empty() && current == section {
                return Some(index + 1);
            }
            continue;
        }
        if current != section || key.is_empty() {
            continue;
        }
        // Bare or in either pair of quotes.
        let Some(rest) = ["\"", "'", ""].iter().find_map(|quote| {
            line.strip_prefix(quote)?
                .strip_prefix(key)?
                .strip_prefix(quote)
        }) else {
            continue;
        };
        let rest = rest.trim_start();
        if rest.starts_with('=') || (key.contains('.') && rest.starts_with('.')) {
            return Some(index + 1);
        }
    }
    None
}

/// For each line, the depth of open `[` brackets at its start: lines
/// inside a multi-line array have a depth above 0. Brackets inside strings
/// and comments do not count.
pub(crate) fn depths(lines: &[String]) -> Vec<usize> {
    let mut depth = 0usize;
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        out.push(depth);
        let mut quote: Option<char> = None;
        for c in line.chars() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '#') => break,
                (None, '[') => depth += 1,
                (None, ']') => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    out
}

/// The lines a statement starting at `i` spans: up to where the brackets
/// it opens close again.
pub(crate) fn statement_end(depth: &[usize], i: usize, end: usize) -> usize {
    (i + 1..end).find(|&j| depth[j] == 0).unwrap_or(end)
}

impl Config {
    /// Every problem of this config, by line. `plugins` names every plugin
    /// (on or off); `segments` every segment of the plugins that are on, or
    /// is empty to skip checking `[prompt] left` and `right`.
    pub fn problems(&self, plugins: &[&str], segments: &[&str]) -> Vec<Problem> {
        // A key set by its old name is found at the old name's line.
        let at = |section: &str, key: &str| {
            locate(&self.source, section, key).or_else(|| {
                let (old_section, old_key, ..) =
                    self.renamed
                        .iter()
                        .find(|(_, _, new_section, new_key, _)| {
                            *new_section == section && *new_key == key
                        })?;
                locate(&self.source, old_section, old_key)
            })
        };
        let mut found: Vec<Problem> = self
            .unknown(plugins)
            .into_iter()
            .map(|(section, key, message)| Problem {
                line: at(&section, &key),
                message,
            })
            .collect();
        found.extend(self.renamed.iter().map(|(section, key, new_section, new_key, since)| {
            Problem {
                line: at(section, key),
                message: format!(
                    "`[{section}] {key}` is now `[{new_section}] {new_key}` (renamed in {since}); \
                     it still works, and `hzksh config migrate` rewrites it"
                ),
            }
        }));
        let wants = documented_wants();
        let check = |section: &str, key: &str, value: &Value| {
            let want = explicit(section, key)
                .or_else(|| wants.get(&(section.to_owned(), key.to_owned())).copied());
            let why = want.and_then(|want| mismatch(want, value))?;
            let name = match section {
                "" => key.to_owned(),
                _ => format!("{section}.{key}"),
            };
            Some(Problem {
                line: at(section, key),
                message: format!("`{name}` is {value}, {why}"),
            })
        };
        found.extend(self.custom_problems());
        found.extend(self.secret_problems());
        found.extend(
            crate::profiles::problems(self)
                .into_iter()
                .map(|(profile, key, message)| Problem {
                    line: locate(&self.source, &format!("profiles.{profile}"), &key),
                    message,
                }),
        );
        for (name, value) in &self.table {
            if name == "segments" || name == "secrets" || name == "profiles" {
                continue;
            }
            let Some(table) = value.as_table() else {
                found.extend(check("", name, value));
                continue;
            };
            for (key, inner) in table {
                match inner.as_table() {
                    Some(nested) => {
                        let section = format!("{name}.{key}");
                        for (key, value) in nested {
                            found.extend(check(&section, key, value));
                        }
                    }
                    None if name == "plugins" => {
                        if plugins.contains(&key.as_str()) && !inner.is_bool() {
                            found.push(Problem {
                                line: at("plugins", key),
                                message: format!(
                                    "`plugins.{key}` is {inner}, expected true, false or a \
                                     [plugins.{key}] table"
                                ),
                            });
                        }
                    }
                    None => found.extend(check(name, key, inner)),
                }
            }
        }
        if !segments.is_empty() {
            let mut all = segments.to_vec();
            let custom = self.custom_names();
            all.extend(custom.iter().map(String::as_str));
            all.extend(["histcmd", "profile", "present", "timer", "pomodoro"]);
            found.extend(self.segment_problems(plugins, &all));
        }
        found.sort_by_key(|problem| problem.line.unwrap_or(usize::MAX));
        found.dedup();
        found
    }

    /// What is wrong in `[secrets]`: entries with no command, unknown keys.
    fn secret_problems(&self) -> Vec<Problem> {
        let Some(secrets) = self.section("secrets") else {
            return Vec::new();
        };
        secrets
            .iter()
            .filter_map(|(name, value)| {
                let why = crate::vault::entry(value).err()?;
                Some(Problem {
                    line: locate(&self.source, "secrets", name),
                    message: format!("`secrets.{name}` {why}"),
                })
            })
            .collect()
    }

    /// The names of the `[segments.custom]` tables.
    fn custom_names(&self) -> Vec<String> {
        self.section("segments")
            .and_then(|segments| segments.get("custom"))
            .and_then(Value::as_table)
            .map(|tables| tables.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// What is wrong in `[segments]`: anything but `custom`, tables without
    /// a command, unknown keys and values of the wrong type.
    fn custom_problems(&self) -> Vec<Problem> {
        use crate::prompt::custom::KEYS;
        let Some(segments) = self.section("segments") else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (key, value) in segments {
            let Some(tables) = value.as_table().filter(|_| key == "custom") else {
                found.push(Problem {
                    line: locate(&self.source, "segments", key),
                    message: format!(
                        "unknown key `segments.{key}`: a segment of your own goes in \
                         [segments.custom.<name>]"
                    ),
                });
                continue;
            };
            for (name, table) in tables {
                let section = format!("segments.custom.{name}");
                let at = |key: &str| locate(&self.source, &section, key);
                let Some(table) = table.as_table() else {
                    found.push(Problem {
                        line: at(name),
                        message: format!("`{section}` must be a [{section}] table"),
                    });
                    continue;
                };
                let command = table.get("command").and_then(Value::as_str);
                if command.is_none_or(|command| command.trim().is_empty()) {
                    found.push(Problem {
                        line: at(""),
                        message: format!("[{section}] needs `command = \"...\"`, what to run"),
                    });
                }
                for (key, value) in table {
                    let want = match key.as_str() {
                        "command" | "icon" => Want::Text,
                        "when_file" | "when_var" | "on_command" => Want::Texts,
                        "cache" => Want::Int,
                        "bold" => Want::Bool,
                        "color" => Want::Color,
                        _ => {
                            let near = hzksh_api::fuzzy::closest(key, KEYS.to_vec())
                                .map(|near| format!(", did you mean `{near}`?"))
                                .unwrap_or_default();
                            found.push(Problem {
                                line: at(key),
                                message: format!("unknown key `{section}.{key}`{near}"),
                            });
                            continue;
                        }
                    };
                    let one_text = want == Want::Texts && value.is_str();
                    let small = !matches!(want, Want::Color)
                        || value.as_integer().is_some_and(|n| (0..=255).contains(&n));
                    let why = match (one_text, small) {
                        (true, _) => None,
                        (_, false) => Some(
                            "expected 0-255 (an exact \"#rrggbb\" goes in [colors.segments])"
                                .to_owned(),
                        ),
                        _ => mismatch(want, value),
                    };
                    if let Some(why) = why {
                        found.push(Problem {
                            line: at(key),
                            message: format!("`{section}.{key}` is {value}, {why}"),
                        });
                    }
                }
            }
        }
        found
    }

    /// Names in `[prompt] left` and `right` that are no segment, or whose
    /// plugin is off.
    fn segment_problems(&self, plugins: &[&str], segments: &[&str]) -> Vec<Problem> {
        let prompt = self.section("prompt");
        let mut found = Vec::new();
        for side in ["left", "right"] {
            let names = prompt
                .and_then(|prompt| prompt.get(side))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str);
            for name in names {
                if name == "dir" || segments.contains(&name) {
                    continue;
                }
                let why = match plugins.contains(&name) && !self.is_enabled(name) {
                    true => format!("its plugin is off (`[plugins] {name} = false`)"),
                    false => {
                        let mut all: Vec<&str> = segments.to_vec();
                        all.push("dir");
                        match hzksh_api::fuzzy::closest(name, all) {
                            Some(near) => format!("no such segment, did you mean `{near}`?"),
                            None => "no such segment".to_owned(),
                        }
                    }
                };
                found.push(Problem {
                    line: locate(&self.source, "prompt", side),
                    message: format!("`prompt.{side}` has `{name}`: {why}"),
                });
            }
        }
        found
    }
}

/// `path` with the home directory as `~`.
pub fn tilde(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// The text shown for `problems` in `file`: one line for one problem, else
/// a heading and one line each.
pub fn describe(file: &str, problems: &[Problem]) -> Option<String> {
    let place = |problem: &Problem| match problem.line {
        Some(line) => format!("line {line}: "),
        None => String::new(),
    };
    match problems {
        [] => None,
        [one] => Some(match one.line {
            Some(line) => format!("{file}:{line}: {}", one.message),
            None => format!("{file}: {}", one.message),
        }),
        many => {
            let mut text = format!(
                "{file}: {} problems, the rest of the file is in use",
                many.len()
            );
            for problem in many {
                text.push_str(&format!("\n  {}{}", place(problem), problem.message));
            }
            Some(text)
        }
    }
}

/// A TOML syntax error explained: the line, what is wrong in plain words
/// and the line itself.
pub fn explain_syntax(source: &str, error: &toml::de::Error) -> String {
    let start = error.span().map_or(0, |span| span.start);
    let line_number = source[..start.min(source.len())].matches('\n').count() + 1;
    let line = source
        .lines()
        .nth(line_number - 1)
        .unwrap_or_default()
        .trim();
    let unquoted = line.split_once('=').and_then(|(key, value)| {
        let value = value.trim();
        let plain = value
            .trim_matches(['"', '\''])
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./:~ ".contains(c));
        let starts_like_value = value.starts_with(['"', '\'', '[', '{'])
            || value.starts_with(|c: char| c.is_ascii_digit())
            || matches!(value, "true" | "false");
        (plain && !value.is_empty() && !starts_like_value)
            .then(|| format!("{} = \"{}\"", key.trim(), value.trim_matches(['"', '\''])))
    });
    let what = match unquoted {
        Some(fixed) => format!("text needs quotes: {fixed}"),
        None => format!("{}: {line}", error.message().trim_end_matches('.')),
    };
    format!(
        ":{line_number}: {what}\n  the file was not loaded: the defaults are in use until it is fixed"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(text: &str, segments: &[&str]) -> Vec<(Option<usize>, String)> {
        Config::parse(text)
            .unwrap()
            .problems(&["git", "aws", "nvm"], segments)
            .into_iter()
            .map(|p| (p.line, p.message))
            .collect()
    }

    #[test]
    fn wrong_types_and_choices_are_named_with_their_line() {
        let text = "icons = \"nerdd\"\n[ui]\nmotion = \"yes\"\n[editor]\nmode = \"vim\"\n\
                    [prompt]\nlines = 3\nleft = \"dir\"\n[colors]\naccent = \"blurple\"\nok = 76\n\
                    [plugins.duration]\nthreshold_ms = \"3s\"\n";
        assert_eq!(
            messages(text, &[]),
            [
                (
                    Some(1),
                    "`icons` is \"nerdd\", expected \"nerd\", \"unicode\" or \"ascii\", did you mean \"nerd\"?".to_owned()
                ),
                (Some(3), "`ui.motion` is \"yes\", expected true or false".to_owned()),
                (
                    Some(5),
                    "`editor.mode` is \"vim\", expected \"emacs\" or \"vi\", did you mean \"vi\"?".to_owned()
                ),
                (Some(7), "`prompt.lines` is 3, expected 1 or 2".to_owned()),
                (
                    Some(8),
                    "`prompt.left` is \"dir\", expected a list of names, like [\"dir\", \"git\"]".to_owned()
                ),
                (
                    Some(10),
                    "`colors.accent` is \"blurple\", expected a color: 0-255 or \"#rrggbb\"".to_owned()
                ),
                (
                    Some(13),
                    "`plugins.duration.threshold_ms` is \"3s\", expected a whole number, without quotes".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn valid_values_and_the_default_config_have_no_problems() {
        let text = "icons = \"ascii\"\n[prompt]\ndesign = \"classic\"\nlines = 1\n\
                    left = [\"dir\", \"git\"]\n[colors]\ntheme = \"dark\"\naccent = \"#ff0000\"\n\
                    [colors.segments]\nnode = 70\n[plugins]\naws = false\n[plugins.git-status]\nclean = \"#00ff00\"\n";
        assert_eq!(messages(text, &["git"]), []);
        let defaults = Config::parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(defaults.problems(&[], &[]), []);
    }

    #[test]
    fn prompt_segments_that_do_not_exist_or_are_off() {
        let text =
            "[plugins]\naws = false\n[prompt]\nleft = [\"dir\", \"gti\"]\nright = [\"aws\"]\n";
        assert_eq!(
            messages(text, &["git", "time"]),
            [
                (
                    Some(4),
                    "`prompt.left` has `gti`: no such segment, did you mean `git`?".to_owned()
                ),
                (
                    Some(5),
                    "`prompt.right` has `aws`: its plugin is off (`[plugins] aws = false`)"
                        .to_owned()
                ),
            ]
        );
    }

    #[test]
    fn a_plugin_set_to_something_else_is_a_problem_not_a_broken_file() {
        let text = "[plugins]\nnvm = \"no\"\n";
        assert_eq!(
            messages(text, &[]),
            [(
                Some(2),
                "`plugins.nvm` is \"no\", expected true, false or a [plugins.nvm] table".to_owned()
            )]
        );
    }

    #[test]
    fn many_problems_read_as_one_block() {
        let problems = [
            Problem {
                line: Some(3),
                message: "a".into(),
            },
            Problem {
                line: None,
                message: "b".into(),
            },
        ];
        assert_eq!(
            describe("~/c.toml", &problems[..1]).unwrap(),
            "~/c.toml:3: a"
        );
        assert_eq!(
            describe("~/c.toml", &problems).unwrap(),
            "~/c.toml: 2 problems, the rest of the file is in use\n  line 3: a\n  b"
        );
        assert_eq!(describe("~/c.toml", &[]), None);
    }

    #[test]
    fn syntax_errors_say_what_to_fix() {
        let explain = |text: &str| {
            let error = text.parse::<toml::Table>().unwrap_err();
            explain_syntax(text, &error)
        };
        let note = "\n  the file was not loaded: the defaults are in use until it is fixed";
        assert_eq!(
            explain("[ui]\nmotion = true\n[colors]\ntheme = tokyo-night\"\n"),
            format!(":4: text needs quotes: theme = \"tokyo-night\"{note}")
        );
        assert_eq!(
            explain("[ui]\nmotion = true\nmotion = false\n"),
            format!(":3: duplicate key: motion = false{note}")
        );
    }

    #[test]
    fn schema_lists_sections_keys_and_choices() {
        let text = schema();
        let (mut depth, mut quoted, mut escaped) = (0i32, false, false);
        for c in text.chars() {
            match (quoted, escaped, c) {
                (true, true, _) => escaped = false,
                (true, false, '\\') => escaped = true,
                (_, false, '"') => quoted = !quoted,
                (false, _, '{' | '[') => depth += 1,
                (false, _, '}' | ']') => depth -= 1,
                _ => {}
            }
            assert!(depth >= 0, "closes more than it opens");
        }
        assert_eq!(depth, 0, "every brace closed");
        assert!(
            !text.contains(", }") && !text.contains(",}"),
            "no trailing comma"
        );
        assert!(text.contains(r#""safety": {"type": "object", "properties": {"#));
        assert!(text.contains(r#""lines": {"enum": [1, 2]"#));
        assert!(text.contains(r#""right": {"type": "array""#));
    }

    #[test]
    fn secrets_are_checked_by_their_own_rules() {
        let config = Config::parse(
            "[secrets]\nGOOD = \"pass show x\"\nNO_COMMAND = { keep = \"1h\" }\nTYPO = { command = \"x\", fro = [] }\n",
        )
        .unwrap();
        let messages: Vec<String> = config
            .problems(&[], &[])
            .into_iter()
            .map(|problem| problem.message)
            .collect();
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(messages[0].starts_with("`secrets.NO_COMMAND` has no `command`"));
        assert!(messages[1].contains("unknown key `fro`"));
    }

    #[test]
    fn keys_are_found_in_their_section() {
        let text =
            "icons = \"nerd\"\n[ui]\n# motion = true\nmotion = false\n[prompt]\nmotion = 1\n";
        assert_eq!(locate(text, "", "icons"), Some(1));
        assert_eq!(locate(text, "ui", "motion"), Some(4));
        assert_eq!(locate(text, "prompt", "motion"), Some(6));
        assert_eq!(locate(text, "prompt", ""), Some(5));
        assert_eq!(locate(text, "ui", "nope"), None);
    }

    #[test]
    fn custom_segments_are_checked_and_count_as_segments() {
        let text = "[prompt]\nleft = [\"dir\", \"mine\", \"histcmd\", \"nope\"]\n\
                    [segments.custom.mine]\ncommand = \"date\"\ncach = 5\ncolor = 300\n\
                    when_file = \"x\"\n[segments.custom.empty]\nicon = \"*\"\n\
                    [segments.other]\nx = 1\n";
        let config = Config::parse(text).unwrap();
        let messages: Vec<String> = config
            .problems(&[], &["git"])
            .into_iter()
            .map(|problem| problem.message)
            .collect();
        assert_eq!(
            messages,
            [
                "`prompt.left` has `nope`: no such segment",
                "unknown key `segments.custom.mine.cach`, did you mean `cache`?",
                "`segments.custom.mine.color` is 300, expected 0-255 (an exact \"#rrggbb\" goes \
                 in [colors.segments])",
                "[segments.custom.empty] needs `command = \"...\"`, what to run",
                "unknown key `segments.other`: a segment of your own goes in \
                 [segments.custom.<name>]",
            ]
        );
    }
}
