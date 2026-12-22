//! `tmux` (off by default): when the shell opens in a terminal outside tmux,
//! attaches to the tmux session `[plugins.tmux] session` (default `main`),
//! creating it if needed. With `exit_with_tmux = true` (the default) the
//! shell ends when tmux does; with `false` it comes back to its prompt.
//!
//! Skipped inside tmux, inside editors' terminals and when `tmux` is not
//! installed.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::sync::atomic::{AtomicBool, Ordering};

use hzksh_api::{Hook, HookEvent, Plugin, PluginConfig, PluginError, Registry, Shell};

pub struct Tmux;

impl Plugin for Tmux {
    fn name(&self) -> &'static str {
        "tmux"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.hook(Attach {
            session: config.str("session", "main").to_owned(),
            exit_with_tmux: config.bool("exit_with_tmux", true),
            done: AtomicBool::new(false),
        });
        Ok(())
    }
}

struct Attach {
    session: String,
    exit_with_tmux: bool,
    done: AtomicBool,
}

/// Variables that say the shell already runs inside tmux or inside an
/// editor's terminal.
const SKIP_INSIDE: [&str; 5] = ["TMUX", "INSIDE_EMACS", "VIM", "NVIM", "VSCODE_INJECTION"];

/// Whether to attach in a shell with these variables.
pub fn wanted(var: &dyn Fn(&str) -> Option<String>) -> bool {
    let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
    !SKIP_INSIDE.iter().any(|name| set(name))
        && var("TERM_PROGRAM").as_deref() != Some("vscode")
        && var("TERM").as_deref() != Some("dumb")
}

/// The line that attaches to `session`, creating it when there is none.
pub fn command(session: &str, exit_with_tmux: bool) -> String {
    let quoted = format!("'{}'", session.replace('\'', r"'\''"));
    let run = format!("tmux new-session -A -s {quoted}");
    match exit_with_tmux {
        true => format!("exec {run}"),
        false => run,
    }
}

impl Hook for Attach {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        // The first prompt: the shell is interactive and its rc files ran.
        if !matches!(event, HookEvent::Precmd) || self.done.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        let installed = shell
            .var("PATH")
            .and_then(|path| hzksh_api::find_program(&path, "tmux"))
            .is_some();
        if installed && wanted(&|name| shell.var(name)) {
            shell.run(&command(&self.session, self.exit_with_tmux));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipped_inside_tmux_and_editors() {
        let with = |vars: &'static [(&'static str, &'static str)]| {
            wanted(&move |name| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            })
        };
        assert!(with(&[("TERM", "xterm-256color")]));
        assert!(!with(&[("TMUX", "/tmp/tmux-1000/default,1,0")]));
        assert!(!with(&[("TERM_PROGRAM", "vscode")]));
        assert!(!with(&[("NVIM", "/run/nvim.sock")]));
        assert!(!with(&[("TERM", "dumb")]));
    }

    #[test]
    fn the_session_name_is_quoted() {
        assert_eq!(command("main", true), "exec tmux new-session -A -s 'main'");
        assert_eq!(command("it's", false), r"tmux new-session -A -s 'it'\''s'");
    }
}
