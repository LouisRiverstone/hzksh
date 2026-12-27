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

pub(crate) fn found(program: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {program} >/dev/null")])
        .status()
        .is_ok_and(|status| status.success())
}

/// The program that runs a command as root: none when already root, then
/// `sudo`, then the `doas` that Alpine sets up instead.
pub(crate) fn elevator() -> Result<Option<&'static str>, ShellError> {
    if nix::unistd::geteuid().is_root() {
        return Ok(None);
    }
    ["sudo", "doas"]
        .into_iter()
        .find(|program| found(program))
        .map(Some)
        .ok_or_else(|| failed("sudo and doas are missing; run hzksh set-default as root"))
}

/// Runs `words` as root; `what` names the step in the error.
fn run_as_root(words: &[&str], what: &str) -> Result<(), ShellError> {
    let mut words = words.to_vec();
    if let Some(program) = elevator()? {
        words.insert(0, program);
    }
    let status = Command::new(words[0])
        .args(&words[1..])
        .status()
        .map_err(|error| failed(format!("{}: {error}", words[0])))?;
    match status.success() {
        true => Ok(()),
        false => Err(failed(format!("could not {what}"))),
    }
}

/// Adds `binary` to `/etc/shells`, as root.
fn add_to_shells(binary: &Path) -> Result<(), ShellError> {
    let path = binary.display().to_string();
    let append = [
        "sh",
        "-c",
        "printf '%s\\n' \"$1\" >> /etc/shells",
        "sh",
        &path,
    ];
    let words: Vec<&str> = match found("add-shell") {
        true => vec!["add-shell", &path],
        false => append.to_vec(),
    };
    run_as_root(&words, &format!("add {path} to {SHELLS}"))
}

/// Removes the lines of file `$2` that are exactly `$1`, taken as text,
/// not as a pattern. The new file is renamed over the old, with its mode.
const REMOVE_LINE: &str = "new=\"$2.hzksh-new\"
cp -p \"$2\" \"$new\" || exit 1
grep -vxF -- \"$1\" \"$2\" > \"$new\"
if [ $? -le 1 ] && mv -f \"$new\" \"$2\"; then exit 0; fi
rm -f \"$new\"
exit 1";

/// Takes `binary` out of `/etc/shells`, as root.
pub(crate) fn remove_from_shells(binary: &Path) -> Result<(), ShellError> {
    let path = binary.display().to_string();
    let delete = ["sh", "-c", REMOVE_LINE, "sh", &path, SHELLS];
    let words: Vec<&str> = match found("remove-shell") {
        true => vec!["remove-shell", &path],
        false => delete.to_vec(),
    };
    run_as_root(&words, &format!("remove {path} from {SHELLS}"))
}

/// Where set-default keeps the login shell it replaced, for uninstall.
fn previous_shell_file() -> Option<PathBuf> {
    let update = crate::update::state_file(&|name| std::env::var(name).ok())?;
    Some(update.parent()?.join("previous-shell"))
}

/// The login shell set-default replaced, if it recorded one.
pub(crate) fn previous_shell() -> Option<PathBuf> {
    let text = std::fs::read_to_string(previous_shell_file()?).ok()?;
    Some(PathBuf::from(text.trim())).filter(|path| path.is_absolute())
}

fn record_previous_shell(shell: &Path) {
    let Some(file) = previous_shell_file() else {
        return;
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, format!("{}\n", shell.display()));
}

/// Makes `shell` the login shell with `chsh`.
pub(crate) fn change_login_shell(shell: &Path, color: bool) -> Result<(), ShellError> {
    ensure_chsh(color)?;
    let path = shell.display().to_string();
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

/// Alpine has no `chsh` until the `shadow` package is installed; elsewhere
/// it ships with the base system.
fn ensure_chsh(color: bool) -> Result<(), ShellError> {
    if found("chsh") {
        return Ok(());
    }
    if !found("apk") {
        return Err(failed(
            "chsh is missing; install the package that provides it (shadow or util-linux)",
        ));
    }
    eprintln!("chsh is missing; installing it with apk (package shadow)");
    run_as_root(&["apk", "add", "shadow"], "install shadow with apk")?;
    eprintln!("{}", done_line("installed chsh", true, color));
    Ok(())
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
    let current = login_shell();
    if current.as_deref() == Some(binary.as_path()) {
        eprintln!(
            "{}",
            done_line("hzksh is already your login shell", true, color)
        );
        return Ok(());
    }
    change_login_shell(&binary, color)?;
    // `hzksh uninstall` goes back to it.
    if let Some(previous) = current.filter(|shell| shell.file_name() != binary.file_name()) {
        record_previous_shell(&previous);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_the_line_that_is_the_path() {
        use std::os::unix::fs::PermissionsExt;
        let file = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-shells-{}", std::process::id())),
        );
        for path in ["/o.p/a|b/hzksh", "/o/[x]*/hzksh"] {
            let others = "/bin/sh\n/oxp/a|b/hzksh\n/o/x/hzksh\n";
            std::fs::write(&file, format!("{path}\n{others}")).unwrap();
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o640)).unwrap();
            let status = Command::new("sh")
                .args(["-c", REMOVE_LINE, "sh", path])
                .arg(&file)
                .status()
                .unwrap();
            assert!(status.success());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), others);
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o640);
        }
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn finds_the_binary_among_the_shells() {
        let shells = "# /etc/shells\n/bin/sh\n/usr/bin/hzksh\n /home/u/.local/bin/hzksh \n";
        assert!(listed(shells, Path::new("/usr/bin/hzksh")));
        assert!(listed(shells, Path::new("/home/u/.local/bin/hzksh")));
        assert!(!listed(shells, Path::new("/home/u/bin/hzksh")));
        assert!(!listed("", Path::new("/bin/sh")));
    }
}
