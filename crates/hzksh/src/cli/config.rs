//! `hzksh config get|set|unset|edit|path|reset`: config.toml from the
//! command line. `set` changes one line and keeps every comment; it refuses
//! a value the shell could not use, with the same messages the shell shows
//! at startup, and keeps the old file as `config.toml.bak`.

use std::path::{Path, PathBuf};

use hzksh_api::Plugin;
use toml::Value;

use crate::ShellError;
use crate::config::{Config, DEFAULT_CONFIG, config_dir};
use crate::config_check::{depths, describe, locate, statement_end, tilde};
use crate::shell::{Shell, Vars};

const USAGE: &str = "usage: hzksh config get KEY | set KEY VALUE | unset KEY | edit | path | reset | schema [--print] | migrate";
const SCHEMA_LINE: &str = "#:schema ./config.schema.json";
const CONFIG_REFUSED: &str = "CONFIG_REFUSED";

fn io(error: std::io::Error) -> ShellError {
    ShellError::new("CONFIG_IO", error.to_string())
}

/// `prompt.left` as `("prompt", "left")`, `icons` as `("", "icons")`.
pub fn split_key(key: &str) -> (&str, &str) {
    key.rsplit_once('.').unwrap_or(("", key))
}

/// The value as TOML: `true`, `3`, `["a", "b"]` and `"x"` as they are; any
/// other text as a string.
pub fn parse_value(text: &str) -> Value {
    let parsed = format!("v = {text}")
        .parse::<toml::Table>()
        .ok()
        .and_then(|mut table| table.remove("v"));
    parsed.unwrap_or_else(|| Value::String(text.to_owned()))
}

/// `source` with `section.key` set to `value`: the line that sets it is
/// replaced, else the line goes right under the section's header, else a
/// new section is added at the end. Returns the text and the line changed.
pub fn set_in(source: &str, section: &str, key: &str, value: &Value) -> (String, usize) {
    let quoted_key = match key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
    {
        true => key.to_owned(),
        false => format!("\"{key}\""),
    };
    let line = format!("{quoted_key} = {value}");
    let mut lines: Vec<String> = source.lines().map(str::to_owned).collect();
    if let Some(at) = locate(source, section, key) {
        let end = statement_end(&depths(&lines), at - 1, lines.len());
        lines.splice(at - 1..end, [line]);
        return (join(&lines), at);
    }
    let header = match section {
        "" => None,
        _ => locate(source, section, ""),
    };
    let index = match (section, header) {
        ("", _) => lines
            .iter()
            .position(|line| line.trim_start().starts_with('['))
            .unwrap_or(lines.len()),
        (_, Some(header)) => header,
        (_, None) => {
            if lines.last().is_some_and(|last| !last.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{section}]"));
            lines.len()
        }
    };
    lines.insert(index, line);
    (join(&lines), index + 1)
}

/// `source` without the statement that sets `section.key` (every line of
/// a multi-line value), if there is one.
pub fn unset_in(source: &str, section: &str, key: &str) -> Option<String> {
    let at = locate(source, section, key)?;
    let mut lines: Vec<String> = source.lines().map(str::to_owned).collect();
    let end = statement_end(&depths(&lines), at - 1, lines.len());
    lines.drain(at - 1..end);
    Some(join(&lines))
}

/// `source` with every key of [`crate::config::RENAMED`] under its new
/// name, and what changed. A key renamed in place keeps its line, value and
/// comment; one that moves to another section is written under that
/// section, and a section it leaves empty goes away.
pub fn migrate_in(source: &str) -> (String, Vec<String>) {
    let mut text = source.to_owned();
    let mut changed = Vec::new();
    for (section, key, new_section, new_key, _) in crate::config::RENAMED {
        let Some(at) = locate(&text, section, key) else {
            continue;
        };
        changed.push(format!("[{section}] {key} → [{new_section}] {new_key}"));
        let taken = locate(&text, new_section, new_key).is_some();
        if section == new_section && !taken {
            let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
            let line = &lines[at - 1];
            let indent = line.len() - line.trim_start().len();
            // Bare or in either pair of quotes.
            let Some(rest) = ["\"", "'", ""].iter().find_map(|quote| {
                line.trim_start()
                    .strip_prefix(quote)?
                    .strip_prefix(key)?
                    .strip_prefix(quote)
            }) else {
                continue;
            };
            lines[at - 1] = format!("{}{new_key}{rest}", &line[..indent]);
            text = join(&lines);
            continue;
        }
        let value = text
            .parse::<toml::Table>()
            .ok()
            .and_then(|table| section_value(&table, section, key));
        text = unset_in(&text, section, key).unwrap_or(text);
        if let Some(value) = value.filter(|_| !taken) {
            text = set_in(&text, new_section, new_key, &value).0;
        }
        text = without_empty_section(&text, section);
    }
    (text, changed)
}

