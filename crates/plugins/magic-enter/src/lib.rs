//! `magic-enter`: Enter on an empty line runs a command, `git status -sb`
//! inside a git repository and `ls` elsewhere.
//!
//! ```toml
//! [plugins.magic-enter]
//! git_command = "git status -sb"
//! command = "ls"
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use hzksh_api::{Hook, HookEvent, Plugin, PluginConfig, PluginError, Registry, Shell};

pub struct MagicEnter;

impl Plugin for MagicEnter {
    fn name(&self) -> &'static str {
        "magic-enter"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.hook(Run {
            git_command: config.str("git_command", "git status -sb").to_owned(),
            command: config.str("command", "ls").to_owned(),
        });
        Ok(())
    }
}

/// `dir` or one of its parents holds a `.git` (a directory, or a file for
/// worktrees and submodules).
pub fn in_git_repo(dir: &Path) -> bool {
    dir.ancestors().any(|dir| dir.join(".git").exists())
}

struct Run {
    git_command: String,
    command: String,
}

impl Run {
    fn command_for(&self, dir: &Path) -> &str {
        match in_git_repo(dir) {
            true => &self.git_command,
            false => &self.command,
        }
    }
}

impl Hook for Run {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        if !matches!(event, HookEvent::EmptyLine) {
            return Ok(());
        }
        let command = self.command_for(shell.cwd()).to_owned();
        if command.trim().is_empty() {
            return Ok(());
        }
        shell.run(&command);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_repositories_get_their_own_command() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-magic-{}", std::process::id())),
        );
        let inner = root.join("repo/src");
        std::fs::create_dir_all(&inner).unwrap();
        let run = Run {
            git_command: "git status -sb".into(),
            command: "ls".into(),
        };
        assert_eq!(run.command_for(&inner), "ls");
        std::fs::create_dir_all(root.join("repo/.git")).unwrap();
        assert_eq!(run.command_for(&inner), "git status -sb");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
