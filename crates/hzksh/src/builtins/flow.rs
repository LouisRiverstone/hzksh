//! Builtins of the shell language: `return`, `break`, `continue`, `local`,
//! `shift`, `read`.

use std::io::Read;

use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::{Flow, Shell};

const USAGE: &str = "BUILTIN_USAGE";

fn usage(message: impl Into<String>) -> ShellError {
    ShellError::new(USAGE, message)
}

/// Optional count argument (`break 2`, `shift 3`), at least 1 when given.
fn count(args: &[String], default: usize) -> Result<usize, ShellError> {
    let Some(text) = args.get(1) else {
        return Ok(default);
    };
    text.parse::<usize>()
        .ok()
        .filter(|n| *n > 0 || default == 0)
        .ok_or_else(|| usage(format!("{}: {text}: numeric argument required", args[0])))
}

/// `return [status]`: leaves the function (or the sourced file).
pub fn return_(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let status = match args.get(1) {
        None => shell.last_status,
        Some(text) => text
            .parse::<i32>()
            .map_err(|_| usage(format!("return: {text}: numeric argument required")))?,
    };
    shell.flow = Some(Flow::Return(status));
    Ok(status)
}

fn loop_jump(
    shell: &mut Shell,
    args: &[String],
    flow: fn(usize) -> Flow,
) -> Result<i32, ShellError> {
    if shell.loop_depth == 0 {
        return Err(usage(format!("{}: not in a loop", args[0])));
    }
    let levels = count(args, 1)?.min(shell.loop_depth);
    shell.flow = Some(flow(levels));
    Ok(0)
}

/// `break [n]`
pub fn break_(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    loop_jump(shell, args, Flow::Break)
}

/// `continue [n]`
pub fn continue_(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    loop_jump(shell, args, Flow::Continue)
}

/// `local name[=value]...`: variables restored when the function returns.
pub fn local(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let Some(frame) = shell.local_frames.last_mut() else {
        return Err(usage("local: not in a function"));
    };
    for arg in &args[1..] {
        let (name, value) = match arg.split_once('=') {
            Some((name, value)) => (name, value),
            None => (arg.as_str(), ""),
        };
        if shell.vars.is_readonly(name) {
            return Err(usage(format!("local: {name}: readonly variable")));
        }
        if !frame.iter().any(|(saved, _)| saved == name) {
            let previous = shell.vars.unset(name);
            frame.push((name.to_owned(), previous));
        }
        shell.vars.unset(name);
        shell.vars.set(name, value);
    }
    Ok(0)
}

/// `shift [n]`: drops the first `n` positional parameters.
pub fn shift(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let n = count(args, 1)?;
    if n > shell.positional.len() {
        return Ok(1);
    }
    shell.positional.drain(..n);
    Ok(0)
}

/// Reads one line, a byte at a time: whatever follows the newline stays in
/// the stream for the next command (`while read line`). `None` at end of
/// input with nothing read.
fn read_line(input: &mut dyn Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    loop {
        match input.read(&mut byte) {
            Ok(0) => return Ok((!line.is_empty()).then_some(line)),
            Ok(_) if byte[0] == b'\n' => return Ok(Some(line)),
            Ok(_) => line.push(byte[0]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Removes backslashes (`read` without `-r`): `\x` is `x`.
fn unescape(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => text.extend(chars.next()),
            _ => text.push(c),
        }
    }
    text
}

/// `read [-r] [name...]`: splits a line on whitespace; the last name gets
/// the rest. Without names the line goes to `REPLY`. Status 1 at end of input.
pub fn read(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut raw = false;
    let mut names: Vec<&str> = Vec::new();
    for arg in &args[1..] {
        match arg.as_str() {
            "-r" => raw = true,
            flag if flag.starts_with('-') => {
                return Err(usage(format!("read: bad option: {flag}")));
            }
            name => names.push(name),
        }
    }
    let line = read_line(&mut *io.stdin).map_err(super::io_error)?;
    let Some(line) = line else {
        for name in &names {
            shell.vars.set(name, "");
        }
        return Ok(1);
    };
    let line = String::from_utf8_lossy(&line);
    let line = line.strip_suffix('\r').unwrap_or(&line);
    let line = if raw { line.to_owned() } else { unescape(line) };
    if names.is_empty() {
        shell.vars.set("REPLY", &line);
        return Ok(0);
    }
    let mut rest = line.trim_start();
    for (index, name) in names.iter().enumerate() {
        if index + 1 == names.len() {
            shell.vars.set(name, rest.trim_end());
            break;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        shell.vars.set(name, &rest[..end]);
        rest = rest[end..].trim_start();
    }
    Ok(0)
}
