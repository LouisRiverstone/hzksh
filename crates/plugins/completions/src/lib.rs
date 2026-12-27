//! Argument completion: git, docker, the JavaScript package managers (npm,
//! bun, pnpm, yarn), cargo, make, task, just, ssh/scp/rsync hosts and remote paths, kill, systemctl,
//! kubectl, gh, helm, apt/dnf/pacman/apk, rustup and terraform. Any other
//! command uses the completion script its package installed for bash, or
//! else the options and subcommands of its man page or `--help`. An empty
//! answer lets the shell complete paths.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod bash;
mod cargo;
mod docker;
mod git;
pub mod help;
mod journalctl;
mod kubectl;
pub mod make;
pub mod node;
mod process;
pub mod ssh;
mod systemctl;
pub mod tasks;
mod tools;

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use hzksh_api::{ANY_COMMAND, Candidate, Plugin, PluginConfig, PluginError, Registry};

/// How long a tool asked for names (systemctl, kubectl) may take.
const SLOW_TOOL: Duration = Duration::from_secs(3);

pub struct Completions;

impl Plugin for Completions {
    fn name(&self) -> &'static str {
        "completions"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.completer("git", git::Git);
        for program in docker::PROGRAMS {
            registry.completer(program, docker::Docker::new(program));
        }
        for runner in node::RUNNERS {
            registry.completer(runner, node::Runner);
        }
        registry.completer("journalctl", journalctl::Journalctl::default());
        for manager in node::MANAGERS {
            registry.completer(manager, node::PackageManager(manager));
        }
        registry.completer("cargo", cargo::Cargo);
        registry.completer("make", make::Make);
        registry.completer("task", tasks::Task);
        registry.completer("just", tasks::Just);
        for command in ssh::COMMANDS {
            registry.completer(command, ssh::Ssh(command));
        }
        registry.completer("kill", process::Kill);
        registry.completer("pkill", process::ByName);
        registry.completer("killall", process::ByName);
        registry.completer("systemctl", systemctl::Systemctl);
        registry.completer("kubectl", kubectl::Kubectl);
        registry.completer("gh", tools::Cobra("gh"));
        registry.completer("helm", tools::Cobra("helm"));
        registry.completer("apt", tools::Apt);
        registry.completer("apt-get", tools::Apt);
        registry.completer("dnf", tools::Dnf);
        registry.completer("pacman", tools::Pacman);
        registry.completer("apk", tools::Apk);
        registry.completer("rustup", tools::Rustup);
        registry.completer("terraform", tools::Terraform);
        registry.completer(ANY_COMMAND, Installed::default());
        Ok(())
    }
}

/// Commands without a completer of their own: their bash completion
/// script when the package installed one, else their help.
#[derive(Default)]
struct Installed {
    scripts: bash::Scripts,
    help: help::Help,
}

impl hzksh_api::Completer for Installed {
    fn complete(&self, ctx: &hzksh_api::CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let mut found = self.scripts.complete(ctx);
        if found.is_empty() {
            return self.help.complete(ctx);
        }
        // A script splits `--color=` at the `=` and answers `always`: the
        // word Tab replaces is the whole `--color=always`.
        if let Some((option, _)) = ctx
            .current_word()
            .split_once('=')
            .filter(|(option, _)| option.starts_with('-'))
        {
            for candidate in &mut found {
                if !candidate.value.starts_with(&format!("{option}=")) {
                    candidate.value = format!("{option}={}", candidate.value);
                }
            }
        }
        // Scripts give `-c -t -x` bare: the same index `explain` reads
        // says what each one does.
        let bare = found
            .iter()
            .any(|candidate| candidate.description.is_none());
        let options = ctx.current_word().starts_with('-');
        if bare
            && options
            && let Some(name) = ctx.words.first()
            && let Some(parsed) = help::options_of(name, ctx.cwd)
        {
            for candidate in found
                .iter_mut()
                .filter(|candidate| candidate.description.is_none())
            {
                candidate.description = parsed
                    .options
                    .iter()
                    .find(|option| option.value == candidate.value)
                    .and_then(|option| option.description.clone());
            }
        }
        Ok(found)
    }
}

fn described(list: &[(&str, &str)]) -> Vec<Candidate> {
    list.iter()
        .map(|(name, about)| Candidate::described(*name, *about))
        .collect()
}

/// Output lines of a command run in `cwd`, or nothing if it fails.
fn lines_of(program: &str, args: &[&str], cwd: &Path) -> Vec<String> {
    lines_within(program, args, cwd, SLOW_TOOL)
}

/// How long the pipes may stay open once the program ended.
const STRAGGLERS: Duration = Duration::from_millis(200);

