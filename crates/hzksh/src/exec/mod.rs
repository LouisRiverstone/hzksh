//! Runs parsed programs: lists, `&&`/`||`, pipelines, builtins, externals.

pub mod compound;
pub mod cond;
pub mod jobs;
pub mod path_hash;
pub mod redirect;
mod timing;

use std::fs::File;
use std::io::IsTerminal;
use std::io::{self, Read, Write};
use std::os::fd::{OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process};
use std::sync::Arc;

use hzksh_api::Command as PluginCommand;

use nix::sys::wait::{WaitStatus, waitpid};
use nix::unistd::{ForkResult, Pid, fork, setpgid};

use crate::ShellError;
use crate::parse::arith::ARITH_ERROR;
use crate::parse::ast::{
    AndOr, Command, Connector, Pipeline, Program, RedirectKind, SimpleCommand,
};
use crate::parse::expand::{ExpandEnv, expand_command, expand_joined};
use crate::parse::parse;
use crate::shell::{Builtin, InProcess, Shell};
use jobs::{Job, ProcState};
use redirect::{Io, ShellFds, StdIo, Streams};

pub const CMD_NOT_FOUND: &str = "CMD_NOT_FOUND";
pub const EXEC_SPAWN_FAILED: &str = "EXEC_SPAWN_FAILED";

/// Status used when the shell itself fails before running a command.
const STATUS_FAILURE: i32 = 1;
/// A line that does not parse.
pub const STATUS_SYNTAX: i32 = 2;
const STATUS_NOT_FOUND: i32 = 127;
/// `command -p`: where the standard utilities are, whatever `PATH` says.
pub const STANDARD_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
const STATUS_NOT_EXECUTABLE: i32 = 126;

/// Writes an error to a stream (the command's stderr, so `2>/dev/null`
/// silences shell errors about that command too).
fn report(stderr: &Io, error: &ShellError) {
    let Io::Fd(fd) = stderr else {
        let line = crate::error::line(&error.message, crate::error::stderr_color());
        let _ = redirect::ShellFd(2).write_all(line.as_bytes());
        return;
    };
    let line = crate::error::line(
        &error.message,
        fd.is_terminal() && crate::error::no_color_unset(),
    );
    if let Ok(copy) = fd.try_clone() {
        let _ = File::from(copy).write_all(line.as_bytes());
    }
}

/// Writes `text` to a command's stderr stream.
fn write_stderr(stderr: &Io, text: &str) {
    let Io::Fd(fd) = stderr else {
        let _ = redirect::ShellFd(2).write_all(text.as_bytes());
        return;
    };
    if let Ok(copy) = fd.try_clone() {
        let _ = File::from(copy).write_all(text.as_bytes());
    }
}

struct Expander<'a> {
    shell: &'a mut Shell,
}

/// Evaluates `expr` as arithmetic with the shell's variables (`let`).
pub fn arithmetic(shell: &mut Shell, expr: &str) -> Result<i64, ShellError> {
    crate::parse::expand::arithmetic_status(expr, &mut Expander { shell })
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

    fn positional(&self) -> Vec<String> {
        self.shell.positional.clone()
    }

    fn attributes(&self, name: &str) -> String {
        match self.shell.vars.get_var(name) {
            // The letters of `declare -p`, without the reference one: `-n`
            // is left only on a reference that has no target.
            Some(var) => crate::builtins::declare::flags_of(var)
                .chars()
                .filter(|flag| !matches!(flag, '-' | 'n'))
                .collect(),
            None if self.shell.special_array(name).is_some() => "a".to_owned(),
            None => String::new(),
        }
    }

    fn nounset(&self) -> bool {
        self.shell.options.nounset
    }

    fn posix(&self) -> bool {
        self.shell.options.posix
    }

    fn glob_settings(&self) -> crate::parse::expand::GlobSettings {
        let options = &self.shell.options;
        crate::parse::expand::GlobSettings {
            options: crate::parse::pattern::GlobOptions {
                dotglob: options.dotglob,
                nocase: options.nocaseglob,
            },
            nullglob: options.nullglob,
            failglob: options.failglob,
            noglob: options.noglob,
        }
    }

    fn values(&self, name: &str) -> Option<Vec<String>> {
        if let Some(special) = self.shell.special_array(name) {
            return Some(special);
        }
        match self.shell.vars.array(name) {
            Some(array) => Some(array.values()),
            None => self.shell.var(name).map(|value| vec![value]),
        }
    }

    fn count(&self, name: &str) -> usize {
        if let Some(special) = self.shell.special_array(name) {
            return special.len();
        }
        match self.shell.vars.array(name) {
            Some(array) => array.len(),
            None => usize::from(self.shell.var(name).is_some()),
        }
    }

    fn positional_count(&self) -> usize {
        self.shell.positional.len()
    }

    fn keys(&self, name: &str) -> Vec<String> {
        if let Some(special) = self.shell.special_array(name) {
            return (0..special.len()).map(|i| i.to_string()).collect();
        }
        match self.shell.vars.array(name) {
            Some(array) => array.keys(),
            None => self
                .shell
                .var(name)
                .map(|_| vec!["0".to_owned()])
                .unwrap_or_default(),
        }
    }

    fn element(&self, name: &str, key: &str) -> Option<String> {
        if let Some(special) = self.shell.special_array(name) {
            return key
                .parse::<usize>()
                .ok()
                .and_then(|i| special.get(i).cloned());
        }
        match self.shell.vars.array(name) {
            Some(array) => array.get(key).cloned(),
            None => self.shell.var(name).filter(|_| key == "0"),
        }
    }

    fn set_element(&mut self, name: &str, key: &str, value: &str) {
        self.shell.vars.set_element(name, key, value);
    }

    fn var_names(&self) -> Vec<String> {
        self.shell
            .vars
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn is_assoc(&self, name: &str) -> bool {
        self.shell.vars.is_assoc(name)
    }

    fn process_substitution(&mut self, source: &str, output: bool) -> Result<String, ShellError> {
        process_substitution(self.shell, source, output)
    }
}

/// Forks `source` with its stdout (or, for `>(...)`, its stdin) on a pipe
/// and returns `/dev/fd/N` for the shell's end, which the command being
/// expanded inherits. The pipe stays open until that command's pipeline
/// ends (see `release_proc_subs`).
fn process_substitution(
    shell: &mut Shell,
    source: &str,
    output: bool,
) -> Result<String, ShellError> {
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    use std::os::fd::AsRawFd;
    let program = parse_with_aliases(shell, source)?;
    let spawn_error = |error: io::Error| ShellError::new(EXEC_SPAWN_FAILED, error.to_string());
    let (reader, writer) = io::pipe().map_err(spawn_error)?;
    let (ours, theirs): (OwnedFd, OwnedFd) = match output {
        false => (reader.into(), writer.into()),
        true => (writer.into(), reader.into()),
    };
    // SAFETY: the child only runs shell code and exits without returning
    // into the caller's frames.
    match unsafe { nix::unistd::fork() } {
        Ok(nix::unistd::ForkResult::Child) => {
            shell.subshell += 1;
            crate::builtins::trap::enter_subshell(shell);
            drop(ours);
            // Only its own end of the pipe: an inherited end of a pipeline
            // pipe would keep that pipe open after its reader is gone.
            let moved = match output {
                true => nix::unistd::dup2_stdin(&theirs),
                false => nix::unistd::dup2_stdout(&theirs),
            };
            if moved.is_err() {
                std::process::exit(STATUS_FAILURE);
            }
            drop(theirs);
            close_inherited_fds();
            // Its own process group, so Ctrl+C can end it with what it
            // started (see `release_proc_subs`); default signals.
            if shell.job_control.is_some() {
                let _ = setpgid(Pid::from_raw(0), Pid::from_raw(0));
                jobs::reset_signals();
            }
            // A reader that stops early ends the writer, as in a pipeline.
            jobs::default_pipe();
            shell.job_control = None;
            // Their descriptors are closed already.
            std::mem::forget(std::mem::take(&mut shell.proc_subs));
            let status = run_program(shell, &program, &Streams::inherit());
            let status = crate::builtins::trap::leave_subshell(shell, &Streams::inherit(), status);
            std::process::exit(status);
        }
        Ok(nix::unistd::ForkResult::Parent { child }) => {
            drop(theirs);
            if shell.job_control.is_some() {
                let _ = setpgid(child, child);
            }
            // The command that gets the path must inherit the descriptor.
            let fd = ours.as_raw_fd();
            fcntl(&ours, FcntlArg::F_SETFD(FdFlag::empty()))
                .map_err(|errno| ShellError::new(EXEC_SPAWN_FAILED, errno.desc()))?;
            shell.proc_subs.push((ours, child));
            Ok(format!("/dev/fd/{fd}"))
        }
        Err(errno) => Err(ShellError::new(EXEC_SPAWN_FAILED, errno.desc())),
    }
}

/// Points every descriptor above 2 of a freshly forked child at
/// `/dev/null`: the pipes it inherited are let go, while the numbers stay
/// valid for the objects that own them and close them later.
fn close_inherited_fds() {
    use std::os::fd::AsRawFd;
    let Ok(null) = File::options().read(true).write(true).open("/dev/null") else {
        return;
    };
    let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
        return;
    };
    let fds: Vec<i32> = entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd > 2 && *fd != null.as_raw_fd())
        .collect();
    for fd in fds {
        // SAFETY: dup2 onto a number replaces what it held atomically; no
        // Rust object is left with a closed descriptor.
        unsafe { nix::libc::dup2(null.as_raw_fd(), fd) };
    }
}

