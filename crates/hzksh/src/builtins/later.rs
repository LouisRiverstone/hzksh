//! `remind 10m TEXT`, `timer 25m TEXT` and `later 5m CMD`: a reminder in
//! the terminal and on the desktop, a timer that also rings the bell, or a
//! command run after a while. Each is a background job of this shell
//! (`jobs` shows it, functions and aliases work in it); `later list` shows
//! what is waiting and `later cancel N` stops it, `timer list` and `timer
//! cancel` the timers. `$HZKSH_TIMER` holds when the nearest timer ends,
//! for the `timer` segment.

use std::io::Write;
use std::time::{Duration, SystemTime};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const LATER_USAGE: &str = "LATER_USAGE";
const LATER_NOT_FOUND: &str = "LATER_NOT_FOUND";

/// Something waiting to happen.
#[derive(Debug, Clone)]
pub struct Pending {
    pub id: usize,
    /// The background job's process (and group, with job control).
    pub pid: i32,
    pub due: SystemTime,
    /// The reminder's text, or the command.
    pub what: String,
    pub kind: Kind,
}

/// What a [`Pending`] does when it is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Command,
    Reminder,
    Timer,
    Pomodoro,
}

impl Kind {
    fn label(self) -> String {
        let label = match self {
            Kind::Command => "command",
            Kind::Reminder => "reminder",
            Kind::Timer => "timer",
            Kind::Pomodoro => "pomodoro",
        };
        tr(label).into_owned()
    }
}

/// The variable holding when the nearest timer ends (Unix seconds).
pub const TIMER_VAR: &str = "HZKSH_TIMER";

/// `10m`, `90s`, `1h`, `2d`, or plain seconds.
fn delay(text: &str) -> Option<Duration> {
    crate::vault::parse_keep(text).filter(|delay| !delay.is_zero())
}

/// Whether the job of `pid` still runs: the job table first (a finished
/// child stays a zombie until reaped), the process itself without one.
fn alive(shell: &mut Shell, pid: i32) -> bool {
    shell.jobs.poll();
    if let Some(job) = shell
        .jobs
        .jobs
        .iter()
        .find(|job| job.procs.iter().any(|(own, _)| own.as_raw() == pid))
    {
        return !job.is_done();
    }
    let gone = std::path::Path::new(&format!("/proc/{pid}/stat"))
        .exists()
        .then(|| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit(") ")
                    .next()
                    .is_some_and(|rest| rest.starts_with('Z'))
            })
        });
    match gone {
        Some(zombie) => !zombie,
        None => {
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
                && !cfg!(target_os = "linux")
        }
    }
}

/// Stops the job of `pid` and the `sleep` it waits in: the whole group
/// when the job leads its own, else the job and its children.
pub(super) fn stop(pid: i32) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::{Pid, getpgid};
    let job = Pid::from_raw(pid);
    if getpgid(Some(job)).is_ok_and(|group| group == job) {
        let _ = kill(Pid::from_raw(-pid), Signal::SIGTERM);
        return;
    }
    let children =
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
    let _ = kill(job, Signal::SIGTERM);
    for child in children
        .split_whitespace()
        .filter_map(|child| child.parse::<i32>().ok())
    {
        let _ = kill(Pid::from_raw(child), Signal::SIGTERM);
    }
}

/// Drops what already happened.
pub(super) fn prune(shell: &mut Shell) {
    let waiting: Vec<Pending> = std::mem::take(&mut shell.later);
    shell.later = waiting
        .into_iter()
        .filter(|pending| alive(shell, pending.pid))
        .collect();
}