/// `section.key` of a parsed config (`section` may be dotted).
fn section_value(table: &toml::Table, section: &str, key: &str) -> Option<Value> {
    section
        .split('.')
        .try_fold(table, |table, name| table.get(name)?.as_table())?
        .get(key)
        .cloned()
}

/// `source` without the header of `section` when nothing but blank and
/// comment lines follow it before the next section.
fn without_empty_section(source: &str, section: &str) -> String {
    let Some(header) = locate(source, section, "") else {
        return source.to_owned();
    };
    let lines: Vec<&str> = source.lines().collect();
    let empty = lines[header..]
        .iter()
        .take_while(|line| !line.trim_start().starts_with('['))
        .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'));
    if !empty {
        return source.to_owned();
    }
    let kept: Vec<String> = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| index + 1 != header)
        .map(|(_, line)| (*line).to_owned())
        .collect();
    join(&kept)
}

/// `hzksh config migrate`: writes the renamed keys under their new names.
fn migrate() -> Result<(), ShellError> {
    let path = file()?;
    let Ok(source) = std::fs::read_to_string(&path) else {
        println!("{} does not exist; nothing to migrate", shown(&path));
        return Ok(());
    };
    let (text, changed) = migrate_in(&source);
    if changed.is_empty() {
        println!("{} already uses the current names", shown(&path));
        return Ok(());
    }
    save_parsed(&path, &text)?;
    for line in &changed {
        println!("  {line}");
    }
    println!("{} migrated; the old file is config.toml.bak", shown(&path));
    Ok(())
}

fn join(lines: &[String]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// The value set in `config`, or the documented example of the default.
fn value_of(config: &Config, section: &str, key: &str) -> Option<(Value, bool)> {
    let table = match section {
        "" => Some(&config.table),
        _ => section
            .split('.')
            .try_fold(&config.table, |table, part| table.get(part)?.as_table()),
    };
    if let Some(value) = table.and_then(|table| table.get(key)) {
        return Some((value.clone(), true));
    }
    let defaults = uncommented_default();
    let table = match section {
        "" => Some(&defaults),
        _ => section
            .split('.')
            .try_fold(&defaults, |table, part| table.get(part)?.as_table()),
    };
    table
        .and_then(|table| table.get(key))
        .map(|value| (value.clone(), false))
}

/// The default config with its commented examples read as set.
fn uncommented_default() -> toml::Table {
    let mut text = String::new();
    for line in DEFAULT_CONFIG.lines() {
        let uncommented = line.trim_start().trim_start_matches('#').trim_start();
        let usable = uncommented.starts_with('[') || uncommented.contains(" = ");
        let candidate = format!("{text}{uncommented}\n");
        let chosen = match usable && candidate.parse::<toml::Table>().is_ok() {
            true => uncommented,
            false => line,
        };
        text.push_str(chosen);
        text.push('\n');
    }
    text.parse().unwrap_or_default()
}

/// The plugin and segment names, for the checks of `set`.
fn known_names(
    compiled: &[Box<dyn Plugin>],
    file: &Path,
) -> (Vec<&'static str>, Vec<&'static str>) {
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let mut shell = Shell::new(Vars::from_env(), cwd);
    crate::startup::load_plugins(&mut shell, compiled, file);
    let plugins = compiled.iter().map(|plugin| plugin.name()).collect();
    let segments = shell
        .plugins
        .registry
        .segments
        .iter()
        .map(|segment| segment.item.name())
        .collect();
    (plugins, segments)
}

pub(super) fn file() -> Result<PathBuf, ShellError> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    config_dir(&var)
        .map(|dir| dir.join("config.toml"))
        .ok_or_else(|| ShellError::new("CONFIG_INVALID", "HOME is not set"))
}