/// Closes the pipes of `<(...)` / `>(...)` opened past `mark` and reaps
/// what already ended, without waiting: a process nobody reads from
/// (`<(sleep 30)`) must not hold the prompt. After Ctrl+C they are ended.
fn release_proc_subs(shell: &mut Shell, mark: usize) {
    if shell.proc_subs.len() <= mark && shell.proc_sub_pids.is_empty() {
        return;
    }
    let start = mark.min(shell.proc_subs.len());
    let opened: Vec<_> = shell.proc_subs.drain(start..).collect();
    shell
        .proc_sub_pids
        .extend(opened.into_iter().map(|(_, pid)| pid));
    let interrupted = jobs::interrupted();
    shell.proc_sub_pids.retain(|pid| {
        if interrupted {
            // Its group when it has one, with whatever it started.
            let term = nix::sys::signal::Signal::SIGTERM;
            let _ = nix::sys::signal::killpg(*pid, term)
                .or_else(|_| nix::sys::signal::kill(*pid, term));
        }
        let status = waitpid(*pid, Some(nix::sys::wait::WaitPidFlag::WNOHANG));
        matches!(status, Ok(WaitStatus::StillAlive))
    });
}

pub const VAR_READONLY: &str = "VAR_READONLY";

/// Assigns a variable the way `name=value` does: a readonly variable is an
/// error and an integer one (`declare -i`) gets the value as arithmetic.
pub fn assign(shell: &mut Shell, name: &str, value: &str) -> Result<(), ShellError> {
    assign_value(shell, name, value)?;
    export_if_all(shell, name);
    Ok(())
}

/// `set -a`: a variable just assigned is exported.
pub fn export_if_all(shell: &mut Shell, name: &str) {
    if !shell.options.allexport {
        return;
    }
    let (name, _) = crate::parse::expand::split_subscript(name);
    let name = shell.vars.target(name).into_owned();
    shell.vars.export(&name, None);
}

fn assign_value(shell: &mut Shell, name: &str, value: &str) -> Result<(), ShellError> {
    // `printf -v 'a[1]'`: one element of an array.
    if let (base, Some(index)) = crate::parse::expand::split_subscript(name) {
        if shell.vars.is_readonly(base) {
            return Err(ShellError::new(
                VAR_READONLY,
                format!("{base}: readonly variable"),
            ));
        }
        let key = resolve_key(shell, base, index)?;
        shell.vars.set_element(base, &key, value);
        return Ok(());
    }
    if name == "RANDOM" {
        shell.seed_random(value);
    }
    if shell.vars.is_readonly(name) {
        return Err(ShellError::new(
            VAR_READONLY,
            format!("{name}: readonly variable"),
        ));
    }
    let integer = shell.vars.get_var(name).is_some_and(|var| var.integer);
    if !integer || value.is_empty() {
        shell.vars.set(name, value);
        return Ok(());
    }
    let number = crate::parse::expand::arithmetic_status(value, &mut Expander { shell })?;
    shell.vars.set(name, &number.to_string());
    Ok(())
}

/// `name`, `name=value` or `name+=value`, as a declaration builtin gets
/// it: the name, the value and whether it is appended.
pub fn split_declaration(arg: &str) -> (&str, Option<&str>, bool) {
    let Some((name, value)) = arg.split_once('=') else {
        return (arg, None, false);
    };
    match name.strip_suffix('+') {
        Some(name) => (name, Some(value), true),
        None => (name, Some(value), false),
    }
}

/// The assignment of a declaration's `name=value` or `name+=value`.
pub fn assign_declaration(
    shell: &mut Shell,
    name: &str,
    value: &str,
    append: bool,
) -> Result<(), ShellError> {
    if !append {
        return assign(shell, name, value);
    }
    let (base, index) = crate::parse::expand::split_subscript(name);
    let assigned = Assigned {
        name: base.to_owned(),
        index: index.map(str::to_owned),
        append,
        value: Assignment::Text(value.to_owned()),
    };
    assign_to(shell, &assigned)
}

/// Where a command word alone on the line changes to: a directory, `..`
/// repeated for `...` (two up), `....` (three up)..., or `-` for the
/// previous directory.
fn auto_cd_target(shell: &Shell, name: &str) -> Option<String> {
    if name == "-" {
        return Some(name.to_owned());
    }
    if name.len() >= 3 && name.chars().all(|c| c == '.') {
        return Some(vec![".."; name.len() - 1].join("/"));
    }
    shell.cwd.join(name).is_dir().then(|| name.to_owned())
}

/// An assignment after expansion.
#[derive(Debug, Clone)]
pub struct Assigned {
    pub name: String,
    /// `name[index]=`, the index expanded but not yet evaluated.
    pub index: Option<String>,
    pub append: bool,
    pub value: Assignment,
}

/// What an assignment stores.
#[derive(Debug, Clone)]
pub enum Assignment {
    Text(String),
    /// `name=(...)`: values, with the key of `[key]=value` items.
    List(Vec<(Option<String>, String)>),
}

impl Assigned {
    /// `NAME=value`, the only kind that goes in a command's environment.
    fn plain(&self) -> Option<(&str, &str)> {
        match (&self.index, self.append, &self.value) {
            (None, false, Assignment::Text(value)) => Some((&self.name, value)),
            _ => None,
        }
    }

    fn shown(&self) -> String {
        let index = self
            .index
            .as_ref()
            .map(|i| format!("[{i}]"))
            .unwrap_or_default();
        let op = if self.append { "+=" } else { "=" };
        let value = match &self.value {
            Assignment::Text(value) => crate::builtins::quote(value),
            Assignment::List(items) => {
                let items: Vec<String> = items
                    .iter()
                    .map(|(key, value)| match key {
                        Some(key) => format!("[{key}]={}", crate::builtins::quote(value)),
                        None => crate::builtins::quote(value),
                    })
                    .collect();
                format!("({})", items.join(" "))
            }
        };
        format!("{}{index}{op}{value}", self.name)
    }
}

/// Expands an assignment's index and value. The items of `name=(...)` are
/// split and globbed like arguments; `[key]=value` items keep the value
/// whole.
pub fn expand_assignment(
    assignment: &crate::parse::ast::Assignment,
    env: &mut dyn crate::parse::expand::ExpandEnv,
) -> Result<Assigned, ShellError> {
    let index = assignment
        .index
        .as_ref()
        .map(|index| expand_joined(index, env))
        .transpose()?;
    let value = match &assignment.list {
        None => Assignment::Text(expand_joined(&assignment.value, env)?),
        Some(words) => {
            let mut items = Vec::new();
            for word in words {
                if let Some((key, value)) = crate::parse::keyed_element(word) {
                    items.push((Some(expand_joined(&key, env)?), expand_joined(&value, env)?));
                    continue;
                }
                let values = crate::parse::expand::expand_words(std::slice::from_ref(word), env)?;
                items.extend(values.into_iter().map(|value| (None, value)));
            }
            Assignment::List(items)
        }
    };
    Ok(Assigned {
        name: assignment.name.clone(),
        index,
        append: assignment.append,
        value,
    })
}

pub const ARRAY_BAD_SUBSCRIPT: &str = "ARRAY_BAD_SUBSCRIPT";

/// The key `index` names in `name`: the text itself in an associative
/// array, else an arithmetic index, negative counting from the end.
/// `-v name` / `-v 'a[k]'`: whether the variable (or the element) is set.
pub fn is_set(shell: &mut Shell, name: &str) -> bool {
    let (base, index) = crate::parse::expand::split_subscript(name);
    let Some(index) = index else {
        return shell.var(base).is_some();
    };
    if matches!(index, "@" | "*") {
        return !Expander { shell }.keys(base).is_empty();
    }
    let Ok(key) = resolve_key(shell, base, index) else {
        return false;
    };
    Expander { shell }.element(base, &key).is_some()
}

