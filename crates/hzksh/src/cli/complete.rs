//! Tab completion for `hzksh` itself: its commands and options (from the
//! `--help` text, so they never drift apart), and the arguments of each.

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

/// `(word, description)` of each line of the `section:` part of the help
/// text: `  -l, --login   login shell...` gives `-l` and `--login`.
fn listed(help: &str, section: &str) -> Vec<(String, String)> {
    let header = format!("{section}:");
    let mut found = Vec::new();
    let lines = help
        .lines()
        .skip_while(|line| *line != header)
        .skip(1)
        .take_while(|line| line.starts_with("  "));
    for line in lines {
        let text = line.trim_start();
        let (usage, description) = match text.split_once("  ") {
            Some((usage, description)) => (usage, description.trim()),
            None => (text, ""),
        };
        // `-e, -u, -x`: each comma-separated part names one, before its
        // argument (`-c CMD`).
        for part in usage.split(", ") {
            let word = part.split(' ').next().unwrap_or_default();
            let fresh = !found
                .iter()
                .any(|(seen, _): &(String, String)| seen == word);
            if !word.is_empty() && fresh {
                found.push((word.to_owned(), description.to_owned()));
            }
        }
    }
    found
}

fn candidates(words: impl IntoIterator<Item = (String, String)>) -> Vec<Candidate> {
    words
        .into_iter()
        .map(|(value, description)| Candidate {
            value,
            description: (!description.is_empty()).then_some(description),
            icon: None,
        })
        .collect()
}

fn plain(words: &[&str]) -> Vec<Candidate> {
    candidates(words.iter().map(|word| ((*word).to_owned(), String::new())))
}

/// Built-in themes plus the user's, for `hzksh theme show`.
fn themes() -> Vec<Candidate> {
    let mut names: Vec<String> = crate::theme::BASES
        .iter()
        .copied()
        .chain(crate::theme::BUILTIN.iter().map(|(name, _)| *name))
        .map(str::to_owned)
        .collect();
    let var = |name: &str| std::env::var(name).ok();
    if let Some(dir) = crate::config::config_dir(&var) {
        names.extend(crate::theme::user_themes(&dir.join("themes")));
    }
    names.sort();
    names.dedup();
    candidates(names.into_iter().map(|name| (name, String::new())))
}

pub struct Hzksh;

impl Completer for Hzksh {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let help = crate::startup::HELP;
        let word = |index: usize| ctx.words.get(index).map_or("", String::as_str);
        if ctx.current <= 1 {
            return Ok(match word(1).starts_with('-') {
                true => candidates(listed(help, "options")),
                false => candidates(listed(help, "commands")),
            });
        }
        let found = match (ctx.current, word(1), word(2)) {
            (2, "plugin", _) => plain(&["new", "add", "remove"]),
            (2, "update", _) => plain(&["--check"]),
            (2, "theme" | "design", _) => plain(&["list", "show"]),
            (2, "profile", _) => plain(&["--all"]),
            (2, "history", _) => plain(&["import", "export", "prune"]),
            (3, "history", "prune") => plain(&["--dry-run"]),
            (2, "config", _) => plain(&["get", "set", "unset", "edit", "path", "reset"]),
            (2, "stats", _) => plain(&["--here", "--days", "--top"]),
            (2, "suggest", _) => plain(&["--min", "--top"]),
            (2, "uninstall", _) => plain(&["--yes", "--purge"]),
            (2, "ai", _) => plain(&["setup", "status", "remove"]),
            (3, "ai", "setup" | "remove" | "status") => {
                plain(&["claude", "codex", "opencode", "kiro", "all"])
            }
            (3, "theme", "show") => themes(),
            (3, "design", "show") => plain(&crate::prompt::style::DESIGNS),
            // Anything else is a path (plugin directories, history files).
            _ => Vec::new(),
        };
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(line: &[&str]) -> Vec<String> {
        let words: Vec<String> = line.iter().map(|w| (*w).to_owned()).collect();
        let ctx = CompletionCtx {
            words: &words,
            current: words.len() - 1,
            cwd: std::path::Path::new("/"),
        };
        Hzksh
            .complete(&ctx)
            .unwrap()
            .into_iter()
            .map(|candidate| candidate.value)
            .collect()
    }

    #[test]
    fn commands_and_options_come_from_the_help() {
        let commands = complete(&["hzksh", ""]);
        for name in [
            "update",
            "configure",
            "doctor",
            "history",
            "set-default",
            "uninstall",
        ] {
            assert!(commands.iter().any(|c| c == name), "{name} in {commands:?}");
        }
        let options = complete(&["hzksh", "-"]);
        for name in [
            "-c",
            "-l",
            "--login",
            "--norc",
            "--safe",
            "--version",
            "-h",
            "--help",
        ] {
            assert!(options.iter().any(|o| o == name), "{name} in {options:?}");
        }
    }

    #[test]
    fn arguments_of_each_command() {
        assert_eq!(complete(&["hzksh", "theme", ""]), ["list", "show"]);
        assert_eq!(
            complete(&["hzksh", "history", ""]),
            ["import", "export", "prune"]
        );
        assert_eq!(complete(&["hzksh", "uninstall", ""]), ["--yes", "--purge"]);
        assert!(complete(&["hzksh", "design", "show", ""]).contains(&"powerline".to_owned()));
        assert!(complete(&["hzksh", "theme", "show", ""]).contains(&"dracula".to_owned()));
        assert!(complete(&["hzksh", "history", "import", ""]).is_empty());
    }
}