fn shown(path: &Path) -> String {
    let home = std::env::var("HOME").ok().map(PathBuf::from);
    tilde(path, home.as_deref())
}

/// Writes `text` over `path`, keeping the old file as `config.toml.bak`.
pub(crate) fn save(path: &Path, text: &str) -> Result<(), ShellError> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    if path.exists() {
        let old = std::fs::read(path).map_err(io)?;
        crate::fsx::write_atomic(&path.with_extension("toml.bak"), &old).map_err(io)?;
    }
    crate::fsx::write_atomic(path, text.as_bytes()).map_err(io)
}

/// [`save`], unless `text` is no longer TOML.
fn save_parsed(path: &Path, text: &str) -> Result<(), ShellError> {
    parsed(path, text)?;
    save(path, text)
}

fn parsed(path: &Path, text: &str) -> Result<(), ShellError> {
    let Err(error) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    let why = crate::config_check::explain_syntax(text, &error);
    Err(ShellError::new(
        CONFIG_REFUSED,
        format!("not saved: {}{why}", shown(path)),
    ))
}

fn set(compiled: &[Box<dyn Plugin>], key: &str, raw: &str) -> Result<(), ShellError> {
    let path = file()?;
    let source = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_CONFIG.to_owned());
    let (section, name) = split_key(key);
    let value = parse_value(raw);
    let (text, line) = set_in(&source, section, name, &value);
    parsed(&path, &text)?;
    let config = Config::parse(&text)?;
    let dir = crate::fsx::private_temp_dir("hzksh-config").map_err(io)?;
    let scratch = dir.join("config.toml");
    let written = std::fs::File::create_new(&scratch)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
    let names = written.map(|()| known_names(compiled, &scratch));
    let _ = std::fs::remove_dir_all(&dir);
    let (plugins, segments) = names.map_err(io)?;
    let problems = config.problems(&plugins, &segments);
    let (here, elsewhere): (Vec<_>, Vec<_>) = problems
        .into_iter()
        .partition(|problem| problem.line == Some(line));
    if let Some(why) = describe(&shown(&path), &here) {
        return Err(ShellError::new(CONFIG_REFUSED, format!("not saved: {why}")));
    }
    save(&path, &text)?;
    println!("{key} = {value}");
    if let Some(other) = describe(&shown(&path), &elsewhere) {
        eprintln!("{other}");
    }
    Ok(())
}

fn get(key: &str) -> Result<(), ShellError> {
    let path = file()?;
    let (config, _) = Config::load(&path);
    let (section, name) = split_key(key);
    match value_of(&config, section, name) {
        Some((value, true)) => println!("{value}"),
        Some((value, false)) => println!("{value}  (default)"),
        None => {
            return Err(ShellError::new(
                "CONFIG_UNKNOWN_KEY",
                format!("{key}: not set, and no default for it"),
            ));
        }
    }
    Ok(())
}

fn unset(key: &str) -> Result<(), ShellError> {
    let path = file()?;
    let source = std::fs::read_to_string(&path).map_err(io)?;
    let (section, name) = split_key(key);
    let Some(text) = unset_in(&source, section, name) else {
        return Err(ShellError::new(
            "CONFIG_UNKNOWN_KEY",
            format!("{key} is not set in {}", shown(&path)),
        ));
    };
    save_parsed(&path, &text)
}

