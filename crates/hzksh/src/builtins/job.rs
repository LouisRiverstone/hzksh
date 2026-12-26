//! `jobs`, `fg`, `bg`, `wait`, `kill`, `disown`.

use std::io::{IsTerminal, Write};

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

/// `jobs [-lprs]`: `-p` only each job's process group, `-l` adds it to the
/// listing, `-r` / `-s` only running / stopped jobs.
pub fn jobs(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let flags: String = args[1..]
        .iter()
        .filter_map(|arg| arg.strip_prefix('-'))
        .collect();
    if let Some(other) = flags.chars().find(|flag| !"lprs".contains(*flag)) {
        return Err(usage_error(&format!("jobs: -{other}: invalid option")));
    }
    shell.jobs.poll();
    let color = io.tty() && shell.var("NO_COLOR").is_none();
    let wanted = |job: &jobs::Job| match (flags.contains('r'), flags.contains('s')) {
        (true, false) => !job.is_stopped() && !job.is_done(),
        (false, true) => job.is_stopped(),
        _ => true,
    };
    for job in shell.jobs.jobs.iter().filter(|job| wanted(job)) {
        let line = match (flags.contains('p'), flags.contains('l')) {
            (true, _) => job.pgid.to_string(),
            (false, true) => {
                let shown = format_job(job, color);
                match shown.split_once("  ") {
                    Some((id, rest)) => format!("{id}  {}  {rest}", job.pgid),
                    None => shown,
                }
            }
            // At the terminal, where each job runs and for how long.
            (false, false) if io.tty() => jobs::with_detail(format_job(job, color), job, color),
            (false, false) => format_job(job, color),
        };
        writeln!(io.stdout, "{line}").map_err(io_error)?;
    }
    Ok(0)
}

/// The job `fg` or `bg` without a number works on: the most recent one, or
/// the one picked from a list when several qualify at the terminal.
/// `Ok(None)`: the list was closed.
fn chosen(
    shell: &Shell,
    args: &[String],
    qualifies: impl Fn(&jobs::Job) -> bool,
    title: &str,
) -> Result<Option<usize>, ShellError> {
    if spec(args).is_some() {
        return shell.jobs.find(spec(args)).map(Some);
    }
    let candidates: Vec<usize> = (0..shell.jobs.jobs.len())
        .filter(|index| qualifies(&shell.jobs.jobs[*index]))
        .collect();
    let at_terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if candidates.len() < 2 || !at_terminal {
        return match candidates.last() {
            Some(index) => Ok(Some(*index)),
            None => shell.jobs.find(None).map(Some),
        };
    }
    // Most recent first.
    let items: Vec<hzksh_api::PickItem> = candidates
        .iter()
        .rev()
        .map(|index| {
            let job = &shell.jobs.jobs[*index];
            hzksh_api::PickItem {
                value: format!(
                    "[{}]  {}  {}",
                    job.id,
                    crate::i18n::tr(job.describe()),
                    job.text
                ),
                detail: jobs::job_detail(job),
                tags: 0,
            }
        })
        .collect();
    let pick = hzksh_api::Pick {
        title: crate::i18n::tr(title).into_owned(),
        items: items.clone(),
        ..hzksh_api::Pick::default()
    };
    let Some(value) =
        crate::picker::run(pick, &shell.cwd).and_then(|values| values.into_iter().next())
    else {
        return Ok(None);
    };
    let position = items.iter().position(|item| item.value == value);
    Ok(position.map(|at| candidates[candidates.len() - 1 - at]))
}

/// Resumes a job in the foreground and waits for it.
pub fn fg(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    shell.jobs.poll();
    let Some(index) = chosen(shell, args, |job| !job.is_done(), "bring to the foreground")? else {
        return Ok(1);
    };
    let Some(control) = &shell.job_control else {
        return Err(ShellError::new(
            JOB_CONTROL_DISABLED,
            "fg: no job control in this shell",
        ));
    };
    // Still published while in the foreground: the hangup reaches it.
    let mut job = shell.jobs.jobs.remove(index);
    writeln!(io.stderr, "[{}]  continued  {}", job.id, job.text).map_err(io_error)?;
    control.give_terminal(job.pgid);
    let resumed = jobs::continue_job(&mut job);
    if resumed.is_ok() {
        jobs::wait_job(&mut job);
    }
    control.reclaim_terminal();
    if resumed.is_err() {
        jobs::reap_later(&job);
    }
    jobs::publish(&shell.jobs);
    resumed?;
    if job.is_stopped() {
        writeln!(io.stderr, "\n[{}]  suspended  {}", job.id, job.text).map_err(io_error)?;
        shell.jobs.jobs.push(job);
        jobs::publish(&shell.jobs);
        return Ok(STATUS_STOPPED);
    }
    Ok(job.status())
}

