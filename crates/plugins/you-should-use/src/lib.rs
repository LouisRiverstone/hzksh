//! `you-should-use`: when a typed command has a shorter alias or
//! abbreviation, a one-line tip names it before the command runs:
//! `git status` → `tip: gst for git status`. Each tip shows once a session.
//!
//! ```toml
//! [plugins.you-should-use]
//! ignore = ["g"]          # aliases never suggested
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::collections::HashSet;
use std::io::{IsTerminal, Write};
use std::sync::Mutex;

use hzksh_api::ui::{Colors, Role};
use hzksh_api::{Hook, HookEvent, Plugin, PluginConfig, PluginError, Registry, Shell};

pub struct YouShouldUse;

impl Plugin for YouShouldUse {
    fn name(&self) -> &'static str {
        "you-should-use"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let ignore = config
            .raw()
            .get("ignore")
            .and_then(toml::Value::as_array)
            .map(|names| {
                names
                    .iter()
                    .filter_map(|n| n.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        registry.hook(Tips {
            ignore,
            shown: Mutex::default(),
        });
        Ok(())
    }
}

struct Tips {
    ignore: HashSet<String>,
    shown: Mutex<HashSet<String>>,
}

/// The shortcut for `line`: among `(name, value)` pairs whose value starts
/// the line on a word boundary, the one that saves the most typing. Only
/// names shorter than what they replace count, and a line already starting
/// with the name has nothing to suggest.
pub fn shortcut<'a>(line: &str, shortcuts: &'a [(String, String)]) -> Option<&'a (String, String)> {
    let line = line.trim();
    let first = line.split_whitespace().next()?;
    shortcuts
        .iter()
        .filter(|(name, value)| {
            let value = value.trim();
            let starts = line == value
                || line
                    .strip_prefix(value)
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace));
            starts && first != name && name.chars().count() < value.chars().count()
        })
        .max_by_key(|(name, value)| value.trim().len() - name.len().min(value.trim().len()))
}

/// `tip: gst for git status`, muted except the shortcut, in the accent.
pub fn tip(name: &str, value: &str, colors: &Colors) -> String {
    // The template in the user's language, then its parts painted: the
    // shortcut in the accent, the rest muted.
    let template = hzksh_api::ui::tr("tip: {name} for {value}");
    let (before, after) = template
        .split_once("{name}")
        .unwrap_or(("tip: ", " for {value}"));
    format!(
        "{}{}{}",
        colors.paint(Role::Muted, &before.replace("{value}", value)),
        colors.paint(Role::Accent, name),
        colors.paint(Role::Muted, &after.replace("{value}", value))
    )
}

impl Hook for Tips {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        let HookEvent::Preexec { line } = event else {
            return Ok(());
        };
        let mut shortcuts = shell.aliases();
        shortcuts.extend(shell.abbreviations());
        shortcuts.retain(|(name, _)| !self.ignore.contains(name));
        let Some((name, value)) = shortcut(line, &shortcuts) else {
            return Ok(());
        };
        let Ok(mut shown) = self.shown.lock() else {
            return Ok(());
        };
        if !shown.insert(name.clone()) {
            return Ok(());
        }
        let mut stderr = std::io::stderr();
        let color =
            stderr.is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
        let icon = match color {
            true => shell.icon(hzksh_api::icons::MSG_HINT),
            false => String::new(),
        };
        let colors = Colors::new(shell, color);
        let icon = if icon.is_empty() {
            icon
        } else {
            format!("{} ", colors.paint(Role::Muted, &icon))
        };
        writeln!(stderr, "{icon}{}", tip(name, value.trim(), &colors))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    #[test]
    fn picks_the_shortcut_that_saves_the_most() {
        let known = pairs(&[
            ("g", "git"),
            ("gst", "git status"),
            ("help", "man"),
            ("ls", "ls --color=auto"),
            ("ll", "ls -lh"),
        ]);
        let pick = |line| shortcut(line, &known).map(|(n, _)| n.as_str());
        assert_eq!(pick("git status -s"), Some("gst"));
        assert_eq!(pick("git log"), Some("g"));
        assert_eq!(pick("gitk"), None, "word boundary");
        assert_eq!(pick("man ls"), None, "help is longer than man");
        assert_eq!(pick("ls -lh /tmp"), Some("ll"));
        assert_eq!(pick("gst"), None, "already using it");
        assert_eq!(pick("ls --color=auto"), None, "self alias");
        assert_eq!(
            tip("gst", "git status", &Colors::default()),
            "tip: gst for git status"
        );
    }
}
