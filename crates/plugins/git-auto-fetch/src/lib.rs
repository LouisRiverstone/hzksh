//! `git_auto_fetch` (off by default): before the prompt, inside a git
//! repository whose last fetch is older than `[plugins.git_auto_fetch]
//! interval` minutes (default 10), runs `git fetch --all` in the background,
//! so ahead/behind counts stay current. The prompt never waits for it, and
//! the fetch can never ask for a password.
//!
//! `git-auto-fetch` turns it off or back on for the current repository.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use hzksh_api::{Command, Hook, HookEvent, Io, Plugin, PluginConfig, PluginError, Registry, Shell};
use hzksh_seg_common::output_within;

/// How long a fetch may take before it and what it started are killed.
const FETCH_LIMIT: Duration = Duration::from_secs(60);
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
            running: Arc::default(),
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
    /// Repositories with a fetch still going.
    running: Arc<Mutex<HashSet<PathBuf>>>,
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

    /// Fetches in a thread, unless one is already going for `git_dir`.
    fn start(&self, root: PathBuf, git_dir: PathBuf, env: Vec<(String, String)>) {
        let running = Arc::clone(&self.running);
        if !running
            .lock()
            .is_ok_and(|mut set| set.insert(git_dir.clone()))
        {
            return;
        }
        std::thread::spawn(move || {
            fetch(&root, &git_dir, &env);
            if let Ok(mut set) = running.lock() {
                set.remove(&git_dir);
            }
        });
    }
}

/// Whether a key in a repository's own config names a program to run, or
/// (in `.git/config` of an unpacked archive) could.
fn runs_a_program(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    matches!(
        key.as_str(),
        "core.sshcommand" | "core.gitproxy" | "core.askpass" | "core.alternaterefscommand"
    ) || (key.starts_with("credential.") && key.ends_with(".helper"))
        || (key.starts_with("remote.")
            && [".uploadpack", ".receivepack", ".vcs"]
                .iter()
                .any(|end| key.ends_with(end)))
}

/// `git` in `root` with the shell's environment, from an absolute `PATH`
/// entry: `./git` in the repository is not git.
fn git(root: &Path, env: &[(String, String)]) -> Option<std::process::Command> {
    let path = env.iter().find(|(name, _)| name == "PATH")?;
    let absolute: Vec<&str> = path.1.split(':').filter(|d| d.starts_with('/')).collect();
    let mut command =
        std::process::Command::new(hzksh_api::find_program(&absolute.join(":"), "git")?);
    command
        .current_dir(root)
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .env("GIT_TERMINAL_PROMPT", "0");
    Some(command)
}

/// Whether the repository may be fetched unasked: its git directory is
/// ours, git trusts it (`safe.directory`), and its own config names no
/// program.
fn trusted(root: &Path, git_dir: &Path, env: &[(String, String)]) -> bool {
    let ours = std::fs::metadata(git_dir).is_ok_and(|m| m.uid() == nix::unistd::getuid().as_raw());
    let ask = |args: &[&str]| {
        let mut command = git(root, env)?;
        output_within(command.args(args), Duration::from_secs(5)).filter(|out| out.status.success())
    };
    if !ours || ask(&["rev-parse", "--git-dir"]).is_none() {
        return false;
    }
    let Some(config) = ask(&["config", "--list", "--show-scope", "--name-only", "-z"]) else {
        return false;
    };
    let text = String::from_utf8_lossy(&config.stdout);
    let mut fields = text.split('\0');
    while let (Some(scope), Some(key)) = (fields.next(), fields.next()) {
        if matches!(scope, "local" | "worktree") && runs_a_program(key) {
            return false;
        }
    }
    true
}

