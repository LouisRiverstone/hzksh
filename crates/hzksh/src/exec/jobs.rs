//! Job control: process groups, terminal ownership, `&`, Ctrl+Z, `fg`/`bg`.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};

use nix::errno::Errno;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use nix::sys::signal::{
    SaFlags, SigAction, SigHandler, SigSet, SigmaskHow, Signal, killpg, sigaction, signal,
};
use nix::sys::termios::{SetArg, Termios, tcgetattr, tcsetattr};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::{Pid, getpgrp, getpid, setpgid, tcsetpgrp};

use crate::ShellError;

pub const JOB_NOT_FOUND: &str = "JOB_NOT_FOUND";
const JOB_CONTROL_FAILED: &str = "JOB_CONTROL_FAILED";

/// Signals a shell ignores and its children must get back as default.
const JOB_SIGNALS: [Signal; 5] = [
    Signal::SIGINT,
    Signal::SIGQUIT,
    Signal::SIGTSTP,
    Signal::SIGTTIN,
    Signal::SIGTTOU,
];

/// Set by Ctrl+C while the shell itself runs code (a loop, a function),
/// or when a foreground command died of it: what is left of the command
/// line is abandoned.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// A foreground command died of Ctrl+C: the command line stops there.
pub fn note_interrupt() {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

pub fn clear_interrupt() {
    INTERRUPTED.store(false, Ordering::Relaxed);
}

/// Status of a command line cut short by Ctrl+C (128 + SIGINT).
pub const STATUS_INTERRUPTED: i32 = 128 + Signal::SIGINT as i32;

extern "C" fn on_interrupt(_: nix::libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

/// Runs `body` with Ctrl+C only noted (see [`interrupted`]), as an
/// interactive shell always has it, and puts back what was there: a
/// builtin that waits in a loop (`onchange`) can then stop cleanly in a
/// script too.
pub fn catching_interrupts<T>(body: impl FnOnce() -> T) -> T {
    let action = SigAction::new(
        SigHandler::Handler(on_interrupt),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    // SAFETY: the handler only stores to an atomic.
    let before = unsafe { sigaction(Signal::SIGINT, &action) }.ok();
    let result = body();
    if let Some(before) = before {
        // SAFETY: puts back the disposition read above.
        let _ = unsafe { sigaction(Signal::SIGINT, &before) };
    }
    result
}

/// Runs `body` with Ctrl+C noted and breaking off a read that waits (no
/// `SA_RESTART`): a question waiting for its answer gives up at once
/// instead of after Enter.
pub fn interrupting_reads<T>(body: impl FnOnce() -> T) -> T {
    let action = SigAction::new(
        SigHandler::Handler(on_interrupt),
        SaFlags::empty(),
        SigSet::empty(),
    );
    // SAFETY: the handler only stores to an atomic.
    let before = unsafe { sigaction(Signal::SIGINT, &action) }.ok();
    let result = body();
    if let Some(before) = before {
        // SAFETY: puts back the disposition read above.
        let _ = unsafe { sigaction(Signal::SIGINT, &before) };
    }
    result
}

/// Exit status reported for a job stopped by Ctrl+Z (128 + SIGTSTP).
pub const STATUS_STOPPED: i32 = 128 + Signal::SIGTSTP as i32;

/// Terminal state of an interactive shell with job control enabled.
pub struct JobControl {
    pub shell_pgid: Pid,
    termios: Option<Termios>,
    /// The controlling terminal, kept apart from fd 0 (which a child may
    /// have replaced with a pipe by the time it claims the terminal).
    terminal: OwnedFd,
}

impl JobControl {
    /// Puts the shell in its own process group in the foreground of the
    /// terminal and ignores job-control signals.
    pub fn enable() -> Result<Self, ShellError> {
        for sig in JOB_SIGNALS {
            // SAFETY: installing SIG_IGN has no handler code to run.
            unsafe { signal(sig, SigHandler::SigIgn) }.map_err(job_error)?;
        }
        // Ctrl+C only reaches the shell while it runs code itself: the
        // handler just records it. SA_RESTART keeps waitpid and reads going.
        let action = SigAction::new(
            SigHandler::Handler(on_interrupt),
            SaFlags::SA_RESTART,
            SigSet::empty(),
        );
        // SAFETY: the handler only stores to an atomic.
        unsafe { sigaction(Signal::SIGINT, &action) }.map_err(job_error)?;
        let hangup = SigAction::new(
            SigHandler::Handler(on_hangup),
            SaFlags::empty(),
            SigSet::empty(),
        );
        // SAFETY: the handler only makes async-signal-safe calls.
        unsafe { sigaction(Signal::SIGHUP, &hangup) }.map_err(job_error)?;
        let pid = getpid();
        // EPERM when the shell already leads its session: nothing to change.
        let _ = setpgid(pid, pid);
        let shell_pgid = getpgrp();
        // Duplicated with close-on-exec: children never inherit it.
        let terminal = io::stdin()
            .as_fd()
            .try_clone_to_owned()
            .map_err(|error| ShellError::new(JOB_CONTROL_FAILED, error.to_string()))?;
        hold_ttou(|| tcsetpgrp(terminal.as_fd(), shell_pgid)).map_err(job_error)?;
        Ok(Self {
            shell_pgid,
            termios: tcgetattr(terminal.as_fd()).ok(),
            terminal,
        })
    }

    /// Takes the terminal back after a foreground job and restores the
    /// shell's terminal modes (a stopped editor may have left raw mode on).
    pub fn reclaim_terminal(&self) {
        let _ = hold_ttou(|| tcsetpgrp(self.terminal.as_fd(), self.shell_pgid));
        if let Some(termios) = &self.termios {
            let _ = tcsetattr(self.terminal.as_fd(), SetArg::TCSADRAIN, termios);
        }
    }

    pub fn give_terminal(&self, pgid: Pid) {
        let _ = hold_ttou(|| tcsetpgrp(self.terminal.as_fd(), pgid));
    }

    /// Raw terminal fd for [`child_setup`]; valid in a forked child until
    /// exec closes it.
    pub fn terminal_fd(&self) -> RawFd {
        self.terminal.as_raw_fd()
    }
}

fn job_error(errno: Errno) -> ShellError {
    ShellError::new(JOB_CONTROL_FAILED, errno.desc())
}

/// Runs in the child between fork and exec: joins the job's process group,
/// takes the terminal when in the foreground and restores default signals.
/// Only async-signal-safe calls are made here.
pub fn child_setup(pgid: Option<Pid>, terminal: Option<RawFd>) -> io::Result<()> {
    let own = getpid();
    let group = pgid.unwrap_or(own);
    setpgid(own, group)?;
    if let Some(fd) = terminal {
        // SAFETY: `fd` is the shell's terminal dup, open in this child until
        // exec. The parent also hands the terminal over, so a failure here
        // only loses the race, not the terminal.
        let _ = tcsetpgrp(unsafe { BorrowedFd::borrow_raw(fd) }, group);
    }
    reset_signals();
    Ok(())
}

/// Signals the user ignores with `trap ''`, one bit per signal number.
static IGNORED: AtomicU64 = AtomicU64::new(0);

/// Records whether `trap ''` ignores `sig`; returns what was recorded.
pub fn set_ignored(sig: Signal, ignored: bool) -> bool {
    let bit = 1u64 << (sig as u32);
    let before = match ignored {
        true => IGNORED.fetch_or(bit, Ordering::Relaxed),
        false => IGNORED.fetch_and(!bit, Ordering::Relaxed),
    };
    before & bit != 0
}

/// Restores default dispositions for the job-control signals. One the
/// user ignores with `trap ''` stays ignored in the child, as POSIX says.
pub fn reset_signals() {
    let ignored = IGNORED.load(Ordering::Relaxed);
    for sig in JOB_SIGNALS.into_iter().chain([Signal::SIGHUP]) {
        let handler = match ignored & (1 << (sig as u32)) {
            0 => SigHandler::SigDfl,
            _ => SigHandler::SigIgn,
        };
        // SAFETY: SIG_DFL and SIG_IGN run no handler code.
        let _ = unsafe { signal(sig, handler) };
    }
    if pipe_ignored() {
        default_pipe();
    }
}

/// Whether `trap ''` ignores `SIGPIPE`.
pub fn pipe_ignored() -> bool {
    IGNORED.load(Ordering::Relaxed) & (1 << (Signal::SIGPIPE as u32)) != 0
}

/// Gives `SIGPIPE` its default, so a reader that stops early ends the
/// writer; with `trap '' PIPE` it stays ignored and the writer gets
/// `EPIPE` instead. A program needs this too: the runtime gives every
/// child the default before it starts.
pub fn default_pipe() {
    let handler = match pipe_ignored() {
        true => SigHandler::SigIgn,
        false => SigHandler::SigDfl,
    };
    // SAFETY: SIG_DFL and SIG_IGN run no handler code.
    let _ = unsafe { signal(Signal::SIGPIPE, handler) };
}

/// Runs `change` (a `tcsetpgrp`) with `SIGTTOU` held off: from a group
/// that is not in the foreground the call would stop the shell, or with
/// `trap ... TTOU` run the trap and try again forever.
fn hold_ttou<T>(change: impl FnOnce() -> T) -> T {
    let mut block = SigSet::empty();
    block.add(Signal::SIGTTOU);
    let before = block.thread_swap_mask(SigmaskHow::SIG_BLOCK).ok();
    let result = change();
    if let Some(before) = before {
        let _ = before.thread_set_mask();
    }
    result
}

/// Takes the terminal back for the shell's own group, with or without job
/// control. `SIGTTOU` is held off: a script does not ignore it.
pub fn take_terminal_back(control: Option<&JobControl>) {
    if let Some(control) = control {
        control.reclaim_terminal();
        return;
    }
    let _ = hold_ttou(|| tcsetpgrp(io::stdin().as_fd(), getpgrp()));
}

/// Reaps the processes of a job the table forgets (`disown`, a failed
/// `fg`), each on a small thread waiting for it: a script that never
/// looks at the table again would otherwise keep them as zombies.
pub fn reap_later(job: &Job) {
    for (pid, state) in &job.procs {
        if matches!(state, ProcState::Exited(_)) {
            continue;
        }
        let pid = *pid;
        let _ = std::thread::Builder::new()
            .name("reap".to_owned())
            .stack_size(64 * 1024)
            .spawn(move || while waitpid(pid, None) == Err(Errno::EINTR) {});
    }
}

/// Runs a program as a foreground job: in its own process group, with the
/// terminal, so Ctrl+Z leaves it in the job table. `None` when it stopped,
/// else its status. Without job control it is only waited for.
pub fn run_foreground(
    shell: &mut crate::shell::Shell,
    mut command: std::process::Command,
    text: &str,
) -> io::Result<Option<i32>> {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let Some(control) = &shell.job_control else {
        // SAFETY: reset_signals only changes signal dispositions.
        unsafe {
            command.pre_exec(|| {
                reset_signals();
                Ok(())
            })
        };
        let status = command.status()?;
        return Ok(Some(
            status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        ));
    };
    let terminal = Some(control.terminal_fd());
    // SAFETY: child_setup only makes async-signal-safe calls.
    unsafe { command.pre_exec(move || child_setup(None, terminal)) };
    let child = command
        .spawn()
        .inspect_err(|_| control.reclaim_terminal())?;
    let pid = Pid::from_raw(i32::try_from(child.id()).map_err(io::Error::other)?);
    let _ = setpgid(pid, pid);
    control.give_terminal(pid);
    let mut job = Job {
        id: 0,
        pgid: pid,
        procs: vec![(pid, ProcState::Running)],
        text: text.to_owned(),
        nohup: false,
        dir: shell.cwd.clone(),
        started: std::time::Instant::now(),
        finished: None,
    };
    wait_job(&mut job);
    control.reclaim_terminal();
    if !job.is_stopped() {
        return Ok(Some(job.status()));
    }
    shell.jobs.suspend(job);
    hint_once(shell);
    Ok(None)
}

/// Process groups to hang up when the terminal goes away: the jobs not
/// marked `disown -h`, copied here because a signal handler cannot read the
/// job table. 0 is an empty slot.
static HANGUP_GROUPS: [std::sync::atomic::AtomicI32; 64] =
    [const { std::sync::atomic::AtomicI32::new(0) }; 64];

/// Children outside the job table to hang up too (completion functions,
/// tunnels): apart from [`HANGUP_GROUPS`], which [`publish`] rewrites whole.
static EXTRA_HANGUP_GROUPS: [std::sync::atomic::AtomicI32; 32] =
    [const { std::sync::atomic::AtomicI32::new(0) }; 32];

/// Also hangs up `group`, a child outside the job table, until the returned
/// value drops.
pub fn also_hang_up(group: Pid) -> HangUpToo {
    use std::sync::atomic::Ordering::Relaxed;
    let slot = EXTRA_HANGUP_GROUPS.iter().find(|slot| {
        slot.compare_exchange(0, group.as_raw(), Relaxed, Relaxed)
            .is_ok()
    });
    HangUpToo(slot)
}

pub struct HangUpToo(Option<&'static std::sync::atomic::AtomicI32>);

impl Drop for HangUpToo {
    fn drop(&mut self) {
        if let Some(slot) = self.0 {
            slot.store(0, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Copies the table's process groups for the hangup handler.
pub fn publish(table: &JobTable) {
    let mut groups = table
        .jobs
        .iter()
        .filter(|job| !job.nohup && !job.is_done())
        .map(|job| job.pgid.as_raw());
    for slot in &HANGUP_GROUPS {
        slot.store(
            groups.next().unwrap_or(0),
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

/// `SIGHUP` on the interactive shell: its terminal is gone. Every job gets
/// `SIGHUP` (and `SIGCONT`, so a stopped one acts on it), then the shell
/// ends the way the signal would end it. Only async-signal-safe calls.
extern "C" fn on_hangup(_: nix::libc::c_int) {
    for slot in HANGUP_GROUPS.iter().chain(&EXTRA_HANGUP_GROUPS) {
        let group = slot.load(std::sync::atomic::Ordering::Relaxed);
        if group > 0 {
            // SAFETY: kill, signal and raise are async-signal-safe.
            unsafe {
                nix::libc::kill(-group, nix::libc::SIGHUP);
                nix::libc::kill(-group, nix::libc::SIGCONT);
            }
        }
    }
    // SAFETY: as above; the default action ends the shell.
    unsafe {
        nix::libc::signal(nix::libc::SIGHUP, nix::libc::SIG_DFL);
        nix::libc::raise(nix::libc::SIGHUP);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcState {
    Running,
    Stopped,
    Exited(i32),
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: usize,
    pub pgid: Pid,
    pub procs: Vec<(Pid, ProcState)>,
    pub text: String,
    /// `disown -h`: not hung up when the terminal goes away.
    pub nohup: bool,
    /// The folder it started in.
    pub dir: std::path::PathBuf,
    pub started: std::time::Instant,
    /// When the shell saw it end.
    pub finished: Option<std::time::Instant>,
}

impl Job {
    pub fn is_done(&self) -> bool {
        self.procs
            .iter()
            .all(|(_, state)| matches!(state, ProcState::Exited(_)))
    }

    pub fn is_stopped(&self) -> bool {
        !self.is_done()
            && self
                .procs
                .iter()
                .all(|(_, state)| !matches!(state, ProcState::Running))
    }

    /// Status of the last process of the pipeline.
    pub fn status(&self) -> i32 {
        match self.procs.last() {
            Some((_, ProcState::Exited(code))) => *code,
            Some((_, ProcState::Stopped)) => STATUS_STOPPED,
            _ => 0,
        }
    }

    fn update(&mut self, pid: Pid, state: ProcState) -> bool {
        let Some(entry) = self.procs.iter_mut().find(|(p, _)| *p == pid) else {
            return false;
        };
        entry.1 = state;
        true
    }

    pub fn mark_running(&mut self) {
        for (_, state) in &mut self.procs {
            if *state == ProcState::Stopped {
                *state = ProcState::Running;
            }
        }
    }

    pub fn describe(&self) -> &'static str {
        if self.is_done() {
            return "done";
        }
        if self.is_stopped() {
            return "suspended";
        }
        "running"
    }
}

fn wait_state(status: WaitStatus) -> Option<(Pid, ProcState)> {
    match status {
        WaitStatus::Exited(pid, code) => Some((pid, ProcState::Exited(code))),
        WaitStatus::Signaled(pid, sig, _) => Some((pid, ProcState::Exited(128 + sig as i32))),
        WaitStatus::Stopped(pid, _) => Some((pid, ProcState::Stopped)),
        WaitStatus::Continued(pid) => Some((pid, ProcState::Running)),
        _ => None,
    }
}

#[derive(Debug, Default)]
pub struct JobTable {
    pub jobs: Vec<Job>,
}

impl JobTable {
    pub fn add(&mut self, pgid: Pid, procs: Vec<Pid>, text: String) -> usize {
        let id = self.jobs.iter().map(|job| job.id).max().unwrap_or(0) + 1;
        let procs = procs
            .into_iter()
            .map(|pid| (pid, ProcState::Running))
            .collect();
        self.jobs.push(Job {
            id,
            pgid,
            procs,
            text,
            nohup: false,
            dir: std::env::current_dir().unwrap_or_default(),
            started: std::time::Instant::now(),
            finished: None,
        });
        publish(self);
        id
    }

    #[cfg(test)]
    fn record(&mut self, pid: Pid, state: ProcState) {
        for job in &mut self.jobs {
            if job.update(pid, state) {
                return;
            }
        }
    }

    /// Takes the job at `index` out of the table.
    pub fn remove(&mut self, index: usize) -> Job {
        let job = self.jobs.remove(index);
        publish(self);
        job
    }

    /// Adds a foreground job that Ctrl+Z stopped and says so.
    pub fn suspend(&mut self, job: Job) {
        let id = self.add(job.pgid, Vec::new(), job.text.clone());
        if let Some(added) = self.jobs.last_mut() {
            added.procs = job.procs;
            added.started = job.started;
        }
        publish(self);
        eprintln!("\n[{id}]  suspended  {}", job.text);
    }

    /// Collects state changes of this table's jobs without blocking. Waits
    /// per process group, so children owned by others are never reaped.
    pub fn poll(&mut self) {
        let flags = WaitPidFlag::WNOHANG | WaitPidFlag::WUNTRACED | WaitPidFlag::WCONTINUED;
        let mut ended = false;
        for job in &mut self.jobs {
            let group = Pid::from_raw(-job.pgid.as_raw());
            while !job.is_done() {
                let status = match waitpid(group, Some(flags)) {
                    Ok(status) => status,
                    Err(Errno::ECHILD) => {
                        // A member that left the group (`setpgid`).
                        wait_each(job, flags);
                        break;
                    }
                    Err(_) => break,
                };
                let Some((pid, state)) = wait_state(status) else {
                    break;
                };
                job.update(pid, state);
            }
            if job.is_done() && job.finished.is_none() {
                job.finished = Some(std::time::Instant::now());
                ended = true;
            }
        }
        // Its group may be reused from now on.
        if ended {
            publish(self);
        }
    }

    /// Removes finished jobs and returns their notification lines.
    pub fn take_finished(&mut self) -> Vec<String> {
        let (done, alive): (Vec<Job>, Vec<Job>) = std::mem::take(&mut self.jobs)
            .into_iter()
            .partition(Job::is_done);
        self.jobs = alive;
        publish(self);
        let color = crate::error::stderr_color();
        done.iter()
            .map(|job| with_detail(format_job(job, color), job, color))
            .collect()
    }

    /// `%n`, `n`, or nothing for the most recent job.
    pub fn find(&self, spec: Option<&str>) -> Result<usize, ShellError> {
        let Some(spec) = spec else {
            return self
                .jobs
                .len()
                .checked_sub(1)
                .ok_or_else(|| ShellError::new(JOB_NOT_FOUND, "no current job"));
        };
        let id = spec
            .trim_start_matches('%')
            .parse::<usize>()
            .map_err(|_| ShellError::new(JOB_NOT_FOUND, format!("no such job: {spec}")))?;
        self.jobs
            .iter()
            .position(|job| job.id == id)
            .ok_or_else(|| ShellError::new(JOB_NOT_FOUND, format!("no such job: {spec}")))
    }
}

/// `[1]  running  sleep 10`; with `color`, the state is in the theme's
/// success color while running, its string color when suspended and muted
/// when done.
pub fn format_job(job: &Job, color: bool) -> String {
    let state = job.describe();
    if !color {
        return format!("[{}]  {state}  {}", job.id, job.text);
    }
    use hzksh_api::icons::{JOB_DONE, JOB_RUNNING, JOB_SUSPENDED};
    use hzksh_api::ui::Role;
    let (role, glyph) = match state {
        "running" => (Role::Ok, JOB_RUNNING),
        "suspended" => (Role::String, JOB_SUSPENDED),
        _ => (Role::Muted, JOB_DONE),
    };
    let icon = crate::theme::icon_prefix(glyph);
    let colors = crate::theme::current_theme().colors(true);
    format!(
        "{}  {}  {}",
        colors.strong(None, &format!("[{}]", job.id)),
        colors.paint(role, &format!("{icon}{state}")),
        job.text
    )
}

/// After the first Ctrl+Z ever: how to get the job back. A file in the
/// data folder remembers it was said.
pub fn hint_once(shell: &crate::shell::Shell) {
    if shell.job_control.is_none() {
        return;
    }
    let Some(data) = hzksh_api::paths::data_home(&|name| shell.var(name)) else {
        return;
    };
    let marker = data.join("hzksh").join("hint-suspend");
    if marker.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(data.join("hzksh"));
    let _ = std::fs::write(&marker, "");
    let text = crate::i18n::tr(
        "it is paused: `fg` brings it back, `bg` lets it go on in the background, `jobs` lists what is paused",
    );
    let colors = crate::theme::current_theme().colors(crate::error::stderr_color());
    eprintln!("{}", colors.paint(hzksh_api::ui::Role::Muted, &text));
}

/// `3s`, `3m10s`, `2h05m`.
pub fn elapsed(time: std::time::Duration) -> String {
    let seconds = time.as_secs();
    match seconds {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m{:02}s", s / 60, s % 60),
        s => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

/// Where a job runs and for how long: `~/proj  3m10s`; for a finished
/// one, its exit status and how long it took: `~/proj  exit 1 after 12s`.
pub fn job_detail(job: &Job) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let dir = crate::config_check::tilde(&job.dir, home.as_deref());
    let end = job.finished.unwrap_or_else(std::time::Instant::now);
    let took = elapsed(end.saturating_duration_since(job.started));
    match job.is_done() {
        true => format!(
            "{dir}  {}",
            crate::i18n::tr(&format!("exit {} after {took}", job.status()))
        ),
        false => format!("{dir}  {took}"),
    }
}

/// A job line with its detail after it, muted when in color.
pub fn with_detail(line: String, job: &Job, color: bool) -> String {
    let detail = job_detail(job);
    match color {
        true => {
            let colors = crate::theme::current_theme().colors(true);
            format!(
                "{line}  {}",
                colors.paint(hzksh_api::ui::Role::Muted, &detail)
            )
        }
        false => format!("{line}  {detail}"),
    }
}

/// Blocks until every process of `job` exited or the job stopped.
pub fn wait_job(job: &mut Job) {
    while !job.is_done() && !job.is_stopped() {
        let status = waitpid(
            Pid::from_raw(-job.pgid.as_raw()),
            Some(WaitPidFlag::WUNTRACED),
        );
        let Ok(status) = status else {
            // ECHILD: nothing left in the group, but a member may have
            // moved to a group of its own.
            wait_each(job, WaitPidFlag::WUNTRACED);
            // Still running: someone else reaped it.
            for (_, state) in &mut job.procs {
                if *state == ProcState::Running {
                    *state = ProcState::Exited(0);
                }
            }
            return;
        };
        // A foreground command killed by Ctrl+C ends the command line.
        if matches!(status, WaitStatus::Signaled(_, Signal::SIGINT, _)) {
            note_interrupt();
        }
        if let Some((pid, state)) = wait_state(status) {
            job.update(pid, state);
        }
    }
}

/// Waits for each running process of `job` by its own pid. One that is
/// not a child of this process (a subshell's copy of the table) stays.
fn wait_each(job: &mut Job, flags: WaitPidFlag) {
    for (pid, state) in &mut job.procs {
        if *state != ProcState::Running {
            continue;
        }
        let Ok(status) = waitpid(*pid, Some(flags)) else {
            continue;
        };
        if matches!(status, WaitStatus::Signaled(_, Signal::SIGINT, _)) {
            note_interrupt();
        }
        if let Some((_, new)) = wait_state(status) {
            *state = new;
        }
    }
}

pub fn continue_job(job: &mut Job) -> Result<(), ShellError> {
    killpg(job.pgid, Signal::SIGCONT).map_err(job_error)?;
    job.mark_running();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid(n: i32) -> Pid {
        Pid::from_raw(n)
    }

    #[test]
    fn job_states_follow_their_processes() {
        let mut table = JobTable::default();
        let id = table.add(pid(10), vec![pid(10), pid(11)], "a | b".into());
        assert_eq!(id, 1);

        table.record(pid(10), ProcState::Stopped);
        assert!(!table.jobs[0].is_stopped(), "11 still runs");
        table.record(pid(11), ProcState::Stopped);
        assert!(table.jobs[0].is_stopped());
        assert_eq!(table.jobs[0].status(), STATUS_STOPPED);

        table.jobs[0].mark_running();
        table.record(pid(10), ProcState::Exited(0));
        table.record(pid(11), ProcState::Exited(3));
        assert!(table.jobs[0].is_done());
        assert_eq!(table.jobs[0].status(), 3);
        let finished = table.take_finished();
        assert_eq!(finished.len(), 1);
        assert!(
            finished[0].starts_with("[1]  done  a | b  "),
            "{finished:?}"
        );
        assert!(finished[0].ends_with("exit 3 after 0s"), "{finished:?}");
        assert!(table.jobs.is_empty());
    }

    #[test]
    fn job_lines_in_color() {
        let mut table = JobTable::default();
        table.add(pid(20), vec![pid(20)], "sleep 9".into());
        let job = &table.jobs[0];
        assert_eq!(format_job(job, false), "[1]  running  sleep 9");
        let icon = crate::theme::icon_prefix(hzksh_api::icons::JOB_RUNNING);
        assert_eq!(
            format_job(job, true),
            format!("\x1b[1m[1]\x1b[0m  \x1b[38;5;76m{icon}running\x1b[0m  sleep 9")
        );
    }

    #[test]
    fn elapsed_time_reads_short() {
        use std::time::Duration;
        assert_eq!(elapsed(Duration::from_secs(7)), "7s");
        assert_eq!(elapsed(Duration::from_secs(190)), "3m10s");
        assert_eq!(elapsed(Duration::from_secs(7500)), "2h05m");
    }

    // Reaped by `wait_job`, which the test is about.
    #[allow(clippy::zombie_processes)]
    fn spawn_grouped(words: &[&str], group: i32) -> Pid {
        use std::os::unix::process::CommandExt;
        let child = std::process::Command::new(words[0])
            .args(&words[1..])
            .process_group(group)
            .spawn()
            .unwrap();
        pid(i32::try_from(child.id()).unwrap())
    }

    #[test]
    fn a_member_that_left_the_group_keeps_its_status() {
        let leader = spawn_grouped(&["true"], 0);
        let escaped = spawn_grouped(&["sh", "-c", "sleep 0.2; exit 7"], 0);
        let mut table = JobTable::default();
        table.add(leader, vec![leader, escaped], "true | escaped".into());
        wait_job(&mut table.jobs[0]);
        assert_eq!(table.jobs[0].status(), 7);
    }

    #[test]
    fn removed_and_finished_jobs_are_not_hung_up() {
        let published = |group: i32| {
            HANGUP_GROUPS
                .iter()
                .any(|slot| slot.load(Ordering::Relaxed) == group)
        };
        let mut table = JobTable::default();
        table.add(pid(987_001), vec![pid(987_001)], "one".into());
        table.add(pid(987_002), vec![pid(987_002)], "two".into());
        table.remove(0);
        assert!(!published(987_001));
        table.jobs[0].procs[0].1 = ProcState::Exited(0);
        table.take_finished();
        assert!(!published(987_002));
    }

    #[test]
    fn find_by_spec() {
        let mut table = JobTable::default();
        table.add(pid(1), vec![pid(1)], "one".into());
        table.add(pid(2), vec![pid(2)], "two".into());
        assert_eq!(table.find(None).unwrap(), 1);
        assert_eq!(table.find(Some("%1")).unwrap(), 0);
        assert_eq!(table.find(Some("2")).unwrap(), 1);
        assert_eq!(table.find(Some("%9")).unwrap_err().code, JOB_NOT_FOUND);
        assert_eq!(
            JobTable::default().find(None).unwrap_err().code,
            JOB_NOT_FOUND
        );
    }

    #[test]
    fn ids_reuse_after_finish() {
        let mut table = JobTable::default();
        table.add(pid(1), vec![pid(1)], "one".into());
        table.jobs[0].procs[0].1 = ProcState::Exited(0);
        table.take_finished();
        assert_eq!(table.add(pid(2), vec![pid(2)], "two".into()), 1);
    }
}
