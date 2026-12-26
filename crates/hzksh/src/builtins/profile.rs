//! `profile [use NAME | off]`: the environment profiles of config.toml
//! (see [`crate::profiles`]).

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::profiles;
use crate::shell::Shell;

const PROFILE_USAGE: &str = "PROFILE_USAGE";
const PROFILE_NOT_FOUND: &str = "PROFILE_NOT_FOUND";
const USAGE: &str = "usage: profile [use NAME | off]";

/// `profile`, `profile use NAME`, `profile off`.
pub fn profile(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let words: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    match words.as_slice() {
        [] => list(shell, io),
        ["use", name] => use_profile(shell, name),
        ["off"] => match profiles::off_by_hand(shell) {
            Some(_) => Ok(0),
            None => {
                writeln!(
                    io.stderr,
                    "{}",
                    crate::i18n::tr("profile: no profile is on")
                )
                .map_err(io_error)?;
                Ok(1)
            }
        },
        _ => Err(ShellError::new(PROFILE_USAGE, USAGE)),
    }
}

fn use_profile(shell: &mut Shell, name: &str) -> Result<i32, ShellError> {
    let home = shell.var("HOME");
    let all = profiles::from_config(&shell.config, home.as_deref());
    let Some(found) = all.iter().find(|p| p.name == name) else {
        let message = match hzksh_api::fuzzy::closest(name, all.iter().map(|p| p.name.as_str())) {
            Some(near) => {
                format!("profile: no [profiles.{name}] in config.toml, did you mean `{near}`?")
            }
            None => format!("profile: no [profiles.{name}] in config.toml"),
        };
        return Err(ShellError::new(PROFILE_NOT_FOUND, message));
    };
    profiles::apply(shell, found, false);
    Ok(0)
}

/// Every profile, the one on marked, with its variables and folders.
fn list(shell: &Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    let home = shell.var("HOME");
    let all = profiles::from_config(&shell.config, home.as_deref());
    if all.is_empty() {
        writeln!(
            io.stderr,
            "{}",
            crate::i18n::tr(
                "profile: none yet: add [profiles.<name>] with variables to config.toml"
            )
        )
        .map_err(io_error)?;
        return Ok(0);
    }
    let active = shell.profiles.active();
    let width = all
        .iter()
        .map(|p| p.name.chars().count())
        .max()
        .unwrap_or(0);
    for profile in &all {
        let on = active.filter(|(name, _)| *name == profile.name);
        let mark = match on {
            Some(_) => "*",
            None => " ",
        };
        let vars: Vec<&str> = profile.vars.iter().map(|(name, _)| name.as_str()).collect();
        let mut line = format!("{mark} {:<width$}  {}", profile.name, vars.join(" "));
        if !profile.dirs.is_empty() {
            line.push_str(&format!("  ({})", profile.dirs.join(", ")));
        }
        if on.is_some_and(|(_, auto)| auto) {
            line.push_str(&format!("  {}", crate::i18n::tr("on by its folders")));
        }
        writeln!(io.stdout, "{}", line.trim_end()).map_err(io_error)?;
    }
    Ok(0)
}
