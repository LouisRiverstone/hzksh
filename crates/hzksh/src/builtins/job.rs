//! `jobs`, `fg`, `bg`, `wait`, `kill`, `disown`.

use std::io::Write;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use super::io_error;
use crate::ShellError;
use crate::exec::jobs::{self, STATUS_STOPPED, format_job};
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const JOB_CONTROL_DISABLED: &str = "JOB_CONTROL_DISABLED";

fn spec(args: &[String]) -> Option<&str> {
    args.get(1).map(String::as_str)
}

pub fn jobs(shell: &mut Shell, _: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    shell.jobs.poll();
    let color = io.tty && shell.var("NO_COLOR").is_none();
    for job in &shell.jobs.jobs {
        writeln!(io.stdout, "{}", format_job(job, color)).map_err(io_error)?;
    }
    Ok(0)
}

/// Resumes a job in the foreground and waits for it.
pub fn fg(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    shell.jobs.poll();
    let index = shell.jobs.find(spec(args))?;
    let Some(control) = &shell.job_control else {
        return Err(ShellError::new(
            JOB_CONTROL_DISABLED,
            "fg: no job control in this shell",
        ));
    };
    let mut job = shell.jobs.jobs.remove(index);
    writeln!(io.stderr, "[{}]  continued  {}", job.id, job.text).map_err(io_error)?;
    control.give_terminal(job.pgid);
    let resumed = jobs::continue_job(&mut job);
    if resumed.is_ok() {
        jobs::wait_job(&mut job);
    }
    control.reclaim_terminal();
    resumed?;
    if job.is_stopped() {
        writeln!(io.stderr, "\n[{}]  suspended  {}", job.id, job.text).map_err(io_error)?;
        shell.jobs.jobs.push(job);
        return Ok(STATUS_STOPPED);
    }
    Ok(job.status())
}

/// Resumes a stopped job in the background.
pub fn bg(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    shell.jobs.poll();
    let index = shell.jobs.find(spec(args))?;
    let job = &mut shell.jobs.jobs[index];
    jobs::continue_job(job)?;
    writeln!(io.stderr, "[{}]  continued  {}", job.id, job.text).map_err(io_error)?;
    Ok(0)
}

const JOB_NOT_CHILD: &str = "JOB_NOT_CHILD";
const KILL_BAD_SIGNAL: &str = "KILL_BAD_SIGNAL";
/// Status of `wait` cut short by Ctrl+C.
const STATUS_INTERRUPTED: i32 = 130;
/// Status of `wait` on a pid that is not a job of this shell.
const STATUS_NOT_CHILD: i32 = 127;

/// Index of the job a `wait`/`kill`/`disown` operand names: `%n`, `%%`,
/// `%+`, or the pid of one of its processes.
fn job_index(shell: &Shell, operand: &str) -> Option<usize> {
    if matches!(operand, "%%" | "%+") {
        return shell.jobs.jobs.len().checked_sub(1);
    }
    if operand.starts_with('%') {
        return shell.jobs.find(Some(operand)).ok();
    }
    let pid = operand.parse::<i32>().ok()?;
    shell.jobs.jobs.iter().position(|job| {
        job.pgid.as_raw() == pid || job.procs.iter().any(|(p, _)| p.as_raw() == pid)
    })
}

