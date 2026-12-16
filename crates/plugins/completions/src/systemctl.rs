//! systemctl: subcommands, then unit names for the ones that take units
//! (`--user` units after `systemctl --user`).

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

const SUBCOMMANDS: &[(&str, &str)] = &[
    ("cat", "Show unit files"),
    ("daemon-reload", "Reload unit files"),
    ("disable", "Disable units"),
    ("edit", "Edit a unit"),
    ("enable", "Enable units"),
    ("is-active", "Check whether units are active"),
    ("is-enabled", "Check whether units are enabled"),
    ("is-failed", "Check whether units failed"),
    ("kill", "Send a signal to a unit's processes"),
    ("list-timers", "List timers"),
    ("list-unit-files", "List installed unit files"),
    ("list-units", "List loaded units"),
    ("mask", "Mask units"),
    ("reload", "Reload units"),
    ("reset-failed", "Forget failed states"),
    ("restart", "Restart units"),
    ("show", "Show unit properties"),
    ("start", "Start units"),
    ("status", "Show unit status"),
    ("stop", "Stop units"),
    ("try-restart", "Restart units that are running"),
    ("unmask", "Unmask units"),
];

/// Subcommands followed by unit names.
const TAKE_UNITS: &[&str] = &[
    "cat",
    "disable",
    "edit",
    "enable",
    "is-active",
    "is-enabled",
    "is-failed",
    "kill",
    "mask",
    "reload",
    "reset-failed",
    "restart",
    "show",
    "start",
    "status",
    "stop",
    "try-restart",
    "unmask",
];

/// The unit names in `list-unit-files`/`list-units` output (first column).
pub fn units(lines: &[String]) -> Vec<String> {
    let mut names: Vec<String> = lines
        .iter()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| name.contains('.'))
        .map(String::from)
        .collect();
    names.sort();
    names.dedup();
    names
}

pub struct Systemctl;

impl Completer for Systemctl {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current_word().starts_with('-') {
            return Ok(Vec::new());
        }
        let before = &ctx.words[1..ctx.current.min(ctx.words.len())];
        let user = before.iter().any(|w| w == "--user");
        let subcommand = before.iter().find(|w| !w.starts_with('-'));
        let Some(subcommand) = subcommand else {
            return Ok(super::described(SUBCOMMANDS));
        };
        if !TAKE_UNITS.contains(&subcommand.as_str()) {
            return Ok(Vec::new());
        }
        let scope = if user { "--user" } else { "--system" };
        let mut lines = super::lines_within(
            "systemctl",
            &[
                scope,
                "list-unit-files",
                "--no-legend",
                "--no-pager",
                "--plain",
            ],
            ctx.cwd,
            super::SLOW_TOOL,
        );
        lines.extend(super::lines_within(
            "systemctl",
            &[
                scope,
                "list-units",
                "--all",
                "--no-legend",
                "--no-pager",
                "--plain",
            ],
            ctx.cwd,
            super::SLOW_TOOL,
        ));
        Ok(units(&lines).into_iter().map(Candidate::new).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_names_from_listings() {
        let lines: Vec<String> = [
            "ssh.service enabled enabled",
            "cron.service loaded active running Regular background program",
            "ssh.service loaded active running OpenBSD Secure Shell",
            "0 unit files listed.",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(units(&lines), ["cron.service", "ssh.service"]);
    }
}
