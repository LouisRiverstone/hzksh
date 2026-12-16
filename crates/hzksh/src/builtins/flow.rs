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
pub fn local(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if shell.local_frames.is_empty() {
        return Err(usage("local: not in a function"));
    }
    // `local -n ref=$1`, `local -a list`: `declare`, which is local here.
    let flagged = args
        .get(1)
        .is_some_and(|arg| arg.len() > 1 && arg.starts_with(['-', '+']));
    if flagged {
        return super::declare::declare(shell, args, io);
    }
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
pub fn read_line(input: &mut dyn Read, delimiter: u8) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    loop {
        match input.read(&mut byte) {
            Ok(0) => return Ok((!line.is_empty()).then_some(line)),
            Ok(_) if byte[0] == delimiter => return Ok(Some(line)),
            Ok(_) => line.push(byte[0]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Splits `line` on the characters of `ifs` into at most `max` fields; the
/// last one keeps the rest of the line. Whitespace separators around a
/// field are dropped, other separators end a field each (`a::b`).
fn split_fields(line: &str, ifs: &str, max: usize) -> Vec<String> {
    let blank = |c: char| c.is_whitespace() && ifs.contains(c);
    let mut rest = line.trim_start_matches(blank);
    let mut fields = Vec::new();
    while fields.len() + 1 < max {
        let Some(end) = rest.find(|c: char| ifs.contains(c)) else {
            break;
        };
        fields.push(rest[..end].to_owned());
        rest = rest[end..].trim_start_matches(blank);
        if let Some(next) = rest.chars().next().filter(|c| ifs.contains(*c)) {
            rest = rest[next.len_utf8()..].trim_start_matches(blank);
        }
    }
    let last = rest.trim_end_matches(blank);
    if !last.is_empty() || fields.len() + 1 == max {
        fields.push(last.to_owned());
    }
    fields
}

/// `mapfile [-t] [name]` / `readarray`: every line of the input into an
/// array (`MAPFILE` by default); `-t` drops the newlines.
pub fn mapfile(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut trim = false;
    let mut name = "MAPFILE";
    for arg in &args[1..] {
        match arg.as_str() {
            "-t" => trim = true,
            flag if flag.starts_with('-') => {
                return Err(usage(format!("{}: {flag}: unsupported option", args[0])));
            }
            other => name = other,
        }
    }
    let mut items = Vec::new();
    while let Some(line) = read_line(&mut *io.stdin, b'\n').map_err(super::io_error)? {
        let mut line = String::from_utf8_lossy(&line).into_owned();
        if !trim {
            line.push('\n');
        }
        items.push((None, line));
    }
    shell.vars.set_list(name, items, false);
    Ok(0)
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
    let mut array: Option<&str> = None;
    let mut delimiter = b'\n';
    let mut names: Vec<&str> = Vec::new();
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        let Some(flags) = arg
            .strip_prefix('-')
            .filter(|f| !f.is_empty() && names.is_empty())
        else {
            names.push(arg);
            continue;
        };
        for (index, flag) in flags.char_indices() {
            // `-a name`, `-p prompt`, `-d x`: the value is the rest of this
            // argument or the next one.
            let attached = &flags[index + flag.len_utf8()..];
            let mut value = || match attached.is_empty() {
                true => rest
                    .next()
                    .map(String::as_str)
                    .ok_or_else(|| usage(format!("read: -{flag}: missing value"))),
                false => Ok(attached),
            };
            match flag {
                'r' => raw = true,
                // Silent input: nothing to hide when the line is not typed.
                's' => {}
                'a' => {
                    array = Some(value()?);
                    break;
                }
                'p' => {
                    let prompt = value()?;
                    if io.tty {
                        io.stderr
                            .write_all(prompt.as_bytes())
                            .map_err(super::io_error)?;
                    }
                    break;
                }
                'd' => {
                    delimiter = value()?.bytes().next().unwrap_or(0);
                    break;
                }
                other => return Err(usage(format!("read: -{other}: unsupported option"))),
            }
        }
    }
    let line = read_line(&mut *io.stdin, delimiter).map_err(super::io_error)?;
    let Some(line) = line else {
        for name in &names {
            shell.vars.set(name, "");
        }
        if let Some(array) = array {
            shell.vars.set_list(array, Vec::new(), false);
        }
        return Ok(1);
    };
    let line = String::from_utf8_lossy(&line);
    let line = line.strip_suffix('\r').unwrap_or(&line);
    let line = if raw { line.to_owned() } else { unescape(line) };
    let ifs = shell.var("IFS").unwrap_or_else(|| " \t\n".to_owned());
    if let Some(array) = array {
        let items = split_fields(&line, &ifs, usize::MAX)
            .into_iter()
            .map(|field| (None, field))
            .collect();
        shell.vars.set_list(array, items, false);
        return Ok(0);
    }
    if names.is_empty() {
        shell.vars.set("REPLY", &line);
        return Ok(0);
    }
    let mut fields = split_fields(&line, &ifs, names.len()).into_iter();
    for name in &names {
        shell.vars.set(name, &fields.next().unwrap_or_default());
    }
    Ok(0)
}