/// `10:42`, in local time.
pub(super) fn clock(at: SystemTime) -> String {
    let seconds = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    jiff::Timestamp::from_second(i64::try_from(seconds).unwrap_or(0))
        .map(|time| {
            time.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn add(
    shell: &mut Shell,
    delay: Duration,
    body: &str,
    what: String,
    kind: Kind,
) -> (usize, SystemTime) {
    // Taken before the job starts, so it is never later than the job.
    let due = SystemTime::now() + delay;
    let line = format!("{{ command sleep {}; {body}; }} &", delay.as_secs());
    (add_job(shell, due, &line, what, kind), due)
}

/// Starts `line`, which ends in `&`, as a background job and keeps it in
/// the queue as due at `due`; returns its number. Background jobs say
/// `[1] running` when they start; these say when they are due instead.
pub(super) fn add_job(
    shell: &mut Shell,
    due: SystemTime,
    line: &str,
    what: String,
    kind: Kind,
) -> usize {
    prune(shell);
    crate::exec::run_line(shell, line);
    let pid = shell.var("!").and_then(|pid| pid.parse().ok()).unwrap_or(0);
    let id = shell
        .later
        .iter()
        .map(|pending| pending.id)
        .max()
        .unwrap_or(0)
        + 1;
    shell.later.push(Pending {
        id,
        pid,
        due,
        what,
        kind,
    });
    id
}

/// The desktop method `[plugins.bgnotify] method` names.
pub(super) fn notify_method(shell: &Shell) -> String {
    shell
        .config
        .section("plugins")
        .and_then(|plugins| plugins.get("bgnotify"))
        .and_then(toml::Value::as_table)
        .and_then(|table| table.get("method"))
        .and_then(toml::Value::as_str)
        .unwrap_or("auto")
        .to_owned()
}

/// Keeps a notice the shell showed, for `notifs`.
pub(super) fn record(shell: &Shell, source: &str, status: Option<i32>, command: &str, text: &str) {
    let var = |name: &str| shell.var(name);
    let notice = hzksh_plugin_bgnotify::history::Notice::now(source, status, command, text);
    hzksh_plugin_bgnotify::history::record(&var, &notice);
}

/// The line `name ARGS...` was, quoted to run again.
pub(super) fn command_line(args: &[String]) -> String {
    args.iter()
        .map(|arg| crate::builtins::quote(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `--from LINE TEXT...` after `--now`: the line that made the notice and
/// its text (older jobs give only the text).
fn from_and_text(args: &[String], name: &str) -> (String, String) {
    match args.get(2).map(String::as_str) {
        Some("--from") => (
            args.get(3).cloned().unwrap_or_else(|| name.to_owned()),
            args.get(4..).unwrap_or_default().join(" "),
        ),
        _ => (name.to_owned(), args[2..].join(" ")),
    }
}

/// `remind DELAY TEXT...`
pub fn remind(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new(LATER_USAGE, "usage: remind DELAY TEXT... (10m, 1h, 90s)");
    // Run by the job when it is due.
    if args.get(1).is_some_and(|flag| flag == "--now") {
        let (from, text) = from_and_text(args, "remind");
        let title = tr("reminder").into_owned();
        writeln!(io.stderr, "\n\u{23f0} {title}: {text}").map_err(io_error)?;
        hzksh_plugin_bgnotify::notify(&notify_method(shell), &title, &text, &*shell);
        record(shell, "remind", None, &from, &text);
        return Ok(0);
    }
    let (Some(when), Some(_)) = (args.get(1).and_then(|text| delay(text)), args.get(2)) else {
        return Err(usage());
    };
    let text = args[2..].join(" ");
    let body = format!(
        "builtin remind --now --from {} {}",
        crate::builtins::quote(&command_line(args)),
        crate::builtins::quote(&text)
    );
    let (id, due) = add(shell, when, &body, text, Kind::Reminder);
    writeln!(
        io.stdout,
        "{}",
        tr(&format!("reminder {id} at {}", clock(due)))
    )
    .map_err(io_error)?;
    Ok(0)
}

/// One line per pending item `keep` takes: its number, when, what is left.
fn list(shell: &Shell, io: &mut StdIo, keep: impl Fn(&Pending) -> bool) -> Result<i32, ShellError> {
    let now = SystemTime::now();
    for pending in shell.later.iter().filter(|pending| keep(pending)) {
        let left = pending.due.duration_since(now).unwrap_or_default();
        let left = hzksh_seg_duration::format_duration(Duration::from_secs(left.as_secs()));
        // A pomodoro keeps its plan as numbers; it shows its phase.
        let what = match pending.kind {
            Kind::Pomodoro => {
                let now = now
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default();
                super::pomodoro::segment_text(&pending.what, now.as_secs())
                    .unwrap_or_else(|| pending.what.clone())
            }
            _ => pending.what.clone(),
        };
        writeln!(
            io.stdout,
            "{:>3}  {}  {left:>6}  {}: {}",
            pending.id,
            clock(pending.due),
            pending.kind.label(),
            what
        )
        .map_err(io_error)?;
    }
    Ok(0)
}

/// `timer DELAY [TEXT...]`, `timer list`, `timer cancel [N...]`
pub fn timer(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || {
        ShellError::new(
            LATER_USAGE,
            "usage: timer DELAY [TEXT...] (25m, 1h, 90s) | timer list | timer cancel [N...]",
        )
    };
    // Run by the job when it is due: the bell, a line and the desktop.
    if args.get(1).is_some_and(|flag| flag == "--now") {
        let (from, text) = from_and_text(args, "timer");
        let title = tr("timer").into_owned();
        writeln!(io.stderr, "\x07\n\u{23f2} {title}: {text}").map_err(io_error)?;
        hzksh_plugin_bgnotify::notify(&notify_method(shell), &title, &text, &*shell);
        record(shell, "timer", None, &from, &text);
        return Ok(0);
    }
    prune(shell);
    match args.get(1).map(String::as_str) {
        None => Err(usage()),
        Some("list") => list(shell, io, |pending| pending.kind == Kind::Timer),
        Some("cancel") => {
            let timers: Vec<&Pending> = shell
                .later
                .iter()
                .filter(|pending| pending.kind == Kind::Timer)
                .collect();
            // No number: the one that ends first (one ending right now is
            // already ringing).
            let now = SystemTime::now();
            let ids: Vec<usize> = match args.len() {
                2 => timers
                    .iter()
                    .filter(|pending| pending.due > now)
                    .min_by_key(|pending| pending.due)
                    .map(|pending| pending.id)
                    .into_iter()
                    .collect(),
                _ => {
                    let mut ids = Vec::new();
                    for id in &args[2..] {
                        let Some(found) =
                            timers.iter().find(|pending| pending.id.to_string() == *id)
                        else {
                            return Err(ShellError::new(
                                LATER_NOT_FOUND,
                                format!("timer: no timer {id}; `timer list` shows them"),
                            ));
                        };
                        ids.push(found.id);
                    }
                    ids
                }
            };
            if ids.is_empty() {
                return Err(ShellError::new(
                    LATER_NOT_FOUND,
                    "timer: no timer is running",
                ));
            }
            for id in ids {
                if let Some(at) = shell.later.iter().position(|pending| pending.id == id) {
                    stop(shell.later.remove(at).pid);
                }
            }
            publish(shell);
            Ok(0)
        }
        Some(text) => {
            let Some(when) = delay(text) else {
                return Err(usage());
            };
            let what = match args.len() {
                2 => tr("time is up").into_owned(),
                _ => args[2..].join(" "),
            };
            let body = format!(
                "builtin timer --now --from {} {}",
                crate::builtins::quote(&command_line(args)),
                crate::builtins::quote(&what)
            );
            let (id, due) = add(shell, when, &body, what.clone(), Kind::Timer);
            publish(shell);
            writeln!(
                io.stdout,
                "{}",
                tr(&format!("timer {id} ends at {}: {what}", clock(due)))
            )
            .map_err(io_error)?;
            Ok(0)
        }
    }
}

/// Before each prompt: `$HZKSH_TIMER` is when the nearest timer ends, or
/// unset when none runs; `$HZKSH_POMODORO` is the running pomodoro's plan.
pub fn publish(shell: &mut Shell) {
    if shell.later.is_empty()
        && shell.vars.get_var(TIMER_VAR).is_none()
        && shell.vars.get_var(super::pomodoro::POMODORO_VAR).is_none()
    {
        return;
    }
    prune(shell);
    super::pomodoro::publish(shell);
    let nearest = shell
        .later
        .iter()
        .filter(|pending| pending.kind == Kind::Timer)
        .map(|pending| pending.due)
        .min()
        .and_then(|due| due.duration_since(SystemTime::UNIX_EPOCH).ok());
    match nearest {
        Some(due) => shell.vars.set(TIMER_VAR, &due.as_secs().to_string()),
        None => {
            shell.vars.unset(TIMER_VAR);
        }
    }
}

/// `later DELAY CMD...`, `later list`, `later cancel N...`
pub fn later(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || {
        ShellError::new(
            LATER_USAGE,
            "usage: later DELAY COMMAND... | later list | later cancel N...",
        )
    };
    // Run by the job once its command is done: keeps the notice and
    // ends with the command's status.
    if args.get(1).is_some_and(|flag| flag == "--done") {
        let status = args
            .get(2)
            .and_then(|status| status.parse().ok())
            .unwrap_or(0);
        let (from, command) = (
            args.get(3).cloned().unwrap_or_default(),
            args.get(4..).unwrap_or_default().join(" "),
        );
        record(shell, "later", Some(status), &from, &command);
        return Ok(status);
    }
    prune(shell);
    match args.get(1).map(String::as_str) {
        None | Some("list") => list(shell, io, |_| true),
        Some("cancel") => {
            if args.len() < 3 {
                return Err(usage());
            }
            for id in &args[2..] {
                let Some(at) = shell
                    .later
                    .iter()
                    .position(|pending| pending.id.to_string() == *id)
                else {
                    return Err(ShellError::new(
                        LATER_NOT_FOUND,
                        format!("later: nothing waiting as {id}; `later list` shows them"),
                    ));
                };
                let pending = shell.later.remove(at);
                stop(pending.pid);
            }
            Ok(0)
        }
        Some(text) => {
            let (Some(when), Some(_)) = (delay(text), args.get(2)) else {
                return Err(usage());
            };
            let command = args[2..].join(" ");
            let body = format!(
                "{command}\nbuiltin later --done \"$?\" {} {}",
                crate::builtins::quote(&command_line(args)),
                crate::builtins::quote(&command)
            );
            let (id, due) = add(shell, when, &body, command.clone(), Kind::Command);
            writeln!(
                io.stdout,
                "{}",
                tr(&format!("later {id} runs at {}: {command}", clock(due)))
            )
            .map_err(io_error)?;
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_need_a_time() {
        assert_eq!(delay("10m"), Some(Duration::from_secs(600)));
        assert_eq!(delay("0"), None);
        assert_eq!(delay("soon"), None);
    }
}
