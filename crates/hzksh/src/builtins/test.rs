//! `test` and `[`: file checks, string and integer comparisons, `!`.

use std::io::Write;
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
        "-k" => path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o1000 != 0),
        "-O" => path.metadata().is_ok_and(|m| {
            std::os::unix::fs::MetadataExt::uid(&m) == nix::unistd::geteuid().as_raw()
        }),
        "-G" => path.metadata().is_ok_and(|m| {
            std::os::unix::fs::MetadataExt::gid(&m) == nix::unistd::getegid().as_raw()
        }),
        "-N" => path.metadata().is_ok_and(|m| {
            use std::os::unix::fs::MetadataExt;
            (m.mtime(), m.mtime_nsec()) > (m.atime(), m.atime_nsec())
        }),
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

fn binary(cwd: &Path, left: &str, op: &str, right: &str) -> Result<bool, ShellError> {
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
        "-ef" => same_file(
            &cwd.join(crate::bytes::path(left)),
            &cwd.join(crate::bytes::path(right)),
        ),
        _ => return Err(syntax(format!("unknown operator {op}"))),
    };
    Ok(result)
}

/// `-ef`: both names are the same file (device and inode).
fn same_file(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (left.metadata(), right.metadata()) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

pub fn modified(path: &str) -> Result<Option<std::time::SystemTime>, ShellError> {
    Ok(crate::bytes::path(path)
        .metadata()
        .and_then(|m| m.modified())
        .ok())
}

/// What `-v name` and `-o name` ask the shell.
#[derive(Clone, Copy)]
pub enum Query {
    /// The variable is set.
    Var,
    /// The `set -o` option is on.
    Option,
    /// `-R name`: a `declare -n` reference?
    Reference,
}

pub type Ask<'a> = &'a mut dyn FnMut(Query, &str) -> bool;

const BINARY: &[&str] = &[
    "=", "==", "!=", "<", ">", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot", "-ef",
];

fn is_binary(word: &str) -> bool {
    BINARY.contains(&word)
}

fn is_unary(word: &str) -> bool {
    matches!(
        word,
        "-n" | "-z"
            | "-v"
            | "-R"
            | "-o"
            | "-t"
            | "-e"
            | "-f"
            | "-d"
            | "-L"
            | "-h"
            | "-s"
            | "-p"
            | "-S"
            | "-r"
            | "-w"
            | "-x"
            | "-u"
            | "-g"
            | "-b"
            | "-c"
            | "-k"
            | "-O"
            | "-G"
            | "-N"
    )
}

fn unary(cwd: &Path, op: &str, operand: &str, ask: Ask<'_>) -> Result<bool, ShellError> {
    match op {
        "-n" => Ok(!operand.is_empty()),
        "-z" => Ok(operand.is_empty()),
        "-v" => Ok(ask(Query::Var, operand)),
        "-R" => Ok(ask(Query::Reference, operand)),
        "-o" => Ok(ask(Query::Option, operand)),
        "-t" => Ok(is_terminal(operand)),
        // `cwd.join("")` would be the directory itself: no file has an
        // empty name.
        _ if operand.is_empty() => file_test(op, Path::new(""))
            .map(|_| false)
            .ok_or_else(|| syntax(format!("unknown condition {op}"))),
        _ => file_test(op, &cwd.join(crate::bytes::path(operand)))
            .ok_or_else(|| syntax(format!("unknown condition {op}"))),
    }
}

/// Evaluates a `test` expression. Up to four words follow the POSIX rules
/// by count; longer ones are parsed with `!`, `-a`, `-o` and parentheses
/// (`!` binds tightest, `-o` loosest).
pub fn evaluate(cwd: &Path, words: &[&str], ask: Ask<'_>) -> Result<bool, ShellError> {
    match words {
        [] => Ok(false),
        [single] => Ok(!single.is_empty()),
        ["!", rest @ ..] if rest.len() <= 2 => evaluate(cwd, rest, ask).map(|value| !value),
        [op, operand] if op.starts_with('-') => unary(cwd, op, operand, ask),
        [left, op, right] if is_binary(op) => binary(cwd, left, op, right),
        [left, "-a", right] => Ok(!left.is_empty() && !right.is_empty()),
        [left, "-o", right] => Ok(!left.is_empty() || !right.is_empty()),
        ["(", inner, ")"] => Ok(!inner.is_empty()),
        ["!", rest @ ..] if rest.len() == 3 => evaluate(cwd, rest, ask).map(|value| !value),
        ["(", a, b, ")"] => evaluate(cwd, &[a, b], ask),
        [_, _] | [_, _, _] => Err(syntax(format!("unknown condition {}", words[1]))),
        _ => {
            let mut parser = Parser {
                words,
                pos: 0,
                depth: 0,
                cwd,
                ask,
            };
            let value = parser.or()?;
            match parser.words.get(parser.pos) {
                None => Ok(value),
                Some(extra) => Err(syntax(format!("unexpected {extra}"))),
            }
        }
    }
}

struct Parser<'a, 'b> {
    words: &'a [&'a str],
    pos: usize,
    /// How many `(` are open.
    depth: usize,
    cwd: &'a Path,
    ask: Ask<'b>,
}