/// Runs the fetch and waits for it, at most [`FETCH_LIMIT`].
fn fetch(root: &Path, git_dir: &Path, env: &[(String, String)]) {
    if !trusted(root, git_dir, env) {
        return;
    }
    let Some(mut command) = git(root, env) else {
        return;
    };
    // `-c` wins over the repository's config: no hooks, no monitor, no
    // maintenance, no `ext::` remote, and submodules (with configs of their
    // own) are left alone.
    for setting in [
        "core.hooksPath=/dev/null",
        "core.fsmonitor=false",
        "maintenance.auto=false",
        "gc.auto=0",
        "protocol.ext.allow=never",
        "protocol.file.allow=user",
    ] {
        command.args(["-c", setting]);
    }
    command.args([
        "fetch",
        "--all",
        "--quiet",
        "--no-progress",
        "--no-recurse-submodules",
    ]);
    if !env.iter().any(|(name, _)| name == "GIT_SSH_COMMAND") {
        command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    // Its own process group (Ctrl+C at the prompt does not reach it), all of
    // it killed at the deadline.
    let _ = output_within(&mut command, FETCH_LIMIT);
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
            self.start(root, git_dir, shell.env());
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

    /// A fresh directory under the temporary one, removed when dropped:
    /// also when an assertion fails halfway.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> TempDir {
            let dir =
                std::env::temp_dir().join(format!("hzksh-autofetch-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fetch_is_due_when_old_or_never_and_not_turned_off() {
        let temp = TempDir::new("due");
        let dir = temp.0.clone();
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
        // FETCH_HEAD was written after `now`, so step a bit past the interval.
        let later = now + ten + Duration::from_secs(1);
        assert!(due(&git, ten, later));
        std::fs::write(git.join(OFF_MARK), "").unwrap();
        assert!(!due(&git, ten, later));
    }

    #[test]
    fn a_git_file_points_to_the_git_directory() {
        let temp = TempDir::new("wt");
        let dir = temp.0.clone();
        std::fs::create_dir_all(dir.join("wt")).unwrap();
        std::fs::write(dir.join("wt/.git"), "gitdir: ../main/.git/worktrees/wt\n").unwrap();
        let (_, git_dir) = repository(&dir.join("wt")).unwrap();
        assert_eq!(git_dir, dir.join("wt/../main/.git/worktrees/wt"));
    }

    /// A repository whose own config would run a program on fetch.
    #[test]
    fn a_config_that_runs_programs_is_not_fetched() {
        use hzksh_api::testing::FakeShell;
        let temp = TempDir::new("evil");
        let dir = temp.0.clone();
        let git = |args: &[&str], cwd: &Path| {
            let done = std::process::Command::new("git")
                .args(args)
                .current_dir(cwd)
                .env("HOME", &dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        git(&["init", "-q", "server"], &dir);
        git(&["init", "-q", "repo"], &dir);
        let repo = dir.join("repo");
        let marker = dir.join("ran");
        let server = dir.join("server");
        git(
            &["remote", "add", "origin", server.to_str().unwrap()],
            &repo,
        );
        let evil = format!("touch {}; git-upload-pack", marker.display());
        git(&["config", "remote.origin.uploadpack", &evil], &repo);
        let path = std::env::var("PATH").unwrap();
        let home = dir.to_str().unwrap();
        let mut shell = FakeShell::new(
            &repo,
            &[
                ("PATH", &path),
                ("HOME", home),
                ("GIT_CONFIG_NOSYSTEM", "1"),
            ],
        );
        let hook = AutoFetch {
            interval: Duration::from_secs(600),
            tried: Mutex::new(HashMap::new()),
            running: Arc::default(),
        };
        hook.call(&HookEvent::Precmd, &mut shell).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        assert!(!marker.exists(), "the repository's command ran");
    }

    #[test]
    fn keys_that_name_programs() {
        for key in [
            "core.sshCommand",
            "credential.https://x.y.helper",
            "remote.origin.uploadpack",
        ] {
            assert!(runs_a_program(key), "{key}");
        }
        for key in ["remote.origin.url", "core.hooksPath", "branch.main.remote"] {
            assert!(!runs_a_program(key), "{key}");
        }
    }

    #[test]
    fn a_plain_repository_is_trusted() {
        let temp = TempDir::new("ok");
        let dir = temp.0.clone();
        let env = [
            ("PATH".to_owned(), std::env::var("PATH").unwrap()),
            ("HOME".to_owned(), dir.to_str().unwrap().to_owned()),
        ];
        let init = git(&dir, &env).unwrap().args(["init", "-q"]).status();
        assert!(init.unwrap().success());
        assert!(trusted(&dir, &dir.join(".git"), &env));
    }
}
