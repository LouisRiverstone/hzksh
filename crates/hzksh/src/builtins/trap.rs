//! `trap`: commands run on a signal, on a failing command (`ERR`), before
//! each command (`DEBUG`), when a function or sourced file ends (`RETURN`)
//! or when the shell exits (`EXIT`).

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

use nix::libc::c_int;
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};

use super::io_error;
use crate::ShellError;
use crate::builtins::core::quote;
use crate::exec::jobs;
use crate::exec::redirect::{StdIo, Streams};
use crate::shell::Shell;

const TRAP_INSTALL_FAILED: &str = "TRAP_INSTALL_FAILED";

pub const EXIT: &str = "EXIT";
pub const ERR: &str = "ERR";
pub const DEBUG: &str = "DEBUG";
pub const RETURN: &str = "RETURN";

/// Signals a trap can be set on, by name.
const SIGNALS: [(&str, Signal); 15] = [
    ("HUP", Signal::SIGHUP),
    ("INT", Signal::SIGINT),
    ("QUIT", Signal::SIGQUIT),
    ("USR1", Signal::SIGUSR1),
    ("USR2", Signal::SIGUSR2),
    ("PIPE", Signal::SIGPIPE),
    ("ALRM", Signal::SIGALRM),
    ("TERM", Signal::SIGTERM),
    ("CHLD", Signal::SIGCHLD),
    ("CONT", Signal::SIGCONT),
    ("TSTP", Signal::SIGTSTP),
    ("TTIN", Signal::SIGTTIN),
    ("TTOU", Signal::SIGTTOU),
    ("XFSZ", Signal::SIGXFSZ),
    ("WINCH", Signal::SIGWINCH),
];

/// Signals caught since the last check, one bit per signal number.
static PENDING: AtomicU64 = AtomicU64::new(0);

extern "C" fn on_signal(sig: c_int) {
    if let Ok(bit) = u32::try_from(sig) {
        PENDING.fetch_or(1 << bit, Ordering::Relaxed);
    }
}

#[derive(Debug, Default)]
pub struct Traps {
    /// Condition name (`EXIT`, `ERR`, `INT`...) → command. Empty ignores.
    actions: BTreeMap<String, String>,
    /// How each trapped signal was handled before, to restore on reset.
    saved: HashMap<Signal, (SigAction, bool)>,
    /// A trap is running: failures inside it do not fire `ERR` again.
    running: bool,
    /// How many functions deep the `ERR` trap was set: without `set -E`,
    /// deeper functions do not run it.
    pub err_depth: usize,
    /// In a forked subshell, what the parent had set: `trap` still lists it
    /// until the subshell sets a trap of its own.
    listed: BTreeMap<String, String>,
}

impl Traps {
    /// The traps a subshell starts with: none, or `ERR` under `set -E`.
    pub fn inherited(&self, errtrace: bool) -> Traps {
        let mut traps = Traps::default();
        if let Some(action) = self.actions.get(ERR).filter(|_| errtrace) {
            traps.actions.insert(ERR.to_owned(), action.clone());
            traps.running = self.running;
        }
        traps
    }

    /// Puts back every signal disposition these traps changed, for a
    /// subshell's traps once it ends.
    pub fn undo(mut self) {
        for (signal, (previous, ignored)) in self.saved.drain() {
            // SAFETY: restores a disposition the shell itself had.
            let _ = unsafe { sigaction(signal, &previous) };
            jobs::set_ignored(signal, ignored);
        }
    }
}

