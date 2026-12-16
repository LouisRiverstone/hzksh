//! Blocks (`if`, loops, `case`, `{ }`, `( )`, `(( ))`) and shell functions.

use std::sync::Arc;

use nix::unistd::{ForkResult, Pid, fork, setpgid};

use super::jobs;
use super::redirect::Streams;
use super::{EXEC_SPAWN_FAILED, Expander, STATUS_FAILURE, report, run_commands, run_program};
use crate::ShellError;
use crate::parse::ast::{CaseArm, CaseEnd, Command, Compound, Redirect, Word};
use crate::parse::expand::{arithmetic_status, expand_joined, expand_pattern, expand_words};
use crate::shell::{Flow, Shell};

/// Nested function calls allowed before giving up.
/// Each call takes stack in the shell process.
pub const MAX_FUNCTION_DEPTH: usize = 200;
pub const FUNCTION_TOO_DEEP: &str = "FUNCTION_TOO_DEEP";

/// Whether `command` runs inside the shell process (a block, a function
/// definition) rather than as a pipeline stage of its own. A subshell always
/// forks.
pub fn runs_in_shell(command: &Command) -> bool {
    match command {
        Command::Simple(_) => false,
        Command::Function { .. } => true,
        Command::Compound(compound, _) => !matches!(compound, Compound::Subshell(_)),
    }
}

fn with_redirects(
    shell: &mut Shell,
    redirects: &[Redirect],
    base: &Streams,
) -> Result<Streams, ShellError> {
    let mut streams = base
        .try_clone()
        .map_err(|error| ShellError::new(EXEC_SPAWN_FAILED, error.to_string()))?;
    for redirect in redirects {
        let target = expand_joined(&redirect.target, &mut Expander { shell })?;
        let noclobber = shell.options.noclobber;
        let fd = crate::exec::redirect::named_fd(
            shell,
            &streams,
            redirect.fd,
            redirect.kind,
            &target,
            redirect.var.as_deref(),
        );
        streams.apply(
            fd,
            redirect.kind,
            &target,
            &shell.cwd,
            noclobber,
            &shell.fds,
        )?;
    }
    Ok(streams)
}

/// Runs a block or defines a function in the shell process.
pub fn run_in_shell(shell: &mut Shell, command: &Command, base: &Streams) -> i32 {
    let (compound, redirects) = match command {
        Command::Simple(_) => return run_commands(shell, std::slice::from_ref(command), base),
        Command::Function { name, body } => {
            shell.functions.insert(name.clone(), Arc::clone(body));
            return 0;
        }
        Command::Compound(compound, redirects) => (compound, redirects),
    };
    let streams = match with_redirects(shell, redirects, base) {
        Ok(streams) => streams,
        Err(error) => {
            report(&base.0[2], &error);
            return STATUS_FAILURE;
        }
    };
    let result = match compound {
        Compound::Group(body) | Compound::Subshell(body) => Ok(run_program(shell, body, &streams)),
        Compound::If {
            branches,
            otherwise,
        } => Ok(run_if(shell, branches, otherwise.as_ref(), &streams)),
        Compound::For { var, words, body } => run_for(shell, var, words.as_deref(), body, &streams),
        Compound::Select { var, words, body } => {
            run_select(shell, var, words.as_deref(), body, &streams)
        }
        Compound::While {
            condition,
            body,
            until,
        } => Ok(run_while(shell, condition, body, *until, &streams)),
        Compound::Case { subject, arms } => run_case(shell, subject, arms, &streams),
        Compound::Cond(expr) => super::cond::run(shell, expr),
        Compound::Arith(expr) => {
            arithmetic_status(expr, &mut Expander { shell }).map(|value| i32::from(value == 0))
        }
    };
    result.unwrap_or_else(|error| {
        report(&streams.0[2], &error);
        STATUS_FAILURE
    })
}

fn stop_requested(shell: &Shell) -> bool {
    shell.flow.is_some() || shell.exit_requested.is_some() || jobs::interrupted()
}