pub fn resolve_key(shell: &mut Shell, name: &str, index: &str) -> Result<String, ShellError> {
    if shell.vars.is_assoc(name) {
        return Ok(index.to_owned());
    }
    let position = crate::parse::expand::arithmetic_status(index, &mut Expander { shell })?;
    if position >= 0 {
        return Ok(position.to_string());
    }
    let keys = Expander { shell }.keys(name);
    let end = keys
        .iter()
        .filter_map(|key| key.parse::<i64>().ok())
        .max()
        .map_or(0, |last: i64| last.saturating_add(1));
    if end + position < 0 {
        let message = format!("{name}[{index}]: bad array subscript");
        return Err(ShellError::new(ARRAY_BAD_SUBSCRIPT, message));
    }
    Ok((end + position).to_string())
}

/// A value for an integer variable (`declare -i`): evaluated, and with
/// `+=` added to `current`.
fn integer_value(
    shell: &mut Shell,
    current: Option<&str>,
    value: &str,
) -> Result<String, ShellError> {
    let expr = match current {
        Some(current) => format!(
            "{}+({value})",
            if current.is_empty() { "0" } else { current }
        ),
        None => value.to_owned(),
    };
    crate::parse::expand::arithmetic_status(&expr, &mut Expander { shell }).map(|n| n.to_string())
}

/// Applies an expanded assignment: text, element, appended or whole array.
pub fn assign_to(shell: &mut Shell, assigned: &Assigned) -> Result<(), ShellError> {
    apply_assigned(shell, assigned)?;
    export_if_all(shell, &assigned.name);
    Ok(())
}

fn apply_assigned(shell: &mut Shell, assigned: &Assigned) -> Result<(), ShellError> {
    let name = assigned.name.as_str();
    if shell.vars.is_readonly(name) {
        return Err(ShellError::new(
            VAR_READONLY,
            format!("{name}: readonly variable"),
        ));
    }
    let integer = shell.vars.get_var(name).is_some_and(|var| var.integer);
    match (&assigned.index, &assigned.value) {
        (None, Assignment::Text(value)) if !assigned.append => assign(shell, name, value),
        (None, Assignment::Text(value)) => {
            // The common case grows the value where it is.
            if !integer && !Shell::is_computed(name) && shell.vars.append(name, value) {
                return Ok(());
            }
            let current = shell.var(name).unwrap_or_default();
            let joined = match integer {
                true => integer_value(shell, Some(&current), value)?,
                false => current + value,
            };
            shell.vars.set(name, &joined);
            Ok(())
        }
        (Some(index), Assignment::Text(value)) => {
            let key = resolve_key(shell, name, index)?;
            let current = Expander { shell }.element(name, &key);
            let value = match (integer, assigned.append) {
                (true, append) => {
                    integer_value(shell, current.as_deref().filter(|_| append), value)?
                }
                (false, true) => current.unwrap_or_default() + value,
                (false, false) => value.clone(),
            };
            shell.vars.set_element(name, &key, &value);
            Ok(())
        }
        (None, Assignment::List(items)) => {
            let mut resolved = Vec::with_capacity(items.len());
            for (key, value) in items {
                let key = key
                    .as_deref()
                    .map(|key| resolve_key(shell, name, key))
                    .transpose()?;
                let value = match integer {
                    true => integer_value(shell, None, value)?,
                    false => value.clone(),
                };
                resolved.push((key, value));
            }
            shell.vars.set_list(name, resolved, assigned.append);
            Ok(())
        }
        (Some(index), Assignment::List(_)) => {
            let message = format!("{name}[{index}]: cannot assign a list to an element");
            Err(ShellError::new(ARRAY_BAD_SUBSCRIPT, message))
        }
    }
}

/// How deep `eval`, `source` and `$(...)` may run inside one another.
pub const MAX_NESTING: usize = 100;

/// Runs `run` one nesting level deeper; an error instead past
/// [`MAX_NESTING`], before the stack runs out.
pub fn nested<T>(
    shell: &mut Shell,
    what: &str,
    run: impl FnOnce(&mut Shell) -> Result<T, ShellError>,
) -> Result<T, ShellError> {
    if shell.nesting >= MAX_NESTING {
        return Err(ShellError::new(
            "NESTING_TOO_DEEP",
            format!("{what}: maximum nesting level reached ({MAX_NESTING})"),
        ));
    }
    shell.nesting += 1;
    let result = run(shell);
    shell.nesting -= 1;
    result
}

/// Runs `source` with stdout captured, like `$(...)`. What it changes in the
/// shell (variables, directory, functions, aliases, descriptors, `umask`)
/// does not leak out, as in a subshell.
pub fn capture(shell: &mut Shell, source: &str) -> Result<String, ShellError> {
    nested(shell, "$(...)", |shell| capture_nested(shell, source))
}

fn capture_nested(shell: &mut Shell, source: &str) -> Result<String, ShellError> {
    let program = parse_with_aliases(shell, source)?;
    let spawn_error = |error: io::Error| ShellError::new(EXEC_SPAWN_FAILED, error.to_string());
    let (mut reader, writer) = io::pipe().map_err(spawn_error)?;
    let reading = std::thread::spawn(move || {
        let mut output = Vec::new();
        reader.read_to_end(&mut output).map(|_| output)
    });

    let saved_fds = shell
        .fds
        .iter()
        .map(|(number, fd)| Ok((*number, fd.try_clone()?)))
        .collect::<io::Result<ShellFds>>()
        .map_err(spawn_error)?;
    let saved_positional = shell.positional.clone();
    let saved_functions = shell.functions.clone();
    let saved_places = shell.function_places.clone();
    let saved_aliases = shell.aliases.clone();
    let saved_owners = shell.alias_owners.clone();
    let saved_dirs = shell.dir_stack.clone();
    let saved_umask = crate::builtins::limits::current_umask();
    let saved_substitution = shell.substitution.replace(InProcess {
        pid: std::process::id(),
        replaced: Vec::new(),
        execed: false,
    });
    let saved_vars = shell.vars.clone();
    let saved_cwd = shell.cwd.clone();
    let saved_options = shell.options;
    let saved_local_options = shell.local_options.clone();
    let saved_handled = shell.failure_handled;
    // A subshell starts without the traps of its parent, but `ERR` with
    // `set -E`.
    let inherited = shell.traps.inherited(shell.options.errtrace);
    let saved_traps = std::mem::replace(&mut shell.traps, inherited);
    // `$(break)` or `$(return)` must not reach the loop or function around.
    let saved_loops = std::mem::take(&mut shell.loop_depth);
    let base = Streams(
        [Io::Inherit, Io::Fd(writer.into()), Io::Inherit],
        Default::default(),
    );
    shell.subshell += 1;
    let mut status = run_program(shell, &program, &base);
    shell.subshell -= 1;
    // `$(exit 3)` ends the substitution with status 3, not the shell.
    if let Some(code) = shell.exit_requested.take() {
        status = code;
    }
    if !shell.in_process().is_some_and(|running| running.execed) {
        crate::builtins::trap::run_exit(shell, &base);
    }
    drop(base);
    // Before reading: a redirected stream may still hold the pipe open.
    let ended = std::mem::replace(&mut shell.substitution, saved_substitution);
    for (target, saved) in ended.into_iter().flat_map(|running| running.replaced).rev() {
        restore_std(target, saved);
    }
    shell.fds = saved_fds;
    shell.positional = saved_positional;
    shell.functions = saved_functions;
    shell.function_places = saved_places;
    shell.aliases = saved_aliases;
    shell.alias_owners = saved_owners;
    shell.dir_stack = saved_dirs;
    crate::builtins::limits::restore_umask(saved_umask);
    std::mem::replace(&mut shell.traps, saved_traps).undo();
    shell.exit_requested = None;
    shell.options = saved_options;
    shell.local_options = saved_local_options;
    shell.failure_handled = saved_handled;
    shell.loop_depth = saved_loops;
    shell.flow = None;
    shell.vars = saved_vars;
    if shell.cwd != saved_cwd {
        let _ = shell.set_cwd(&saved_cwd);
    }
    shell.last_status = status;
    shell.substitution_status = Some(status);

    let output = reading
        .join()
        .map_err(|_| ShellError::new(EXEC_SPAWN_FAILED, "output reader panicked"))?
        .map_err(spawn_error)?;
    Ok(crate::bytes::decode_vec(output))
}

/// Puts a standard stream back as it was before a `$(...)` redirected it.
fn restore_std(target: i32, saved: Option<std::os::fd::OwnedFd>) {
    use std::os::fd::AsRawFd;
    match saved {
        // SAFETY: dup2 onto 0-2 only replaces the shell's standard streams.
        Some(fd) => unsafe {
            nix::libc::dup2(fd.as_raw_fd(), target);
        },
        // SAFETY: closes a standard stream that was closed before.
        None => unsafe {
            nix::libc::close(target);
        },
    }
}