/// Resumes a stopped job in the background.
pub fn bg(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    shell.jobs.poll();
    let Some(index) = chosen(
        shell,
        args,
        jobs::Job::is_stopped,
        "go on in the background",
    )?
    else {
        return Ok(1);
    };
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
            return shell.jobs.remove(position).status();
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
/// The status of the first job of `operands` (or of any job) to finish, and
/// the pid of its last process (`$!` of that job).
fn wait_any(shell: &mut Shell, operands: &[String]) -> (i32, Option<i32>) {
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
                let job = shell.jobs.remove(position);
                let pid = job.procs.last().map(|(pid, _)| pid.as_raw());
                return (job.status(), pid);
            }
        }
        if !alive {
            return (STATUS_NOT_CHILD, None);
        }
        if jobs::interrupted() {
            return (STATUS_INTERRUPTED, None);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// `wait [-n] [-p var] [%n | pid]...`: waits for the jobs named, or for
/// every job. The status is the last one waited for; `-p` stores the pid
/// of the job `-n` waited for.
pub fn wait(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut any = false;
    let mut store = None;
    let mut rest = &args[1..];
    loop {
        match rest.first().map(String::as_str) {
            Some("-n") => any = true,
            Some("-p") => {
                let Some(name) = rest.get(1) else {
                    return Err(ShellError::new(
                        "BUILTIN_USAGE",
                        "wait: -p: needs a variable name",
                    ));
                };
                store = Some(name.clone());
                rest = &rest[1..];
            }
            Some("--") => {
                rest = &rest[1..];
                break;
            }
            _ => break,
        }
        rest = &rest[1..];
    }
    if any {
        let (status, pid) = wait_any(shell, rest);
        if let Some(name) = store {
            match pid {
                Some(pid) => crate::exec::assign(shell, &name, &pid.to_string())?,
                None => {
                    shell.vars.unset(&name);
                }
            }
        }
        return Ok(status);
    }
    let args: Vec<String> = std::iter::once(args[0].clone())
        .chain(rest.iter().cloned())
        .collect();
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

/// `kill -l [n|NAME]...`: signal names; for each number its name (of
/// `n - 128` for a status above 128) and for each name its number.
fn list_signals(args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let name = |signal: Signal| signal.as_str().trim_start_matches("SIG").to_owned();
    if args.is_empty() {
        let all: Vec<String> = Signal::iterator()
            .map(|signal| format!("{}) {}", signal as i32, name(signal)))
            .collect();
        writeln!(io.stdout, "{}", all.join(" ")).map_err(io_error)?;
        return Ok(0);
    }
    let mut status = 0;
    for text in args {
        let shown = match text.parse::<i32>() {
            Ok(number) => {
                let number = if number > 128 { number - 128 } else { number };
                Signal::try_from(number).map(name).ok()
            }
            Err(_) => parse_signal(text)
                .ok()
                .map(|signal| (signal as i32).to_string()),
        };
        let Some(shown) = shown else {
            let message = format!("kill: {text}: invalid signal");
            let line = crate::error::line(&message, false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
            continue;
        };
        writeln!(io.stdout, "{shown}").map_err(io_error)?;
    }
    Ok(status)
}

/// `kill [-s SIG | -SIG] %n|pid...` sends a signal (TERM by default) to
/// jobs and processes. A stopped job also gets CONT so it can act on it.
pub fn kill(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut rest = &args[1..];
    // `None`: signal 0, which only checks that the process exists.
    let mut signal = Some(Signal::SIGTERM);
    let parse = |name: &str| match name {
        "0" => Ok(None),
        _ => parse_signal(name).map(Some),
    };
    match rest.first().map(String::as_str) {
        Some("-l" | "-L") => return list_signals(&rest[1..], io),
        Some("-s" | "-n") => {
            let name = rest
                .get(1)
                .ok_or_else(|| usage_error("kill: -s needs a signal"))?;
            signal = parse(name)?;
            rest = &rest[2..];
        }
        Some("--") => rest = &rest[1..],
        // `-9`, `-KILL`, `-SIGKILL`. A negative pid needs `--` first.
        Some(flag) if flag.len() > 1 && flag.starts_with('-') => {
            signal = parse(&flag[1..])?;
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
                    if signal.is_some() && job.is_stopped() && signal != Some(Signal::SIGSTOP) {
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
/// `disown [-ahr] [%job...]`: forgets jobs, so the shell neither lists
/// nor hangs them up. `-h` keeps them listed and only spares them the
/// hangup; `-a` takes every job, `-r` only the running ones.
pub fn disown(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let (mut keep, mut all, mut running) = (false, false, false);
    let mut operands = &args[1..];
    while let Some(flags) = operands
        .first()
        .and_then(|a| a.strip_prefix('-'))
        .filter(|f| !f.is_empty())
    {
        for flag in flags.chars() {
            match flag {
                'h' => keep = true,
                'a' => all = true,
                'r' => running = true,
                other => return Err(usage_error(&format!("disown: -{other}: invalid option"))),
            }
        }
        operands = &operands[1..];
    }
    shell.jobs.poll();
    let mut picked: Vec<usize> = Vec::new();
    match (operands.is_empty(), all || running) {
        (true, true) => picked.extend(0..shell.jobs.jobs.len()),
        (true, false) => picked.push(shell.jobs.find(None)?),
        (false, _) => {
            for operand in operands {
                let index = job_index(shell, operand).ok_or_else(|| {
                    ShellError::new(JOB_NOT_CHILD, format!("disown: {operand}: no such job"))
                })?;
                picked.push(index);
            }
        }
    }
    if running {
        picked.retain(|index| {
            let job = &shell.jobs.jobs[*index];
            !job.is_done() && !job.is_stopped()
        });
    }
    picked.sort_unstable();
    picked.dedup();
    for index in picked.into_iter().rev() {
        match keep {
            true => shell.jobs.jobs[index].nohup = true,
            false => jobs::reap_later(&shell.jobs.remove(index)),
        }
    }
    jobs::publish(&shell.jobs);
    Ok(0)
}

fn usage_error(message: &str) -> ShellError {
    ShellError::new("BUILTIN_USAGE", message)
}
