//! `dotenv`: entering a directory with a `.env` file exports its variables.
//! The first time for each directory it asks; "always" and "never" are kept
//! in `~/.local/share/hzksh/dotenv`.
//!
//! ```toml
//! [plugins.dotenv]
//! file = ".env"
//! ask = true          # false: load without asking
//! ```
//!
//! Values are taken literally: `$VAR` inside them is not expanded.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use hzksh_api::{Hook, HookEvent, Plugin, PluginConfig, PluginError, Registry, Shell};

pub struct Dotenv;

impl Plugin for Dotenv {
    fn name(&self) -> &'static str {
        "dotenv"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.hook(Load {
            file: config.str("file", ".env").to_owned(),
            ask: config.bool("ask", true),
        });
        Ok(())
    }
}

/// `KEY=value` pairs of a `.env` file. Accepts `export KEY=...`, comments,
/// and single or double quotes; lines that are not assignments are skipped.
pub fn parse(text: &str) -> Vec<(String, String)> {
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let line = line.strip_prefix("export ").map_or(line, str::trim_start);
    let (key, value) = line.split_once('=')?;
    let key = key.trim();
    let valid = key
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return None;
    }
    Some((key.to_owned(), parse_value(value.trim())))
}

fn parse_value(value: &str) -> String {
    if let Some(rest) = value.strip_prefix('\'') {
        return rest.split('\'').next().unwrap_or_default().to_owned();
    }
    if let Some(rest) = value.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(other) => out.push(other),
                    None => break,
                },
                _ => out.push(c),
            }
        }
        return out;
    }
    // Unquoted: a ` #` starts a comment.
    let end = value.find(" #").unwrap_or(value.len());
    value[..end].trim_end().to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Always,
    Never,
}

/// Directories answered "always" or "never", one `allow <dir>` or
/// `deny <dir>` per line.
struct Trust {
    file: PathBuf,
}

impl Trust {
    fn from_shell(shell: &dyn Shell) -> Option<Self> {
        let data = shell
            .var("XDG_DATA_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                shell
                    .var("HOME")
                    .map(|h| PathBuf::from(h).join(".local/share"))
            })?;
        Some(Self {
            file: data.join("hzksh/dotenv"),
        })
    }

    fn lookup(&self, dir: &Path) -> Option<Decision> {
        let text = std::fs::read_to_string(&self.file).ok()?;
        lookup(&text, dir)
    }

    fn remember(&self, dir: &Path, decision: Decision) -> std::io::Result<()> {
        if let Some(parent) = self.file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let word = match decision {
            Decision::Always => "allow",
            Decision::Never => "deny",
        };
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)?;
        writeln!(file, "{word} {}", dir.display())
    }
}

/// The last answer recorded for `dir` in the trust file's `text`.
pub fn lookup(text: &str, dir: &Path) -> Option<Decision> {
    let dir = dir.to_string_lossy();
    text.lines()
        .rev()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, path)| *path == dir)
        .filter_map(|(word, _)| match word {
            "allow" => Some(Decision::Always),
            "deny" => Some(Decision::Never),
            _ => None,
        })
        .next()
}

/// What the user answered at the prompt.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    Remember(Decision),
}

pub fn answer(text: &str) -> Answer {
    match text.trim().to_lowercase().as_str() {
        "y" | "yes" => Answer::Yes,
        "a" | "always" => Answer::Remember(Decision::Always),
        "v" | "never" => Answer::Remember(Decision::Never),
        _ => Answer::No,
    }
}

struct Load {
    file: String,
    ask: bool,
}

impl Load {
    fn allowed(&self, shell: &dyn Shell, dir: &Path, env_file: &Path) -> bool {
        if !self.ask {
            return true;
        }
        let trust = Trust::from_shell(shell);
        match trust.as_ref().and_then(|trust| trust.lookup(dir)) {
            Some(Decision::Always) => return true,
            Some(Decision::Never) => return false,
            None => {}
        }
        // Scripts and pipes never block on a question.
        if !std::io::stdin().is_terminal() {
            return false;
        }
        let question = format!(
            "dotenv: load {}? [y]es [n]o [a]lways ne[v]er ",
            env_file.display()
        );
        eprint!("{}", hzksh_api::ui::tr(&question));
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return false;
        }
        match answer(&line) {
            Answer::Yes => true,
            Answer::No => false,
            Answer::Remember(decision) => {
                if let Some(trust) = trust {
                    let _ = trust.remember(dir, decision);
                }
                decision == Decision::Always
            }
        }
    }
}

impl Hook for Load {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        let dir = match event {
            HookEvent::Ready => shell.cwd().to_path_buf(),
            HookEvent::Chpwd { new, .. } => new.to_path_buf(),
            _ => return Ok(()),
        };
        let env_file = dir.join(&self.file);
        let Ok(text) = std::fs::read_to_string(&env_file) else {
            return Ok(());
        };
        if !self.allowed(shell, &dir, &env_file) {
            return Ok(());
        }
        for (key, value) in parse(&text) {
            shell.set_var(&key, &value, true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_assignments_quotes_and_comments() {
        let text = "# comment\n\
            export A=1\n\
            B = two words # note\n\
            C=\"quoted # kept\\n\"\n\
            D='single $HOME'\n\
            not an assignment\n\
            1BAD=x\n\
            E=\n";
        assert_eq!(
            parse(text),
            [
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), "two words".to_owned()),
                ("C".to_owned(), "quoted # kept\n".to_owned()),
                ("D".to_owned(), "single $HOME".to_owned()),
                ("E".to_owned(), String::new()),
            ]
        );
    }

    #[test]
    fn the_last_answer_for_a_directory_wins() {
        let text = "allow /p/a\ndeny /p/b\ndeny /p/a\nallow /p/a\n";
        assert_eq!(lookup(text, Path::new("/p/a")), Some(Decision::Always));
        assert_eq!(lookup(text, Path::new("/p/b")), Some(Decision::Never));
        assert_eq!(lookup(text, Path::new("/p")), None);
    }

    #[test]
    fn answers() {
        assert_eq!(answer("Y\n"), Answer::Yes);
        assert_eq!(answer("always"), Answer::Remember(Decision::Always));
        assert_eq!(answer("v"), Answer::Remember(Decision::Never));
        assert_eq!(answer(""), Answer::No);
    }
}
