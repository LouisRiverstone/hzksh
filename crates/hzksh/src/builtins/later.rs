//! `remind 10m TEXT` and `later 5m CMD`: a reminder in the terminal and on
//! the desktop, or a command run after a while. Each is a background job
//! of this shell (`jobs` shows it, functions and aliases work in it);
//! `later list` shows what is waiting and `later cancel N` stops it.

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
    pub reminder: bool,
}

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
fn stop(pid: i32) {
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
fn prune(shell: &mut Shell) {
    let waiting: Vec<Pending> = std::mem::take(&mut shell.later);
    shell.later = waiting
        .into_iter()
        .filter(|pending| alive(shell, pending.pid))
        .collect();
}

/// `10:42`, in local time.
fn clock(at: SystemTime) -> String {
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

/// Starts `body` after `delay` as a background job; returns its pid.
fn schedule(shell: &mut Shell, delay: Duration, body: &str) -> i32 {
    let seconds = delay.as_secs();
    // Background jobs say `[1] running` when they start; this one says
    // when it is due instead.
    crate::exec::run_line(shell, &format!("{{ command sleep {seconds}; {body}; }} &"));
    shell.var("!").and_then(|pid| pid.parse().ok()).unwrap_or(0)
}

fn add(
    shell: &mut Shell,
    delay: Duration,
    body: &str,
    what: String,
    reminder: bool,
) -> (usize, SystemTime) {
    prune(shell);
    let pid = schedule(shell, delay, body);
    let id = shell
        .later
        .iter()
        .map(|pending| pending.id)
        .max()
        .unwrap_or(0)
        + 1;
    let due = SystemTime::now() + delay;
    shell.later.push(Pending {
        id,
        pid,
        due,
        what,
        reminder,
    });
    (id, due)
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

/// `remind DELAY TEXT...`
pub fn remind(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new(LATER_USAGE, "usage: remind DELAY TEXT... (10m, 1h, 90s)");
    // Run by the job when it is due.
    if args.get(1).is_some_and(|flag| flag == "--now") {
        let text = args[2..].join(" ");
        let title = tr("reminder").into_owned();
        writeln!(io.stderr, "\n\u{23f0} {title}: {text}").map_err(io_error)?;
        hzksh_plugin_bgnotify::notify(&notify_method(shell), &title, &text, &*shell);
        return Ok(0);
    }
    let (Some(when), Some(_)) = (args.get(1).and_then(|text| delay(text)), args.get(2)) else {
        return Err(usage());
    };
    let text = args[2..].join(" ");
    let body = format!("builtin remind --now {}", crate::builtins::quote(&text));
    let (id, due) = add(shell, when, &body, text, true);
    writeln!(
        io.stdout,
        "{}",
        tr(&format!("reminder {id} at {}", clock(due)))
    )
    .map_err(io_error)?;
    Ok(0)
}

/// `later DELAY CMD...`, `later list`, `later cancel N...`
pub fn later(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || {
        ShellError::new(
            LATER_USAGE,
            "usage: later DELAY COMMAND... | later list | later cancel N...",
        )
    };
    prune(shell);
    match args.get(1).map(String::as_str) {
        None | Some("list") => {
            let now = SystemTime::now();
            for pending in &shell.later {
                let left = pending.due.duration_since(now).unwrap_or_default();
                let left = hzksh_seg_duration::format_duration(Duration::from_secs(left.as_secs()));
                let kind = match pending.reminder {
                    true => tr("reminder").into_owned(),
                    false => tr("command").into_owned(),
                };
                writeln!(
                    io.stdout,
                    "{:>3}  {}  {left:>6}  {kind}: {}",
                    pending.id,
                    clock(pending.due),
                    pending.what
                )
                .map_err(io_error)?;
            }
            Ok(0)
        }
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
            let (id, due) = add(shell, when, &command, command.clone(), false);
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
