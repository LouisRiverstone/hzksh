//! Evaluates `[[ ... ]]`: no word splitting or globbing, `==` matches a
//! pattern, `=~` a regular expression (the match and its groups land in
//! `BASH_REMATCH`).

use std::path::Path;

use crate::ShellError;
use crate::builtins::test::{file_test, is_terminal, modified};
use crate::parse::ast::{CondExpr, Word};
use crate::parse::expand::{arithmetic_status, expand_joined, expand_pattern, expand_regex};
use crate::shell::Shell;

use super::Expander;

pub const COND_BAD_REGEX: &str = "COND_BAD_REGEX";
pub const COND_BAD_NUMBER: &str = "COND_BAD_NUMBER";

/// Status of `[[ expr ]]`: 0 true, 1 false, 2 on a bad regex.
pub fn run(shell: &mut Shell, expr: &CondExpr) -> Result<i32, ShellError> {
    evaluate(shell, expr).map(|truth| i32::from(!truth))
}

fn text(shell: &mut Shell, word: &Word) -> Result<String, ShellError> {
    expand_joined(word, &mut Expander { shell })
}

fn evaluate(shell: &mut Shell, expr: &CondExpr) -> Result<bool, ShellError> {
    match expr {
        CondExpr::And(left, right) => Ok(evaluate(shell, left)? && evaluate(shell, right)?),
        CondExpr::Or(left, right) => Ok(evaluate(shell, left)? || evaluate(shell, right)?),
        CondExpr::Not(inner) => evaluate(shell, inner).map(|truth| !truth),
        CondExpr::Word(word) => Ok(!text(shell, word)?.is_empty()),
        CondExpr::Unary(op, word) => unary(shell, op, word),
        CondExpr::Binary(left, op, right) => binary(shell, left, op, right),
    }
}

fn unary(shell: &mut Shell, op: &str, word: &Word) -> Result<bool, ShellError> {
    let value = text(shell, word)?;
    match op {
        "-z" => Ok(value.is_empty()),
        "-n" => Ok(!value.is_empty()),
        "-v" => Ok(crate::exec::is_set(shell, &value)),
        "-R" => Ok(shell.vars.get_own(&value).is_some_and(|var| var.reference)),
        "-t" => Ok(is_terminal(&value)),
        "-o" => Ok(crate::builtins::options::is_on(&mut shell.options, &value)),
        _ if value.is_empty() => Ok(false),
        _ => Ok(file_test(
            if op == "-a" { "-e" } else { op },
            &shell.cwd.join(crate::bytes::path(&value)),
        )
        .unwrap_or(false)),
    }
}

/// An integer operand: arithmetic, so `[[ x+1 -gt 2 ]]` and variable names
/// work.
fn number(shell: &mut Shell, word: &Word) -> Result<i64, ShellError> {
    let value = text(shell, word)?;
    arithmetic_status(&value, &mut Expander { shell }).map_err(|error| {
        ShellError::new(COND_BAD_NUMBER, format!("[[: {value}: {}", error.message))
    })
}

fn binary(shell: &mut Shell, left: &Word, op: &str, right: &Word) -> Result<bool, ShellError> {
    match op {
        "==" | "=" | "!=" => {
            let value = text(shell, left)?;
            let pattern = expand_pattern(right, &mut Expander { shell })?;
            let nocase = shell.options.nocasematch;
            let matched =
                crate::parse::pattern::Pattern::with_case(&pattern, nocase).matches(&value);
            Ok(matched == (op != "!="))
        }
        "=~" => regex_match(shell, left, right),
        "<" => Ok(text(shell, left)? < text(shell, right)?),
        ">" => Ok(text(shell, left)? > text(shell, right)?),
        "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" => {
            let (a, b) = (number(shell, left)?, number(shell, right)?);
            Ok(match op {
                "-eq" => a == b,
                "-ne" => a != b,
                "-lt" => a < b,
                "-le" => a <= b,
                "-gt" => a > b,
                _ => a >= b,
            })
        }
        "-nt" | "-ot" | "-ef" => {
            let (a, b) = (text(shell, left)?, text(shell, right)?);
            let (a, b) = (
                shell.cwd.join(crate::bytes::path(&a)),
                shell.cwd.join(crate::bytes::path(&b)),
            );
            Ok(match op {
                "-nt" => modified_at(&a) > modified_at(&b),
                "-ot" => modified_at(&a) < modified_at(&b),
                _ => same_file(&a, &b),
            })
        }
        _ => Ok(false),
    }
}

fn modified_at(path: &Path) -> Option<std::time::SystemTime> {
    modified(&path.to_string_lossy()).ok().flatten()
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (a.metadata(), b.metadata()) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

fn regex_match(shell: &mut Shell, left: &Word, right: &Word) -> Result<bool, ShellError> {
    let value = text(shell, left)?;
    let source = expand_regex(right, &mut Expander { shell })?;
    let regex = regex::RegexBuilder::new(&source)
        .case_insensitive(shell.options.nocasematch)
        .build()
        .map_err(|_| ShellError::new(COND_BAD_REGEX, format!("[[: invalid regex: {source}")))?;
    // `BASH_REMATCH`: the match, then each group (empty when it did not
    // take part).
    let groups: Vec<(Option<String>, String)> = regex
        .captures(&value)
        .map(|captures| {
            captures
                .iter()
                .map(|group| {
                    (
                        None,
                        group.map_or_else(String::new, |m| m.as_str().to_owned()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let matched = !groups.is_empty();
    shell.vars.set_list("BASH_REMATCH", groups, false);
    Ok(matched)
}