fn edit(compiled: &[Box<dyn Plugin>]) -> Result<(), ShellError> {
    let path = file()?;
    if !path.exists() {
        save(&path, DEFAULT_CONFIG)?;
    }
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "vi".to_owned());
    // Checked after each save; a file with problems opens again until it
    // has none or the answer is no.
    loop {
        let status = std::process::Command::new("sh")
            .args(["-c", &format!("{editor} \"$1\""), "sh"])
            .arg(&path)
            .status()
            .map_err(io)?;
        if !status.success() {
            return Err(ShellError::new(
                "CONFIG_IO",
                format!("{editor} exited with {status}"),
            ));
        }
        let (config, error) = Config::load(&path);
        let problems = match error {
            Some(error) => Some(error.to_string()),
            None => {
                let (plugins, segments) = known_names(compiled, &path);
                describe(&shown(&path), &config.problems(&plugins, &segments))
            }
        };
        let Some(problems) = problems else {
            println!("{} is valid", shown(&path));
            return Ok(());
        };
        eprintln!("{problems}");
        if !again() {
            return Ok(());
        }
    }
}

/// `Edit it again? [Y/n]`: yes unless the answer starts with n; no when
/// there is nobody to ask.
fn again() -> bool {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return false;
    }
    eprint!("Edit it again? [Y/n] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    !answer.trim().to_lowercase().starts_with('n')
}

/// `hzksh config schema`: writes config.schema.json next to config.toml and
/// points the file to it; `--print` only prints it.
fn schema(print: bool) -> Result<(), ShellError> {
    let text = crate::config_check::schema();
    if print {
        print!("{text}");
        return Ok(());
    }
    let path = file()?;
    let target = path.with_file_name(crate::rc::SCHEMA_FILE);
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    std::fs::write(&target, text).map_err(io)?;
    let source = std::fs::read_to_string(&path).unwrap_or_default();
    if path.exists()
        && !source
            .lines()
            .any(|line| line.trim_start().starts_with("#:schema"))
    {
        save(&path, &format!("{SCHEMA_LINE}\n{source}"))?;
    }
    println!(
        "{} written; editors with TOML schema support now complete and check {}",
        shown(&target),
        shown(&path)
    );
    Ok(())
}