/// A forked subshell starts: ignored signals stay ignored and `ERR` stays
/// under `set -E`; the other traps of the parent are gone.
pub fn enter_subshell(shell: &mut Shell) {
    let mut old = std::mem::take(&mut shell.traps);
    let errtrace = shell.options.errtrace;
    let mut new = Traps {
        running: old.running,
        err_depth: old.err_depth,
        ..Traps::default()
    };
    for (name, action) in &old.actions {
        if !action.is_empty() && !(name == ERR && errtrace) {
            continue;
        }
        new.actions.insert(name.clone(), action.clone());
        if let Some((_, Some(signal))) = condition(name)
            && let Some(saved) = old.saved.remove(&signal)
        {
            new.saved.insert(signal, saved);
        }
    }
    new.listed = match old.listed.is_empty() {
        true => std::mem::take(&mut old.actions),
        false => std::mem::take(&mut old.listed),
    };
    old.undo();
    shell.traps = new;
}

/// A forked subshell ends with `status`: its own `EXIT` trap runs, and an
/// `exit` inside it changes the status.
pub fn leave_subshell(shell: &mut Shell, base: &Streams, status: i32) -> i32 {
    let status = shell.exit_requested.take().unwrap_or(status);
    shell.flow = None;
    shell.last_status = status;
    shell.traps.running = false;
    run_exit(shell, base);
    shell.exit_requested.take().unwrap_or(status)
}

/// Canonical name of a condition: `int`, `SIGINT` and `2` give `INT`,
/// `0` gives `EXIT`.
fn condition(name: &str) -> Option<(&'static str, Option<Signal>)> {
    let upper = name.to_ascii_uppercase();
    let bare = upper.strip_prefix("SIG").unwrap_or(&upper);
    if bare == EXIT || bare == "0" {
        return Some((EXIT, None));
    }
    for pseudo in [ERR, DEBUG, RETURN] {
        if bare == pseudo {
            return Some((pseudo, None));
        }
    }
    let by_number = bare.parse::<i32>().ok();
    SIGNALS
        .iter()
        .find(|(signal_name, signal)| *signal_name == bare || by_number == Some(*signal as i32))
        .map(|(signal_name, signal)| (*signal_name, Some(*signal)))
}

fn install(traps: &mut Traps, signal: Signal, handler: SigHandler) -> Result<(), ShellError> {
    let action = SigAction::new(handler, SaFlags::SA_RESTART, SigSet::empty());
    // SAFETY: the handler only stores to an atomic; SIG_IGN runs no code.
    let previous = unsafe { sigaction(signal, &action) }
        .map_err(|errno| ShellError::new(TRAP_INSTALL_FAILED, errno.desc()))?;
    let ignored = jobs::set_ignored(signal, matches!(handler, SigHandler::SigIgn));
    traps.saved.entry(signal).or_insert((previous, ignored));
    Ok(())
}

fn reset(traps: &mut Traps, name: &str, signal: Option<Signal>) {
    traps.actions.remove(name);
    let Some(signal) = signal else {
        return;
    };
    if let Some((previous, ignored)) = traps.saved.remove(&signal) {
        // SAFETY: puts back a disposition the shell itself had installed.
        let _ = unsafe { sigaction(signal, &previous) };
        jobs::set_ignored(signal, ignored);
    }
}

fn set(
    traps: &mut Traps,
    action: &str,
    name: &str,
    signal: Option<Signal>,
) -> Result<(), ShellError> {
    if let Some(signal) = signal {
        let handler = match action.is_empty() {
            true => SigHandler::SigIgn,
            false => SigHandler::Handler(on_signal),
        };
        install(traps, signal, handler)?;
    }
    traps.actions.insert(name.to_owned(), action.to_owned());
    Ok(())
}

fn list(traps: &Traps, names: &[&str], io: &mut StdIo) -> Result<i32, ShellError> {
    let actions = match traps.listed.is_empty() {
        true => &traps.actions,
        false => &traps.listed,
    };
    for (name, action) in actions {
        if !names.is_empty() && !names.contains(&name.as_str()) {
            continue;
        }
        writeln!(io.stdout, "trap -- {} {name}", quote(action)).map_err(io_error)?;
    }
    Ok(0)
}