/// A variable for a child's environment, raw bytes restored.
fn raw_pair((name, value): (&str, &str)) -> (std::ffi::OsString, std::ffi::OsString) {
    (crate::bytes::os(name), crate::bytes::os(value))
}

fn parse_with_aliases(shell: &Shell, source: &str) -> Result<Program, ShellError> {
    let aliases = &shell.aliases;
    parse(source, &|name: &str| aliases.get(name).cloned())
}

/// Parses and runs one line, printing errors. Returns the exit status.
pub fn run_line(shell: &mut Shell, source: &str) -> i32 {
    run_line_with(shell, source, &Streams::inherit())
}

/// [`run_line`] with the line's streams given (the pty of `keep_output`).
pub fn run_line_with(shell: &mut Shell, source: &str, streams: &Streams) -> i32 {
    let program = match parse_with_aliases(shell, source) {
        Ok(program) => program,
        Err(error) => {
            report(&Io::Inherit, &error);
            shell.last_status = STATUS_SYNTAX;
            return STATUS_SYNTAX;
        }
    };
    jobs::clear_interrupt();
    let status = run_program(shell, &program, streams);
    finish_top_level(shell);
    status
}

/// After a full command line: a `return` outside a function has nothing
/// left to leave, and a Ctrl+C has done its job.
pub fn finish_top_level(shell: &mut Shell) {
    shell.flow = None;
    if jobs::interrupted() {
        jobs::clear_interrupt();
        shell.last_status = jobs::STATUS_INTERRUPTED;
    }
}

/// Whether the rest of a list must be skipped: `exit`, `return`, `break`,
/// `continue` or Ctrl+C.
fn must_stop(shell: &Shell) -> bool {
    shell.exit_requested.is_some() || shell.flow.is_some() || jobs::interrupted()
}

pub fn run_program(shell: &mut Shell, program: &Program, base: &Streams) -> i32 {
    for item in &program.items {
        if let Some(line) = crate::error::at_offset(item.line) {
            shell.lineno = line;
        }
        let (status, checked) = match item.background {
            true => (run_background(shell, &item.and_or, base), false),
            false => run_and_or(shell, &item.and_or, base),
        };
        shell.last_status = status;
        crate::builtins::trap::run_pending(shell, base);
        if status != 0 && checked {
            on_failure(shell, status, base);
        }
        if must_stop(shell) {
            break;
        }
    }
    shell.last_status
}

/// A command failed outside of a condition: the `ERR` trap runs, then
/// `set -e` ends the shell. A block whose last command already did this
/// does not do it again.
fn on_failure(shell: &mut Shell, status: i32, base: &Streams) {
    // `exit 3` ends the shell with that status: not a failure.
    if shell.condition_depth > 0 || shell.failure_handled || shell.exit_requested.is_some() {
        return;
    }
    // Without `set -E` a function does not run the `ERR` trap of its caller,
    // which sees the function fail instead.
    if shell.options.errtrace || shell.calls.len() <= shell.traps.err_depth {
        shell.failure_handled = true;
        crate::builtins::trap::run_err(shell, base);
    }
    if shell.options.errexit && shell.exit_requested.is_none() {
        shell.exit_requested = Some(status);
    }
}

/// Runs a pipeline that is a test, not a command whose failure is an
/// error: the left side of `&&`/`||`, a `!` pipeline, a condition.
pub fn as_condition<T>(shell: &mut Shell, run: impl FnOnce(&mut Shell) -> T) -> T {
    shell.condition_depth += 1;
    let result = run(shell);
    shell.condition_depth -= 1;
    result
}

/// Status of an `&&`/`||` list, and whether a failure counts for `set -e`
/// and `ERR`: only when it comes from the last pipeline, not negated.
fn run_and_or(shell: &mut Shell, and_or: &AndOr, base: &Streams) -> (i32, bool) {
    shell.failure_handled = false;
    let run = |shell: &mut Shell, pipeline: &Pipeline, last: bool| match !last || pipeline.negated {
        true => as_condition(shell, |shell| run_pipeline(shell, pipeline, base)),
        false => run_pipeline(shell, pipeline, base),
    };
    let mut status = run(shell, &and_or.first, and_or.rest.is_empty());
    let mut checked = and_or.rest.is_empty() && !and_or.first.negated;
    for (index, (connector, pipeline)) in and_or.rest.iter().enumerate() {
        shell.last_status = status;
        let should_run = match connector {
            Connector::And => status == 0,
            Connector::Or => status != 0,
        };
        if should_run && !must_stop(shell) {
            let last = index + 1 == and_or.rest.len();
            status = run(shell, pipeline, last);
            checked = last && !pipeline.negated;
        }
    }
    (status, checked)
}

