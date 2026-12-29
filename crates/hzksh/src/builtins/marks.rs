//! `mark [NAME]`, `marks`, `unmark NAME...`: directory marks for
//! `cd @NAME` (see [`crate::marks`]).

use std::io::Write;

use hzksh_api::ui::{Colors, Role};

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
    marks::update(&path, |saved| {
        saved.retain(|(own, _)| *own != name);
        saved.push((name, shell.cwd.clone()));
        Ok(())
    })?;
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
    let color = io.tty() && crate::error::no_color_unset();
    let colors = Colors::new(&*shell, color);
    for (name, dir) in saved {
        let shown = crate::config_check::tilde(&dir, home.as_deref());
        let text = line(&name, &shown, !dir.is_dir(), width, &colors);
        writeln!(io.stdout, "{text}").map_err(io_error)?;
    }
    Ok(0)
}

/// One line of `marks`. The padding stays outside the color, so the columns
/// line up with it and without it.
fn line(name: &str, shown: &str, gone: bool, width: usize, colors: &Colors) -> String {
    let at = format!("@{name}");
    let pad = " ".repeat(width.saturating_sub(at.chars().count()));
    let gone = match gone {
        true => format!(
            "  {}",
            colors.paint(Role::Error, &crate::i18n::tr("(missing)"))
        ),
        false => String::new(),
    };
    format!("{}{pad}  {shown}{gone}", colors.paint(Role::Accent, &at))
}

/// `unmark NAME...`
pub fn unmark(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    if args.len() < 2 {
        return Err(ShellError::new(MARK_USAGE, "usage: unmark NAME..."));
    }
    let path = file(shell)?;
    let names: Vec<&str> = args[1..]
        .iter()
        .map(|name| name.trim_start_matches('@'))
        .collect();
    marks::update(&path, |saved| {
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
        Ok(())
    })?;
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

    #[test]
    fn a_line_without_color_is_padded_and_bare() {
        let colors = Colors::default();
        let missing = crate::i18n::tr("(missing)");
        assert_eq!(line("api", "~/api", false, 7, &colors), "@api     ~/api");
        assert_eq!(
            line("api", "~/api", true, 4, &colors),
            format!("@api  ~/api  {missing}")
        );
    }

    #[test]
    fn color_keeps_the_text_and_the_columns() {
        let colors = Colors::fallback();
        for gone in [false, true] {
            let painted = line("api", "~/api", gone, 7, &colors);
            assert_eq!(
                plain(&painted),
                line("api", "~/api", gone, 7, &Colors::default())
            );
            assert!(painted.starts_with(&colors.paint(Role::Accent, "@api")));
            let missing = colors.paint(Role::Error, &crate::i18n::tr("(missing)"));
            assert_eq!(painted.ends_with(&missing), gone);
        }
    }
}
