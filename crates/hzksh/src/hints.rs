//! After a command fails at the prompt, one muted line with the next step
//! for errors that have an obvious one: a port in use, permission denied, a
//! rejected `git push`, a full disk, a command from another system.
//!
//! The error text comes from the output kept by `[terminal] keep_output`;
//! without it only the command and its exit status are known, which is
//! enough for a command from another system. Each hint shows at most
//! [`TIMES`] times; `[ui] hints = false` turns them all off.

use std::path::Path;

use crate::shell::Shell;

/// How many times one hint is shown before it stays quiet.
pub const TIMES: u32 = 3;

/// A hint: its name (to count how often it showed) and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub id: String,
    pub text: String,
}

/// The package manager this system installs with, as the command to type.
fn installer(root: &Path) -> Option<&'static str> {
    [
        ("apt", "sudo apt install"),
        ("dnf", "sudo dnf install"),
        ("pacman", "sudo pacman -S"),
        ("apk", "sudo apk add"),
        ("zypper", "sudo zypper install"),
    ]
    .into_iter()
    .find(|(name, _)| {
        root.join("usr/bin").join(name).is_file() || root.join("sbin").join(name).is_file()
    })
    .map(|(_, command)| command)
}

/// The port in an "address already in use" message: `:3000`, `port 3000`.
pub fn port_in(text: &str) -> Option<u16> {
    let lower = text.to_lowercase();
    let at = [
        "address already in use",
        "eaddrinuse",
        "port is already allocated",
        "port already in use",
    ]
    .iter()
    .find_map(|needle| lower.find(needle))?;
    // The number nearest the message, on its line.
    let line_start = lower[..at].rfind('\n').map_or(0, |n| n + 1);
    let line_end = lower[at..].find('\n').map_or(lower.len(), |n| at + n);
    let line = &lower[line_start..line_end];
    let mut best = None;
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let before = line[..start].trim_end();
        let marked = before.ends_with(':') || before.ends_with("port");
        if let (true, Ok(port)) = (marked, line[start..index].parse::<u16>()) {
            best = Some(port);
        }
    }
    best
}

/// The hint for a line that failed with `status`, given what it wrote
/// (`None` when its output was not kept).
pub fn hint_for(line: &str, status: i32, output: Option<&str>, root: &Path) -> Option<Hint> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let command = *words.first()?;
    if status == 127 {
        return elsewhere(command, &words, root);
    }
    let output = output?;
    let lower = output.to_lowercase();
    if let Some(port) = port_in(output) {
        return Some(Hint {
            id: "port".to_owned(),
            text: crate::i18n::tr(&format!(
                "the port is taken: `port {port}` shows what holds it and can stop it"
            ))
            .into_owned(),
        });
    }
    if lower.contains("no space left on device") {
        return Some(Hint {
            id: "disk".to_owned(),
            text: crate::i18n::tr(
                "the disk is full: `hzksh clean` lists what can be freed, biggest first",
            )
            .into_owned(),
        });
    }
    let pushing =
        command == "git" && words.get(1) == Some(&"push") || command == "gp" || command == "ggpush";
    if pushing
        && (lower.contains("[rejected]")
            || lower.contains("fetch first")
            || lower.contains("non-fast-forward"))
    {
        return Some(Hint {
            id: "push".to_owned(),
            text: crate::i18n::tr("the remote has commits you do not: `git pull --rebase` brings them, then push again").into_owned(),
        });
    }
    let denied = lower.contains("permission denied")
        || lower.contains("operation not permitted")
        || lower.contains("are you root");
    // ssh refusing a key or a password: root has no other ones to offer.
    let login = [
        "permission denied (publickey",
        "permission denied (password",
        "permission denied (keyboard-interactive",
        "permission denied (gssapi",
        "permission denied, please try again",
    ]
    .iter()
    .any(|text| lower.contains(text));
    if denied && !login && command != "sudo" {
        return Some(Hint {
            id: "sudo".to_owned(),
            text: crate::i18n::tr("permission denied: Esc Esc puts `sudo` in front of the line")
                .into_owned(),
        });
    }
    None
}

/// A command from another system that is not here, and what does its job.
fn elsewhere(command: &str, words: &[&str], root: &Path) -> Option<Hint> {
    let same = |instead: &str| Hint {
        id: format!("elsewhere-{command}"),
        text: crate::i18n::tr(&format!(
            "`{command}` is from another system; here: `{instead}`"
        ))
        .into_owned(),
    };
    let known = match command {
        "pbcopy" => "clipcopy",
        "pbpaste" => "clippaste",
        "ifconfig" | "ipconfig" => "ip addr",
        "cls" => "clear",
        "dir" => "ls -l",
        "where" => "command -v",
        "tracert" => "tracepath",
        "nslookup" => "getent hosts",
        "brew" | "choco" | "winget" | "scoop" => {
            let installer = installer(root)?;
            let package = match words.get(1) {
                Some(&"install") => words.get(2).copied().unwrap_or("PACKAGE"),
                _ => "PACKAGE",
            };
            return Some(same(&format!("{installer} {package}")));
        }
        _ => return None,
    };
    Some(same(known))
}

