//! `aliases`: `als [text]` lists every alias grouped by the plugin that
//! defined it, the user's own first. With `text`, only the aliases whose
//! name or value contains it.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::collections::BTreeMap;

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

pub struct Aliases;

impl Plugin for Aliases {
    fn name(&self) -> &'static str {
        "aliases"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("als", List);
        Ok(())
    }
}

/// Group name for the aliases defined in `~/.hzkshrc` or typed.
const USER: &str = "yours";

/// `(group, [(name, value)])`, the user's group first, then plugins by name;
/// aliases sorted by name inside each group.
pub fn groups(
    aliases: Vec<(String, String)>,
    owner: impl Fn(&str) -> Option<String>,
    filter: &str,
) -> Vec<(String, Vec<(String, String)>)> {
    let filter = filter.to_lowercase();
    let mut by_owner: BTreeMap<(bool, String), Vec<(String, String)>> = BTreeMap::new();
    for (name, value) in aliases {
        let matches = filter.is_empty()
            || name.to_lowercase().contains(&filter)
            || value.to_lowercase().contains(&filter);
        if !matches {
            continue;
        }
        let key = match owner(&name) {
            Some(plugin) => (true, plugin),
            None => (false, USER.to_owned()),
        };
        by_owner.entry(key).or_default().push((name, value));
    }
    by_owner
        .into_iter()
        .map(|((_, group), mut aliases)| {
            aliases.sort();
            (group, aliases)
        })
        .collect()
}

struct List;

impl Command for List {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let filter = args[1..].join(" ");
        let groups = groups(shell.aliases(), |name| shell.alias_owner(name), &filter);
        if groups.is_empty() {
            return Ok(1);
        }
        let width = groups
            .iter()
            .flat_map(|(_, aliases)| aliases.iter().map(|(name, _)| name.chars().count()))
            .max()
            .unwrap_or(0);
        let write_error = |e: std::io::Error| PluginError::new("ALS_WRITE", e.to_string());
        for (index, (group, aliases)) in groups.iter().enumerate() {
            if index > 0 {
                writeln!(io.stdout).map_err(write_error)?;
            }
            match io.color {
                true => writeln!(io.stdout, "\x1b[1m{group}\x1b[0m"),
                false => writeln!(io.stdout, "{group}"),
            }
            .map_err(write_error)?;
            for (name, value) in aliases {
                match io.color {
                    true => writeln!(io.stdout, "  \x1b[32m{name:width$}\x1b[0m  {value}"),
                    false => writeln!(io.stdout, "  {name:width$}  {value}"),
                }
                .map_err(write_error)?;
            }
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(name: &str, value: &str) -> (String, String) {
        (name.to_owned(), value.to_owned())
    }

    #[test]
    fn groups_by_owner_with_the_users_first() {
        let aliases = vec![
            pair("gst", "git status"),
            pair("ll", "ls -l"),
            pair("dps", "docker ps"),
            pair("ga", "git add"),
        ];
        let owner = |name: &str| match name {
            "gst" | "ga" => Some("git".to_owned()),
            "dps" => Some("tool-aliases".to_owned()),
            _ => None,
        };
        let groups = groups(aliases, owner, "");
        let names: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(group, aliases)| {
                (
                    group.as_str(),
                    aliases.iter().map(|(n, _)| n.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                ("yours", vec!["ll"]),
                ("git", vec!["ga", "gst"]),
                ("tool-aliases", vec!["dps"]),
            ]
        );
    }

    #[test]
    fn filters_by_name_or_value_ignoring_case() {
        let aliases = vec![pair("gst", "git status"), pair("dps", "docker ps")];
        let groups = groups(aliases, |_| None, "STATUS");
        assert_eq!(
            groups,
            [("yours".to_owned(), vec![pair("gst", "git status")])]
        );
    }
}
