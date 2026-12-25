//! Builtins that run other commands: `eval`, `exec`, `command`, `hash`.

use std::io::Write;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::process::CommandExt;
use std::process::Command as Process;

use super::core::{Kind, kinds, quote};
use super::io_error;
use crate::ShellError;
use crate::exec::redirect::{Io, StdIo, Streams};
use crate::exec::{CMD_NOT_FOUND, EXEC_SPAWN_FAILED};
use crate::shell::Shell;

const EXEC_REDIRECT_FAILED: &str = "EXEC_REDIRECT_FAILED";
const STATUS_NOT_FOUND: i32 = 127;
const STATUS_NOT_EXECUTABLE: i32 = 126;

/// `eval args...`: runs the arguments, joined by spaces, as a command line.
pub fn eval(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let source = args[1..].join(" ");
    if source.trim().is_empty() {
        return Ok(0);
    }
    let aliases = &shell.aliases;
    let program = crate::parse::parse(&source, &|n: &str| aliases.get(n).cloned())?;
    io.stdout.flush().map_err(io_error)?;
    crate::error::from_here(|| {
        crate::exec::nested(shell, "eval", |shell| {
            Ok(crate::exec::run_program(shell, &program, &io.streams))
        })
    })
}

/// `exec > file`: the redirections stay on the shell's own streams.
/// Descriptors 3 and up go in the shell's table (see `ShellFds`).
fn redirect_shell(shell: &mut Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    for (number, fd) in std::mem::take(&mut io.streams.1) {
        match fd {
            Some(fd) => shell.fds.insert(number, fd),
            None => shell.fds.remove(&number),
        };
    }
    io.stdout.flush().map_err(io_error)?;
    for (target, stream) in (0..).zip(&io.streams.0) {
        let Io::Fd(fd) = stream else {
            continue;
        };
        if let Some(running) = shell.in_process() {
            // SAFETY: only borrowed to be copied; a closed one fails there.
            let current = unsafe { BorrowedFd::borrow_raw(target) };
            let saved = current.try_clone_to_owned().ok();
            running.replaced.push((target, saved));
        }
        // SAFETY: dup2 onto 0-2 only replaces the shell's standard streams.
        if unsafe { nix::libc::dup2(fd.as_raw_fd(), target) } < 0 {
            let error = std::io::Error::last_os_error();
            return Err(ShellError::new(
                EXEC_REDIRECT_FAILED,
                format!("exec: {error}"),
            ));
        }
    }
    Ok(0)
}

/// `exec command args...` replaces the shell with `command`; `exec` with
/// only redirections applies them to the shell itself. In a `$(...)` the
/// shell stays: the command runs as a child and ends the substitution.
pub fn exec(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    // `exec -a name cmd`: the program sees `name` as its `argv[0]`; `-c`
    // starts it with an empty environment.
    let mut rest = &args[1..];
    let mut argv0: Option<&str> = None;
    let mut clean_env = false;
    while let Some(flag) = rest
        .first()
        .filter(|arg| arg.starts_with('-') && arg.len() > 1)
    {
        match flag.as_str() {
            "-a" => {
                let name = rest
                    .get(1)
                    .ok_or_else(|| ShellError::new("BUILTIN_USAGE", "exec: -a: needs a name"))?;
                argv0 = Some(name);
                rest = &rest[2..];
            }
            "-c" => {
                clean_env = true;
                rest = &rest[1..];
            }
            "--" => {
                rest = &rest[1..];
                break;
            }
            other => {
                let message = format!("exec: {other}: unknown option");
                return Err(ShellError::new("BUILTIN_USAGE", message));
            }
        }
    }
    let Some(name) = rest.first() else {
        return redirect_shell(shell, io);
    };
    let in_substitution = shell.in_process().is_some();
    // A script that cannot `exec` stops there; a terminal stays open.
    let stops = in_substitution || shell.job_control.is_none();
    let Some(path) = shell.find_executable(name) else {
        if stops {
            shell.exit_requested = Some(STATUS_NOT_FOUND);
        }
        return Err(ShellError::new(
            CMD_NOT_FOUND,
            format!("exec: {name}: not found"),
        ));
    };
    io.stdout.flush().map_err(io_error)?;
    let streams = std::mem::replace(&mut io.streams, Streams::inherit());
    let child_fds = streams.child_fds(&shell.fds);
    let _extra = streams.1;
    let [stdin, stdout, stderr] = streams.0;
    let mut process = Process::new(path);
    crate::exec::redirect::pass_fds(&mut process, child_fds);
    let environment: Vec<_> = match clean_env {
        true => Vec::new(),
        false => shell
            .vars
            .exported()
            .map(|(name, value)| (crate::bytes::os(name), crate::bytes::os(value)))
            .collect(),
    };
    process
        .arg0(crate::bytes::os(argv0.unwrap_or(name)))
        .args(rest[1..].iter().map(|arg| crate::bytes::os(arg)))
        .env_clear()
        .envs(environment)
        .current_dir(&shell.cwd)
        .stdin(stdin.into_stdio())
        .stdout(stdout.into_stdio())
        .stderr(stderr.into_stdio());
    // SAFETY: reset_signals only restores default signal dispositions.
    unsafe {
        process.pre_exec(|| {
            crate::exec::jobs::reset_signals();
            Ok(())
        })
    };
    let error = match in_substitution {
        true => match process.status() {
            Ok(status) => {
                if let Some(running) = shell.in_process() {
                    running.execed = true;
                }
                let code = crate::exec::exit_code(status);
                shell.exit_requested = Some(code);
                return Ok(code);
            }
            Err(error) => error,
        },
        // Only returns when the program could not be started.
        false => process.exec(),
    };
    if stops {
        shell.exit_requested = Some(STATUS_NOT_EXECUTABLE);
    }
    Err(ShellError::new(
        EXEC_SPAWN_FAILED,
        format!("exec: {name}: {error}"),
    ))
}