/// `<data>/hzksh/hints`: one `name count` line per hint already shown.
fn counts_file(shell: &Shell) -> Option<std::path::PathBuf> {
    hzksh_api::paths::data_home(&|name| shell.var(name))
        .map(|data| data.join("hzksh").join("hints"))
}

fn shown_times(text: &str, id: &str) -> u32 {
    text.lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(name, _)| *name == id)
        .and_then(|(_, count)| count.trim().parse().ok())
        .unwrap_or(0)
}

/// Shows the hint for the line that just failed, if it has one and it has
/// not been shown [`TIMES`] times yet.
pub fn after(shell: &Shell, line: &str, status: i32) {
    if crate::ai_sessions::inside_tool() {
        return;
    }
    if status == 0 || status == crate::exec::jobs::STATUS_INTERRUPTED || shell.job_control.is_none()
    {
        return;
    }
    let on = shell
        .config
        .section("ui")
        .and_then(|ui| ui.get("hints"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    if !on {
        return;
    }
    let output = shell.capture.as_ref().and_then(|capture| capture.text(1));
    let Some(hint) = hint_for(line, status, output.as_deref(), Path::new("/")) else {
        return;
    };
    let Some(file) = counts_file(shell) else {
        return;
    };
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let times = shown_times(&text, &hint.id);
    if times >= TIMES {
        return;
    }
    let mut lines: Vec<String> = text
        .lines()
        .filter(|line| line.split_once(' ').is_none_or(|(name, _)| name != hint.id))
        .map(str::to_owned)
        .collect();
    lines.push(format!("{} {}", hint.id, times + 1));
    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(&file, lines.join("\n") + "\n");
    let colors = crate::theme::current_theme().colors(crate::error::stderr_color());
    eprintln!("{}", colors.paint(hzksh_api::ui::Role::Muted, &hint.text));
}

#[cfg(test)]
mod sudo_tests {
    use super::*;

    #[test]
    fn ssh_authentication_failures_get_no_sudo_hint() {
        let hint = |output: &str| hint_for("git pull", 128, Some(output), Path::new("/nowhere"));
        assert_eq!(hint("git@host: Permission denied (publickey)."), None);
        assert_eq!(hint("me@host: Permission denied (password)."), None);
        assert_eq!(hint("Permission denied, please try again."), None);
        assert!(hint("mkdir: /opt/x: Permission denied").is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint(line: &str, status: i32, output: Option<&str>) -> Option<String> {
        hint_for(line, status, output, Path::new("/nonexistent")).map(|hint| hint.id)
    }

    #[test]
    fn errors_with_a_next_step_get_one() {
        assert_eq!(
            port_in("Error: listen EADDRINUSE: address already in use :::3000"),
            Some(3000)
        );
        assert_eq!(
            port_in("Bind for 0.0.0.0:8080 failed: port is already allocated"),
            Some(8080)
        );
        assert_eq!(port_in("OSError: [Errno 98] Address already in use"), None);
        assert_eq!(
            hint(
                "npm run dev",
                1,
                Some("listen EADDRINUSE: address already in use :::3000")
            ),
            Some("port".to_owned())
        );
        assert_eq!(
            hint(
                "cp a /x",
                1,
                Some("cp: error writing '/x': No space left on device")
            ),
            Some("disk".to_owned())
        );
        let rejected = " ! [rejected]        main -> main (fetch first)\nerror: failed to push";
        assert_eq!(hint("git push", 1, Some(rejected)), Some("push".to_owned()));
        assert_eq!(hint("gp", 1, Some(rejected)), Some("push".to_owned()));
        assert_eq!(
            hint(
                "cat /etc/shadow",
                1,
                Some("cat: /etc/shadow: Permission denied")
            ),
            Some("sudo".to_owned())
        );
        assert_eq!(hint("sudo cat x", 1, Some("Permission denied")), None);
        // Without the kept output, only what the command and status say.
        assert_eq!(hint("cat /etc/shadow", 1, None), None);
        assert_eq!(
            hint("pbcopy", 127, None),
            Some("elsewhere-pbcopy".to_owned())
        );
        assert_eq!(hint("mytypo", 127, None), None);
        assert_eq!(hint("false", 1, Some("")), None);
    }

    #[test]
    fn another_systems_installer_points_at_this_one() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-hints-{}", std::process::id())),
        );
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        std::fs::write(root.join("usr/bin/apt"), "").unwrap();
        let found = hint_for("brew install ripgrep", 127, None, &root).unwrap();
        assert!(
            found.text.contains("sudo apt install ripgrep"),
            "{}",
            found.text
        );
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(shown_times("port 2\nsudo 3\n", "sudo"), 3);
        assert_eq!(shown_times("port 2\n", "disk"), 0);
    }
}
