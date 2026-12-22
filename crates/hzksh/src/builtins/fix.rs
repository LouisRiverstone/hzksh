//! `fix`: runs the last command that failed again, corrected: a mistyped
//! command name, a missing `sudo`, a `git push` without upstream or a
//! branch that does not exist.

use std::io::{BufRead, IsTerminal, Write};
use std::process::Command as Process;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

/// Commands that change the system: failing without `sudo`, they need it.
const ADMIN: [&str; 14] = [
    "apt",
    "apt-get",
    "dnf",
    "yum",
    "pacman",
    "apk",
    "zypper",
    "snap",
    "systemctl",
    "mount",
    "umount",
    "modprobe",
    "useradd",
    "chown",
];

/// The words of `line`, split on blanks (enough to recognize a command).
fn words(line: &str) -> Vec<&str> {
    line.split_whitespace().collect()
}

/// `line` with its first word replaced by `name`.
fn with_command(line: &str, name: &str) -> String {
    let trimmed = line.trim_start();
    let first = trimmed.split_whitespace().next().unwrap_or_default();
    format!("{name}{}", &trimmed[first.len()..])
}

fn git(shell: &Shell, args: &[&str]) -> Option<String> {
    let output = Process::new("git")
        .args(args)
        .current_dir(&shell.cwd)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// `git push` failed on a branch without upstream: push setting it.
fn push_upstream(shell: &Shell, words: &[&str]) -> Option<String> {
    let plain = words.len() == 2 || words[2..].iter().all(|word| word.starts_with('-'));
    if words.get(..2) != Some(&["git", "push"]) || !plain {
        return None;
    }
    let upstream = git(
        shell,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    );
    if upstream.is_some() {
        return None;
    }
    let branch = git(shell, &["branch", "--show-current"]).filter(|b| !b.is_empty())?;
    let remote = git(shell, &["remote"])?.lines().next().map(str::to_owned)?;
    Some(format!("git push --set-upstream {remote} {branch}"))
}

/// `git checkout`/`switch` of a branch that does not exist: the nearest one.
fn near_branch(shell: &Shell, words: &[&str]) -> Option<String> {
    let [git_word, verb, branch] = words else {
        return None;
    };
    if *git_word != "git" || !matches!(*verb, "checkout" | "switch") || branch.starts_with('-') {
        return None;
    }
    let listed = git(shell, &["branch", "--all", "--format=%(refname:short)"])?;
    let names: Vec<&str> = listed
        .lines()
        .map(|name| {
            name.split_once('/')
                .filter(|_| name.starts_with("origin/"))
                .map_or(name, |(_, rest)| rest)
        })
        .collect();
    if names.contains(branch) {
        return None;
    }
    let near = hzksh_api::fuzzy::closest(branch, names)?;
    Some(format!("git {verb} {near}"))
}

/// The corrected `line`, which ended with `status`.
pub fn correction(shell: &Shell, line: &str, status: i32) -> Option<String> {
    let words = words(line);
    let first = *words.first()?;
    if status == 127 {
        let names = <Shell as hzksh_api::Shell>::command_names(shell);
        let near = hzksh_api::fuzzy::closest(first, names.iter().map(String::as_str))?;
        return Some(with_command(line, near));
    }
    if let Some(fixed) = push_upstream(shell, &words).or_else(|| near_branch(shell, &words)) {
        return Some(fixed);
    }
    let root = nix::unistd::Uid::effective().is_root();
    (ADMIN.contains(&first) && !root).then(|| format!("sudo {}", line.trim_start()))
}

/// `fix [-y|-p]`: `-y` runs without asking, `-p` only prints.
pub fn fix(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let flag = args.get(1).map(String::as_str);
    let Some((line, status)) = shell.last_failed.clone() else {
        let text = crate::error::line("fix: nothing to fix, the last command did not fail", false);
        io.stderr.write_all(text.as_bytes()).map_err(io_error)?;
        return Ok(1);
    };
    let Some(fixed) = correction(shell, &line, status) else {
        let text = crate::error::line(&format!("fix: no correction for `{line}`"), false);
        io.stderr.write_all(text.as_bytes()).map_err(io_error)?;
        return Ok(1);
    };
    let asks = std::io::stdin().is_terminal() && flag != Some("-y");
    if flag == Some("-p") || (flag != Some("-y") && !asks) {
        writeln!(io.stdout, "{fixed}").map_err(io_error)?;
        return Ok(0);
    }
    if asks {
        write!(io.stderr, "fix: {fixed} [Y/n] ").map_err(io_error)?;
        let _ = io.stderr.flush();
        let mut answer = String::new();
        let _ = std::io::stdin().lock().read_line(&mut answer);
        if !matches!(answer.trim().to_lowercase().as_str(), "" | "y" | "yes") {
            return Ok(1);
        }
    }
    shell.history_rewrite = Some(fixed.clone());
    let status = crate::exec::run_line(shell, &fixed);
    shell.last_failed = (status != 0).then_some((fixed, status));
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_word_is_replaced_keeping_the_rest() {
        assert_eq!(with_command("  gti status -s", "git"), "git status -s");
    }

    #[test]
    fn admin_commands_get_sudo() {
        let shell = Shell::new(crate::shell::Vars::default(), std::env::temp_dir());
        if nix::unistd::Uid::effective().is_root() {
            return;
        }
        assert_eq!(
            correction(&shell, "apt install jq", 100).as_deref(),
            Some("sudo apt install jq")
        );
        assert_eq!(correction(&shell, "ls /nope", 2), None);
    }
}
