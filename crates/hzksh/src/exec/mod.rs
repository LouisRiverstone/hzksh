//! Runs parsed programs: lists, `&&`/`||`, pipelines, builtins, externals.

pub mod path_hash;
pub mod redirect;

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command as Process};

use crate::ShellError;
use crate::parse::ast::{AndOr, Command, Connector, Pipeline, Program, SimpleCommand};
use crate::parse::expand::{ExpandEnv, expand_joined, expand_words};
use crate::parse::parse;
use crate::shell::{Builtin, Shell};
use redirect::{Io, StdIo, Streams};

pub const CMD_NOT_FOUND: &str = "CMD_NOT_FOUND";
pub const EXEC_SPAWN_FAILED: &str = "EXEC_SPAWN_FAILED";

/// Status used when the shell itself fails before running a command.
const STATUS_FAILURE: i32 = 1;
const STATUS_NOT_FOUND: i32 = 127;
const STATUS_NOT_EXECUTABLE: i32 = 126;

/// Writes an error to a stream (the command's stderr, so `2>/dev/null`
/// silences shell errors about that command too).
fn report(stderr: &Io, error: &ShellError) {
    let line = format!("hzksh: {}\n", error.message);
    let Io::Fd(fd) = stderr else {
        let _ = io::stderr().write_all(line.as_bytes());
        return;
    };
    if let Ok(copy) = fd.try_clone() {
        let _ = File::from(copy).write_all(line.as_bytes());
    }
}

struct Expander<'a> {
    shell: &'a mut Shell,
}

impl ExpandEnv for Expander<'_> {
    fn var(&self, name: &str) -> Option<String> {
        self.shell.var(name)
    }

    fn set_var(&mut self, name: &str, value: &str) {
        self.shell.vars.set(name, value);
    }

    fn command_output(&mut self, source: &str) -> Result<String, ShellError> {
        capture(self.shell, source)
    }
}

