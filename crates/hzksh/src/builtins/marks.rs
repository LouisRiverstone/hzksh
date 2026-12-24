//! `mark [NAME]`, `marks`, `unmark NAME...`: directory marks for
//! `cd @NAME` (see [`crate::marks`]).

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::marks;
use crate::shell::Shell;

const MARK_USAGE: &str = "MARK_USAGE";

fn file(shell: &Shell) -> Result<std::path::PathBuf, ShellError> {
    marks::file(shell).ok_or_else(|| ShellError::new(marks::MARK_IO, "mark: HOME is not set"))
}

/// `mark [NAME]`: marks the current directory, named after it by default.
pub fn mark(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let default = shell
        .cwd
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".to_owned());
    let name = args.get(1).cloned().unwrap_or(default);
    if args.len() > 2 || !marks::valid_name(&name) {
        return Err(ShellError::new(
            MARK_USAGE,
            format!("mark: `{name}`: a mark name has only letters, digits, `.`, `-` and `_`"),
        ));
    }
    let path = file(shell)?;
    let mut saved = marks::load(&path)?;
    saved.retain(|(own, _)| *own != name);
    saved.push((name, shell.cwd.clone()));
    saved.sort_unstable();
    marks::save(&path, &saved)?;
    Ok(0)
}

/// `marks`: every mark and its directory; a directory that is gone says so.
pub fn list(shell: &mut Shell, _: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let saved = marks::load(&file(shell)?)?;
    let home = shell.var("HOME").map(std::path::PathBuf::from);
    let width = saved
        .iter()
        .map(|(name, _)| name.chars().count() + 1)
        .max()
        .unwrap_or(0);
    for (name, dir) in saved {
        let shown = crate::config_check::tilde(&dir, home.as_deref());
        let gone = match dir.is_dir() {
            true => String::new(),
            false => format!("  {}", crate::i18n::tr("(missing)")),
        };
        writeln!(io.stdout, "{:<width$}  {shown}{gone}", format!("@{name}")).map_err(io_error)?;
    }
    Ok(0)
}

/// `unmark NAME...`
pub fn unmark(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    if args.len() < 2 {
        return Err(ShellError::new(MARK_USAGE, "usage: unmark NAME..."));
    }
    let path = file(shell)?;
    let mut saved = marks::load(&path)?;
    let names: Vec<&str> = args[1..]
        .iter()
        .map(|name| name.trim_start_matches('@'))
        .collect();
    if let Some(name) = names
        .iter()
        .find(|name| !saved.iter().any(|(own, _)| own == *name))
    {
        return Err(ShellError::new(
            marks::MARK_NOT_FOUND,
            format!("no such mark `@{name}`; `marks` lists them"),
        ));
    }
    saved.retain(|(own, _)| !names.contains(&own.as_str()));
    marks::save(&path, &saved)?;
    Ok(0)
}
