//! `hzksh uninstall`: undoes an install. The login shell goes back first: a
//! login shell that no longer exists keeps new terminals from opening. A
//! binary install is removed here; a distro package is left to its package
//! manager, whose command is shown.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::ShellError;
use crate::cli::default_shell;
use crate::ui::done_line;

const UNINSTALL_FAILED: &str = "UNINSTALL_FAILED";

fn failed(message: impl Into<String>) -> ShellError {
    ShellError::new(UNINSTALL_FAILED, message.into())
}

/// Shells offered when set-default recorded none, most familiar first.
const FALLBACK_SHELLS: [&str; 4] = ["/bin/bash", "/usr/bin/bash", "/bin/ash", "/bin/sh"];

#[derive(Debug, Default, PartialEq)]
struct Flags {
    /// `--yes`: no questions; the user's files stay unless `--purge`.
    yes: bool,
    /// `--purge`: also delete configuration, history and caches.
    purge: bool,
}

fn parse(args: &[String]) -> Result<Flags, ShellError> {
    let mut flags = Flags::default();
    for arg in args {
        match arg.as_str() {
            "--yes" | "-y" => flags.yes = true,
            "--purge" => flags.purge = true,
            other => return Err(failed(format!("uninstall: unknown argument {other}"))),
        }
    }
    Ok(flags)
}

/// The shell to go back to: the one set-default replaced, when it is still
/// a valid login shell, else the first fallback that is.
fn shell_to_restore(
    recorded: Option<&Path>,
    shells: &str,
    exists: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let usable = |path: &Path| default_shell::listed(shells, path) && exists(path);
    recorded
        .filter(|path| path.file_name().is_none_or(|name| name != "hzksh"))
        .filter(|path| usable(path))
        .map(Path::to_path_buf)
        .or_else(|| {
            FALLBACK_SHELLS
                .iter()
                .map(Path::new)
                .find(|path| usable(path))
                .map(Path::to_path_buf)
        })
}

/// The command that removes the hzksh package, for the first package
/// manager `found` reports; `root` is `sudo`, `doas` or nothing.
fn package_command(found: &dyn Fn(&str) -> bool, root: Option<&str>) -> String {
    const MANAGERS: [(&str, &str); 6] = [
        ("apk", "apk del hzksh"),
        ("apt-get", "apt remove hzksh"),
        ("dnf", "dnf remove hzksh"),
        ("zypper", "zypper remove hzksh"),
        ("pacman", "pacman -R hzksh"),
        ("rpm", "rpm -e hzksh"),
    ];
    let command = MANAGERS.iter().find(|(program, _)| found(program)).map_or(
        "your package manager's remove command for hzksh",
        |(_, c)| c,
    );
    match root {
        Some(program) => format!("{program} {command}"),
        None => command.to_owned(),
    }
}

/// Yes only when the answer starts with `y`; the default is no.
fn agrees(answer: &str) -> bool {
    answer.trim().to_lowercase().starts_with('y')
}

fn ask(question: &str) -> String {
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().lock().read_line(&mut answer);
    answer.trim().to_owned()
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// `$XDG_<kind>_HOME/hzksh`, or `~/<fallback>/hzksh`.
fn xdg_dir(kind: &str, fallback: &str) -> Option<PathBuf> {
    var(&format!("XDG_{kind}_HOME"))
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| Path::new(&home).join(fallback)))
        .map(|dir| dir.join("hzksh"))
}

/// The user's own hzksh files that exist: rc, config, history, caches.
fn user_files() -> Vec<PathBuf> {
    let rc = var("HOME").map(|home| Path::new(&home).join(".hzkshrc"));
    [
        rc,
        crate::config::config_dir(&var),
        xdg_dir("DATA", ".local/share"),
        xdg_dir("CACHE", ".cache"),
        xdg_dir("STATE", ".local/state"),
    ]
    .into_iter()
    .flatten()
    .filter(|path| path.exists())
    .collect()
}

fn remove(path: &Path) -> std::io::Result<()> {
    match path.is_dir() {
        true => std::fs::remove_dir_all(path),
        false => std::fs::remove_file(path),
    }
}

/// Moves the login shell off `binary`, asking which shell when allowed.
fn restore_login_shell(binary: &Path, flags: &Flags, color: bool) -> Result<(), ShellError> {
    let is_hzksh = default_shell::login_shell()
        .and_then(|shell| shell.canonicalize().ok())
        .is_some_and(|shell| shell == binary);
    if !is_hzksh {
        return Ok(());
    }
    let shells = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    let recorded = default_shell::previous_shell();
    let offered = shell_to_restore(recorded.as_deref(), &shells, &|path| path.is_file());
    let chosen = match (flags.yes, offered) {
        (true, Some(shell)) => shell,
        (true, None) => {
            return Err(failed(
                "no other login shell in /etc/shells; run chsh -s SHELL first",
            ));
        }
        (false, offered) => {
            let default = offered.map(|p| p.display().to_string()).unwrap_or_default();
            let answer = ask(&format!(
                "hzksh is your login shell. Go back to which shell? [{default}] "
            ));
            match answer.is_empty() {
                true if default.is_empty() => {
                    return Err(failed("no shell given; nothing was removed"));
                }
                true => PathBuf::from(default),
                false => PathBuf::from(answer),
            }
        }
    };
    default_shell::change_login_shell(&chosen, color)
}