/// Waits for the job at `index` to end or stop, checking for Ctrl+C
/// between polls. Removes it once it ended.
fn wait_for(shell: &mut Shell, index: usize) -> i32 {
    let id = shell.jobs.jobs[index].id;
    loop {
        shell.jobs.poll();
        let Some(position) = shell.jobs.jobs.iter().position(|job| job.id == id) else {
            return 0;
        };
        let job = &shell.jobs.jobs[position];
        if job.is_done() {
            return shell.jobs.jobs.remove(position).status();
        }
        if job.is_stopped() {
            return STATUS_STOPPED;
        }
        if jobs::interrupted() {
            return STATUS_INTERRUPTED;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// `wait -n [%n | pid]...`: waits for the first of the jobs (or of every
/// job) to end and returns its status; 127 when there is none.
fn wait_any(shell: &mut Shell, operands: &[String]) -> i32 {
    let ids: Vec<usize> = match operands.is_empty() {
        true => shell.jobs.jobs.iter().map(|job| job.id).collect(),
        false => operands
            .iter()
            .filter_map(|operand| job_index(shell, operand))
            .map(|index| shell.jobs.jobs[index].id)
            .collect(),
    };
    loop {
        shell.jobs.poll();
        let mut alive = false;
        for id in &ids {
            let Some(position) = shell.jobs.jobs.iter().position(|job| job.id == *id) else {
                continue;
            };
            alive = true;
            if shell.jobs.jobs[position].is_done() {
                return shell.jobs.jobs.remove(position).status();
            }
        }
        if !alive {
            return STATUS_NOT_CHILD;
        }
        if jobs::interrupted() {
            return STATUS_INTERRUPTED;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// `wait [-n] [%n | pid]...`: waits for the jobs named, or for every job.
/// The status is the last one waited for.
pub fn wait(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.get(1).is_some_and(|flag| flag == "-n") {
        return Ok(wait_any(shell, &args[2..]));
    }
    if args.len() == 1 {
        let ids: Vec<usize> = shell.jobs.jobs.iter().map(|job| job.id).collect();
        for id in ids {
            let Some(index) = shell.jobs.jobs.iter().position(|job| job.id == id) else {
                continue;
            };
            if wait_for(shell, index) == STATUS_INTERRUPTED {
                return Ok(STATUS_INTERRUPTED);
            }
        }
        return Ok(0);
    }
    let mut status = 0;
    for operand in &args[1..] {
        let Some(index) = job_index(shell, operand) else {
            let message = format!("wait: {operand}: not a job of this shell");
            let line = crate::error::line(&message, false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = STATUS_NOT_CHILD;
            continue;
        };
        status = wait_for(shell, index);
        if status == STATUS_INTERRUPTED {
            break;
        }
    }
    Ok(status)
}

/// A signal by name (`TERM`, `SIGTERM`, `term`) or number.
fn parse_signal(text: &str) -> Result<Signal, ShellError> {
    let bad = || ShellError::new(KILL_BAD_SIGNAL, format!("kill: {text}: invalid signal"));
    if let Ok(number) = text.parse::<i32>() {
        return Signal::try_from(number).map_err(|_| bad());
    }
    let upper = text.to_ascii_uppercase();
    let name = match upper.starts_with("SIG") {
        true => upper,
        false => format!("SIG{upper}"),
    };
    name.parse::<Signal>().map_err(|_| bad())
}

/// `kill -l [n]`: signal names, or the name of number `n` (or of `128 + n`
/// as a status shows it).
fn list_signals(args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let name = |signal: Signal| signal.as_str().trim_start_matches("SIG").to_owned();
    if let Some(text) = args.first() {
        let signal = match text.parse::<i32>() {
            Ok(status) if status > 128 => parse_signal(&(status - 128).to_string())?,
            _ => parse_signal(text)?,
        };
        writeln!(io.stdout, "{}", name(signal)).map_err(io_error)?;
        return Ok(0);
    }
    let all: Vec<String> = Signal::iterator()
        .map(|signal| format!("{}) {}", signal as i32, name(signal)))
        .collect();
    writeln!(io.stdout, "{}", all.join(" ")).map_err(io_error)?;
    Ok(0)
}

/// `kill [-s SIG | -SIG] %n|pid...` sends a signal (TERM by default) to
/// jobs and processes. A stopped job also gets CONT so it can act on it.
pub fn kill(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut rest = &args[1..];
    let mut signal = Signal::SIGTERM;
    match rest.first().map(String::as_str) {
        Some("-l" | "-L") => return list_signals(&rest[1..], io),
        Some("-s" | "-n") => {
            let name = rest
                .get(1)
                .ok_or_else(|| usage_error("kill: -s needs a signal"))?;
            signal = parse_signal(name)?;
            rest = &rest[2..];
        }
        Some("--") => rest = &rest[1..],
        // `-9`, `-KILL`, `-SIGKILL`. A negative pid needs `--` first.
        Some(flag) if flag.len() > 1 && flag.starts_with('-') => {
            signal = parse_signal(&flag[1..])?;
            rest = &rest[1..];
        }
        _ => {}
    }
    if rest.is_empty() {
        return Err(usage_error(
            "kill: usage: kill [-s signal | -signal] pid | %job ...",
        ));
    }
    shell.jobs.poll();
    let mut status = 0;
    for operand in rest {
        let sent = match operand.starts_with('%') {
            true => match job_index(shell, operand) {
                Some(index) => {
                    let job = &mut shell.jobs.jobs[index];
                    let sent = killpg(job.pgid, signal);
                    if job.is_stopped() && signal != Signal::SIGSTOP {
                        let _ = jobs::continue_job(job);
                    }
                    sent.map_err(|errno| errno.desc().to_owned())
                }
                None => Err("no such job".to_owned()),
            },
            false => match operand.parse::<i32>() {
                Ok(pid) => nix::sys::signal::kill(Pid::from_raw(pid), signal)
                    .map_err(|errno| errno.desc().to_owned()),
                Err(_) => Err("arguments must be process or job IDs".to_owned()),
            },
        };
        if let Err(reason) = sent {
            let line = crate::error::line(&format!("kill: {operand}: {reason}"), false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
        }
    }
    Ok(status)
}

/// `disown [%n...]` / `disown -a`: forgets jobs, so they are no longer
/// listed, waited for or reported.
pub fn disown(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    if args.get(1).is_some_and(|flag| flag == "-a") {
        shell.jobs.jobs.clear();
        return Ok(0);
    }
    if args.len() == 1 {
        let index = shell.jobs.find(None)?;
        shell.jobs.jobs.remove(index);
        return Ok(0);
    }
    for operand in &args[1..] {
        let index = job_index(shell, operand).ok_or_else(|| {
            ShellError::new(JOB_NOT_CHILD, format!("disown: {operand}: no such job"))
        })?;
        shell.jobs.jobs.remove(index);
    }
    Ok(0)
}

fn usage_error(message: &str) -> ShellError {
    ShellError::new("BUILTIN_USAGE", message)
}
