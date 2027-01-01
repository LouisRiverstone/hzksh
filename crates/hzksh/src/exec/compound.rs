//! Blocks (`if`, loops, `case`, `{ }`, `( )`, `(( ))`) and shell functions.

use std::sync::Arc;

use nix::unistd::{ForkResult, Pid, fork, setpgid};

use super::jobs;
use super::redirect::Streams;
use super::{EXEC_SPAWN_FAILED, Expander, STATUS_FAILURE, report, run_commands, run_program};
use crate::ShellError;
use crate::parse::ast::{CaseArm, CaseEnd, Command, Compound, Redirect, Word};
use crate::parse::expand::{expand_joined, expand_pattern, expand_words};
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
            // An exported function carries its new body to child processes.
            let var = crate::shell::Vars::function_var(name);
            if shell.vars.get_var(&var).is_some_and(|var| var.exported) {
                shell.export_function(name);
            }
            // Its lines count from where the text defining it starts.
            match crate::error::location() {
                Some(place) => shell.function_places.insert(
                    name.clone(),
                    crate::error::Place::new(&place.file, place.base),
                ),
                None => shell.function_places.remove(name),
            };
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
        Compound::ArithFor {
            init,
            condition,
            step,
            body,
        } => run_arith_for(shell, [init, condition, step], body, &streams),
        Compound::Cond(expr) => super::cond::run(shell, expr),
        Compound::Coproc { name, body } => start_coproc(shell, name, body, &streams),
        Compound::Arith(expr) => {
            crate::parse::expand::arithmetic_value(expr, &mut Expander { shell })
                .map(|value| i32::from(!value.truthy()))
        }
    };
    result.unwrap_or_else(|error| {
        report(&streams.0[2], &error);
        STATUS_FAILURE
    })
}

/// `coproc NAME command`: starts the command in a forked shell, its stdin
/// and stdout on pipes. The shell keeps the other ends as descriptors from
/// 10 up: `${NAME[0]}` reads the command's output, `${NAME[1]}` writes to
/// its input, `$NAME_PID` is its process.
/// A pipe whose ends close on `exec`, so only the coprocess gets the ends
/// handed to it. (macOS has no `pipe2`: the flag is set right after.)
fn cloexec_pipe() -> nix::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use nix::fcntl::{F_SETFD, FdFlag, fcntl};
    let (read, write) = nix::unistd::pipe()?;
    for end in [&read, &write] {
        fcntl(end, F_SETFD(FdFlag::FD_CLOEXEC))?;
    }
    Ok((read, write))
}

fn start_coproc(
    shell: &mut Shell,
    name: &str,
    body: &Command,
    streams: &Streams,
) -> Result<i32, ShellError> {
    let failed = |errno: nix::errno::Errno| {
        ShellError::new(COPROC_FAILED, format!("coproc: {}", errno.desc()))
    };
    let (to_child, from_parent) = cloexec_pipe().map_err(failed)?;
    let (from_child, to_parent) = cloexec_pipe().map_err(failed)?;
    let mut child_streams = streams
        .try_clone()
        .map_err(|error| ShellError::new(COPROC_FAILED, error.to_string()))?;
    child_streams.0[0] = super::redirect::Io::Fd(to_child);
    child_streams.0[1] = super::redirect::Io::Fd(to_parent);
    let ends = [
        std::os::fd::AsRawFd::as_raw_fd(&from_child),
        std::os::fd::AsRawFd::as_raw_fd(&from_parent),
    ];
    // SAFETY: the child runs shell code on its own copy and exits.
    let child = match unsafe { nix::unistd::fork() }.map_err(failed)? {
        ForkResult::Parent { child } => child,
        ForkResult::Child => {
            shell.subshell += 1;
            crate::builtins::trap::enter_subshell(shell);
            if !shell.keep_group {
                let _ = nix::unistd::setpgid(Pid::from_raw(0), Pid::from_raw(0));
            }
            jobs::reset_signals();
            shell.job_control = None;
            // The parent's ends must close here, or the command would
            // never see end of input.
            for fd in ends {
                let _ = nix::unistd::close(fd);
            }
            let status = super::run_commands(shell, std::slice::from_ref(body), &child_streams);
            let status = crate::builtins::trap::leave_subshell(shell, &child_streams, status);
            std::process::exit(status);
        }
    };
    drop(child_streams);
    if !shell.keep_group {
        let _ = nix::unistd::setpgid(child, child);
    }
    let mut free = (10..).filter(|n| !shell.fds.contains_key(n));
    let (read_fd, write_fd) = match (free.next(), free.next()) {
        (Some(read), Some(write)) => (read, write),
        _ => return Err(ShellError::new(COPROC_FAILED, "coproc: no free descriptor")),
    };
    shell.fds.insert(read_fd, from_child);
    shell.fds.insert(write_fd, from_parent);
    shell.vars.unset(name);
    shell.vars.set_element(name, "0", &read_fd.to_string());
    shell.vars.set_element(name, "1", &write_fd.to_string());
    shell.vars.set(&format!("{name}_PID"), &child.to_string());
    shell.jobs.add(child, vec![child], format!("coproc {name}"));
    shell.last_background = Some(child.as_raw());
    Ok(0)
}

