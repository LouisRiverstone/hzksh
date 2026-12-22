//! `git_auto_fetch` (off by default): before the prompt, inside a git
//! repository whose last fetch is older than `[plugins.git_auto_fetch]
//! interval` minutes (default 10), runs `git fetch --all` in the background,
//! so ahead/behind counts stay current. The prompt never waits for it, and
//! the fetch can never ask for a password.
//!
//! `git-auto-fetch` turns it off or back on for the current repository.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use hzksh_api::{Command, Hook, HookEvent, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

/// In the git directory, it turns fetching off for that repository.
const OFF_MARK: &str = "NO_AUTO_FETCH";

pub struct GitAutoFetch;

impl Plugin for GitAutoFetch {
    fn name(&self) -> &'static str {
        "git_auto_fetch"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let minutes = u64::try_from(config.int("interval", 10))
            .unwrap_or(10)
            .max(1);
        registry.hook(AutoFetch {
            interval: Duration::from_secs(minutes * 60),
            tried: Mutex::new(HashMap::new()),
        });
        registry.command("git-auto-fetch", Toggle);
        Ok(())
    }
}

/// The work tree and git directory `dir` is in: `.git` as a directory, or
/// as a file pointing to one (worktrees, submodules).
pub fn repository(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let root = dir.ancestors().find(|dir| dir.join(".git").exists())?;
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some((root.to_owned(), dot_git));
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let target = text.trim().strip_prefix("gitdir:")?.trim();
    Some((root.to_owned(), root.join(target)))
}

/// Whether `git_dir` should be fetched now: not turned off, and its last
/// fetch (`FETCH_HEAD`) older than `interval` or never done.
pub fn due(git_dir: &Path, interval: Duration, now: SystemTime) -> bool {
    if git_dir.join(OFF_MARK).exists() {
        return false;
    }
    let fetched = std::fs::metadata(git_dir.join("FETCH_HEAD")).and_then(|meta| meta.modified());
    match fetched {
        Ok(when) => now.duration_since(when).is_ok_and(|age| age >= interval),
        Err(_) => true,
    }
}

struct AutoFetch {
    interval: Duration,
    /// When each repository was last fetched from here, so a fetch that
    /// fails (offline, no remote) is not retried at every prompt.
    tried: Mutex<HashMap<PathBuf, Instant>>,
}

impl AutoFetch {
    fn should_try(&self, git_dir: &Path) -> bool {
        let Ok(mut tried) = self.tried.lock() else {
            return false;
        };
        let now = Instant::now();
        if tried
            .get(git_dir)
            .is_some_and(|when| now.duration_since(*when) < self.interval)
        {
            return false;
        }
        tried.insert(git_dir.to_owned(), now);
        true
    }
}

fn fetch(root: &Path, shell: &dyn Shell) {
    let mut command = std::process::Command::new("git");
    command
        .args(["fetch", "--all", "--quiet", "--no-progress"])
        .current_dir(root)
        .env_clear()
        .envs(shell.env())
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group: Ctrl+C at the prompt does not reach it.
        .process_group(0);
    if shell.var("GIT_SSH_COMMAND").is_none() {
        command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

impl Hook for AutoFetch {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        if !matches!(event, HookEvent::Precmd) {
            return Ok(());
        }
        let Some((root, git_dir)) = repository(shell.cwd()) else {
            return Ok(());
        };
        if due(&git_dir, self.interval, SystemTime::now()) && self.should_try(&git_dir) {
            fetch(&root, shell);
        }
        Ok(())
    }
}

struct Toggle;

impl Command for Toggle {
    fn run(
        &self,
        _: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let Some((_, git_dir)) = repository(shell.cwd()) else {
            writeln!(io.stderr, "git-auto-fetch: not in a git repository")?;
            return Ok(1);
        };
        let mark = git_dir.join(OFF_MARK);
        if mark.exists() {
            std::fs::remove_file(&mark)?;
            writeln!(io.stdout, "git-auto-fetch: on in this repository")?;
            return Ok(0);
        }
        std::fs::write(&mark, "")?;
        writeln!(io.stdout, "git-auto-fetch: off in this repository")?;
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_is_due_when_old_or_never_and_not_turned_off() {
        let dir = std::env::temp_dir().join(format!("hzksh-autofetch-{}", std::process::id()));
        let git = dir.join("repo/.git");
        std::fs::create_dir_all(git.join("refs")).unwrap();
        std::fs::create_dir_all(dir.join("repo/src")).unwrap();
        let (root, found) = repository(&dir.join("repo/src")).unwrap();
        assert_eq!((root, found), (dir.join("repo"), git.clone()));
        let ten = Duration::from_secs(600);
        let now = SystemTime::now();
        assert!(due(&git, ten, now));
        std::fs::write(git.join("FETCH_HEAD"), "").unwrap();
        assert!(!due(&git, ten, now));
        assert!(due(&git, ten, now + ten));
        std::fs::write(git.join(OFF_MARK), "").unwrap();
        assert!(!due(&git, ten, now + ten));
    }

    #[test]
    fn a_git_file_points_to_the_git_directory() {
        let dir = std::env::temp_dir().join(format!("hzksh-autofetch-wt-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("wt")).unwrap();
        std::fs::write(dir.join("wt/.git"), "gitdir: ../main/.git/worktrees/wt\n").unwrap();
        let (_, git_dir) = repository(&dir.join("wt")).unwrap();
        assert_eq!(git_dir, dir.join("wt/../main/.git/worktrees/wt"));
    }
}