/// Runs `source` with stdout captured, like `$(...)`. Variable and directory
/// changes made inside do not leak out, as with zsh's subshell.
pub fn capture(shell: &mut Shell, source: &str) -> Result<String, ShellError> {
    let program = parse_with_aliases(shell, source)?;
    let spawn_error = |error: io::Error| ShellError::new(EXEC_SPAWN_FAILED, error.to_string());
    let (mut reader, writer) = io::pipe().map_err(spawn_error)?;
    let reading = std::thread::spawn(move || {
        let mut output = Vec::new();
        reader.read_to_end(&mut output).map(|_| output)
    });

    let saved_vars = shell.vars.clone();
    let saved_cwd = shell.cwd.clone();
    let base = Streams([Io::Inherit, Io::Fd(writer.into()), Io::Inherit]);
    let status = run_program(shell, &program, &base);
    drop(base);
    shell.vars = saved_vars;
    if shell.cwd != saved_cwd {
        let _ = shell.set_cwd(&saved_cwd);
    }
    shell.last_status = status;

    let output = reading
        .join()
        .map_err(|_| ShellError::new(EXEC_SPAWN_FAILED, "output reader panicked"))?
        .map_err(spawn_error)?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

fn parse_with_aliases(shell: &Shell, source: &str) -> Result<Program, ShellError> {
    let aliases = &shell.aliases;
    parse(source, &|name: &str| aliases.get(name).cloned())
}

/// Parses and runs one line, printing errors. Returns the exit status.
pub fn run_line(shell: &mut Shell, source: &str) -> i32 {
    let program = match parse_with_aliases(shell, source) {
        Ok(program) => program,
        Err(error) => {
            report(&Io::Inherit, &error);
            shell.last_status = STATUS_FAILURE;
            return STATUS_FAILURE;
        }
    };
    run_program(shell, &program, &Streams::inherit())
}

pub fn run_program(shell: &mut Shell, program: &Program, base: &Streams) -> i32 {
    for item in &program.items {
        // shortcut: `&` runs in the foreground until job control (step 4).
        let status = run_and_or(shell, &item.and_or, base);
        shell.last_status = status;
        if shell.exit_requested.is_some() {
            break;
        }
    }
    shell.last_status
}

fn run_and_or(shell: &mut Shell, and_or: &AndOr, base: &Streams) -> i32 {
    let mut status = run_pipeline(shell, &and_or.first, base);
    for (connector, pipeline) in &and_or.rest {
        shell.last_status = status;
        let should_run = match connector {
            Connector::And => status == 0,
            Connector::Or => status != 0,
        };
        if should_run && shell.exit_requested.is_none() {
            status = run_pipeline(shell, pipeline, base);
        }
    }
    status
}

enum Target {
    Builtin(Builtin),
    External(PathBuf),
    /// Only assignments: they apply to the shell itself.
    AssignOnly,
}

struct Stage {
    target: Target,
    args: Vec<String>,
    assignments: Vec<(String, String)>,
    streams: Streams,
}

fn resolve(shell: &mut Shell, name: &str) -> Result<Target, ShellError> {
    if let Some(builtin) = shell.builtins.get(name) {
        return Ok(Target::Builtin(*builtin));
    }
    shell
        .find_executable(name)
        .map(Target::External)
        .ok_or_else(|| ShellError::new(CMD_NOT_FOUND, format!("command not found: {name}")))
}

/// Expands a simple command and sets up its streams.
fn prepare(
    shell: &mut Shell,
    command: &SimpleCommand,
    mut streams: Streams,
) -> Result<Stage, (ShellError, Streams)> {
    let mut expander = Expander { shell };
    let expanded = (|| {
        let mut assignments = Vec::new();
        for assignment in &command.assignments {
            let value = expand_joined(&assignment.value, &mut expander)?;
            assignments.push((assignment.name.clone(), value));
        }
        let args = expand_words(&command.words, &mut expander)?;
        let mut redirects = Vec::new();
        for redirect in &command.redirects {
            let target = expand_joined(&redirect.target, &mut expander)?;
            redirects.push((redirect.fd, redirect.kind, target));
        }
        Ok((assignments, args, redirects))
    })();
    let (assignments, args, redirects) = match expanded {
        Ok(parts) => parts,
        Err(error) => return Err((error, streams)),
    };
    for (fd, kind, target) in &redirects {
        if let Err(error) = streams.apply(*fd, *kind, target, &shell.cwd) {
            return Err((error, streams));
        }
    }
    let Some(name) = args.first() else {
        return Ok(Stage {
            target: Target::AssignOnly,
            args,
            assignments,
            streams,
        });
    };
    match resolve(shell, name) {
        Ok(target) => Ok(Stage {
            target,
            args,
            assignments,
            streams,
        }),
        Err(error) => Err((error, streams)),
    }
}

fn spawn(shell: &Shell, stage: Stage) -> Result<Child, (ShellError, Io)> {
    let Target::External(path) = &stage.target else {
        return Err((
            ShellError::new(EXEC_SPAWN_FAILED, "not an external command"),
            Io::Inherit,
        ));
    };
    let [stdin, stdout, stderr] = stage.streams.0;
    let error_stream = stderr.try_clone().unwrap_or(Io::Inherit);
    let mut process = Process::new(path);
    process
        .arg0(&stage.args[0])
        .args(&stage.args[1..])
        .env_clear()
        .envs(shell.vars.exported())
        .envs(stage.assignments.iter().map(|(k, v)| (k, v)))
        .current_dir(&shell.cwd)
        .stdin(stdin.into_stdio())
        .stdout(stdout.into_stdio())
        .stderr(stderr.into_stdio());
    process.spawn().map_err(|error| {
        let message = format!("{}: {error}", stage.args[0]);
        (ShellError::new(EXEC_SPAWN_FAILED, message), error_stream)
    })
}

/// Runs a builtin in the shell process. `VAR=x builtin` sets the variables
/// only for the duration of the builtin.
fn run_in_process(shell: &mut Shell, builtin: Builtin, stage: Stage) -> i32 {
    let error_stream = stage.streams.0[2].try_clone().unwrap_or(Io::Inherit);
    let saved: Vec<_> = stage
        .assignments
        .iter()
        .map(|(name, value)| {
            let previous = shell.vars.unset(name);
            shell.vars.export(name, Some(value));
            (name.clone(), previous)
        })
        .collect();
    let mut stdio = StdIo::from_streams(stage.streams);
    let status = match builtin(shell, &stage.args, &mut stdio) {
        Ok(status) => status,
        Err(error) => {
            report(&error_stream, &error);
            STATUS_FAILURE
        }
    };
    let _ = stdio.stdout.flush();
    for (name, previous) in saved {
        shell.vars.restore(&name, previous);
    }
    status
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    128 + status.signal().unwrap_or(0)
}

fn status_of(error: &ShellError) -> i32 {
    match error.code {
        CMD_NOT_FOUND => STATUS_NOT_FOUND,
        EXEC_SPAWN_FAILED => STATUS_NOT_EXECUTABLE,
        _ => STATUS_FAILURE,
    }
}

/// Per-stage outcome while the pipeline is running.
enum Running {
    Child(Child),
    Pending(Stage),
    Done(i32),
}

/// Builds the streams of every stage: pipes between them, then the base
/// streams at both ends.
fn pipeline_streams(count: usize, base: &Streams) -> Result<Vec<Streams>, ShellError> {
    let spawn_error = |error: io::Error| ShellError::new(EXEC_SPAWN_FAILED, error.to_string());
    let mut all = Vec::with_capacity(count);
    let mut next_stdin = base.0[0].try_clone().map_err(spawn_error)?;
    for index in 0..count {
        let stdin = std::mem::replace(&mut next_stdin, Io::Inherit);
        let stdout = match index + 1 == count {
            true => base.0[1].try_clone().map_err(spawn_error)?,
            false => {
                let (reader, writer) = io::pipe().map_err(spawn_error)?;
                next_stdin = Io::Fd(reader.into());
                Io::Fd(writer.into())
            }
        };
        let stderr = base.0[2].try_clone().map_err(spawn_error)?;
        all.push(Streams([stdin, stdout, stderr]));
    }
    Ok(all)
}

fn run_pipeline(shell: &mut Shell, pipeline: &Pipeline, base: &Streams) -> i32 {
    let status = run_stages(shell, pipeline, base);
    match pipeline.negated {
        true => i32::from(status == 0),
        false => status,
    }
}

/// Externals are all started first; builtins then run in order. Waiting on
/// the children last lets data flow through every pipe.
// shortcut: two adjacent builtins share a kernel pipe (64 KiB); a builtin
// writing more than that to another builtin would block. Use a thread per
// builtin if that ever matters.
fn run_stages(shell: &mut Shell, pipeline: &Pipeline, base: &Streams) -> i32 {
    let streams = match pipeline_streams(pipeline.commands.len(), base) {
        Ok(streams) => streams,
        Err(error) => {
            report(&base.0[2], &error);
            return STATUS_FAILURE;
        }
    };
    let mut running = Vec::with_capacity(streams.len());
    for (command, stage_streams) in pipeline.commands.iter().zip(streams) {
        let Command::Simple(simple) = command;
        let state = match prepare(shell, simple, stage_streams) {
            Err((error, streams)) => {
                report(&streams.0[2], &error);
                Running::Done(status_of(&error))
            }
            Ok(stage) if matches!(stage.target, Target::External(_)) => match spawn(shell, stage) {
                Ok(child) => Running::Child(child),
                Err((error, stderr)) => {
                    report(&stderr, &error);
                    Running::Done(status_of(&error))
                }
            },
            Ok(stage) => Running::Pending(stage),
        };
        running.push(state);
    }

    // Builtins first: an external writing into a builtin must not be waited
    // on before the builtin drains its pipe.
    let running: Vec<Running> = running
        .into_iter()
        .map(|state| match state {
            Running::Pending(stage) => Running::Done(finish_in_process(shell, stage)),
            other => other,
        })
        .collect();
    let statuses: Vec<i32> = running
        .into_iter()
        .map(|state| match state {
            Running::Done(status) => status,
            Running::Pending(_) => STATUS_FAILURE,
            Running::Child(mut child) => child.wait().map_or(STATUS_FAILURE, exit_code),
        })
        .collect();
    statuses.last().copied().unwrap_or(0)
}

fn finish_in_process(shell: &mut Shell, stage: Stage) -> i32 {
    match stage.target {
        Target::Builtin(builtin) => run_in_process(shell, builtin, stage),
        Target::AssignOnly => {
            for (name, value) in &stage.assignments {
                shell.vars.set(name, value);
            }
            0
        }
        Target::External(_) => STATUS_FAILURE,
    }
}

#[cfg(test)]
mod tests;