const COPROC_FAILED: &str = "COPROC_FAILED";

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
            super::export_if_all(shell, var);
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
            let prompt = shell.var("PS3").unwrap_or_else(|| select_prompt(shell));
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

/// `for ((init; condition; step))`: like `init; while ((condition)); do
/// body; step; done`, with `continue` still running the step.
fn run_arith_for(
    shell: &mut Shell,
    [init, condition, step]: [&String; 3],
    body: &crate::parse::ast::Program,
    streams: &Streams,
) -> Result<i32, ShellError> {
    let eval = |shell: &mut Shell, expr: &str| match expr.is_empty() {
        true => Ok(1),
        false => super::arithmetic(shell, expr),
    };
    eval(shell, init)?;
    let mut failure = None;
    let status = in_loop(shell, |shell| {
        let mut status = 0;
        loop {
            match eval(shell, condition) {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
            status = run_program(shell, body, streams);
            if !next_iteration(shell) {
                break;
            }
            if let Err(error) = eval(shell, step) {
                failure = Some(error);
                break;
            }
        }
        status
    });
    match failure {
        Some(error) => Err(error),
        None => Ok(status),
    }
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
    shell.calls.push((args[0].clone(), shell.lineno));
    let defined = shell.function_places.get(&args[0]).cloned();
    let caller = defined.map(|place| crate::error::set_location(Some(place)));
    let status = run_commands(shell, std::slice::from_ref(body), streams);
    if let Some(caller) = caller {
        crate::error::set_location(caller);
        if let Some(line) = crate::error::location().map(|place| place.line) {
            shell.lineno = line;
        }
    }
    if matches!(shell.flow, Some(Flow::Return(_)) | None) {
        crate::builtins::trap::run_return(shell, streams);
    }
    shell.calls.pop();
    shell.traps.err_depth = shell.traps.err_depth.min(shell.calls.len());
    let depth = shell.local_frames.len();
    if let Some((_, before)) = shell.local_options.pop_if(|(at, _)| *at == depth) {
        shell.options.restore_set(before);
    }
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
            shell.subshell += 1;
            crate::builtins::trap::enter_subshell(shell);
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
            let status = crate::builtins::trap::leave_subshell(shell, streams, status);
            // Nothing is buffered in `io::stdout()` (see `ShellFd`).
            std::process::exit(status);
        }
        Err(errno) => Err(ShellError::new(EXEC_SPAWN_FAILED, errno.desc())),
    }
}

/// The `select` prompt when `$PS3` is unset: `[prompt] select`, else `#? `.
fn select_prompt(shell: &Shell) -> String {
    shell
        .config
        .section("prompt")
        .and_then(|prompt| prompt.get("select"))
        .and_then(toml::Value::as_str)
        .map_or_else(|| "#? ".to_owned(), |text| format!("{} ", text.trim_end()))
}
