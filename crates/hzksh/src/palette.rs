//! The command palette (Alt+P): one fuzzy list of what the shell can do.
//! A key runs its action and says which key does it; a builtin, a
//! `hzksh` command, a plugin switch, a theme or a design goes in the line
//! to read before Enter.

use crate::shell::Shell;

/// What picking an entry does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// A key of the shell: run its host command, or tell which key to press.
    Key {
        key: String,
        host: Option<&'static str>,
    },
    /// Text put in the line.
    Line(String),
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub value: String,
    pub detail: String,
    pub tags: u8,
    pub action: Action,
}

pub const KEYS: u8 = 1;
pub const COMMANDS: u8 = 1 << 1;
pub const SETTINGS: u8 = 1 << 2;

/// `alt-s` as `Alt+S`, `shift-tab` as `Shift+Tab`.
pub fn key_label(key: &str) -> String {
    let capital = |part: &str| {
        let mut chars = part.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect::<String>())
            .unwrap_or_default()
    };
    let one = |key: &str| {
        // `alt--`: the key itself is `-`.
        let (mods, last) = match key.strip_suffix("--") {
            Some(mods) => (mods, "-"),
            None => key.rsplit_once('-').unwrap_or(("", key)),
        };
        mods.split('-')
            .filter(|part| !part.is_empty())
            .map(capital)
            .chain([capital(last)])
            .collect::<Vec<_>>()
            .join("+")
    };
    key.split(" / ").map(one).collect::<Vec<_>>().join(" / ")
}

/// The `hzksh` commands of `hzksh --help`, with what each does.
fn cli_commands() -> Vec<(String, String)> {
    let help = crate::startup::HELP;
    let Some((_, commands)) = help.split_once("commands:\n") else {
        return Vec::new();
    };
    commands
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let at = line.find("  ")?;
            let (usage, what) = line.split_at(at);
            let name = usage.split_whitespace().next()?;
            Some((
                format!("hzksh {name}"),
                format!("{} — {}", usage.trim(), what.trim()),
            ))
        })
        .collect()
}

/// Every entry, keys first.
pub fn entries(shell: &Shell, host_keys: &[(&str, &'static str)]) -> Vec<Entry> {
    let tr = |text: &str| crate::i18n::tr(text).into_owned();
    let mut found: Vec<Entry> = crate::editor::keys::SHELL_KEYS
        .iter()
        .map(|(key, what)| Entry {
            value: tr(what),
            detail: key_label(key),
            tags: KEYS,
            action: Action::Key {
                key: key_label(key),
                host: host_keys
                    .iter()
                    .find(|(own, _)| own == key)
                    .map(|(_, kind)| *kind),
            },
        })
        .collect();
    let mut builtins: Vec<_> = crate::builtins::help_entries().iter().collect();
    builtins.sort_by_key(|(name, _, _)| *name);
    found.extend(builtins.into_iter().map(|(name, usage, description)| {
        Entry {
            value: (*usage).to_owned(),
            detail: tr(description)
                .split(". ")
                .next()
                .unwrap_or_default()
                .to_owned(),
            tags: COMMANDS,
            action: Action::Line(format!("{name} ")),
        }
    }));
    found.extend(cli_commands().into_iter().map(|(name, what)| Entry {
        value: name.clone(),
        detail: what,
        tags: COMMANDS,
        action: Action::Line(name),
    }));
    let mut plugins: Vec<&'static str> = crate::bundle::bundled_plugins()
        .iter()
        .map(|plugin| plugin.name())
        .collect();
    plugins.sort_unstable();
    for name in plugins {
        let (verb, value) = match shell.config.is_enabled(name) {
            true => ("turn off", false),
            false => ("turn on", true),
        };
        found.push(Entry {
            value: format!("plugin {name}: {}", tr(verb)),
            detail: String::new(),
            tags: SETTINGS,
            action: Action::Line(format!("hzksh config set plugins.{name} {value}")),
        });
    }
    let themes_dir =
        crate::config::config_dir(&|name| shell.var(name)).map(|dir| dir.join("themes"));
    let mut themes: Vec<String> = crate::theme::BASES
        .iter()
        .map(|name| (*name).to_owned())
        .chain(
            crate::theme::BUILTIN
                .iter()
                .map(|(name, _)| (*name).to_owned()),
        )
        .chain(
            themes_dir
                .map(|dir| crate::theme::user_themes(&dir))
                .unwrap_or_default(),
        )
        .collect();
    themes.sort_unstable();
    themes.dedup();
    found.extend(themes.into_iter().map(|name| Entry {
        value: format!("theme {name}"),
        detail: format!("hzksh theme show {name}"),
        tags: SETTINGS,
        action: Action::Line(format!("hzksh config set colors.theme {name}")),
    }));
    found.extend(crate::prompt::style::DESIGNS.iter().map(|name| Entry {
        value: format!("design {name}"),
        detail: format!("hzksh design show {name}"),
        tags: SETTINGS,
        action: Action::Line(format!("hzksh config set prompt.design {name}")),
    }));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_shown_as_pressed() {
        assert_eq!(key_label("alt-s"), "Alt+S");
        assert_eq!(key_label("shift-tab"), "Shift+Tab");
        assert_eq!(key_label("alt-."), "Alt+.");
        assert_eq!(key_label("ctrl-k / ctrl-u"), "Ctrl+K / Ctrl+U");
        assert_eq!(key_label("alt--"), "Alt+-");
    }

    #[test]
    fn the_palette_has_every_kind_of_entry() {
        let shell = Shell::new(crate::shell::Vars::default(), std::env::temp_dir());
        let found = entries(&shell, &[("alt-s", "snippet")]);
        let snippet = found
            .iter()
            .find(|entry| entry.detail == "Alt+S")
            .expect("Alt+S listed");
        assert_eq!(
            snippet.action,
            Action::Key {
                key: "Alt+S".to_owned(),
                host: Some("snippet")
            }
        );
        assert!(
            found
                .iter()
                .any(|entry| entry.action == Action::Line("hzksh doctor".to_owned()))
        );
        assert!(found.iter().any(|entry| entry.value == "theme dark"));
        assert!(
            found
                .iter()
                .any(|entry| entry.value.starts_with("plugin z: "))
        );
        let values: std::collections::HashSet<&str> =
            found.iter().map(|entry| entry.value.as_str()).collect();
        assert_eq!(
            values.len(),
            found.len(),
            "values are unique: the pick gives back the value"
        );
    }
}