/// Runs `program` in its own process group, killed after `timeout`.
/// Returns whether it succeeded, its stdout and its stderr.
fn run_within(
    program: &str,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> (bool, String, String) {
    let child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn();
    let Ok(mut child) = child else {
        return (false, String::new(), String::new());
    };
    let Ok(group) = i32::try_from(child.id()).map(Pid::from_raw) else {
        return (false, String::new(), String::new());
    };
    // Read on threads: a full pipe would otherwise stall the program.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
        });
        receiver
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                // The whole group: a grandchild would keep the pipes open.
                let _ = killpg(group, Signal::SIGKILL);
                let _ = child.wait();
                break None;
            }
        }
    };
    // Once it ended, whatever still holds a pipe is killed too.
    let read = |pipe: mpsc::Receiver<String>| {
        pipe.recv_timeout(STRAGGLERS)
            .or_else(|_| {
                let _ = killpg(group, Signal::SIGKILL);
                pipe.recv_timeout(STRAGGLERS)
            })
            .unwrap_or_default()
    };
    let out = read(stdout);
    let err = read(stderr);
    (status.is_some_and(|s| s.success()), out, err)
}

/// How long a list asked to a program is reused: Tab again is instant.
const FRESH: Duration = Duration::from_secs(10);
/// Lists kept at once; the oldest goes first.
const CACHED: usize = 64;

type Key = (String, Vec<String>, PathBuf);

static LISTS: Mutex<Vec<(Key, Instant, Vec<String>)>> = Mutex::new(Vec::new());

/// Trimmed, non-empty output lines of a successful run, reused for [`FRESH`].
fn lines_within(program: &str, args: &[&str], cwd: &Path, timeout: Duration) -> Vec<String> {
    let key: Key = (
        program.to_owned(),
        args.iter().map(|arg| (*arg).to_owned()).collect(),
        cwd.to_path_buf(),
    );
    if let Ok(lists) = LISTS.lock()
        && let Some((_, _, lines)) = lists
            .iter()
            .find(|(k, at, _)| *k == key && at.elapsed() < FRESH)
    {
        return lines.clone();
    }
    let lines = lines_now(program, args, cwd, timeout);
    // A failure is asked again: the daemon may have just started.
    if !lines.is_empty()
        && let Ok(mut lists) = LISTS.lock()
    {
        remember(&mut lists, key, lines.clone());
    }
    lines
}

fn remember(lists: &mut Vec<(Key, Instant, Vec<String>)>, key: Key, lines: Vec<String>) {
    lists.retain(|(k, at, _)| *k != key && at.elapsed() < FRESH);
    if lists.len() >= CACHED {
        lists.remove(0);
    }
    lists.push((key, Instant::now(), lines));
}

fn lines_now(program: &str, args: &[&str], cwd: &Path, timeout: Duration) -> Vec<String> {
    let (ok, out, _) = run_within(program, args, cwd, timeout);
    if !ok {
        return Vec::new();
    }
    out.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// What a program printed, success or not: its stdout, or its stderr when
/// stdout is empty (some print their help there).
fn output_within(program: &str, args: &[&str], cwd: &Path, timeout: Duration) -> String {
    let (_, out, err) = run_within(program, args, cwd, timeout);
    match out.trim().is_empty() {
        true => err,
        false => out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_reused_for_a_while() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-lists-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        // Counts its runs in `runs`, prints the count.
        let script = ["-c", "echo x >> runs; wc -l < runs"];
        let first = lines_within("sh", &script, &dir, SLOW_TOOL);
        assert_eq!(lines_within("sh", &script, &dir, SLOW_TOOL), first);
        assert_eq!(std::fs::read_to_string(dir.join("runs")).unwrap(), "x\n");

        let mut lists = Vec::new();
        for n in 0..CACHED + 5 {
            let key = (n.to_string(), Vec::new(), PathBuf::new());
            remember(&mut lists, key, vec!["a".to_owned()]);
        }
        assert_eq!(lists.len(), CACHED);
        assert_eq!(lists[0].0.0, "5", "the oldest went first");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn slow_programs_are_cut_off() {
        let started = Instant::now();
        let lines = lines_within("sleep", &["10"], Path::new("/"), Duration::from_millis(200));
        assert!(lines.is_empty());
        assert!(started.elapsed() < Duration::from_secs(2));
        let lines = lines_within("printf", &["a\\n\\nb\\n"], Path::new("/"), SLOW_TOOL);
        assert_eq!(lines, ["a", "b"]);
        // A grandchild holding the pipes does not hang either path.
        let started = Instant::now();
        let script = ["-c", "sleep 20 & wait"];
        assert!(lines_within("sh", &script, Path::new("/"), Duration::from_millis(200)).is_empty());
        let lines = lines_within(
            "sh",
            &["-c", "sleep 20 & echo a"],
            Path::new("/"),
            SLOW_TOOL,
        );
        assert_eq!(lines, ["a"]);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
