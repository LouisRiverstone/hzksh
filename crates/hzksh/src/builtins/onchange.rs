//! `onchange [PATTERN...] -- COMMAND...`: runs the command, then again each
//! time a file it watches changes, until Ctrl+C.
//!
//! The files are compared by modification time and size every so often
//! rather than with inotify: inotify sees nothing on WSL's `/mnt/c` and
//! does not exist on macOS. The pause between looks grows with the time a
//! look takes, so a large tree costs little CPU. What git ignores, and
//! `.git`, `node_modules` and `target`, is never watched.

use std::collections::{HashMap, HashSet};
use std::io::{IsTerminal, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use nix::sys::signal::{Signal, killpg};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::{ForkResult, Pid, getpgrp, tcgetpgrp, tcsetpgrp};

use super::io_error;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const USAGE: &str = "usage: onchange [--no-clear] [PATTERN...] -- COMMAND...";
const SKIPPED: [&str; 6] = [
    ".git",
    "node_modules",
    "target",
    ".venv",
    "__pycache__",
    ".hg",
];
/// How long the files must stay unchanged before a run: an editor saving
/// several files, or a formatter rewriting one, makes one run.
const SETTLE: Duration = Duration::from_millis(200);
const SHORTEST_PAUSE: Duration = Duration::from_millis(250);
const LONGEST_PAUSE: Duration = Duration::from_secs(2);

type Snapshot = HashMap<PathBuf, (SystemTime, u64)>;

struct Watch {
    root: PathBuf,
    patterns: Vec<crate::parse::pattern::Pattern>,
    /// What git ignores under `root`: files, and folders ending in `/`.
    ignored: HashSet<String>,
}

impl Watch {
    fn new(root: &Path, patterns: &[String]) -> Watch {
        // `src/**/*.rs` also matches `src/main.rs`: `**/` may be nothing.
        let patterns = patterns
            .iter()
            .flat_map(|pattern| {
                let shorter = pattern.replace("**/", "");
                [pattern.clone(), shorter]
            })
            .map(|pattern| crate::parse::pattern::Pattern::new(&pattern))
            .collect();
        Watch {
            root: root.to_path_buf(),
            patterns,
            ignored: git_ignored(root),
        }
    }

    fn wanted(&self, relative: &str) -> bool {
        self.patterns.is_empty()
            || self
                .patterns
                .iter()
                .any(|pattern| pattern.matches(relative))
    }

    fn skipped_dir(&self, relative: &str, name: &str) -> bool {
        SKIPPED.contains(&name) || self.ignored.contains(&format!("{relative}/"))
    }

    /// Every watched file with its modification time and size.
    fn look(&self) -> Snapshot {
        let mut found = Snapshot::new();
        let mut pending = vec![self.root.clone()];
        while let Some(dir) = pending.pop() {
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in read.flatten() {
                let path = entry.path();
                let Ok(relative) = path.strip_prefix(&self.root) else {
                    continue;
                };
                let relative = relative.to_string_lossy().into_owned();
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    if !self.skipped_dir(&relative, &entry.file_name().to_string_lossy()) {
                        pending.push(path);
                    }
                    continue;
                }
                if self.ignored.contains(&relative) || !self.wanted(&relative) {
                    continue;
                }
                if let Ok(meta) = entry.metadata() {
                    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    found.insert(path, (modified, meta.len()));
                }
            }
        }
        found
    }
}

/// What git ignores under `root`, folders collapsed (`dist/`); empty
/// outside a repository or without git.
fn git_ignored(root: &Path) -> HashSet<String> {
    let output = std::process::Command::new("git")
        .args(["ls-files", "-oi", "--exclude-standard", "--directory"])
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_owned)
            .collect(),
        _ => HashSet::new(),
    }
}

/// The files that differ between two looks: changed, added or removed.
fn changes(before: &Snapshot, after: &Snapshot) -> Vec<PathBuf> {
    let mut changed: Vec<PathBuf> = after
        .iter()
        .filter(|(path, stamp)| before.get(*path) != Some(stamp))
        .map(|(path, _)| path.clone())
        .chain(
            before
                .keys()
                .filter(|path| !after.contains_key(*path))
                .cloned(),
        )
        .collect();
    changed.sort_unstable();
    changed
}

/// Of `changed`, the files git does not ignore: a new file that a build
/// writes, ignored by a rule, does not start a run.
fn not_ignored(root: &Path, changed: Vec<PathBuf>) -> Vec<PathBuf> {
    use std::process::{Command, Stdio};
    let child = Command::new("git")
        .args(["check-ignore", "--stdin"])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return changed;
    };
    if let Some(mut input) = child.stdin.take() {
        for path in &changed {
            let _ = writeln!(input, "{}", path.display());
        }
    }
    let Ok(output) = child.wait_with_output() else {
        return changed;
    };
    let ignored: HashSet<PathBuf> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| root.join(line))
        .collect();
    changed
        .into_iter()
        .filter(|path| !ignored.contains(path))
        .collect()
}