/// `hzksh uninstall [--yes] [--purge]`.
pub fn run(args: &[String]) -> Result<(), ShellError> {
    let flags = parse(args)?;
    let color = std::io::stderr().is_terminal() && crate::error::no_color_unset();
    let interactive = std::io::stdin().is_terminal();
    if !flags.yes && !interactive {
        return Err(failed(
            "uninstall asks before removing anything; use --yes to skip the questions",
        ));
    }
    let binary = crate::builtins::current_binary().map_err(|e| failed(e.to_string()))?;
    let binary = binary.canonicalize().unwrap_or(binary);
    let packaged = crate::update::packaged(&binary);
    if !flags.yes
        && !agrees(&ask(&format!(
            "Uninstall hzksh ({})? [y/N] ",
            binary.display()
        )))
    {
        eprintln!("hzksh: nothing was removed");
        return Ok(());
    }
    restore_login_shell(&binary, &flags, color)?;

    if !packaged {
        remove_binary(&binary, color);
    }

    let files = user_files();
    let purge = flags.purge
        || (!flags.yes && !files.is_empty() && {
            let list: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
            eprintln!("Your hzksh files:\n  {}", list.join("\n  "));
            agrees(&ask("Delete them too (configuration and history)? [y/N] "))
        });
    if purge {
        for path in &files {
            match remove(path) {
                Ok(()) => eprintln!(
                    "{}",
                    done_line(&format!("removed {}", path.display()), true, color)
                ),
                Err(error) => eprintln!("hzksh: could not remove {}: {error}", path.display()),
            }
        }
    }

    if packaged {
        let root = default_shell::elevator().ok().flatten();
        let command = package_command(&|program| default_shell::found(program), root);
        eprintln!("hzksh came from a package; remove it with:\n  {command}");
    }
    Ok(())
}

/// A binary install: the `/etc/shells` entry, the binary, and the manual
/// page and documentation that install.sh put next to it.
fn remove_binary(binary: &Path, color: bool) {
    let shells = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    if default_shell::listed(&shells, binary) {
        match default_shell::remove_from_shells(binary) {
            Ok(()) => eprintln!("{}", done_line("removed from /etc/shells", true, color)),
            Err(error) => eprintln!("{error}"),
        }
    }
    let manual = binary
        .parent()
        .and_then(Path::parent)
        .map(|prefix| prefix.join("share/man/man1/hzksh.1"));
    for path in std::iter::once(binary.to_path_buf()).chain(manual) {
        if !path.exists() {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => eprintln!(
                "{}",
                done_line(&format!("removed {}", path.display()), true, color)
            ),
            Err(error) => eprintln!("hzksh: could not remove {}: {error}", path.display()),
        }
    }
    // Beside the binary, or where install.sh puts it when the binary went
    // elsewhere (HZKSH_INSTALL_DIR).
    let mut folders: Vec<std::path::PathBuf> = binary
        .parent()
        .and_then(Path::parent)
        .map(|prefix| prefix.join("share/doc/hzksh"))
        .into_iter()
        .chain(
            hzksh_api::paths::data_home(&|name| std::env::var(name).ok())
                .map(|data| data.join("doc/hzksh")),
        )
        .filter(|docs| docs.join("html/index.html").is_file())
        .collect();
    folders.dedup();
    for docs in folders {
        match std::fs::remove_dir_all(&docs) {
            Ok(()) => eprintln!(
                "{}",
                done_line(&format!("removed {}", docs.display()), true, color)
            ),
            Err(error) => eprintln!("hzksh: could not remove {}: {error}", docs.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn flags() {
        assert_eq!(parse(&[]).unwrap(), Flags::default());
        let both = parse(&words(&["--yes", "--purge"])).unwrap();
        assert!(both.yes && both.purge);
        assert!(parse(&words(&["-y"])).unwrap().yes);
        assert!(parse(&words(&["--force"])).is_err());
    }

    #[test]
    fn restores_the_recorded_shell_while_it_is_valid() {
        let shells = "/bin/sh\n/bin/bash\n/usr/bin/other\n/home/u/.local/bin/hzksh\n";
        let all = |_: &Path| true;
        let other = Path::new("/usr/bin/other");
        assert_eq!(
            shell_to_restore(Some(other), shells, &all).as_deref(),
            Some(other)
        );
        // Gone from /etc/shells, or from the disk: the first fallback.
        let bash = Some(Path::new("/bin/bash"));
        assert_eq!(
            shell_to_restore(Some(Path::new("/opt/x")), shells, &all).as_deref(),
            bash
        );
        let no_other = |p: &Path| p != other;
        assert_eq!(
            shell_to_restore(Some(other), shells, &no_other).as_deref(),
            bash
        );
        // Never hzksh itself.
        let hzksh = Path::new("/home/u/.local/bin/hzksh");
        assert_eq!(shell_to_restore(Some(hzksh), shells, &all).as_deref(), bash);
        assert_eq!(
            shell_to_restore(None, "/bin/sh\n", &all).as_deref(),
            Some(Path::new("/bin/sh"))
        );
        assert_eq!(shell_to_restore(None, "", &all), None);
    }

    #[test]
    fn names_the_package_manager_found() {
        let only = |name: &'static str| move |program: &str| program == name;
        assert_eq!(
            package_command(&only("apk"), Some("doas")),
            "doas apk del hzksh"
        );
        assert_eq!(
            package_command(&only("apt-get"), Some("sudo")),
            "sudo apt remove hzksh"
        );
        assert_eq!(package_command(&only("pacman"), None), "pacman -R hzksh");
        assert!(package_command(&|_| false, None).contains("package manager"));
    }

    #[test]
    fn answers_default_to_no() {
        assert!(agrees("y"));
        assert!(agrees("Yes\n"));
        assert!(!agrees(""));
        assert!(!agrees("n"));
    }
}
