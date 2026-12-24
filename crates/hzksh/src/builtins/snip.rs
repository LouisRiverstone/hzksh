//! `snip`: saved commands with blanks (see [`crate::snippets`]).
//! `snip add NAME TEMPLATE`, `snip list` (also a project's), `snip rm NAME`.

use std::io::Write;

use super::io_error;
use crate::ShellError;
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
            for (name, template, project) in found {
                let from = if project { "  (.hzksh.toml)" } else { "" };
                writeln!(io.stdout, "{name:<width$}  {template}{from}").map_err(io_error)?;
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
            let mut saved = snippets::load(&path)?;
            saved.retain(|(own, _)| own != name);
            saved.push((name.clone(), template));
            saved.sort_unstable();
            snippets::save(&path, &saved)?;
            Ok(0)
        }
        Some("rm") if args.len() > 2 => {
            let path = file(shell)?;
            let mut saved = snippets::load(&path)?;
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
            saved.retain(|(own, _)| !args[2..].contains(own));
            snippets::save(&path, &saved)?;
            Ok(0)
        }
        Some(_) => Err(usage()),
    }
}