enum Target {
    Function(Arc<Command>),
    Builtin(Builtin),
    Plugin(&'static str, Arc<dyn PluginCommand>),
    External(PathBuf),
    /// A directory typed as a command: `cd` into it.
    /// A directory typed as a command; `...` and `-` are spelled out.
    AutoCd(String),
    /// Only assignments: they apply to the shell itself. The status is the
    /// last `$(...)`'s, 0 without one (`x=$(false)` fails).
    AssignOnly(i32),
}

struct Stage {
    target: Target,
    args: Vec<String>,
    assignments: Vec<Assigned>,
    /// `local a=(x y)`: arrays assigned once the declaration ran.
    arrays: Vec<Assigned>,
    streams: Streams,
}

/// Name of the plugin command run for unknown commands.
pub const NOT_FOUND_HANDLER: &str = "command_not_found_handler";

fn plugin_command(shell: &Shell, name: &str) -> Option<Target> {
    let entry = shell.plugins.registry.commands.get(name)?;
    if shell.plugins.is_disabled(entry.owner) {
        return None;
    }
    Some(Target::Plugin(entry.owner, Arc::clone(&entry.item)))
}

/// Finds what runs for `args[0]`: builtin, plugin command, executable, a
/// directory to enter, or the not-found handler (which gets `args` prepended
/// with its own name).
/// Under WSL, `notepad` with no Linux `notepad` is `notepad.exe` (or
/// `.com`, `.bat`, `.cmd`) from a Windows folder of `$PATH`. Only with the
/// folders' listing at hand: without it each try would wait on the disk.
fn windows_program(shell: &mut Shell, name: &str) -> Option<(std::path::PathBuf, String)> {
    if name.is_empty() || name.contains(['.', '/']) {
        return None;
    }
    crate::wsl_path::current()?;
    crate::wsl_path::PROGRAM_EXTENSIONS
        .iter()
        .find_map(|extension| {
            let program = format!("{name}.{extension}");
            let path = shell.find_executable(&program)?;
            let windows = path
                .parent()
                .and_then(std::path::Path::to_str)
                .is_some_and(crate::wsl_path::is_windows_dir);
            windows.then_some((path, program))
        })
}

fn resolve(shell: &mut Shell, args: &mut Vec<String>) -> Result<Target, ShellError> {
    // `command name args`: runs `name` skipping shell functions; `-p`
    // looks it up in a standard `PATH`.
    let mut skip_functions = false;
    let mut standard_path = false;
    while args.len() > 1 && args[0] == "command" {
        match args[1].as_str() {
            "-p" if args.len() > 2 => {
                args.remove(1);
                standard_path = true;
                continue;
            }
            // `command -- name`: the name follows.
            "--" if args.len() > 2 => {
                args.drain(..2);
                skip_functions = true;
                break;
            }
            flag if flag.starts_with('-') => break,
            _ => {
                args.remove(0);
            }
        }
        skip_functions = true;
    }
    // `builtin name args`: only a builtin, even with a function of that name.
    if args.len() > 1 && args[0] == "builtin" {
        args.remove(0);
        return match shell.builtins.get(args[0].as_str()) {
            Some(builtin) => Ok(Target::Builtin(*builtin)),
            None => Err(ShellError::new(
                CMD_NOT_FOUND,
                format!("builtin: {}: not a shell builtin", args[0]),
            )),
        };
    }
    let name = args[0].as_str();
    if standard_path && !name.contains('/') {
        return match path_hash::search_all(name, STANDARD_PATH)
            .into_iter()
            .next()
        {
            Some(path) => Ok(Target::External(path)),
            None => Err(ShellError::new(
                CMD_NOT_FOUND,
                format!("command not found: {name}"),
            )),
        };
    }
    if let Some(body) = shell.functions.get(name).filter(|_| !skip_functions) {
        return Ok(Target::Function(Arc::clone(body)));
    }
    if let Some(builtin) = shell.builtins.get(name) {
        return Ok(Target::Builtin(*builtin));
    }
    // `env diff` is the shell's; any other `env` is the program.
    if name == "env" && args.len() == 2 && args[1] == "diff" {
        return Ok(Target::Builtin(crate::builtins::env_diff));
    }
    // In presentation mode a bare `env` masks secrets.
    if name == "env" && args.len() == 1 && crate::present::on() {
        return Ok(Target::Builtin(crate::present::env));
    }
    // `hzksh present` changes this shell, not a new one.
    if name == "hzksh" && args.get(1).is_some_and(|word| word == "present") {
        return Ok(Target::Builtin(crate::present::present));
    }
    if let Some(target) = plugin_command(shell, name) {
        return Ok(target);
    }
    if !skip_functions && crate::autoload::load_function(shell, name) {
        let name = args[0].as_str();
        if let Some(body) = shell.functions.get(name) {
            return Ok(Target::Function(Arc::clone(body)));
        }
    }
    let name = args[0].as_str();
    if let Some(path) = shell.find_executable(name) {
        return Ok(Target::External(path));
    }
    // A script loads its plugins the first time a name is none of the
    // above, then looks again.
    if shell.deferred_plugins.is_some() && !name.contains('/') {
        crate::startup::load_deferred_plugins(shell);
        if let Some(target) = plugin_command(shell, name) {
            return Ok(target);
        }
    }
    let name = args[0].as_str();
    if let Some((path, program)) = windows_program(shell, name) {
        if shell.job_control.is_some() && crate::wsl_path::first_time(name) {
            let note =
                crate::i18n::tr(&format!("{name}: running {program} from Windows")).into_owned();
            let colors = hzksh_api::ui::Colors::new(
                &*shell,
                std::io::IsTerminal::is_terminal(&std::io::stderr()),
            );
            eprintln!("{}", colors.paint(hzksh_api::ui::Role::Muted, &note));
        }
        return Ok(Target::External(path));
    }
    let name = args[0].as_str();
    // `-` and `...` are hzksh's own shorthands and work in scripts too; a
    // bare folder needs `autocd`, which only the prompt turns on.
    let shorthand = name == "-" || (name.len() >= 3 && name.chars().all(|c| c == '.'));
    if args.len() == 1
        && (shell.options.autocd || shorthand)
        && let Some(target) = auto_cd_target(shell, name)
    {
        return Ok(Target::AutoCd(target));
    }
    // A path names one file: say what is wrong with it, not "not found".
    if name.contains('/') {
        let path = shell.cwd.join(crate::bytes::path(name));
        // Under WSL a Windows script runs through its interpreter, executable
        // bit or not.
        if path.is_file()
            && crate::wsl::script_interpreter(&path).is_some()
            && crate::wsl::distro(&|var| shell.vars.get(var).map(str::to_owned)).is_some()
        {
            return Ok(Target::External(path));
        }
        let why = match path.metadata() {
            Ok(meta) if meta.is_dir() => "is a directory",
            Ok(_) => "permission denied (not executable; run it with `sh` or `chmod +x` it)",
            Err(_) => "no such file or directory",
        };
        let code = match path.exists() {
            true => EXEC_SPAWN_FAILED,
            false => CMD_NOT_FOUND,
        };
        return Err(ShellError::new(code, format!("{name}: {why}")));
    }
    let not_found = ShellError::new(CMD_NOT_FOUND, format!("command not found: {name}"));
    // In a script the error names the file and line; suggestions are for
    // the person at the prompt.
    if crate::error::in_script() {
        return Err(not_found);
    }
    let handler = plugin_command(shell, NOT_FOUND_HANDLER).ok_or(not_found)?;
    args.insert(0, NOT_FOUND_HANDLER.to_owned());
    Ok(handler)
}

/// `set -x`: prints the expanded command, after `$PS4` (`+ `).
fn trace<'a>(
    shell: &Shell,
    assignments: impl Iterator<Item = &'a Assigned>,
    args: &[String],
    stderr: &Io,
) {
    let prefix = shell.var("PS4").unwrap_or_else(|| "+ ".to_owned());
    let words: Vec<String> = assignments
        .map(Assigned::shown)
        .chain(args.iter().map(|arg| crate::builtins::quote(arg)))
        .collect();
    let line = format!("{prefix}{}\n", words.join(" "));
    match stderr {
        Io::Inherit => {
            let _ = redirect::ShellFd(2).write_all(line.as_bytes());
        }
        Io::Fd(fd) => {
            if let Ok(copy) = fd.try_clone() {
                let _ = File::from(copy).write_all(line.as_bytes());
            }
        }
    }
}

/// Expands a simple command and sets up its streams.
fn prepare(
    shell: &mut Shell,
    command: &SimpleCommand,
    mut streams: Streams,
) -> Result<Stage, (ShellError, Streams)> {
    shell.substitution_status = None;
    let mut expander = Expander { shell };
    let expanded = (|| {
        let mut assignments = Vec::new();
        // With no command, each assignment takes effect before the next is
        // expanded: `IFS=, list=($(...))` splits with the new IFS. Those
        // done here only show in `set -x`; from the first that fails on,
        // they wait for the usual pass, which reports the error.
        let mut done = Vec::new();
        let mut assign_now = command.words.is_empty();
        for assignment in &command.assignments {
            let assigned = expand_assignment(assignment, &mut expander)?;
            if assign_now && assign_to(expander.shell, &assigned).is_ok() {
                done.push(assigned);
                continue;
            }
            assign_now = false;
            assignments.push(assigned);
        }
        let args = expand_command(&command.words, &mut expander)?;
        let mut arrays = Vec::new();
        for assignment in &command.arrays {
            arrays.push(expand_assignment(assignment, &mut expander).map_err(not_fatal)?);
        }
        let mut redirects = Vec::new();
        for redirect in &command.redirects {
            let target = expand_joined(&redirect.target, &mut expander).map_err(|error| {
                match redirect.kind {
                    RedirectKind::HereDoc | RedirectKind::HereString => not_fatal(error),
                    _ => error,
                }
            })?;
            redirects.push((redirect.fd, redirect.kind, target, redirect.var.clone()));
        }
        Ok((done, assignments, args, redirects, arrays))
    })();
    let (done, assignments, args, redirects, arrays) = match expanded {
        Ok(parts) => parts,
        Err(error) => return Err((error, streams)),
    };
    // The trace goes where the shell's stderr goes, before the command's
    // own redirections: `set -x; cmd 2>/dev/null` still shows `cmd`.
    if shell.options.xtrace {
        trace(shell, done.iter().chain(&assignments), &args, &streams.0[2]);
    }
    for (fd, kind, target, var) in &redirects {
        let fd = redirect::named_fd(shell, &streams, *fd, *kind, target, var.as_deref());
        let noclobber = shell.options.noclobber;
        if let Err(error) = streams.apply(fd, *kind, target, &shell.cwd, noclobber, &shell.fds) {
            return Err((error, streams));
        }
    }
    let mut args = args;
    // The command line is only spelled out when a `DEBUG` trap reads it.
    if !args.is_empty() && crate::builtins::trap::has_debug(shell) {
        let words: Vec<String> = args.iter().map(|arg| crate::builtins::quote(arg)).collect();
        crate::builtins::trap::run_debug(shell, &words.join(" "), &streams);
    }
    // `$_`: the last argument, read by the next command (`mkdir x && cd $_`).
    if let Some(last) = args.last() {
        shell.vars.set("_", last);
    }
    if args.is_empty() {
        return Ok(Stage {
            target: Target::AssignOnly(shell.substitution_status.take().unwrap_or(0)),
            args,
            assignments,
            arrays,
            streams,
        });
    };
    // `with NAME -- cmd` and `[secrets] for`: after the trace, so `set -x`
    // never prints a secret.
    let mut assignments = assignments;
    match crate::vault::inject(shell, &mut args) {
        Ok(secrets) => assignments.extend(secrets),
        Err(error) => return Err((error, streams)),
    }
    match resolve(shell, &mut args) {
        Ok(target) => Ok(Stage {
            target,
            args,
            assignments,
            arrays,
            streams,
        }),
        Err(error) => Err((error, streams)),
    }
}

/// The first line of the script at `path` when starting it failed because
/// it ends in `\r`: written on Windows, `#!/bin/sh\r` names no program.
fn crlf_interpreter(path: &std::path::Path, error: &std::io::Error) -> Option<String> {
    if error.kind() != std::io::ErrorKind::NotFound {
        return None;
    }
    let mut head = [0u8; 256];
    let read = std::io::Read::read(&mut std::fs::File::open(path).ok()?, &mut head).ok()?;
    let first = head[..read].split(|byte| *byte == b'\n').next()?;
    (first.starts_with(b"#!") && first.ends_with(b"\r"))
        .then(|| String::from_utf8_lossy(&first[..first.len() - 1]).into_owned())
}