impl<'a> Parser<'a, '_> {
    fn peek(&self) -> Option<&'a str> {
        self.words.get(self.pos).copied()
    }

    fn or(&mut self) -> Result<bool, ShellError> {
        let mut value = self.and()?;
        while self.peek() == Some("-o") {
            self.pos += 1;
            let right = self.and()?;
            value = value || right;
        }
        Ok(value)
    }

    fn and(&mut self) -> Result<bool, ShellError> {
        let mut value = self.not()?;
        while self.peek() == Some("-a") {
            self.pos += 1;
            let right = self.not()?;
            value = value && right;
        }
        Ok(value)
    }

    fn not(&mut self) -> Result<bool, ShellError> {
        if self.peek() == Some("!") {
            self.pos += 1;
            return self.not().map(|value| !value);
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<bool, ShellError> {
        let Some(word) = self.peek() else {
            return Err(syntax("argument expected"));
        };
        let next = self.words.get(self.pos + 1).copied();
        let after = self.words.get(self.pos + 2).copied();
        if let (Some(op), Some(right)) = (next, after)
            && is_binary(op)
        {
            self.pos += 3;
            return binary(self.cwd, word, op, right);
        }
        if word == "(" {
            self.pos += 1;
            self.depth += 1;
            let value = self.or()?;
            self.depth -= 1;
            if self.peek() != Some(")") {
                return Err(syntax("missing )"));
            }
            self.pos += 1;
            return Ok(value);
        }
        // `( -o )`: the `)` closes the group, so the operator is a string.
        let closes = self.depth > 0 && next == Some(")") && after != Some(")");
        if let Some(operand) = next.filter(|_| is_unary(word) && !closes) {
            self.pos += 2;
            return unary(self.cwd, word, operand, &mut *self.ask);
        }
        self.pos += 1;
        Ok(!word.is_empty())
    }
}

/// `test` / `[`: 0 true, 1 false, 2 for an expression it cannot read, so
/// `[ "$n" -eq 1 ] || ...` tells a bad number from a false one.
pub fn test(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut words: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let cwd = shell.cwd.clone();
    let truth = match args[0] == "[" && words.pop() != Some("]") {
        true => Err(syntax("missing ]")),
        false => evaluate(&cwd, &words, &mut |query, name| match query {
            Query::Var => crate::exec::is_set(shell, name),
            Query::Reference => shell.vars.get_own(name).is_some_and(|var| var.reference),
            Query::Option => crate::builtins::options::is_on(&mut shell.options, name),
        }),
    };
    match truth {
        Ok(truth) => Ok(i32::from(!truth)),
        Err(error) => {
            let line = crate::error::line(&error.message, false);
            io.stderr
                .write_all(line.as_bytes())
                .map_err(super::io_error)?;
            Ok(2)
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn and_or_not_and_parentheses_follow_precedence() {
        // `-a` binds tighter than `-o`: true -o (false -a false).
        assert!(check(&["a", "-o", "", "-a", ""]));
        assert!(!check(&["(", "a", "-o", "", ")", "-a", ""]));
        assert!(check(&["!", "", "-a", "x"]));
        assert!(check(&["1", "-eq", "1", "-a", "2", "-gt", "1"]));
        // An operator word as an operand of a comparison.
        assert!(check(&["-n", "=", "-n", "-a", "x"]));
        assert!(evaluate(Path::new("/"), &["(", "a", "-o", "b"], &mut |_, _| false).is_err());
    }

    use super::*;

    fn check(words: &[&str]) -> bool {
        evaluate(Path::new("/"), words, &mut |_, _| false).unwrap()
    }

    #[test]
    fn option_test_is_unary_and_dash_o_between_words_stays_or() {
        let on = |words: &[&str]| {
            evaluate(Path::new("/"), words, &mut |query, name| {
                matches!(query, Query::Option) && name == "errexit"
            })
            .unwrap()
        };
        assert!(on(&["-o", "errexit"]));
        assert!(!on(&["-o", "nosuchopt"]));
        assert!(on(&["!", "-o", "nosuchopt"]));
        assert!(on(&["-o", "errexit", "-a", "-n", "x"]));
        assert!(on(&["x", "-a", "-o", "errexit"]));
        assert!(!on(&["", "-o", "-o", "nosuchopt"]));
        assert!(on(&["a", "-o", "b"]));
        assert!(on(&["-n", "a", "-o", "-n", ""]));
        assert!(on(&["-o"]));
        assert!(on(&["(", "-o", ")", "-a", "x"]));
        assert!(on(&["(", "x", "-a", "-o", ")"]));
        assert!(on(&["(", "-n", ")", "-a", "x"]));
        assert!(!on(&["(", "-o", "errexit", ")", "-a", ""]));
    }

    #[test]
    fn reference_test_is_unary() {
        let reference = |words: &[&str]| {
            evaluate(Path::new("/"), words, &mut |query, name| {
                matches!(query, Query::Reference) && name == "r"
            })
            .unwrap()
        };
        assert!(reference(&["-R", "r"]));
        assert!(!reference(&["-R", "x"]));
        assert!(reference(&["!", "-R", "x"]));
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
        assert!(evaluate(Path::new("/"), &["a", "-eq", "1"], &mut |_, _| false).is_err());
    }

    #[test]
    fn files() {
        assert!(check(&["-d", "tmp"]));
        assert!(check(&["-e", "/bin/sh"]));
        assert!(check(&["-x", "/bin/sh"]));
        assert!(!check(&["-f", "/nonexistent"]));
        assert!(evaluate(Path::new("/"), &["-q", "x"], &mut |_, _| false).is_err());
    }
}