/// `hzksh config ...`
pub fn run(args: &[String], compiled: &[Box<dyn Plugin>]) -> Result<(), ShellError> {
    let usage = || ShellError::new("USAGE", USAGE);
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["path"] => {
            println!("{}", file()?.display());
            Ok(())
        }
        ["get", key] => get(key),
        ["set", key, value @ ..] if !value.is_empty() => set(compiled, key, &value.join(" ")),
        ["unset", key] => unset(key),
        ["edit"] => edit(compiled),
        ["schema"] => schema(false),
        ["schema", "--print"] => schema(true),
        ["migrate"] => migrate(),
        ["reset"] => {
            let path = file()?;
            save(&path, DEFAULT_CONFIG)?;
            println!(
                "{} is the default again; the old file is config.toml.bak",
                shown(&path)
            );
            Ok(())
        }
        _ => Err(usage()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_replaces_the_line_or_adds_it_under_its_section() {
        let source = "# top\nicons = \"nerd\"\n[prompt]\n# left = []\ntransient = true\n";
        let (text, line) = set_in(source, "prompt", "transient", &Value::Boolean(false));
        assert_eq!(
            text,
            "# top\nicons = \"nerd\"\n[prompt]\n# left = []\ntransient = false\n"
        );
        assert_eq!(line, 5);
        let (text, line) = set_in(source, "prompt", "left", &parse_value("[\"dir\"]"));
        assert_eq!(line, 4);
        assert!(text.contains("[prompt]\nleft = [\"dir\"]\n# left = []"));
        let (text, _) = set_in(source, "cd", "list", &parse_value("true"));
        assert!(text.ends_with("transient = true\n\n[cd]\nlist = true\n"));
        let (text, line) = set_in(source, "", "theme", &parse_value("dark"));
        assert_eq!(line, 3);
        assert!(text.contains("icons = \"nerd\"\ntheme = \"dark\"\n[prompt]"));
    }

    #[test]
    fn values_are_toml_or_text() {
        assert_eq!(parse_value("3"), Value::Integer(3));
        assert_eq!(
            parse_value("tokyo-night"),
            Value::String("tokyo-night".into())
        );
        assert_eq!(parse_value("\"a b\""), Value::String("a b".into()));
    }

    #[test]
    fn unset_removes_only_that_line() {
        let source = "[prompt]\ntransient = true\nlines = 2\n";
        assert_eq!(
            unset_in(source, "prompt", "lines").as_deref(),
            Some("[prompt]\ntransient = true\n")
        );
        assert_eq!(unset_in(source, "prompt", "nope"), None);
    }

    #[test]
    fn a_value_over_several_lines_is_removed_whole() {
        let source = "[prompt]\nright = [\"status\",\n  \"time\"]\nlines = 2\n";
        assert_eq!(
            unset_in(source, "prompt", "right").as_deref(),
            Some("[prompt]\nlines = 2\n")
        );
        let (text, _) = set_in(source, "prompt", "right", &parse_value("[]"));
        assert_eq!(text, "[prompt]\nright = []\nlines = 2\n");
        let old = "[plugins.sys]\ntime_format = [\n  \"a\",\n]\n";
        let (text, _) = migrate_in(old);
        assert!(text.parse::<toml::Table>().is_ok(), "{text}");
        assert!(!text.contains("plugins.sys"), "{text}");
    }

    #[test]
    fn a_quoted_old_key_is_renamed() {
        let (text, _) = migrate_in("[prompt]\n\"style\" = \"rails\"\n");
        assert_eq!(text, "[prompt]\ndesign = \"rails\"\n");
    }

    #[test]
    fn get_falls_back_to_the_documented_default() {
        let config = Config::parse("[prompt]\ntransient = false\n").unwrap();
        assert_eq!(
            value_of(&config, "prompt", "transient"),
            Some((Value::Boolean(false), true))
        );
        let (_, set) = value_of(&config, "prompt", "add_newline").unwrap();
        assert!(!set);
    }

    #[test]
    fn migrate_renames_in_place_and_moves_between_sections() {
        let source = "[prompt]\nstyle = \"rails\"   # mine\nlines = 2\n\n\
                      [plugins.sys]\nduration_threshold_ms = 500\ntime_format = \"%H:%M\"\n\n\
                      [colors]\ntheme = \"x\"\n";
        let (text, changed) = migrate_in(source);
        assert_eq!(changed.len(), 3);
        assert!(
            text.contains("design = \"rails\"   # mine\nlines = 2"),
            "{text}"
        );
        assert!(!text.contains("[plugins.sys]"), "{text}");
        let table: toml::Table = text.parse().unwrap();
        let get = |section: &str, key: &str| section_value(&table, section, key);
        assert_eq!(
            get("plugins.duration", "threshold_ms"),
            Some(Value::Integer(500))
        );
        assert_eq!(
            get("plugins.time", "format"),
            Some(Value::String("%H:%M".into()))
        );
        assert_eq!(get("colors", "theme"), Some(Value::String("x".into())));
        assert_eq!(migrate_in(&text).1, Vec::<String>::new());
    }

    #[test]
    fn migrate_keeps_the_new_name_when_both_are_set() {
        let (text, changed) = migrate_in("[prompt]\nstyle = \"a\"\ndesign = \"b\"\n");
        assert_eq!(changed.len(), 1);
        assert_eq!(text, "[prompt]\ndesign = \"b\"\n");
    }

    #[test]
    fn save_replaces_the_file_whole_and_keeps_links() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-save-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (real, link) = (dir.join("dotfiles.toml"), dir.join("config.toml"));
        std::fs::write(&real, "old\n").unwrap();
        std::fs::set_permissions(&real, PermissionsExt::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let before = std::fs::metadata(&real).unwrap().ino();
        save(&link, "new\n").unwrap();
        let after = std::fs::metadata(&real).unwrap();
        assert_ne!(after.ino(), before, "renamed over, not rewritten");
        assert_eq!(after.permissions().mode() & 0o777, 0o600);
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "new\n");
        let bak = link.with_extension("toml.bak");
        assert_eq!(std::fs::read_to_string(bak).unwrap(), "old\n");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3, "no leftovers");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_quoted_key_is_found_again() {
        let value = Value::Boolean(true);
        let (once, line) = set_in("", "aliases", "my.key", &value);
        let (twice, again) = set_in(&once, "aliases", "my.key", &value);
        assert_eq!((once.as_str(), line), (twice.as_str(), again));
        assert!(
            !unset_in(&once, "aliases", "my.key")
                .unwrap()
                .contains("my.key")
        );
    }
}