pub fn onchange(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new("ONCHANGE_USAGE", USAGE);
    let split = args.iter().position(|arg| arg == "--").ok_or_else(usage)?;
    let mut clear = true;
    let mut patterns = Vec::new();
    for arg in &args[1..split] {
        match arg.as_str() {
            "--no-clear" => clear = false,
            flag if flag.starts_with('-') => return Err(usage()),
            pattern => patterns.push(pattern.to_owned()),
        }
    }
    let command = &args[split + 1..];
    if command.is_empty() {
        return Err(usage());
    }
    let line = match command {
        [one] => one.clone(),
        many => many
            .iter()
            .map(|word| super::core::quote(word))
            .collect::<Vec<_>>()
            .join(" "),
    };
    let aliases = &shell.aliases;
    let program = crate::parse::parse(&line, &|name: &str| aliases.get(name).cloned())?;
    let watch = Watch::new(&shell.cwd, &patterns);
    jobs::clear_interrupt();
    let status =
        jobs::catching_interrupts(|| watch_and_run(shell, &watch, &program, &line, clear, io));
    jobs::clear_interrupt();
    status
}

fn watch_and_run(
    shell: &mut Shell,
    watch: &Watch,
    program: &crate::parse::ast::Program,
    line: &str,
    clear: bool,
    io: &mut StdIo,
) -> Result<i32, ShellError> {
    let colors = crate::theme::current_theme().colors(crate::error::stderr_color());
    let muted = |text: &str| colors.paint(hzksh_api::ui::Role::Muted, text);
    let mut seen = watch.look();
    let mut pause = SHORTEST_PAUSE;
    let mut changed: Vec<PathBuf> = Vec::new();
    loop {
        if clear {
            let _ = io.stderr.write_all(b"\x1b[H\x1b[2J");
        }
        let why = match changed.as_slice() {
            [] => String::new(),
            [one] => format!("  {}", relative(&watch.root, one)),
            [one, rest @ ..] => format!("  {} +{}", relative(&watch.root, one), rest.len()),
        };
        let _ = writeln!(io.stderr, "{}", muted(&format!("onchange: {line}{why}")));
        let started = Instant::now();
        // The run stays in the background, so Ctrl+C reaches the shell,
        // until it reads the terminal (or sets its modes) and stops: then
        // it gets the terminal, or it would stay stopped for good.
        let stdin = std::io::stdin();
        let at_terminal = stdin.is_terminal() && tcgetpgrp(stdin.as_fd()) == Ok(getpgrp());
        let child = start(shell, program, io)?;
        let flags = match at_terminal {
            true => WaitPidFlag::WNOHANG | WaitPidFlag::WUNTRACED,
            false => WaitPidFlag::WNOHANG,
        };
        let mut holds_terminal = false;
        let take_back = |shell: &Shell, held: bool| {
            if held {
                jobs::take_terminal_back(shell.job_control.as_ref());
            }
        };
        // Waits for the run while it still watches: a change cuts it short.
        let mut restarted = false;
        let mut queued: Option<Vec<PathBuf>> = None;
        let status = loop {
            match waitpid(child, Some(flags)) {
                Ok(WaitStatus::Exited(_, code)) => break Some(code),
                Ok(WaitStatus::Signaled(_, Signal::SIGINT, _)) if holds_terminal => {
                    jobs::note_interrupt();
                }
                Ok(WaitStatus::Signaled(_, signal, _)) => break Some(128 + signal as i32),
                Ok(WaitStatus::Stopped(_, Signal::SIGTTIN | Signal::SIGTTOU)) => {
                    holds_terminal = tcsetpgrp(stdin.as_fd(), child).is_ok();
                    let _ = killpg(child, Signal::SIGCONT);
                }
                // Ctrl+Z: the run becomes a suspended job.
                Ok(WaitStatus::Stopped(..)) if shell.job_control.is_some() => {
                    take_back(shell, holds_terminal);
                    shell.jobs.suspend(jobs::Job {
                        id: 0,
                        pgid: child,
                        procs: vec![(child, jobs::ProcState::Stopped)],
                        text: line.to_owned(),
                        nohup: false,
                        dir: shell.cwd.clone(),
                        started,
                        finished: None,
                    });
                    return Ok(jobs::STATUS_STOPPED);
                }
                // A script has no job to suspend it as.
                Ok(WaitStatus::Stopped(..)) => {
                    let _ = killpg(child, Signal::SIGCONT);
                }
                Ok(_) => {}
                Err(_) => break Some(1),
            }
            if jobs::interrupted() {
                stop(child);
                take_back(shell, holds_terminal);
                let _ = writeln!(io.stderr);
                return Ok(jobs::STATUS_INTERRUPTED);
            }
            std::thread::sleep(SHORTEST_PAUSE);
            let (now, moved) = settled(watch, &seen);
            if !moved.is_empty() {
                seen = now;
                // It may have ended meanwhile: then it ran to the end, and
                // the change starts the next run.
                match waitpid(child, Some(WaitPidFlag::WNOHANG)) {
                    Ok(WaitStatus::Exited(_, code)) => {
                        queued = Some(moved);
                        break Some(code);
                    }
                    Ok(WaitStatus::Signaled(_, signal, _)) => {
                        queued = Some(moved);
                        break Some(128 + signal as i32);
                    }
                    _ => {}
                }
                stop(child);
                changed = moved;
                restarted = true;
                break None;
            }
        };
        take_back(shell, holds_terminal);
        let took = crate::exec::jobs::elapsed(started.elapsed());
        let result = match status {
            _ if restarted => muted(&crate::i18n::tr("✗ cut short: files changed")),
            Some(0) => colors.paint(hzksh_api::ui::Role::Ok, &format!("✓ {took}")),
            Some(code) => colors.paint(
                hzksh_api::ui::Role::Error,
                &format!(
                    "✗ {}",
                    crate::i18n::tr(&format!("exit {code} after {took}"))
                ),
            ),
            None => String::new(),
        };
        let _ = writeln!(io.stderr, "\n{result}");
        if restarted {
            continue;
        }
        if let Some(moved) = queued {
            changed = moved;
            continue;
        }
        let _ = writeln!(
            io.stderr,
            "{}",
            muted(&crate::i18n::tr("waiting for changes (Ctrl+C stops)"))
        );
        io.stderr.flush().map_err(io_error)?;
        // Waits for a change.
        changed = loop {
            if jobs::interrupted() {
                return Ok(jobs::STATUS_INTERRUPTED);
            }
            std::thread::sleep(pause);
            let looked = Instant::now();
            let (now, moved) = settled(watch, &seen);
            // A look that takes long makes the next pause longer.
            pause = (looked.elapsed() * 20).clamp(SHORTEST_PAUSE, LONGEST_PAUSE);
            if !moved.is_empty() {
                seen = now;
                break moved;
            }
        };
    }
}

