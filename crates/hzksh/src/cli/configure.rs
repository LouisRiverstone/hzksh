//! `hzksh configure`: asks step by step how the prompt should look, showing
//! each choice drawn in place, and writes the answers to `config.toml`
//! (the old file is kept as `config.toml.bak`). Comments and everything
//! else in the file stay as they were.

use std::io::Write;
use std::path::Path;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::Env;
use super::design::sample;
use crate::ShellError;
use crate::config::{Config, DEFAULT_CONFIG};
use crate::prompt::style::{DESIGNS, Design};
use crate::theme::{BASES, BUILTIN};

const CONFIGURE_ABORTED: &str = "CONFIGURE_ABORTED";

/// Whether `line` assigns `key` (not a comment).
fn assigns(line: &str, key: &str) -> bool {
    line.split_once('=')
        .is_some_and(|(name, _)| name.trim() == key && !name.trim_start().starts_with('#'))
}

/// For each line, the depth of open `[` brackets at its start: lines
/// inside a multi-line array have a depth above 0. Brackets inside strings
/// and comments do not count.
fn depths(lines: &[String]) -> Vec<usize> {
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

/// `[section]` of `text` (`""`: the top) as a range of line indexes after
/// its header; `None` when there is no such section.
fn section_range(lines: &[String], depth: &[usize], section: &str) -> Option<(usize, usize)> {
    let header = format!("[{section}]");
    let is_header = |i: usize| depth[i] == 0 && lines[i].trim_start().starts_with('[');
    let start = match section.is_empty() {
        true => 0,
        false => {
            (0..lines.len())
                .find(|&i| is_header(i) && lines[i].trim_start().starts_with(&header))?
                + 1
        }
    };
    let end = (start..lines.len())
        .find(|&i| is_header(i))
        .unwrap_or(lines.len());
    Some((start, end))
}

/// Index of the line `key = ...` of the range starts on, at depth 0.
fn find_key(lines: &[String], depth: &[usize], range: (usize, usize), key: &str) -> Option<usize> {
    (range.0..range.1).find(|&i| depth[i] == 0 && assigns(&lines[i], key))
}

/// The lines a statement starting at `i` spans: up to where the brackets
/// it opens close again.
fn statement_end(depth: &[usize], i: usize, end: usize) -> usize {
    (i + 1..end).find(|&j| depth[j] == 0).unwrap_or(end)
}

/// `text` without the `key = ...` statement of `[section]`.
pub fn remove_key(text: &str, section: &str, key: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let depth = depths(&lines);
    if let Some(range) = section_range(&lines, &depth, section)
        && let Some(i) = find_key(&lines, &depth, range, key)
    {
        let end = statement_end(&depth, i, range.1);
        lines.drain(i..end);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// `value` (TOML) as `key` in `[section]` of `text` (`""`: the top, before
/// any section). An uncommented `key = ...` there is replaced (all of its
/// lines); otherwise the key goes after the section's last statement (or
/// its header), and a missing section is appended.
pub fn set_key(text: &str, section: &str, key: &str, value: &str) -> String {
    let line = format!("{key} = {value}");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let depth = depths(&lines);
    let Some(range) = section_range(&lines, &depth, section) else {
        let mut out = text.trim_end().to_owned();
        out.push_str(&format!("\n\n[{section}]\n{line}\n"));
        return out;
    };
    if let Some(i) = find_key(&lines, &depth, range, key) {
        let end = statement_end(&depth, i, range.1);
        lines.splice(i..end, [line]);
    } else {
        let last = (range.0..range.1).rev().find(|&i| {
            let l = lines[i].trim_start();
            depth[i] == 0 && !l.is_empty() && !l.starts_with('#') && l.contains('=')
        });
        let after = last.map_or(range.0, |i| statement_end(&depth, i, range.1));
        lines.insert(after, line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// One option of a question: its label and the edits it makes.
struct Choice {
    label: String,
    edits: Vec<Edit>,
}

/// A change to `config.toml`.
#[derive(Debug, Clone)]
enum Edit {
    Set(String, String, String),
    Remove(String, String),
}

fn edit(section: &str, key: &str, value: &str) -> Edit {
    Edit::Set(section.to_owned(), key.to_owned(), value.to_owned())
}

fn remove(section: &str, key: &str) -> Edit {
    Edit::Remove(section.to_owned(), key.to_owned())
}

fn quoted(text: &str) -> String {
    format!("{text:?}")
}

fn apply(text: &str, edits: &[Edit]) -> String {
    edits.iter().fold(text.to_owned(), |text, edit| match edit {
        Edit::Set(section, key, value) => set_key(&text, section, key, value),
        Edit::Remove(section, key) => remove_key(&text, section, key),
    })
}

/// The config `text` describes, with its theme loaded.
fn config_of(text: &str, themes: &Path) -> Config {
    let Ok(mut config) = Config::parse(text) else {
        return Config::default();
    };
    let _ = config.resolve_theme(Some(themes));
    config
}

fn preview(text: &str, themes: &Path) -> String {
    if let Err(error) = Config::parse(text) {
        return format!(
            "\x1b[31m(config.toml would be invalid: {})\x1b[0m\n",
            error.message
        );
    }
    let config = config_of(text, themes);
    sample(&Design::from_table(config.section("prompt")), &config)
}

/// Reads one key: a digit or letter picks, `q`/Esc/Ctrl+C quits.
fn read_key() -> Result<char, ShellError> {
    let io = |e: std::io::Error| ShellError::new("CONFIGURE_IO", e.to_string());
    crossterm::terminal::enable_raw_mode().map_err(io)?;
    let key = loop {
        let Ok(Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            ..
        })) = crossterm::event::read()
        else {
            continue;
        };
        match code {
            KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => break 'q',
            KeyCode::Esc => break 'q',
            KeyCode::Char(c) => break c.to_ascii_lowercase(),
            _ => {}
        }
    };
    let _ = crossterm::terminal::disable_raw_mode();
    match key {
        'q' => Err(ShellError::new(
            CONFIGURE_ABORTED,
            "configure: nothing changed",
        )),
        key => Ok(key),
    }
}

const KEYS: &str = "123456789abcdefghijkmnoprstuvwxyz";

/// Shows `choices` (each with the prompt it gives) and returns the edits of
/// the one picked.
fn ask(
    title: &str,
    text: &str,
    themes: &Path,
    choices: Vec<Choice>,
    show_preview: bool,
) -> Result<Vec<Edit>, ShellError> {
    let tr = crate::i18n::tr;
    print!("\x1b[2J\x1b[H\x1b[1m{}\x1b[0m\n\n", tr(title));
    let keys: Vec<char> = KEYS.chars().take(choices.len()).collect();
    for (key, choice) in keys.iter().zip(&choices) {
        println!("\x1b[1m({key})\x1b[0m {}", tr(&choice.label));
        if show_preview {
            println!("{}", preview(&apply(text, &choice.edits), themes));
        }
    }
    println!("\x1b[38;5;244m{}\x1b[0m", tr("(q) quit without saving"));
    let _ = std::io::stdout().flush();
    loop {
        let key = read_key()?;
        if let Some(index) = keys.iter().position(|k| *k == key) {
            return Ok(choices
                .into_iter()
                .nth(index)
                .map(|c| c.edits)
                .unwrap_or_default());
        }
    }
}

fn choice(label: &str, edits: Vec<Edit>) -> Choice {
    Choice {
        label: label.to_owned(),
        edits,
    }
}

fn yes_no(title: &str) -> Result<bool, ShellError> {
    let tr = crate::i18n::tr;
    let answers = tr("(y) yes (n) no")
        .replace("(y)", "\x1b[1m(y)\x1b[0m")
        .replace("(n)", "\x1b[1m(n)\x1b[0m");
    println!("{} {answers}", tr(title));
    let _ = std::io::stdout().flush();
    loop {
        match read_key()? {
            'y' => return Ok(true),
            'n' => return Ok(false),
            _ => {}
        }
    }
}

/// `icons = "<mode>"`, or `mode` inside `[icons]` when the user has that
/// table (a key and a table of the same name cannot both exist).
fn set_icon_mode(text: &str, mode: &str) -> String {
    let has_table = toml::from_str::<toml::Table>(text)
        .is_ok_and(|table| table.get("icons").is_some_and(toml::Value::is_table));
    match has_table {
        true => set_key(text, "icons", "mode", &quoted(mode)),
        false => set_key(text, "", "icons", &quoted(mode)),
    }
}

/// Every step, each one applied to `text` before the next is asked.
fn wizard(mut text: String, themes: &Path) -> Result<String, ShellError> {
    let step = |title: &str, text: &mut String, choices: Vec<Choice>, show: bool| {
        let edits = ask(title, text, themes, choices, show)?;
        *text = apply(text, &edits);
        Ok::<(), ShellError>(())
    };
    print!("\x1b[2J\x1b[H");
    println!("\x1b[1m{}\x1b[0m\n", crate::i18n::tr("Icons"));
    println!("    \u{e0b6}\u{e0b0}  \u{f07c}  \u{e725}  \u{e718}\n");
    let nerd = yes_no("Do you see a rounded edge, an arrow, a folder, a branch and a hexagon?")?;
    let icons = match nerd {
        true => "nerd",
        false => {
            println!("\n    ╭─ ❯ │ ⇡ ✔\n");
            match yes_no("Do you see box corners, an arrow head, a bar, an up arrow and a check?")?
            {
                true => "unicode",
                false => "ascii",
            }
        }
    };
    text = set_icon_mode(&text, icons);

    let designs = DESIGNS
        .iter()
        .map(|name| choice(name, vec![edit("prompt", "design", &quoted(name))]))
        .collect();
    step("Design", &mut text, designs, true)?;
    let design = Design::from_table(config_of(&text, themes).section("prompt"));
    use crate::prompt::style::Blocks;
    let shapes = |key: &str, names: &[&str]| -> Vec<Choice> {
        names
            .iter()
            .map(|name| choice(name, vec![edit("prompt", key, &quoted(name))]))
            .collect()
    };
    if nerd && matches!(design.blocks, Blocks::Solid | Blocks::Rainbow) {
        step(
            "Separators between segments",
            &mut text,
            shapes("separator", &["arrow", "round", "slant", "flame", "pixel"]),
            true,
        )?;
    }
    if nerd && design.blocks != Blocks::Text {
        let names = ["none", "arrow", "round", "slant", "flame"];
        step(
            "Outer ends of the lines",
            &mut text,
            shapes("head", &names),
            true,
        )?;
        step(
            "Inner ends of the lines",
            &mut text,
            shapes("tail", &names),
            true,
        )?;
    }
    step(
        "Lines",
        &mut text,
        vec![
            choice(
                "two lines: segments above, typing below",
                vec![edit("prompt", "lines", "2")],
            ),
            choice("one line", vec![edit("prompt", "lines", "1")]),
        ],
        true,
    )?;
    let design = Design::from_table(config_of(&text, themes).section("prompt"));
    if design.lines == 2 {
        step(
            "Line prefixes",
            &mut text,
            vec![
                choice(
                    "none",
                    vec![
                        edit("prompt", "line1_prefix", "\"\""),
                        edit("prompt", "line2_prefix", "\"\""),
                    ],
                ),
                choice(
                    "frame",
                    vec![
                        edit("prompt", "line1_prefix", &quoted("╭─ ")),
                        edit("prompt", "line2_prefix", &quoted("╰─")),
                    ],
                ),
                choice(
                    "arrow",
                    vec![
                        edit("prompt", "line1_prefix", &quoted("❮ ")),
                        edit("prompt", "line2_prefix", "\"\""),
                    ],
                ),
            ],
            true,
        )?;
        step(
            "Between left and right",
            &mut text,
            vec![
                choice("spaces", vec![edit("prompt", "fill", "\"\"")]),
                choice("line", vec![edit("prompt", "fill", &quoted("─"))]),
                choice("dots", vec![edit("prompt", "fill", &quoted("·"))]),
            ],
            true,
        )?;
    }
    let themes_list: Vec<Choice> = BASES
        .iter()
        .copied()
        .chain(BUILTIN.iter().map(|(name, _)| *name))
        .map(|name| choice(name, vec![edit("colors", "theme", &quoted(name))]))
        .collect();
    step("Colors", &mut text, themes_list, true)?;
    step(
        "Clock",
        &mut text,
        vec![
            // `[plugins] time` and `[plugins.time]` cannot both exist.
            choice(
                "none",
                vec![
                    remove("plugins", "time"),
                    edit("plugins.time", "enabled", "false"),
                ],
            ),
            choice(
                "24-hour",
                vec![
                    remove("plugins", "time"),
                    edit("plugins.time", "enabled", "true"),
                    edit("plugins.time", "format", &quoted("%H:%M:%S")),
                ],
            ),
            choice(
                "12-hour",
                vec![
                    remove("plugins", "time"),
                    edit("plugins.time", "enabled", "true"),
                    edit("plugins.time", "format", &quoted("%I:%M:%S %p")),
                ],
            ),
        ],
        false,
    )?;
    step(
        "Spacing",
        &mut text,
        vec![
            choice(
                "sparse: a blank line before each prompt",
                vec![edit("prompt", "add_newline", "true")],
            ),
            choice("compact", vec![edit("prompt", "add_newline", "false")]),
        ],
        false,
    )?;
    step(
        "Past prompts",
        &mut text,
        vec![
            choice(
                "collapse to \"❯ command\" once run",
                vec![edit("prompt", "transient", "true")],
            ),
            choice(
                "stay as they were",
                vec![edit("prompt", "transient", "false")],
            ),
        ],
        false,
    )?;
    Ok(text)
}

pub(super) fn run(args: &[String], env: &Env) -> Result<(), ShellError> {
    if !args.is_empty() {
        return Err(ShellError::new(
            "BUILTIN_USAGE",
            "usage: hzksh configure    asks how the prompt should look",
        ));
    }
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(ShellError::new(
            "CONFIGURE_TERMINAL",
            "configure: run it in a terminal",
        ));
    }
    let file = env.config_dir.join("config.toml");
    let themes = env.config_dir.join("themes");
    let original = std::fs::read_to_string(&file).unwrap_or_else(|_| DEFAULT_CONFIG.to_owned());
    let result = wizard(original.clone(), &themes);
    let _ = crossterm::terminal::disable_raw_mode();
    let text = match result {
        Ok(text) => text,
        Err(error) if error.code == CONFIGURE_ABORTED => {
            println!("\n{}", error.message);
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    print!(
        "\x1b[2J\x1b[H\x1b[1m{}\x1b[0m\n\n{}\n",
        crate::i18n::tr("Result"),
        preview(&text, &themes)
    );
    // Never write a file the shell would refuse to read.
    if let Err(error) = Config::parse(&text) {
        return Err(ShellError::new(
            "CONFIGURE_INVALID",
            format!(
                "configure: nothing saved, the result would be invalid: {}",
                error.message
            ),
        ));
    }
    if !yes_no(&format!("Save to {}?", file.display()))? {
        println!("{}", crate::i18n::tr("configure: nothing changed"));
        return Ok(());
    }
    let io = |e: std::io::Error| ShellError::new("CONFIGURE_IO", e.to_string());
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    if file.exists() {
        std::fs::copy(&file, file.with_extension("toml.bak")).map_err(io)?;
    }
    std::fs::write(&file, text).map_err(io)?;
    let saved = format!("saved; the old file is {}.bak", file.display());
    println!(
        "{}{}",
        crate::theme::icon_prefix(hzksh_api::icons::MSG_OK),
        crate::i18n::tr(&saved)
    );
    println!(
        "{}",
        crate::i18n::tr("run `reload` in open shells to see it")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_inserts_and_appends_keys() {
        let text = "# top\n[prompt]\n# design = \"lean\"\ndesign = \"lean\"\n\n[colors]\n# theme = \"dark\"\n";
        let out = set_key(text, "prompt", "design", "\"pills\"");
        assert!(
            out.contains("# design = \"lean\"\ndesign = \"pills\"\n"),
            "{out}"
        );
        let out = set_key(&out, "prompt", "lines", "1");
        assert!(
            out.contains("design = \"pills\"\nlines = 1\n"),
            "keeps the order: {out}"
        );
        assert!(!remove_key(&out, "prompt", "lines").contains("lines = 1"));
        let out = set_key(&out, "colors", "theme", "\"nord\"");
        assert!(
            out.contains("[colors]\ntheme = \"nord\"\n# theme = \"dark\""),
            "{out}"
        );
        let out = set_key(&out, "plugins.time", "format", "\"%H\"");
        assert!(
            out.ends_with("\n\n[plugins.time]\nformat = \"%H\"\n"),
            "{out}"
        );
        let out = set_key(&out, "", "icons", "\"nerd\"");
        assert!(out.starts_with("icons = \"nerd\"\n# top"), "{out}");
        let out = set_key(&out, "", "icons", "\"ascii\"");
        assert_eq!(out.matches("icons =").count(), 1);
        let config = Config::parse(&out).unwrap();
        assert_eq!(
            config
                .section("prompt")
                .and_then(|p| p.get("design"))
                .and_then(|v| v.as_str()),
            Some("pills")
        );
    }

    #[test]
    fn multi_line_arrays_stay_whole() {
        let text = "[prompt]\nleft = [\"dir\"]\nright = [\"status\",\n   \"time\"]\n# right = [\"x\"]\n\n[colors]\n";
        let out = set_key(text, "prompt", "design", "\"slanted\"");
        assert!(
            out.contains("   \"time\"]\ndesign = \"slanted\"\n"),
            "{out}"
        );
        let out = set_key(&out, "prompt", "right", "[\"time\"]");
        assert!(
            out.contains("left = [\"dir\"]\nright = [\"time\"]\ndesign = \"slanted\"\n# right"),
            "{out}"
        );
        let out = remove_key(&out, "prompt", "right");
        assert!(!out.contains("\"time\""), "{out}");
        Config::parse(&out).unwrap();
    }

    #[test]
    fn every_answer_keeps_the_user_config_valid() {
        let user = "icons = \"nerd\"\n\n[prompt]\nleft  = [\"context\", \"dir\", \"git\"]\nright = [\"status\", \"duration\",\n          \"time\"]\n# Also available:\n\n[plugins]\ntime = true\n";
        let edits = vec![
            edit("prompt", "design", "\"slanted\""),
            edit("prompt", "lines", "2"),
            edit("prompt", "fill", "\"\""),
            edit("colors", "theme", "\"dark\""),
            remove("plugins", "time"),
            edit("plugins.time", "enabled", "true"),
            edit("", "icons", "\"nerd\""),
        ];
        let config = Config::parse(&apply(user, &edits)).unwrap();
        assert_eq!(
            Design::from_table(config.section("prompt")),
            Design::preset("slanted").unwrap()
        );
    }

    #[test]
    fn the_default_config_takes_every_answer() {
        let edits = vec![
            edit("prompt", "design", "\"frame\""),
            edit("prompt", "lines", "2"),
            edit("prompt", "fill", "\"·\""),
            edit("colors", "theme", "\"dracula\""),
            remove("plugins", "time"),
            edit("plugins.time", "enabled", "false"),
            edit("plugins.time", "format", "\"%I:%M\""),
            edit("", "icons", "\"unicode\""),
        ];
        let text = apply(DEFAULT_CONFIG, &edits);
        let config = Config::parse(&text).unwrap();
        let design = Design::from_table(config.section("prompt"));
        assert_eq!(design.fill, "·");
        assert_eq!(design.line1_prefix, "╭─ ");
        assert!(!config.is_enabled("time"));
        assert!(text.len() > DEFAULT_CONFIG.len() - 10, "comments kept");
    }

    #[test]
    fn the_icon_mode_goes_into_an_icons_table() {
        let user = "[icons]\ngit_staged = \"S\"\n\n[prompt]\n";
        let out = set_icon_mode(user, "unicode");
        let table: toml::Table = toml::from_str(&out).unwrap();
        assert_eq!(table["icons"]["mode"].as_str(), Some("unicode"));
        assert_eq!(table["icons"]["git_staged"].as_str(), Some("S"));
        let plain = set_icon_mode("[prompt]\n", "ascii");
        assert!(plain.starts_with("icons = \"ascii\""), "{plain}");
    }
}