/// `trap [-lp] [action] condition...`
pub fn trap(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let rest = match rest.first() {
        Some(&"--") => &rest[1..],
        _ => &rest[..],
    };
    match rest {
        [] => return list(&shell.traps, &[], io),
        ["-l"] => {
            let names: Vec<String> = SIGNALS
                .iter()
                .map(|(name, signal)| format!("{}) SIG{name}", *signal as i32))
                .collect();
            writeln!(io.stdout, "{}", names.join(" ")).map_err(io_error)?;
            return Ok(0);
        }
        ["-p", names @ ..] => {
            let names: Vec<&str> = names
                .iter()
                .filter_map(|name| condition(name).map(|(canonical, _)| canonical))
                .collect();
            return list(&shell.traps, &names, io);
        }
        _ => {}
    }
    // One operand that names a condition resets it, like `-`.
    let (action, names) = match rest {
        [only] if condition(only).is_some() => ("-", rest),
        [action, names @ ..] => (*action, names),
        [] => return Ok(0),
    };
    let mut status = 0;
    shell.traps.listed.clear();
    for name in names {
        let Some((canonical, signal)) = condition(name) else {
            let message = format!("trap: {name}: invalid signal specification");
            let line = crate::error::line(&message, false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
            continue;
        };
        match action {
            "-" => reset(&mut shell.traps, canonical, signal),
            _ => set(&mut shell.traps, action, canonical, signal)?,
        }
        if canonical == ERR {
            shell.traps.err_depth = shell.calls.len();
        }
    }
    Ok(status)
}

/// Runs a trap's command. `$?` inside is the status that fired it, and is
/// restored afterwards.
fn run_action(shell: &mut Shell, name: &str, base: &Streams) {
    let Some(action) = shell.traps.actions.get(name).cloned() else {
        return;
    };
    if action.is_empty() || shell.traps.running {
        return;
    }
    let status = shell.last_status;
    shell.traps.running = true;
    let aliases = &shell.aliases;
    let parsed = crate::parse::parse(&action, &|n: &str| aliases.get(n).cloned());
    match parsed {
        Ok(program) => {
            crate::error::from_here(|| crate::exec::run_program(shell, &program, base));
        }
        Err(error) => error.print(),
    }
    shell.traps.running = false;
    shell.last_status = status;
}

/// Runs the traps of the signals caught since the last call. A trapped
/// Ctrl+C is handled by its trap: the command list around goes on.
pub fn run_pending(shell: &mut Shell, base: &Streams) {
    let pending = PENDING.swap(0, Ordering::Relaxed);
    if pending == 0 {
        return;
    }
    for (name, signal) in SIGNALS {
        if pending & (1 << (signal as u32)) == 0 {
            continue;
        }
        if signal == Signal::SIGINT {
            jobs::clear_interrupt();
        }
        run_action(shell, name, base);
    }
}

/// `ERR`: after a command fails outside of a condition.
pub fn run_err(shell: &mut Shell, base: &Streams) {
    run_action(shell, ERR, base);
}

/// `DEBUG`: before a simple command runs; `$HZKSH_COMMAND` holds it.
/// Whether a `DEBUG` trap would run now.
pub fn has_debug(shell: &Shell) -> bool {
    shell.traps.actions.contains_key(DEBUG) && !shell.traps.running
}

pub fn run_debug(shell: &mut Shell, command: &str, base: &Streams) {
    if !shell.traps.actions.contains_key(DEBUG) || shell.traps.running {
        return;
    }
    shell.vars.set("HZKSH_COMMAND", command);
    run_action(shell, DEBUG, base);
}

/// `RETURN`: when a function or a sourced file finishes.
pub fn run_return(shell: &mut Shell, base: &Streams) {
    run_action(shell, RETURN, base);
}

/// `EXIT`: once, when the shell is about to end.
pub fn run_exit(shell: &mut Shell, base: &Streams) {
    run_action(shell, EXIT, base);
    shell.traps.actions.remove(EXIT);
}
