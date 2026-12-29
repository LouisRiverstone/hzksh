//! `snip`: saved commands with blanks (see [`crate::snippets`]).
//! `snip add NAME TEMPLATE`, `snip list` (also a project's), `snip rm NAME`.

use std::io::Write;

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::editor::highlight::paint_code;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;
use crate::snippets;

const USAGE: &str = "usage: snip add NAME TEMPLATE | snip list | snip rm NAME...";
const SNIP_USAGE: &str = "SNIP_USAGE";
const SNIP_NOT_FOUND: &str = "SNIP_NOT_FOUND";

fn file(shell: &Shell) -> Result<std::path::PathBuf, ShellError> {
    crate::config::config_dir(&|name| shell.var(name))
        .map(|dir| snippets::file(&dir))
        .ok_or_else(|| ShellError::new(snippets::SNIP_IO, "snip: HOME is not set"))
}

/// The snippets Alt+S offers: the saved ones, then the project's (which
/// win on the same name), each with `true` when it comes from the project.
pub fn all(shell: &Shell) -> Result<Vec<(String, String, bool)>, ShellError> {
    let mut found: Vec<(String, String, bool)> = snippets::load(&file(shell)?)?
        .into_iter()
        .filter(|(name, _)| !shell.projects.snippets.iter().any(|(own, _)| own == name))
        .map(|(name, template)| (name, template, false))
        .collect();
    found.extend(
        shell
            .projects
            .snippets
            .iter()
            .map(|(name, template)| (name.clone(), template.clone(), true)),
    );
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

/// A line of `snip list`: the name in a column `width` wide, the template
/// like a command line and where it comes from. The padding stays outside
/// the escapes.
fn row(name: &str, template: &str, project: bool, width: usize, colors: &Colors) -> String {
    let pad = width.saturating_sub(name.chars().count());
    let name = colors.strong(None, name);
    let template = match colors.enabled() {
        true => paint_code(template, &crate::theme::current_theme()),
        false => template.to_owned(),
    };
    let from = match project {
        true => format!("  {}", colors.paint(Role::Muted, "(.hzksh.toml)")),
        false => String::new(),
    };
    format!("{name}{:pad$}  {template}{from}", "")
}

pub fn snip(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new(SNIP_USAGE, USAGE);
    match args.get(1).map(String::as_str) {
        None | Some("list") => {
            let found = all(shell)?;
            let width = found
                .iter()
                .map(|(name, _, _)| name.len())
                .max()
                .unwrap_or(0);
            let color = io.tty() && shell.var("NO_COLOR").is_none();
            let colors = Colors::new(&*shell, color);
            for (name, template, project) in found {
                let line = row(&name, &template, project, width, &colors);
                writeln!(io.stdout, "{line}").map_err(io_error)?;
            }
            Ok(0)
        }
        Some("add") => {
            let (Some(name), Some(_)) = (args.get(2), args.get(3)) else {
                return Err(usage());
            };
            if name.is_empty() || name.contains(char::is_whitespace) {
                return Err(ShellError::new(
                    SNIP_USAGE,
                    format!("snip: `{name}`: a name has no spaces"),
                ));
            }
            let template = args[3..].join(" ");
            let path = file(shell)?;
            snippets::put(&path, name, Some(&template))?;
            Ok(0)
        }
        Some("rm") if args.len() > 2 => {
            let path = file(shell)?;
            let saved = snippets::load(&path)?;
            let missing: Vec<&String> = args[2..]
                .iter()
                .filter(|name| !saved.iter().any(|(own, _)| own == *name))
                .collect();
            if let Some(name) = missing.first() {
                return Err(ShellError::new(
                    SNIP_NOT_FOUND,
                    format!("snip: `{name}`: no such snippet"),
                ));
            }
            for name in &args[2..] {
                snippets::put(&path, name, None)?;
            }
            Ok(0)
        }
        Some(_) => Err(usage()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` without its escape sequences.
    fn visible(text: &str) -> String {
        let mut pieces = text.split('\x1b');
        let first = pieces.next().unwrap_or_default().to_owned();
        pieces.fold(first, |out, piece| {
            out + piece.split_once('m').map_or("", |(_, rest)| rest)
        })
    }

    #[test]
    fn color_keeps_the_text_and_the_columns() {
        let (plain, color) = (Colors::default(), Colors::fallback());
        let template = "docker run -it {{image}} | less";
        assert_eq!(
            row("d", template, true, 3, &plain),
            format!("d    {template}  (.hzksh.toml)")
        );
        assert_eq!(row("é", "ls", false, 2, &plain), "é   ls");
        for (name, project) in [("d", true), ("klogs", false), ("é", false)] {
            let painted = row(name, template, project, 5, &color);
            let text = row(name, template, project, 5, &plain);
            assert_ne!(painted, text);
            assert_eq!(visible(&painted), text);
        }
    }
}
