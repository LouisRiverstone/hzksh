//! The directory stack: `pushd`, `popd`, `dirs`.

use std::io::Write;
use std::path::{Path, PathBuf};

use hzksh_api::ui::{Colors, Role};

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
    let text = crate::bytes::from_os(path.as_os_str());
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
    let icon = match io.tty() && (numbered || one_per_line) {
        true => crate::theme::icon_prefix(hzksh_api::icons::FOLDER),
        false => String::new(),
    };
    let color = io.tty() && crate::error::no_color_unset();
    let colors = Colors::new(shell, color);
    let text = render(&entries, numbered, one_per_line, &icon, &colors);
    io.stdout.write_all(text.as_bytes()).map_err(io_error)
}

/// The stack as `dirs` writes it, the current directory (the first) standing
/// out and the numbers of `-v` dimmed.
fn render(
    entries: &[String],
    numbered: bool,
    one_per_line: bool,
    icon: &str,
    colors: &Colors,
) -> String {
    let painted = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| match index {
            0 => colors.paint(Role::Accent, entry),
            _ => entry.clone(),
        });
    if numbered {
        return painted
            .enumerate()
            .map(|(index, entry)| {
                let number = colors.paint(Role::Muted, &format!("{index:>2}"));
                format!("{number}  {icon}{entry}\n")
            })
            .collect();
    }
    if one_per_line {
        return painted.map(|entry| format!("{icon}{entry}\n")).collect();
    }
    format!("{}\n", painted.collect::<Vec<_>>().join(" "))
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
        false => n.checked_add(1).and_then(|n| len.checked_sub(n)),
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
                shell.set_cwd(&crate::bytes::path(operand))?;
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

const TAKE_USAGE: &str = "TAKE_USAGE";

/// Archive endings `take` downloads and extracts.
const ARCHIVES: [&str; 6] = [".tar.gz", ".tgz", ".tar.xz", ".tar.bz2", ".tar", ".zip"];

/// `take dir` creates the directory (and its parents) and changes to it;
/// `take URL.git` clones the repository there; `take URL.tar.gz` (or
/// `.tgz`, `.tar.xz`, `.zip`...) downloads and extracts it, entering the
/// single folder most archives hold.
pub fn take(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let [_, target] = args else {
        return Err(ShellError::new(
            TAKE_USAGE,
            "usage: take DIR | URL.git | URL.tar.gz",
        ));
    };
    let quote = super::quote;
    let is_url = target.contains("://") || target.starts_with("git@");
    let file = target
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or(target);
    if is_url && (target.ends_with(".git") || target.starts_with("git@")) {
        let dir = file.trim_end_matches(".git");
        let status = crate::exec::run_line(
            shell,
            &format!("git clone {} {}", quote(target), quote(dir)),
        );
        if status != 0 {
            return Ok(status);
        }
        shell.change_dir(Path::new(dir), true)?;
        return Ok(0);
    }
    if let Some(ending) = ARCHIVES
        .iter()
        .find(|ending| is_url && file.ends_with(**ending))
    {
        let dir = file.trim_end_matches(ending);
        let saved = std::env::temp_dir().join(format!("hzksh-take-{}{ending}", std::process::id()));
        let extract = match *ending {
            ".zip" => "unzip -q",
            _ => "tar -xf",
        };
        let into = match *ending {
            ".zip" => "-d",
            _ => "-C",
        };
        let saved_text = quote(&saved.display().to_string());
        let script = format!(
            "mkdir -p {dir} && {{ curl -fsSL {url} -o {saved_text} 2>/dev/null || wget -qO {saved_text} {url}; }} && {extract} {saved_text} {into} {dir}",
            dir = quote(dir),
            url = quote(target),
        );
        let status = crate::exec::run_line(shell, &script);
        let _ = std::fs::remove_file(&saved);
        if status != 0 {
            writeln!(io.stderr, "take: {target}: download or extraction failed")
                .map_err(io_error)?;
            return Ok(status);
        }
        shell.change_dir(Path::new(dir), true)?;
        let entries: Vec<PathBuf> = std::fs::read_dir(&shell.cwd)
            .map(|read| read.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
        if let [only] = entries.as_slice()
            && only.is_dir()
        {
            let only = only.clone();
            shell.change_dir(&only, true)?;
        }
        return Ok(0);
    }
    std::fs::create_dir_all(shell.cwd.join(target))
        .map_err(|error| ShellError::new(TAKE_USAGE, format!("take: {target}: {error}")))?;
    shell.change_dir(Path::new(target), true)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> String {
        text.split("\x1b[")
            .enumerate()
            .map(|(i, part)| match i {
                0 => part,
                _ => part.split_once('m').map_or(part, |(_, rest)| rest),
            })
            .collect()
    }

    fn stack() -> Vec<String> {
        vec!["~/a".to_owned(), "/tmp".to_owned()]
    }

    #[test]
    fn a_stack_without_color_is_bare() {
        let colors = Colors::default();
        assert_eq!(render(&stack(), false, false, "", &colors), "~/a /tmp\n");
        assert_eq!(render(&stack(), false, true, "", &colors), "~/a\n/tmp\n");
        assert_eq!(
            render(&stack(), true, false, "", &colors),
            " 0  ~/a\n 1  /tmp\n"
        );
    }

    #[test]
    fn color_marks_the_current_directory_and_keeps_the_text() {
        let colors = Colors::fallback();
        for (numbered, one_per_line) in [(false, false), (false, true), (true, false)] {
            let painted = render(&stack(), numbered, one_per_line, "> ", &colors);
            let bare = render(&stack(), numbered, one_per_line, "> ", &Colors::default());
            assert_eq!(plain(&painted), bare);
            assert!(painted.contains(&colors.paint(Role::Accent, "~/a")));
            assert!(!painted.contains(&colors.paint(Role::Accent, "/tmp")));
            assert_eq!(painted.contains(&colors.paint(Role::Muted, " 1")), numbered);
        }
    }
}
