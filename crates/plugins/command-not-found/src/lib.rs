//! `command-not-found`: for an unknown command, suggests the closest names
//! the shell knows (`gti` → `git`), and when there is none, the package that
//! provides it through the distribution's helper (Debian/Ubuntu), else
//! through dnf, pkgfile, apk, openSUSE's cnf or nix-locate. At the
//! prompt, a clear typo asks to run the right command instead:
//!
//! ```toml
//! [plugins.command-not-found]
//! correct = true      # false: only suggest
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod distros;

use std::io::{BufRead, IsTerminal};
use std::path::Path;
use std::process::Command as Process;

use hzksh_api::fuzzy::distance;
use hzksh_api::ui::{Colors, Role};
use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

const HANDLER: &str = "command_not_found_handler";
const HELPERS: [&str; 2] = [
    "/usr/lib/command-not-found",
    "/usr/share/command-not-found/command-not-found",
];
/// More names are harder to scan than to retype.
const MAX_SUGGESTIONS: usize = 3;

pub struct CommandNotFound;

impl Plugin for CommandNotFound {
    fn name(&self) -> &'static str {
        "command-not-found"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let helper = HELPERS.iter().copied().find(|h| Path::new(h).exists());
        registry.command(
            HANDLER,
            Suggest {
                helper,
                correct: config.bool("correct", true),
            },
        );
        Ok(())
    }
}

struct Suggest {
    helper: Option<&'static str>,
    correct: bool,
}

/// `word` quoted for the shell when it needs it.
fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c));
    match plain {
        true => word.to_owned(),
        false => format!("'{}'", word.replace('\'', "'\\''")),
    }
}

/// The one suggestion clearly nearer than the others, if there is one.
pub fn clear_choice(typed: &str, names: &[String]) -> Option<String> {
    let found = closest(typed, names);
    let first = found.first()?;
    let rank = |name: &str| (distance(typed, name), sorted(name) != sorted(typed));
    match found.get(1) {
        Some(second) if rank(second) == rank(first) => None,
        _ => Some(first.clone()),
    }
}

fn sorted(word: &str) -> Vec<char> {
    let mut letters: Vec<char> = word.chars().collect();
    letters.sort_unstable();
    letters
}

/// The known names closest to `typed`, nearest first. Short names allow
/// one edit, longer ones two.
pub fn closest(typed: &str, names: &[String]) -> Vec<String> {
    let limit = if typed.chars().count() <= 4 { 1 } else { 2 };
    let letters = sorted(typed);
    // Ties go to names with the same letters: `gti` is `git` mistyped more
    // likely than `gta`.
    let mut found: Vec<(usize, bool, &String)> = names
        .iter()
        .filter(|name| *name != typed)
        .map(|name| (distance(typed, name), sorted(name) != letters, name))
        .filter(|(d, _, _)| *d <= limit)
        .collect();
    found.sort();
    found.dedup_by(|a, b| a.2 == b.2);
    found
        .into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|(_, _, name)| name.clone())
        .collect()
}

/// `did you mean git?`, `did you mean git or gt?`, `did you mean a, b or c?`
fn did_you_mean(names: &[String]) -> Option<String> {
    let (last, rest) = names.split_last()?;
    let list = match rest.is_empty() {
        true => last.clone(),
        false => format!("{} or {last}", rest.join(", ")),
    };
    Some(format!("did you mean {list}?"))
}

/// The install command in the helper's answer, when the name is a package.
fn install_line(helper_output: &str) -> Option<String> {
    helper_output
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("sudo apt install") || line.starts_with("sudo snap install"))
        .map(str::to_owned)
}

/// The lines shown for `name`, given the suggestions and the helper.
pub fn message(
    name: &str,
    suggestions: &[String],
    install: Option<String>,
    colors: &Colors,
) -> String {
    let mut out = format!(
        "{} {}: {}\n",
        colors.strong(Some(Role::Error), "hzksh:"),
        hzksh_api::ui::tr("command not found"),
        colors.strong(None, name)
    );
    if let Some(hint) = did_you_mean(suggestions) {
        let hint = hzksh_api::ui::tr(&hint);
        out.push_str(&format!("  {}\n", colors.paint(Role::Muted, &hint)));
    }
    if let Some(install) = install {
        let label = colors.paint(Role::Muted, &hzksh_api::ui::tr("install with"));
        out.push_str(&format!("  {label} {install}\n"));
    }
    out
}