/// What to say about a script with Windows line endings; at the prompt,
/// offers to change them.
fn crlf_message(shell: &Shell, name: &str, path: &std::path::Path, line: &str) -> String {
    // As typed when it has a folder (`./x.sh`), else where `PATH` found it.
    let shown = match name.contains('/') {
        true => name.to_owned(),
        false => path.display().to_string(),
    };
    let what = crate::i18n::tr(&format!(
        "{shown} has Windows line endings (\\r\\n), so its first line `{line}` names a program that does not exist"
    ))
    .into_owned();
    let interactive =
        shell.job_control.is_some() && std::io::IsTerminal::is_terminal(&std::io::stdin());
    if !interactive {
        let fix =
            crate::i18n::tr(&format!("`sed -i 's/\\r$//' {shown}` changes them")).into_owned();
        return format!("{what}; {fix}");
    }
    // The child that failed to start had taken the terminal: back to the
    // shell, or the answer cannot be read.
    if let Some(control) = &shell.job_control {
        control.reclaim_terminal();
    }
    eprint!(
        "{what}\n{}",
        crate::i18n::tr("change them to Unix line endings? [y/N] ")
    );
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    if !matches!(answer.trim(), "y" | "Y" | "yes" | "s" | "S" | "sim") {
        return crate::i18n::tr(&format!("{shown}: left as it was")).into_owned();
    }
    let changed = std::fs::read(path).and_then(|bytes| {
        let mut out = Vec::with_capacity(bytes.len());
        for (at, byte) in bytes.iter().enumerate() {
            if *byte == b'\r' && bytes.get(at + 1) == Some(&b'\n') {
                continue;
            }
            out.push(*byte);
        }
        std::fs::write(path, out)
    });
    match changed {
        Ok(()) => {
            crate::i18n::tr(&format!("{shown}: line endings changed; run it again")).into_owned()
        }
        Err(error) => format!("{shown}: {error}"),
    }
}

/// Starts an external command. With job control, the child joins `pgid`
/// (or leads a new group) and takes the terminal.
/// Under WSL, what really starts for `path`: a Windows program gets
/// Windows paths; a `.ps1`, `.bat` or `.cmd` script runs through its
/// interpreter; `cmd.exe` gets the Linux folder through `pushd` (it cannot
/// start in one); and a console tool runs inside `hzksh --windows-console`,
/// which turns its code page into UTF-8.
fn windows_launch(
    shell: &Shell,
    path: &Path,
    args: &[String],
    distro: &str,
) -> Result<(PathBuf, Vec<String>, PathBuf), ShellError> {
    let mut cwd = shell.cwd.clone();
    let here = hzksh_api::paths::to_windows(&shell.cwd.to_string_lossy(), distro);
    let (mut program, mut args) = match crate::wsl::script_interpreter(path) {
        Some((interpreter, flags)) => {
            let found =
                hzksh_api::find_program(shell.vars.get("PATH").unwrap_or_default(), interpreter)
                    .ok_or_else(|| {
                        ShellError::new(
                            CMD_NOT_FOUND,
                            format!(
                                "{}: needs {interpreter}, which is not in PATH",
                                path.display()
                            ),
                        )
                    })?;
            let script = hzksh_api::paths::to_windows(&path.to_string_lossy(), distro)
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            let mut full: Vec<String> = flags.iter().map(|flag| (*flag).to_owned()).collect();
            if interpreter == "cmd.exe"
                && !crate::wsl::on_windows_drive(&shell.cwd)
                && let Some(here) = &here
            {
                full.extend(["pushd".to_owned(), here.clone(), "&&".to_owned()]);
            }
            full.push(script);
            full.extend(crate::wsl::windows_args(args, distro));
            (found, full)
        }
        None if crate::wsl::is_windows_program(path) => {
            (path.to_path_buf(), crate::wsl::windows_args(args, distro))
        }
        None => return Ok((path.to_path_buf(), args.to_vec(), cwd)),
    };
    let is_cmd = program
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe"));
    if is_cmd && !crate::wsl::on_windows_drive(&shell.cwd) {
        // cmd.exe warns and falls back to C:\Windows in a Linux folder.
        cwd = PathBuf::from("/mnt/c");
        if args.is_empty()
            && let Some(here) = &here
        {
            args = vec!["/k".to_owned(), "pushd".to_owned(), here.clone()];
        }
    }
    if crate::wsl::converts_output(&program, &args) {
        let data = hzksh_api::paths::data_home(&|name| shell.vars.get(name).map(str::to_owned));
        if let (Some(page), Ok(me)) = (
            crate::wsl::kept_code_page(data.as_deref()),
            std::env::current_exe(),
        ) {
            let mut wrapped = vec![
                "--windows-console".to_owned(),
                page,
                program.to_string_lossy().into_owned(),
            ];
            wrapped.append(&mut args);
            args = wrapped;
            program = me;
        }
    }
    Ok((program, args, cwd))
}

fn spawn(shell: &Shell, stage: Stage, pgid: Option<Pid>) -> Result<Child, (ShellError, Io)> {
    let Target::External(path) = &stage.target else {
        return Err((
            ShellError::new(EXEC_SPAWN_FAILED, "not an external command"),
            Io::Inherit,
        ));
    };
    let child_fds = stage.streams.child_fds(&shell.fds);
    // Holds the command's own fds 3 and up open until the program starts.
    let _extra = stage.streams.1;
    let [stdin, stdout, stderr] = stage.streams.0;
    let error_stream = stderr.try_clone().unwrap_or(Io::Inherit);
    let distro = crate::wsl::distro(&|name| shell.vars.get(name).map(str::to_owned));
    let (program, args, cwd) = match &distro {
        Some(distro) => windows_launch(shell, path, &stage.args[1..], distro)
            .map_err(|error| (error, error_stream.try_clone().unwrap_or(Io::Inherit)))?,
        None => (path.clone(), stage.args[1..].to_vec(), shell.cwd.clone()),
    };
    let mut process = Process::new(&program);
    redirect::pass_fds(&mut process, child_fds);
    process
        .arg0(crate::bytes::os(&stage.args[0]))
        .args(args.iter().map(|arg| crate::bytes::os(arg)))
        .env_clear()
        .envs(shell.vars.exported().map(raw_pair))
        .envs(
            stage
                .assignments
                .iter()
                .filter_map(Assigned::plain)
                .map(raw_pair),
        )
        .current_dir(&cwd)
        .stdin(stdin.into_stdio())
        .stdout(stdout.into_stdio())
        .stderr(stderr.into_stdio());
    if let Some(control) = &shell.job_control {
        let terminal = Some(control.terminal_fd());
        // SAFETY: child_setup only makes async-signal-safe calls.
        unsafe { process.pre_exec(move || jobs::child_setup(pgid, terminal)) };
    }
    if shell.job_control.is_none() && jobs::pipe_ignored() {
        // SAFETY: default_pipe only sets a signal disposition.
        unsafe {
            process.pre_exec(|| {
                jobs::default_pipe();
                Ok(())
            })
        };
    }
    process.spawn().map_err(|error| {
        let message = match crlf_interpreter(path, &error) {
            Some(line) => crlf_message(shell, &stage.args[0], path, &line),
            None => format!("{}: {error}", stage.args[0]),
        };
        (ShellError::new(EXEC_SPAWN_FAILED, message), error_stream)
    })
}

/// Runs a builtin or plugin command in the shell process. `VAR=x cmd` sets
/// the variables only while it runs.
fn run_in_process(shell: &mut Shell, stage: Stage) -> i32 {
    let error_stream = stage.streams.0[2].try_clone().unwrap_or(Io::Inherit);
    let saved: Vec<_> = stage
        .assignments
        .iter()
        .filter_map(Assigned::plain)
        .map(|(name, value)| {
            let previous = shell.vars.unset(name);
            shell.vars.export(name, Some(value));
            (name.to_owned(), previous)
        })
        .collect();
    if let Target::Function(body) = &stage.target {
        let status = compound::call_function(shell, body, &stage.args, &stage.streams);
        for (name, previous) in saved {
            shell.vars.restore(&name, previous);
        }
        return status;
    }
    // Readonly before the builtin ran: its array stays as it is.
    let frozen: Vec<bool> = stage
        .arrays
        .iter()
        .map(|assigned| shell.vars.is_readonly(&assigned.name))
        .collect();
    let mut stdio = StdIo::from_streams(stage.streams);
    let result = match stage.target {
        Target::Builtin(builtin) => builtin(shell, &stage.args, &mut stdio),
        Target::Plugin(owner, command) => {
            let host = Arc::clone(&shell.plugins);
            let color = stdio.tty() && shell.var("NO_COLOR").is_none();
            let mut io = hzksh_api::Io {
                stdin: &mut *stdio.stdin,
                stdout: &mut *stdio.stdout,
                stderr: &mut *stdio.stderr,
                color,
            };
            host.guard(owner, || command.run(&stage.args, &mut io, shell))
        }
        Target::AutoCd(target) => {
            let args = ["cd".to_owned(), target.clone()];
            crate::builtins::cd(shell, &args, &mut stdio)
        }
        Target::External(_) | Target::AssignOnly(_) | Target::Function(_) => Ok(STATUS_FAILURE),
    };
    let mut status = result.unwrap_or_else(|error| {
        report(&error_stream, &error);
        STATUS_FAILURE
    });
    let _ = stdio.stdout.flush();
    for (name, previous) in saved {
        shell.vars.restore(&name, previous);
    }
    if status == 0 {
        status = assign_declared(shell, &stage.arrays, &frozen, &error_stream);
    }
    status
}