fn run_if(
    shell: &mut Shell,
    branches: &[(crate::parse::ast::Program, crate::parse::ast::Program)],
    otherwise: Option<&crate::parse::ast::Program>,
    streams: &Streams,
) -> i32 {
    for (condition, body) in branches {
        let status = super::as_condition(shell, |shell| run_program(shell, condition, streams));
        if stop_requested(shell) {
            return status;
        }
        if status == 0 {
            return run_program(shell, body, streams);
        }
    }
    otherwise.map_or(0, |body| run_program(shell, body, streams))
}

/// After a pass through a loop body: whether the loop goes on. Consumes
/// the `break`/`continue` aimed at this loop.
fn next_iteration(shell: &mut Shell) -> bool {
    if shell.exit_requested.is_some() || jobs::interrupted() {
        return false;
    }
    match shell.flow.take() {
        None => true,
        Some(Flow::Break(levels)) => {
            if levels > 1 {
                shell.flow = Some(Flow::Break(levels - 1));
            }
            false
        }
        Some(Flow::Continue(levels)) if levels > 1 => {
            shell.flow = Some(Flow::Continue(levels - 1));
            false
        }
        Some(Flow::Continue(_)) => true,
        Some(flow @ Flow::Return(_)) => {
            shell.flow = Some(flow);
            false
        }
    }
}

/// Runs a loop with `loop_depth` raised, so `break` knows it is inside one.
fn in_loop(shell: &mut Shell, run: impl FnOnce(&mut Shell) -> i32) -> i32 {
    shell.loop_depth += 1;
    let status = run(shell);
    shell.loop_depth -= 1;
    status
}

fn run_for(
    shell: &mut Shell,
    var: &str,
    words: Option<&[Word]>,
    body: &crate::parse::ast::Program,
    streams: &Streams,
) -> Result<i32, ShellError> {
    let items = match words {
        Some(words) => expand_words(words, &mut Expander { shell })?,
        None => shell.positional.clone(),
    };
    Ok(in_loop(shell, |shell| {
        let mut status = 0;
        for item in items {
            shell.vars.set(var, &item);
            status = run_program(shell, body, streams);
            if !next_iteration(shell) {
                break;
            }
        }
        status
    }))
}

/// `select`: shows the words numbered on stderr, reads a choice after
/// `$PS3`, and runs the body with `var` set to the chosen word (empty for
/// a bad number) and `$REPLY` to the line, until `break` or end of input.
fn run_select(
    shell: &mut Shell,
    var: &str,
    words: Option<&[Word]>,
    body: &crate::parse::ast::Program,
    streams: &Streams,
) -> Result<i32, ShellError> {
    use std::io::Write;
    let items = match words {
        Some(words) => expand_words(words, &mut Expander { shell })?,
        None => shell.positional.clone(),
    };
    let copy = streams
        .try_clone()
        .map_err(|error| ShellError::new(EXEC_SPAWN_FAILED, error.to_string()))?;
    let mut stdio = crate::exec::redirect::StdIo::from_streams(copy);
    let width = items.len().to_string().len();
    let menu: String = items
        .iter()
        .enumerate()
        .map(|(index, item)| format!("{:>width$}) {item}\n", index + 1))
        .collect();
    Ok(in_loop(shell, |shell| {
        let mut status = 0;
        let mut show_menu = true;
        loop {
            let prompt = shell.var("PS3").unwrap_or_else(|| "#? ".to_owned());
            let shown = match show_menu {
                true => format!("{menu}{prompt}"),
                false => prompt,
            };
            let _ = stdio.stderr.write_all(shown.as_bytes());
            let _ = stdio.stderr.flush();
            let line = crate::builtins::flow::read_line(&mut *stdio.stdin, b'\n');
            let Ok(Some(line)) = line else {
                let _ = stdio.stderr.write_all(b"\n");
                break;
            };
            let reply = String::from_utf8_lossy(&line).trim().to_owned();
            show_menu = reply.is_empty();
            if reply.is_empty() {
                continue;
            }
            let chosen = reply
                .parse::<usize>()
                .ok()
                .and_then(|number| items.get(number.wrapping_sub(1)));
            shell.vars.set(var, chosen.map_or("", String::as_str));
            shell.vars.set("REPLY", &reply);
            status = run_program(shell, body, streams);
            if !next_iteration(shell) {
                break;
            }
        }
        status
    }))
}

