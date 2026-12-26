//! Presentation mode, for sharing the screen: the prompt hides the user,
//! the host and the start of paths, history suggestions stop, `env` and
//! `export -p` mask values that look like secrets (as `envs` does), and
//! the lines run are not kept in the history file. A small mark in the
//! prompt says it is on. `[present] auto = true` turns it on in a shell
//! that `hzksh record` is recording.
//!
//! One flag for the whole process: the prompt threads, the editor's hinter
//! and its history all read it.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ShellError;
use crate::builtins::io_error;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

static ON: AtomicBool = AtomicBool::new(false);

const PRESENT_USAGE: &str = "PRESENT_USAGE";
const USAGE: &str = "usage: present [off]";

/// Whether presentation mode is on.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// `present`, `present off`; also `hzksh present [off]` typed in the shell.
pub fn present(_: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let skip = match args.first().map(String::as_str) {
        Some("hzksh") => 2,
        _ => 1,
    };
    let words: Vec<&str> = args.iter().skip(skip).map(String::as_str).collect();
    let (want, message) = match words.as_slice() {
        [] | ["on"] => (
            true,
            "presentation mode on: user, host and paths hidden, no history suggestions, secrets masked, this session not saved to the history; `present off` ends it",
        ),
        ["off"] => (false, "presentation mode off"),
        _ => return Err(ShellError::new(PRESENT_USAGE, USAGE)),
    };
    set(want);
    writeln!(io.stderr, "{}", crate::i18n::tr(message)).map_err(io_error)?;
    Ok(0)
}

/// Set by `hzksh present` for the shell it opens.
pub const START_VAR: &str = "HZKSH_PRESENT";

/// At the start of an interactive shell: on when `hzksh present` opened
/// it, or with `[present] auto = true` when `hzksh record` is recording it.
pub fn start(shell: &mut Shell) {
    if shell
        .vars
        .unset(START_VAR)
        .is_some_and(|var| var.value == "1")
    {
        set(true);
        return;
    }
    let auto = shell
        .config
        .section("present")
        .and_then(|table| table.get("auto"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    if auto
        && shell
            .var("HZKSH_RECORDING")
            .is_some_and(|name| !name.is_empty())
    {
        set(true);
    }
}

/// The last part of `dir`, after `…/` (`/` and `~` stay as they are).
pub fn short_dir(dir: &Path, home: Option<&Path>) -> String {
    if home.is_some_and(|home| home == dir) {
        return "~".to_owned();
    }
    match dir.file_name() {
        Some(name) => format!("…/{}", name.to_string_lossy()),
        None => dir.to_string_lossy().into_owned(),
    }
}

/// `env` with no arguments while presentation mode is on: the exported
/// variables, secret-looking values masked.
pub fn env(shell: &mut Shell, _: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut exported: Vec<(&str, &str)> = shell
        .vars
        .exported()
        .filter(|(name, _)| !crate::shell::Vars::is_function_var(name))
        .collect();
    exported.sort_unstable();
    for (name, value) in exported {
        writeln!(io.stdout, "{name}={}", masked(&shell.secrets, name, value)).map_err(io_error)?;
    }
    Ok(0)
}

/// `value`, or the mask when it looks like a secret.
pub fn masked<'a>(secrets: &crate::secrets::Secrets, name: &str, value: &'a str) -> &'a str {
    match crate::builtins::secret_value(secrets, name, value) {
        true => crate::builtins::MASK,
        false => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The flag is the whole process's: tests here never turn it on, or the
    // tests running beside them would see it.

    #[test]
    fn only_the_last_folder_shows() {
        let home = Some(Path::new("/home/me"));
        assert_eq!(
            short_dir(Path::new("/home/me/work/acme/app"), home),
            "…/app"
        );
        assert_eq!(short_dir(Path::new("/home/me"), home), "~");
        assert_eq!(short_dir(Path::new("/"), home), "/");
        assert_eq!(short_dir(Path::new("/srv/x"), None), "…/x");
    }

    #[test]
    fn secret_looking_values_are_masked() {
        let secrets = crate::secrets::Secrets::default();
        assert_eq!(
            masked(&secrets, "GITHUB_TOKEN", "abc123"),
            crate::builtins::MASK
        );
        assert_eq!(masked(&secrets, "EDITOR", "vim"), "vim");
    }
}