/// `local a=(x)`, `readonly r=(y)`: the arrays a declaration was given,
/// assigned after it ran (so `local` scopes them first). A `readonly` it
/// just set does not stop its own value; an older one (`frozen`) does.
fn assign_declared(shell: &mut Shell, arrays: &[Assigned], frozen: &[bool], stderr: &Io) -> i32 {
    for (assigned, &frozen) in arrays.iter().zip(frozen) {
        let readonly = shell.vars.is_readonly(&assigned.name);
        shell.vars.attributes(&assigned.name).readonly = frozen;
        let result = assign_to(shell, assigned);
        shell.vars.attributes(&assigned.name).readonly = readonly;
        if let Err(error) = result {
            report(stderr, &error);
            return STATUS_FAILURE;
        }
    }
    0
}

pub(crate) fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    128 + status.signal().unwrap_or(0)
}

/// An arithmetic error that fails the command without stopping the script,
/// also in posix mode: in an array assignment, a here-document or a
/// here-string.
const ARITH_NOT_FATAL: &str = "ARITH_NOT_FATAL";

fn not_fatal(error: ShellError) -> ShellError {
    match error.code {
        ARITH_ERROR => ShellError {
            code: ARITH_NOT_FATAL,
            ..error
        },
        _ => error,
    }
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
    /// A block forked into a copy of the shell.
    Forked(Pid),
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
        // Descriptors 3 and up are the same for every stage. Only they are
        // copied: copying all of `base` would also duplicate 0-2, per command.
        let extra = base
            .1
            .iter()
            .map(|(number, fd)| Ok((*number, fd.as_ref().map(OwnedFd::try_clone).transpose()?)))
            .collect::<io::Result<_>>()
            .map_err(spawn_error)?;
        all.push(Streams([stdin, stdout, stderr], extra));
    }
    Ok(all)
}

/// `$PIPESTATUS`: the status of each command of the last pipeline.
fn set_pipestatus(shell: &mut Shell, statuses: &[i32]) {
    // Most commands leave it as it was (`0`): no new array then.
    let same = shell
        .vars
        .get_var("PIPESTATUS")
        .is_some_and(|var| match &var.array {
            Some(crate::shell::Array::Indexed(map)) => {
                map.len() == statuses.len()
                    && map.iter().zip(statuses).enumerate().all(
                        |(index, ((key, value), status))| {
                            *key == index && value.parse::<i32>().is_ok_and(|v| v == *status)
                        },
                    )
            }
            _ => false,
        });
    if same {
        return;
    }
    let items = statuses
        .iter()
        .map(|status| (None, status.to_string()))
        .collect();
    shell.vars.set_list("PIPESTATUS", items, false);
}

fn run_pipeline(shell: &mut Shell, pipeline: &Pipeline, base: &Streams) -> i32 {
    let mark = shell.proc_subs.len();
    let timer = pipeline.timed.map(|_| timing::Timer::start());
    let status = run_commands(shell, &pipeline.commands, base);
    if let Some(timer) = timer {
        let format = shell.var("TIMEFORMAT");
        let posix = pipeline.timed == Some(crate::parse::ast::Timed::Posix);
        write_stderr(&base.0[2], &timer.report(format.as_deref(), posix));
    }
    release_proc_subs(shell, mark);
    if pipeline.commands.len() == 1 {
        set_pipestatus(shell, &[status]);
    }
    match pipeline.negated {
        true => i32::from(status == 0),
        false => status,
    }
}

/// Whether a simple command would run in the shell process: a builtin, a
/// function, a plugin command or only assignments. A name that is not
/// literal counts as a program.
fn runs_in_process(shell: &Shell, simple: &SimpleCommand) -> bool {
    let Some(first) = simple.words.first() else {
        return true;
    };
    let Some(name) = crate::parse::ast::literal_text(first) else {
        return false;
    };
    shell.functions.contains_key(&name)
        || shell.builtins.contains_key(name.as_str())
        || plugin_command(shell, &name).is_some()
}

/// Externals are all started first; builtins then run in order. Waiting on
/// the children last lets data flow through every pipe. Builtins run one
/// after the other, so only the last of them stays in the shell: an earlier
/// one runs in a fork, or it would fill the pipe (64 KiB) towards the later
/// one, which only reads once it has finished.
pub fn run_commands(shell: &mut Shell, commands: &[Command], base: &Streams) -> i32 {
    let status = run_stages(shell, commands, base);
    // What the `mv`, `rm`... of these commands really changed, for `undo`.
    crate::builtins::undo::after(shell);
    status
}

