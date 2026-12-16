//! `command-not-found`: for an unknown command, suggests the closest names
//! the shell knows (`gti` → `git`), and when there is none, the package that
//! provides it through the distribution's helper (Debian/Ubuntu).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;
use std::process::Command as Process;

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
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        let helper = HELPERS.iter().copied().find(|h| Path::new(h).exists());
        registry.command(HANDLER, Suggest(helper));
        Ok(())
    }
}

struct Suggest(Option<&'static str>);

/// Edits to turn `a` into `b`, a swap of two neighbors counting as one.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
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
pub fn message(name: &str, suggestions: &[String], install: Option<String>, color: bool) -> String {
    let (red, muted, bold, reset) = match color {
        true => ("\x1b[1;31m", "\x1b[38;5;244m", "\x1b[1m", "\x1b[0m"),
        false => ("", "", "", ""),
    };
    let mut out = format!("{red}hzksh:{reset} command not found: {bold}{name}{reset}\n");
    if let Some(hint) = did_you_mean(suggestions) {
        out.push_str(&format!("  {muted}{hint}{reset}\n"));
    }
    if let Some(install) = install {
        out.push_str(&format!("  {muted}install with{reset} {install}\n"));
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
        let suggestions = closest(name, &shell.command_names());
        // The helper takes a moment: only asked when no known name is close.
        let install = match (suggestions.is_empty(), self.0) {
            (true, Some(helper)) => Process::new(helper)
                .arg("--")
                .arg(name)
                .output()
                .ok()
                .and_then(|out| install_line(&String::from_utf8_lossy(&out.stderr))),
            _ => None,
        };
        let text = message(name, &suggestions, install, io.color);
        io.stderr
            .write_all(text.as_bytes())
            .map_err(PluginError::from)?;
        Ok(127)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            message("gti", &names(&["git", "gt"]), None, false),
            "hzksh: command not found: gti\n  did you mean git or gt?\n"
        );
        assert_eq!(
            message("x", &names(&["a", "b", "c"]), None, false),
            "hzksh: command not found: x\n  did you mean a, b or c?\n"
        );
        let helper =
            "\nCommand 'htop' not found, but can be installed with:\n\nsudo apt install htop\n";
        assert_eq!(
            message("htop", &[], install_line(helper), false),
            "hzksh: command not found: htop\n  install with sudo apt install htop\n"
        );
        assert_eq!(
            message("zz", &[], None, false),
            "hzksh: command not found: zz\n"
        );
    }
}
