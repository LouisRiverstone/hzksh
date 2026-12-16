//! `hzksh set-default`: makes hzksh the login shell. `chsh` only takes
//! shells listed in `/etc/shells`, which the distro packages fill in but a
//! binary in `~/.local/bin` is not part of.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ShellError;
use crate::ui::done_line;

const SET_DEFAULT_FAILED: &str = "SET_DEFAULT_FAILED";
const SHELLS: &str = "/etc/shells";

fn failed(message: impl Into<String>) -> ShellError {
    ShellError::new(SET_DEFAULT_FAILED, message.into())
}

/// Whether `binary` is a line of `/etc/shells` (`shells` is its text).
pub fn listed(shells: &str, binary: &Path) -> bool {
    shells
        .lines()
        .map(str::trim)
        .any(|line| Path::new(line) == binary)
}

/// The login shell of the user running hzksh, from the password database.
pub fn login_shell() -> Option<PathBuf> {
    let user = nix::unistd::User::from_uid(nix::unistd::getuid()).ok()??;
    Some(user.shell)
}

fn found(program: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {program} >/dev/null")])
        .status()
        .is_ok_and(|status| status.success())
}

/// Adds `binary` to `/etc/shells`, through `sudo` unless already root.
fn add_to_shells(binary: &Path) -> Result<(), ShellError> {
    let path = binary.display().to_string();
    let append = [
        "sh",
        "-c",
        "printf '%s\\n' \"$1\" >> /etc/shells",
        "sh",
        &path,
    ];
    let mut words: Vec<&str> = match found("add-shell") {
        true => vec!["add-shell", &path],
        false => append.to_vec(),
    };
    if !nix::unistd::geteuid().is_root() {
        if !found("sudo") {
            return Err(failed(format!(
                "{path} is not in {SHELLS} and sudo is missing; add it there as root"
            )));
        }
        words.insert(0, "sudo");
    }
    let status = Command::new(words[0])
        .args(&words[1..])
        .status()
        .map_err(|error| failed(format!("{}: {error}", words[0])))?;
    match status.success() {
        true => Ok(()),
        false => Err(failed(format!("could not add {path} to {SHELLS}"))),
    }
}

/// `hzksh set-default`: lists the running binary in `/etc/shells` when it
/// is not there yet, then makes it the login shell with `chsh`.
pub fn run(args: &[String]) -> Result<(), ShellError> {
    if let Some(extra) = args.first() {
        return Err(failed(format!("set-default: unknown argument {extra}")));
    }
    let color = std::io::stderr().is_terminal() && crate::error::no_color_unset();
    let binary = crate::builtins::current_binary().map_err(|e| failed(e.to_string()))?;
    let shells = std::fs::read_to_string(SHELLS).unwrap_or_default();
    if !listed(&shells, &binary) {
        eprintln!(
            "{} is not in {SHELLS}; adding it needs your password",
            binary.display()
        );
        add_to_shells(&binary)?;
        eprintln!("{}", done_line(&format!("added to {SHELLS}"), true, color));
    }
    if login_shell().as_deref() == Some(binary.as_path()) {
        eprintln!(
            "{}",
            done_line("hzksh is already your login shell", true, color)
        );
        return Ok(());
    }
    let path = binary.display().to_string();
    let status = Command::new("chsh")
        .args(["-s", &path])
        .status()
        .map_err(|error| failed(format!("chsh: {error}")))?;
    if !status.success() {
        return Err(failed("chsh did not change the login shell"));
    }
    let line = format!("login shell is now {path}; it applies to new logins and terminals");
    eprintln!("{}", done_line(&line, true, color));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_binary_among_the_shells() {
        let shells = "# /etc/shells\n/bin/sh\n/usr/bin/hzksh\n /home/u/.local/bin/hzksh \n";
        assert!(listed(shells, Path::new("/usr/bin/hzksh")));
        assert!(listed(shells, Path::new("/home/u/.local/bin/hzksh")));
        assert!(!listed(shells, Path::new("/home/u/bin/hzksh")));
        assert!(!listed("", Path::new("/bin/sh")));
    }
}
