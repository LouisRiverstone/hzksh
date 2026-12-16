//! `test` and `[`: file checks, string and integer comparisons, `!`.

use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;

use nix::unistd::{AccessFlags, access};

use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const TEST_SYNTAX: &str = "TEST_SYNTAX";

fn syntax(message: impl Into<String>) -> ShellError {
    ShellError::new(TEST_SYNTAX, format!("test: {}", message.into()))
}

pub fn file_test(op: &str, path: &Path) -> Option<bool> {
    let result = match op {
        "-e" => path.exists(),
        "-f" => path.is_file(),
        "-d" => path.is_dir(),
        "-L" | "-h" => path.is_symlink(),
        "-s" => path.metadata().is_ok_and(|m| m.len() > 0),
        "-p" => path.metadata().is_ok_and(|m| m.file_type().is_fifo()),
        "-S" => path.metadata().is_ok_and(|m| m.file_type().is_socket()),
        "-r" => access(path, AccessFlags::R_OK).is_ok(),
        "-w" => access(path, AccessFlags::W_OK).is_ok(),
        "-x" => access(path, AccessFlags::X_OK).is_ok(),
        "-u" => path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o4000 != 0),
        "-g" => path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o2000 != 0),
        "-b" => path
            .metadata()
            .is_ok_and(|m| m.file_type().is_block_device()),
        "-c" => path
            .metadata()
            .is_ok_and(|m| m.file_type().is_char_device()),
        _ => return None,
    };
    Some(result)
}

/// `-t fd`: the descriptor is open on a terminal.
pub fn is_terminal(fd: &str) -> bool {
    use std::os::fd::BorrowedFd;
    let Ok(fd) = fd.parse::<i32>() else {
        return false;
    };
    if fd < 0 {
        return false;
    }
    // SAFETY: only borrowed for the isatty call; isatty reports a closed
    // descriptor as an error, which counts as "not a terminal".
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    nix::unistd::isatty(borrowed).unwrap_or(false)
}

fn int(text: &str) -> Result<i64, ShellError> {
    text.trim()
        .parse()
        .map_err(|_| syntax(format!("integer expression expected: {text}")))
}

fn binary(left: &str, op: &str, right: &str) -> Result<bool, ShellError> {
    let result = match op {
        "=" | "==" => left == right,
        "!=" => left != right,
        "<" => left < right,
        ">" => left > right,
        "-eq" => int(left)? == int(right)?,
        "-ne" => int(left)? != int(right)?,
        "-lt" => int(left)? < int(right)?,
        "-le" => int(left)? <= int(right)?,
        "-gt" => int(left)? > int(right)?,
        "-ge" => int(left)? >= int(right)?,
        "-nt" => modified(left)? > modified(right)?,
        "-ot" => modified(left)? < modified(right)?,
        _ => return Err(syntax(format!("unknown operator {op}"))),
    };
    Ok(result)
}

pub fn modified(path: &str) -> Result<Option<std::time::SystemTime>, ShellError> {
    Ok(Path::new(path).metadata().and_then(|m| m.modified()).ok())
}

/// Evaluates an expression of up to four words (POSIX `test` rules).
pub fn evaluate(cwd: &Path, words: &[&str]) -> Result<bool, ShellError> {
    match words {
        [] => Ok(false),
        [single] => Ok(!single.is_empty()),
        ["!", rest @ ..] => evaluate(cwd, rest).map(|value| !value),
        ["-n", value] => Ok(!value.is_empty()),
        ["-z", value] => Ok(value.is_empty()),
        [op, path] if op.starts_with('-') => {
            if *op == "-t" {
                return Ok(is_terminal(path));
            }
            file_test(op, &cwd.join(path)).ok_or_else(|| syntax(format!("unknown condition {op}")))
        }
        [left, op, right] => binary(left, op, right),
        _ => Err(syntax("too many arguments")),
    }
}

pub fn test(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let mut words: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    if args[0] == "[" && words.pop() != Some("]") {
        return Err(syntax("missing ]"));
    }
    // `-v name` needs the shell's variables, which `evaluate` does not see.
    let truth = match words.as_slice() {
        ["-v", name] => crate::exec::is_set(shell, name),
        ["!", "-v", name] => !crate::exec::is_set(shell, name),
        _ => evaluate(&shell.cwd, &words)?,
    };
    Ok(i32::from(!truth))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(words: &[&str]) -> bool {
        evaluate(Path::new("/"), words).unwrap()
    }

    #[test]
    fn strings_and_numbers() {
        assert!(check(&["abc"]));
        assert!(!check(&[""]));
        assert!(check(&["-z", ""]));
        assert!(check(&["-n", "x"]));
        assert!(check(&["a", "=", "a"]));
        assert!(check(&["a", "!=", "b"]));
        assert!(check(&["10", "-gt", "9"]));
        assert!(check(&["!", "1", "-eq", "2"]));
        assert!(evaluate(Path::new("/"), &["a", "-eq", "1"]).is_err());
    }

    #[test]
    fn files() {
        assert!(check(&["-d", "tmp"]));
        assert!(check(&["-e", "/bin/sh"]));
        assert!(check(&["-x", "/bin/sh"]));
        assert!(!check(&["-f", "/nonexistent"]));
        assert!(evaluate(Path::new("/"), &["-q", "x"]).is_err());
    }
}
