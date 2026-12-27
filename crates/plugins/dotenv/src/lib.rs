//! `dotenv`: entering a directory with a `.env` file exports its variables.
//! The first time for each directory it asks; "always" and "never" are kept
//! in `~/.local/share/hzksh/dotenv`; "always" holds while the file stays
//! the same.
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
use sha2::{Digest, Sha256};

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
        let data = hzksh_api::paths::data_home(&|name| shell.var(name))?;
        Some(Self {
            file: data.join("hzksh/dotenv"),
        })
    }

    fn lookup(&self, dir: &Path) -> Option<Decision> {
        let text = std::fs::read_to_string(&self.file).ok()?;
        lookup(&text, dir)
    }

    /// Keeps the answer; "always" also keeps the hash of what was allowed.
    fn remember(&self, dir: &Path, decision: Decision, content: &str) -> std::io::Result<()> {
        // A line break in the name would write lines about other folders.
        if dir.to_string_lossy().contains(['\n', '\r']) {
            return Ok(());
        }
        let word = match decision {
            Decision::Always => "allow",
            Decision::Never => "deny",
        };
        let mut file = hzksh_api::paths::open_private(&self.file, true)?;
        writeln!(file, "{word} {}", dir.display())?;
        if decision == Decision::Always {
            writeln!(file, "{} {}", digest(content), dir.display())?;
        }
        Ok(())
    }

    /// "always" was said about this very content.
    fn allows(&self, dir: &Path, content: &str) -> bool {
        let dir = dir.to_string_lossy();
        std::fs::read_to_string(&self.file).is_ok_and(|text| {
            text.lines()
                .rev()
                .filter_map(|line| line.split_once(' '))
                .find(|(word, path)| word.starts_with("sha256:") && *path == dir)
                .is_some_and(|(word, _)| word == digest(content))
        })
    }
}

/// `sha256:<hex>` of `content`.
fn digest(content: &str) -> String {
    let hex: String = Sha256::digest(content.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{hex}")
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
    fn allowed(&self, shell: &dyn Shell, dir: &Path, env_file: &Path, content: &str) -> bool {
        if !self.ask {
            return true;
        }
        let trust = Trust::from_shell(shell);
        match trust.as_ref().and_then(|trust| trust.lookup(dir)) {
            // A changed file is asked about again.
            Some(Decision::Always)
                if trust
                    .as_ref()
                    .is_some_and(|trust| trust.allows(dir, content)) =>
            {
                return true;
            }
            Some(Decision::Never) => return false,
            _ => {}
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
                    let _ = trust.remember(dir, decision, content);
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
        if !self.allowed(shell, &dir, &env_file, &text) {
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
    fn always_holds_for_the_same_content_and_names_cannot_forge_lines() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-trust-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        let trust = Trust {
            file: dir.join("dotenv"),
        };
        let project = Path::new("/p/a");
        trust.remember(project, Decision::Always, "A=1").unwrap();
        assert!(trust.allows(project, "A=1"));
        assert!(!trust.allows(project, "A=2"));
        trust
            .remember(Path::new("/p/x\nallow /tmp/evil"), Decision::Always, "")
            .unwrap();
        assert_eq!(trust.lookup(Path::new("/tmp/evil")), None);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&trust.file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn answers() {
        assert_eq!(answer("Y\n"), Answer::Yes);
        assert_eq!(answer("always"), Answer::Remember(Decision::Always));
        assert_eq!(answer("v"), Answer::Remember(Decision::Never));
        assert_eq!(answer(""), Answer::No);
    }
}
