//! The directory stack: `pushd`, `popd`, `dirs`.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const DIRS_EMPTY: &str = "DIRS_EMPTY";
const DIRS_BAD_INDEX: &str = "DIRS_BAD_INDEX";

/// The current directory followed by the stack: what `dirs` shows.
fn full_stack(shell: &Shell) -> Vec<PathBuf> {
    std::iter::once(shell.cwd.clone())
        .chain(shell.dir_stack.iter().cloned())
        .collect()
}

/// A path with the home directory shown as `~`.
fn shown(path: &Path, home: Option<&str>) -> String {
    let text = path.display().to_string();
    let Some(home) = home.filter(|home| !home.is_empty()) else {
        return text;
    };
    match text.strip_prefix(home) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => text,
    }
}

fn print_stack(
    shell: &Shell,
    io: &mut StdIo,
    numbered: bool,
    one_per_line: bool,
) -> Result<(), ShellError> {
    let home = shell.var("HOME");
    let entries: Vec<String> = full_stack(shell)
        .iter()
        .map(|path| shown(path, home.as_deref()))
        .collect();
    // One directory per line on a terminal: a folder icon before each.
    let icon = match io.tty && (numbered || one_per_line) {
        true => crate::theme::icon_prefix(hzksh_api::icons::FOLDER),
        false => String::new(),
    };
    if numbered {
        for (index, entry) in entries.iter().enumerate() {
            writeln!(io.stdout, "{index:>2}  {icon}{entry}").map_err(io_error)?;
        }
        return Ok(());
    }
    if one_per_line {
        for entry in &entries {
            writeln!(io.stdout, "{icon}{entry}").map_err(io_error)?;
        }
        return Ok(());
    }
    let separator = " ";
    writeln!(io.stdout, "{}", entries.join(separator)).map_err(io_error)
}

/// Position in the full stack of `+N` (from the left) or `-N` (from the
/// right). `None` when the operand is not one of those.
fn position(operand: &str, len: usize) -> Option<Result<usize, ShellError>> {
    let (from_left, digits) = match operand.as_bytes().first() {
        Some(b'+') => (true, &operand[1..]),
        Some(b'-') => (false, &operand[1..]),
        _ => return None,
    };
    let n = digits.parse::<usize>().ok()?;
    let bad = || {
        ShellError::new(
            DIRS_BAD_INDEX,
            format!("{operand}: directory stack index out of range"),
        )
    };
    let index = match from_left {
        true => Some(n).filter(|n| *n < len),
        false => len.checked_sub(n + 1),
    };
    Some(index.ok_or_else(bad))
}

/// Makes `stack[0]` the current directory and the rest the stack.
fn enter(shell: &mut Shell, mut stack: Vec<PathBuf>) -> Result<(), ShellError> {
    let target = stack.remove(0);
    shell.set_cwd(&target)?;
    shell.dir_stack = stack;
    Ok(())
}

/// `dirs [-clpv]`
pub fn dirs(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let flags: String = args[1..]
        .iter()
        .filter_map(|a| a.strip_prefix('-'))
        .collect();
    if flags.contains('c') {
        shell.dir_stack.clear();
        return Ok(0);
    }
    print_stack(shell, io, flags.contains('v'), flags.contains('p'))?;
    Ok(0)
}

/// `pushd dir` enters `dir` and keeps the current directory on the stack;
/// `pushd` alone swaps the two on top; `pushd +N` rotates entry N to the top.
pub fn pushd(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut stack = full_stack(shell);
    match args.get(1) {
        None => {
            if stack.len() < 2 {
                return Err(ShellError::new(DIRS_EMPTY, "pushd: no other directory"));
            }
            stack.swap(0, 1);
            enter(shell, stack)?;
        }
        Some(operand) => match position(operand, stack.len()) {
            Some(index) => {
                stack.rotate_left(index?);
                enter(shell, stack)?;
            }
            None => {
                shell.set_cwd(Path::new(operand))?;
                shell.dir_stack.insert(0, stack.remove(0));
            }
        },
    }
    print_stack(shell, io, false, false)?;
    Ok(0)
}

/// `popd` leaves for the directory on top of the stack; `popd +N` drops
/// entry N.
pub fn popd(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if shell.dir_stack.is_empty() {
        return Err(ShellError::new(DIRS_EMPTY, "popd: directory stack empty"));
    }
    let mut stack = full_stack(shell);
    let index = match args.get(1) {
        None => 0,
        Some(operand) => position(operand, stack.len()).ok_or_else(|| {
            ShellError::new(DIRS_BAD_INDEX, format!("popd: {operand}: invalid argument"))
        })??,
    };
    stack.remove(index);
    match index {
        0 => enter(shell, stack)?,
        _ => shell.dir_stack = stack.split_off(1),
    }
    print_stack(shell, io, false, false)?;
    Ok(0)
}