/// A look at the files, and once something changed, more looks until
/// they stop changing: the last look and what changed since `seen`.
fn settled(watch: &Watch, seen: &Snapshot) -> (Snapshot, Vec<PathBuf>) {
    let mut now = watch.look();
    if changes(seen, &now).is_empty() {
        return (now, Vec::new());
    }
    for _ in 0..10 {
        std::thread::sleep(SETTLE);
        let next = watch.look();
        let still = changes(&now, &next).is_empty();
        now = next;
        if still {
            break;
        }
    }
    let moved = not_ignored(&watch.root, changes(seen, &now));
    (now, moved)
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// Forks a child in a process group of its own that runs `program`.
fn start(
    shell: &mut Shell,
    program: &crate::parse::ast::Program,
    io: &mut StdIo,
) -> Result<Pid, ShellError> {
    io.stdout.flush().map_err(io_error)?;
    let failed = |error: nix::Error| ShellError::new("ONCHANGE_FAILED", error.to_string());
    // SAFETY: the child runs shell code on its own copy and exits.
    match unsafe { nix::unistd::fork() }.map_err(failed)? {
        ForkResult::Parent { child } => {
            if !shell.keep_group {
                let _ = nix::unistd::setpgid(child, child);
            }
            Ok(child)
        }
        ForkResult::Child => {
            shell.subshell += 1;
            if !shell.keep_group {
                let _ = jobs::child_setup(None, None);
            }
            shell.job_control = None;
            let status = crate::exec::run_program(shell, program, &io.streams);
            std::process::exit(status);
        }
    }
}

/// Ends a run and everything it started: TERM, then KILL if it lingers.
fn stop(child: Pid) {
    let _ = killpg(child, Signal::SIGTERM);
    // A stopped run acts on it only once it goes on.
    let _ = killpg(child, Signal::SIGCONT);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match waitpid(child, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) => std::thread::sleep(Duration::from_millis(20)),
            _ => return,
        }
    }
    let _ = killpg(child, Signal::SIGKILL);
    let _ = waitpid(child, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_follow_folders_and_changes_are_found() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-onchange-{}", std::process::id())),
        );
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        std::fs::write(root.join("src/main.rs"), "a").unwrap();
        std::fs::write(root.join("src/deep/x.rs"), "a").unwrap();
        std::fs::write(root.join("src/notes.txt"), "a").unwrap();
        std::fs::write(root.join("node_modules/y.rs"), "a").unwrap();
        let watch = Watch::new(&root, &["src/**/*.rs".to_owned()]);
        let before = watch.look();
        let mut names: Vec<String> = before.keys().map(|path| relative(&root, path)).collect();
        names.sort_unstable();
        assert_eq!(names, ["src/deep/x.rs", "src/main.rs"]);
        std::fs::write(root.join("src/main.rs"), "bigger").unwrap();
        std::fs::remove_file(root.join("src/deep/x.rs")).unwrap();
        let after = watch.look();
        let changed: Vec<String> = changes(&before, &after)
            .iter()
            .map(|path| relative(&root, path))
            .collect();
        assert_eq!(changed, ["src/deep/x.rs", "src/main.rs"]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