fn run_stages(shell: &mut Shell, commands: &[Command], base: &Streams) -> i32 {
    if let [command] = commands
        && compound::runs_in_shell(command)
    {
        return compound::run_in_shell(shell, command, base);
    }
    let streams = match pipeline_streams(commands.len(), base) {
        Ok(streams) => streams,
        Err(error) => {
            report(&base.0[2], &error);
            return STATUS_FAILURE;
        }
    };
    let mut running: Vec<Running> = Vec::with_capacity(streams.len());
    let mut group = ForegroundGroup {
        keep_group: shell.keep_group,
        ..ForegroundGroup::default()
    };
    let mut later: std::collections::VecDeque<Streams> = streams.into();
    let several = commands.len() > 1;
    // Only for a pipeline: a lone command would pay for a name lookup.
    let in_process = |command: &Command| match command {
        Command::Simple(simple) => runs_in_process(shell, simple),
        _ => false,
    };
    let last_in_process = match several {
        true => commands.iter().rposition(in_process),
        false => None,
    };
    for (index, command) in commands.iter().enumerate() {
        let Some(stage_streams) = later.pop_front() else {
            break;
        };
        // posix: `echo 1 | read x` leaves `x` alone.
        let in_fork = shell.options.posix || last_in_process != Some(index);
        let simple = match command {
            Command::Simple(simple) if !(several && in_fork && runs_in_process(shell, simple)) => {
                Some(simple)
            }
            _ => None,
        };
        let Some(simple) = simple else {
            group.describe(&[describe_command(command)]);
            // The fork must not keep the other stages' pipe ends: a builtin
            // that runs later still holds its writer, and the block would
            // never see the end of its input.
            let others: Vec<RawFd> = running
                .iter()
                .filter_map(|state| match state {
                    Running::Pending(stage) => Some(redirect::raw_fds(&stage.streams)),
                    _ => None,
                })
                .chain(later.iter().map(redirect::raw_fds))
                .flatten()
                .collect();
            let forked = compound::fork_stage(shell, command, &stage_streams, group.pgid, &others);
            let state = match forked {
                Ok(pid) => {
                    group.join_pid(pid);
                    Running::Forked(pid)
                }
                Err(error) => {
                    report(&stage_streams.0[2], &error);
                    Running::Done(STATUS_FAILURE)
                }
            };
            running.push(state);
            continue;
        };
        let state = match prepare(shell, simple, stage_streams) {
            Err((error, streams)) => {
                report(&streams.0[2], &error);
                // A script stops at an unset variable (`set -u`) and at an
                // assignment to a readonly one. In posix mode it also stops
                // at an arithmetic error in a word or a file name, which in
                // a pipeline only fails that stage. Without posix mode the
                // script goes on, as it does where only the rest of the
                // line is dropped.
                let fatal = [crate::parse::expand::VAR_UNBOUND, VAR_READONLY].contains(&error.code)
                    || (error.code == ARITH_ERROR && !several && shell.options.posix);
                if fatal && shell.job_control.is_none() {
                    shell.exit_requested = Some(STATUS_FAILURE);
                }
                Running::Done(status_of(&error))
            }
            Ok(stage) if matches!(stage.target, Target::External(_)) => {
                group.describe(&stage.args);
                crate::builtins::undo::before(shell, &stage.args);
                match spawn(shell, stage, group.pgid) {
                    Ok(child) => {
                        group.join(&child);
                        Running::Child(child)
                    }
                    Err((error, stderr)) => {
                        report(&stderr, &error);
                        Running::Done(status_of(&error))
                    }
                }
            }
            Ok(stage) => {
                group.describe(&stage.args);
                Running::Pending(stage)
            }
        };
        running.push(state);
    }
    if let (Some(control), Some(pgid)) = (&shell.job_control, group.pgid) {
        control.give_terminal(pgid);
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
    if shell.job_control.is_some() && group.pgid.is_some() {
        return wait_foreground(shell, running, group);
    }
    let statuses: Vec<i32> = running
        .into_iter()
        .map(|state| match state {
            Running::Done(status) => status,
            Running::Pending(_) => STATUS_FAILURE,
            Running::Child(mut child) => child.wait().map_or(STATUS_FAILURE, |status| {
                if status.signal() == Some(nix::libc::SIGINT) {
                    jobs::note_interrupt();
                }
                exit_code(status)
            }),
            Running::Forked(pid) => wait_forked(pid),
        })
        .collect();
    set_pipestatus(shell, &statuses);
    pipeline_status(&statuses, shell.options.pipefail)
}

/// The status of a pipeline: its last command's, or with `pipefail` the
/// last non-zero one.
fn pipeline_status(statuses: &[i32], pipefail: bool) -> i32 {
    let last = statuses.last().copied().unwrap_or(0);
    if !pipefail {
        return last;
    }
    statuses
        .iter()
        .rev()
        .find(|status| **status != 0)
        .copied()
        .unwrap_or(0)
}

/// Process group of the pipeline being started in the foreground.
#[derive(Default)]
struct ForegroundGroup {
    /// See `Shell::keep_group`.
    keep_group: bool,
    pgid: Option<Pid>,
    pids: Vec<Pid>,
    text: Vec<String>,
    /// When its first process started: a job stopped with Ctrl+Z has run
    /// since then.
    started: Option<std::time::Instant>,
}

impl ForegroundGroup {
    fn describe(&mut self, args: &[String]) {
        self.text.push(args.join(" "));
    }

    /// Records a started child. The parent also moves it into the group, so
    /// the group exists whichever process runs first.
    fn join(&mut self, child: &Child) {
        let Ok(raw) = i32::try_from(child.id()) else {
            return;
        };
        self.join_pid(Pid::from_raw(raw));
    }

    fn join_pid(&mut self, pid: Pid) {
        self.started.get_or_insert_with(std::time::Instant::now);
        let pgid = *self.pgid.get_or_insert(pid);
        if !self.keep_group {
            let _ = setpgid(pid, pgid);
        }
        self.pids.push(pid);
    }
}

/// Waits for a foreground job. A job stopped with Ctrl+Z goes to the job
/// table and the pipeline reports `STATUS_STOPPED`.
fn wait_foreground(shell: &mut Shell, running: Vec<Running>, group: ForegroundGroup) -> i32 {
    let Some(pgid) = group.pgid else {
        return STATUS_FAILURE;
    };
    let mut job = Job {
        id: 0,
        pgid,
        procs: group
            .pids
            .iter()
            .map(|pid| (*pid, ProcState::Running))
            .collect(),
        text: group.text.join(" | "),
        nohup: false,
        dir: std::path::PathBuf::new(),
        started: group.started.unwrap_or_else(std::time::Instant::now),
        finished: None,
    };
    jobs::wait_job(&mut job);
    if let Some(control) = &shell.job_control {
        control.reclaim_terminal();
    }
    if job.is_stopped() {
        let id = shell.jobs.add(pgid, group.pids, job.text.clone());
        if let Some(added) = shell.jobs.jobs.last_mut() {
            added.procs = job.procs.clone();
            added.started = job.started;
        }
        let _ = writeln!(io::stderr(), "\n[{id}]  suspended  {}", job.text);
        jobs::hint_once(shell);
        return jobs::STATUS_STOPPED;
    }
    let mut child_states = job.procs.iter().map(|(_, state)| *state);
    let statuses: Vec<i32> = running
        .into_iter()
        .map(|state| match state {
            Running::Done(status) => status,
            Running::Pending(_) => STATUS_FAILURE,
            Running::Child(_) | Running::Forked(_) => match child_states.next() {
                Some(ProcState::Exited(code)) => code,
                _ => STATUS_FAILURE,
            },
        })
        .collect();
    set_pipestatus(shell, &statuses);
    pipeline_status(&statuses, shell.options.pipefail)
}

/// Runs `and_or` in the background (`cmd &`) in a forked copy of the shell,
/// so builtins and `&&` chains work there too.
fn run_background(shell: &mut Shell, and_or: &AndOr, base: &Streams) -> i32 {
    // SAFETY: the child only runs shell code and exits; it never returns
    // into the caller's stack frames beyond this function.
    let fork_result = unsafe { fork() };
    let child = match fork_result {
        Ok(ForkResult::Parent { child }) => child,
        Ok(ForkResult::Child) => {
            shell.subshell += 1;
            crate::builtins::trap::enter_subshell(shell);
            if !shell.keep_group {
                let _ = setpgid(Pid::from_raw(0), Pid::from_raw(0));
            }
            jobs::reset_signals();
            shell.job_control = None;
            let (status, _) = run_and_or(shell, and_or, base);
            let status = crate::builtins::trap::leave_subshell(shell, base, status);
            // Builtins wrote through `ShellFd`: nothing is buffered in
            // `io::stdout()`, and locking it here could hang (see `ShellFd`).
            std::process::exit(status);
        }
        Err(errno) => {
            report(
                &base.0[2],
                &ShellError::new(EXEC_SPAWN_FAILED, errno.desc()),
            );
            return STATUS_FAILURE;
        }
    };
    if !shell.keep_group {
        let _ = setpgid(child, child);
    }
    let id = shell.jobs.add(child, vec![child], describe(and_or));
    shell.last_background = Some(child.as_raw());
    if shell.job_control.is_some() {
        let _ = writeln!(io::stderr(), "[{id}] {child}");
    }
    0
}

/// Short text of a command for job listings.
fn describe(and_or: &AndOr) -> String {
    let pipeline_text = |pipeline: &Pipeline| {
        pipeline
            .commands
            .iter()
            .map(describe_command)
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let mut text = pipeline_text(&and_or.first);
    for (connector, pipeline) in &and_or.rest {
        text.push_str(match connector {
            Connector::And => " && ",
            Connector::Or => " || ",
        });
        text.push_str(&pipeline_text(pipeline));
    }
    text
}

/// Short text of one command for job listings.
fn describe_command(command: &Command) -> String {
    let compound = match command {
        Command::Simple(simple) => {
            return simple
                .words
                .iter()
                .filter_map(crate::parse::ast::literal_text)
                .collect::<Vec<_>>()
                .join(" ");
        }
        Command::Function { name, .. } => return format!("{name}()"),
        Command::Compound(compound, _) => compound,
    };
    let text = match compound {
        crate::parse::ast::Compound::Group(_) => "{ ... }",
        crate::parse::ast::Compound::Subshell(_) => "( ... )",
        crate::parse::ast::Compound::If { .. } => "if",
        crate::parse::ast::Compound::For { .. } | crate::parse::ast::Compound::ArithFor { .. } => {
            "for"
        }
        crate::parse::ast::Compound::Select { .. } => "select",
        crate::parse::ast::Compound::While { until: false, .. } => "while",
        crate::parse::ast::Compound::While { until: true, .. } => "until",
        crate::parse::ast::Compound::Case { .. } => "case",
        crate::parse::ast::Compound::Arith(_) => "(( ))",
        crate::parse::ast::Compound::Coproc { .. } => "coproc",
        crate::parse::ast::Compound::Cond(_) => "[[ ]]",
    };
    text.to_owned()
}

/// Waits for a forked block when there is no job control.
fn wait_forked(pid: Pid) -> i32 {
    match waitpid(pid, None) {
        Ok(WaitStatus::Exited(_, code)) => code,
        Ok(WaitStatus::Signaled(_, signal, _)) => {
            if signal == nix::sys::signal::Signal::SIGINT {
                jobs::note_interrupt();
            }
            128 + signal as i32
        }
        _ => STATUS_FAILURE,
    }
}

fn finish_in_process(shell: &mut Shell, stage: Stage) -> i32 {
    match stage.target {
        Target::AssignOnly(status) => {
            for assigned in &stage.assignments {
                if let Err(error) = assign_to(shell, assigned) {
                    report(&stage.streams.0[2], &error);
                    // A script stops at `r=2` on a readonly `r`; `n=1/0`
                    // on an integer `n` and `a[1/0]=1` only fail.
                    if error.code == VAR_READONLY && shell.job_control.is_none() {
                        shell.exit_requested = Some(STATUS_FAILURE);
                    }
                    return STATUS_FAILURE;
                }
            }
            status
        }
        Target::External(_) => STATUS_FAILURE,
        _ => run_in_process(shell, stage),
    }
}

#[cfg(test)]
mod tests;