/// How `command -v` names what runs for `name`.
fn short(name: &str, kind: &Kind) -> String {
    match kind {
        Kind::Alias(value) => format!("alias {name}={}", quote(value)),
        Kind::File(path) => path.display().to_string(),
        Kind::Keyword | Kind::Function | Kind::Builtin | Kind::Plugin(_) => name.to_owned(),
    }
}

/// `builtin` with no command: nothing to run (`builtin name args` is
/// handled by the executor).
pub fn builtin(_: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    match args.get(1) {
        Some(name) => Err(ShellError::new(
            CMD_NOT_FOUND,
            format!("builtin: {name}: not a shell builtin"),
        )),
        None => Ok(0),
    }
}

/// `enable` lists the builtins; `enable -n name` turns one off (a file or
/// function of that name runs instead), `enable name` back on.
pub fn enable(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let disable = args.get(1).is_some_and(|flag| flag == "-n");
    let names = &args[1 + usize::from(disable)..];
    if names.is_empty() {
        let mut lines: Vec<String> = match disable {
            true => shell
                .disabled_builtins
                .keys()
                .map(|n| format!("enable -n {n}"))
                .collect(),
            false => shell
                .builtins
                .keys()
                .map(|n| format!("enable {n}"))
                .collect(),
        };
        lines.sort();
        for line in lines {
            writeln!(io.stdout, "{line}").map_err(io_error)?;
        }
        return Ok(0);
    }
    let mut status = 0;
    for name in names {
        let moved = match disable {
            true => shell
                .builtins
                .remove_entry(name.as_str())
                .map(|(key, value)| shell.disabled_builtins.insert(key, value)),
            false => shell
                .disabled_builtins
                .remove_entry(name.as_str())
                .map(|(key, value)| shell.builtins.insert(key, value)),
        };
        let known = moved.is_some()
            || match disable {
                true => shell.disabled_builtins.contains_key(name.as_str()),
                false => shell.builtins.contains_key(name.as_str()),
            };
        if !known {
            let line = crate::error::line(&format!("enable: {name}: not a shell builtin"), false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
        }
    }
    Ok(status)
}

/// `suspend`: stops the shell until a `SIGCONT` (from the shell that
/// started it). A login shell refuses unless `-f`.
pub fn suspend(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let force = args.get(1).is_some_and(|flag| flag == "-f");
    if shell.login && !force {
        return Err(ShellError::new(
            "BUILTIN_USAGE",
            "suspend: cannot suspend a login shell (use -f)",
        ));
    }
    nix::sys::signal::kill(nix::unistd::getpid(), nix::sys::signal::Signal::SIGSTOP)
        .map_err(|errno| ShellError::new("BUILTIN_USAGE", format!("suspend: {}", errno.desc())))?;
    Ok(0)
}

/// `command -v name...` prints what runs for each name; `command -V`
/// describes it like `type`. Running a command through `command`
/// (skipping functions) is handled by the executor.
pub fn command(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let Some(flag) = args.get(1) else {
        return Ok(0);
    };
    if flag == "-V" {
        let mut typed = vec!["type".to_owned()];
        typed.extend_from_slice(&args[2..]);
        return super::core::type_of(shell, &typed, io);
    }
    if flag != "-v" {
        let message = format!("command: {flag}: unknown option");
        return Err(ShellError::new("BUILTIN_USAGE", message));
    }
    let mut status = 0;
    for name in &args[2..] {
        let Some(kind) = kinds(shell, name, false).into_iter().next() else {
            status = 1;
            continue;
        };
        writeln!(io.stdout, "{}", short(name, &kind)).map_err(io_error)?;
    }
    Ok(status)
}

/// `hash` lists the remembered command paths, `hash -r` forgets them and
/// `hash name...` looks names up now.
pub fn hash(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.get(1).is_some_and(|flag| flag == "-r") {
        shell.path_cache.clear();
        crate::wsl_path::rescan(shell.vars.get("PATH").unwrap_or_default());
        return Ok(0);
    }
    if args.len() == 1 {
        let mut entries: Vec<_> = shell.path_cache.entries().collect();
        entries.sort_unstable();
        for (name, path) in entries {
            writeln!(io.stdout, "{name}={}", path.display()).map_err(io_error)?;
        }
        return Ok(0);
    }
    let mut status = 0;
    for name in &args[1..] {
        if shell.find_executable(name).is_none() {
            let line = crate::error::line(&format!("hash: {name}: not found"), false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
        }
    }
    Ok(status)
}