fn run_while(
    shell: &mut Shell,
    condition: &crate::parse::ast::Program,
    body: &crate::parse::ast::Program,
    until: bool,
    streams: &Streams,
) -> i32 {
    in_loop(shell, |shell| {
        let mut status = 0;
        loop {
            let tested = super::as_condition(shell, |shell| run_program(shell, condition, streams));
            if !next_iteration(shell) || (tested == 0) == until {
                break;
            }
            status = run_program(shell, body, streams);
            if !next_iteration(shell) {
                break;
            }
        }
        status
    })
}

fn run_case(
    shell: &mut Shell,
    subject: &Word,
    arms: &[CaseArm],
    streams: &Streams,
) -> Result<i32, ShellError> {
    let text = expand_joined(subject, &mut Expander { shell })?;
    let mut status = 0;
    // After `;&`, the next arm runs without being tested.
    let mut fall_through = false;
    for arm in arms {
        if !fall_through && !arm_matches(shell, arm, &text)? {
            continue;
        }
        status = run_program(shell, &arm.body, streams);
        if stop_requested(shell) {
            return Ok(status);
        }
        match arm.end {
            CaseEnd::Break => return Ok(status),
            CaseEnd::FallThrough => fall_through = true,
            CaseEnd::Continue => fall_through = false,
        }
    }
    Ok(status)
}

fn arm_matches(shell: &mut Shell, arm: &CaseArm, text: &str) -> Result<bool, ShellError> {
    for pattern in &arm.patterns {
        let pattern = expand_pattern(pattern, &mut Expander { shell })?;
        let nocase = shell.options.nocasematch;
        if crate::parse::pattern::Pattern::with_case(&pattern, nocase).matches(text) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Calls a shell function: `args[0]` is its name, the rest become `$1...`.
/// `local` variables are restored when it returns.
pub fn call_function(shell: &mut Shell, body: &Command, args: &[String], streams: &Streams) -> i32 {
    if shell.local_frames.len() >= MAX_FUNCTION_DEPTH {
        let message = format!(
            "{}: maximum nested function level reached ({MAX_FUNCTION_DEPTH})",
            args[0]
        );
        report(&streams.0[2], &ShellError::new(FUNCTION_TOO_DEEP, message));
        return STATUS_FAILURE;
    }
    let saved = std::mem::replace(&mut shell.positional, args[1..].to_vec());
    shell.local_frames.push(Vec::new());
    let status = run_commands(shell, std::slice::from_ref(body), streams);
    if let Some(frame) = shell.local_frames.pop() {
        for (name, previous) in frame.into_iter().rev() {
            shell.vars.restore(&name, previous);
        }
    }
    shell.positional = saved;
    match shell.flow {
        Some(Flow::Return(code)) => {
            shell.flow = None;
            code
        }
        _ => status,
    }
}

/// Runs `command` in a forked copy of the shell (a subshell, or a block in
/// a pipeline). With job control the child joins `pgid`, or leads a new
/// group when `None`.
// shortcut: the child inherits the parent's copies of pipes meant for
// later stages; they close when it exits. Close them in the child if a
// stage ever waits on a later one.
pub fn fork_stage(
    shell: &mut Shell,
    command: &Command,
    streams: &Streams,
    pgid: Option<Pid>,
    others: &[std::os::fd::RawFd],
) -> Result<Pid, ShellError> {
    let terminal = shell
        .job_control
        .as_ref()
        .map(jobs::JobControl::terminal_fd);
    // SAFETY: the child only runs shell code and exits without returning
    // into the caller's frames.
    match unsafe { fork() } {
        Ok(ForkResult::Parent { child }) => {
            if shell.job_control.is_some() {
                let _ = setpgid(child, pgid.unwrap_or(child));
            }
            Ok(child)
        }
        Ok(ForkResult::Child) => {
            for fd in others {
                // SAFETY: these are the other stages' pipe ends, copies the
                // child does not use; closing them here touches nothing else.
                unsafe { nix::libc::close(*fd) };
            }
            if shell.job_control.is_some() {
                let _ = jobs::child_setup(pgid, terminal);
            }
            shell.job_control = None;
            let status = run_in_shell(shell, command, streams);
            // Nothing is buffered in `io::stdout()` (see `ShellFd`).
            std::process::exit(status);
        }
        Err(errno) => Err(ShellError::new(EXEC_SPAWN_FAILED, errno.desc())),
    }
}