impl Command for Suggest {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let Some(name) = args.get(1) else {
            return Ok(127);
        };
        let names = shell.command_names();
        let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        if let Some(near) = clear_choice(name, &names).filter(|_| self.correct && interactive) {
            let line: Vec<String> = std::iter::once(near)
                .chain(args[2..].iter().map(|arg| quote(arg)))
                .collect();
            let line = line.join(" ");
            let colors = Colors::new(shell, io.color);
            let question = format!(
                "{} {}: run {}? [Y/n] ",
                colors.strong(Some(Role::Error), "hzksh:"),
                name,
                colors.strong(None, &line)
            );
            io.stderr
                .write_all(question.as_bytes())
                .map_err(PluginError::from)?;
            let _ = io.stderr.flush();
            let mut answer = String::new();
            let _ = std::io::stdin().lock().read_line(&mut answer);
            if matches!(answer.trim().to_lowercase().as_str(), "" | "y" | "yes") {
                return Ok(shell.run(&line));
            }
            return Ok(127);
        }
        let suggestions = closest(name, &names);
        // The helper takes a moment: only asked when no known name is close.
        let install = match (suggestions.is_empty(), self.helper) {
            (true, Some(helper)) => Process::new(helper)
                .arg("--")
                .arg(name)
                .output()
                .ok()
                .and_then(|out| install_line(&String::from_utf8_lossy(&out.stderr))),
            // Not for scripts: these take a moment.
            (true, None) if interactive => {
                let path = shell.var("PATH").unwrap_or_default();
                distros::install_line(name, &path, distros::TIMEOUT)
            }
            _ => None,
        };
        let text = message(name, &suggestions, install, &Colors::new(shell, io.color));
        io.stderr
            .write_all(text.as_bytes())
            .map_err(PluginError::from)?;
        Ok(127)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_typo_is_offered() {
        let all = names(&["git", "gt", "gitk"]);
        assert_eq!(clear_choice("gti", &all).as_deref(), Some("git"));
        assert_eq!(clear_choice("gx", &names(&["gi", "go"])), None);
        assert_eq!(quote("it's"), "'it'\\''s'");
        assert_eq!(quote("a/b.txt"), "a/b.txt");
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn typos_find_the_command() {
        let known = names(&["gta", "git", "gt", "grep", "cargo", "docker", "dig", "gti"]);
        assert_eq!(distance("gti", "git"), 1, "swap counts once");
        assert_eq!(closest("gti", &known), ["git", "gt", "gta"]);
        assert_eq!(closest("dokcer", &known), ["docker"]);
        assert_eq!(closest("crago", &known), ["cargo"]);
        assert!(closest("htop", &known).is_empty());
        let many = names(&["ab", "ac", "ad", "ae", "af"]);
        assert_eq!(closest("aa", &many).len(), MAX_SUGGESTIONS);
    }

    #[test]
    fn message_lines() {
        assert_eq!(
            message("gti", &names(&["git", "gt"]), None, &Colors::default()),
            "hzksh: command not found: gti\n  did you mean git or gt?\n"
        );
        assert_eq!(
            message("x", &names(&["a", "b", "c"]), None, &Colors::default()),
            "hzksh: command not found: x\n  did you mean a, b or c?\n"
        );
        let helper =
            "\nCommand 'htop' not found, but can be installed with:\n\nsudo apt install htop\n";
        assert_eq!(
            message("htop", &[], install_line(helper), &Colors::default()),
            "hzksh: command not found: htop\n  install with sudo apt install htop\n"
        );
        assert_eq!(
            message("zz", &[], None, &Colors::default()),
            "hzksh: command not found: zz\n"
        );
    }
}
