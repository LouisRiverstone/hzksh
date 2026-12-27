//! `gsw`, `glog` and `gstash` with no arguments open the picker: branches
//! newest first with their last commit, commits to show and copy, stashes
//! to apply, pop, show or drop. With arguments they run git as the aliases
//! they replace did.

use std::io::IsTerminal;
use std::path::Path;

use hzksh_api::{
    Candidate, Command, Completer, CompletionCtx, Io, Pick, PickItem, PluginError, Shell,
};

use crate::quote;

fn io_error(error: std::io::Error) -> PluginError {
    PluginError::new("IO_ERROR", error.to_string())
}

/// The output of `git args` in `cwd`; `None` when it failed.
fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whether the command's output is the terminal (not a pipe or a file).
fn to_terminal(io: &Io<'_>) -> bool {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    io.color || (no_color && std::io::stdout().is_terminal())
}

/// Whether a picker can be drawn: input and output are the terminal.
fn interactive(io: &Io<'_>) -> bool {
    std::io::stdin().is_terminal() && to_terminal(io)
}

/// Runs `git <base> <args>`, as the alias did. On the terminal it runs
/// through the shell (pager and colors as usual); into a pipe or a file it
/// writes to the command's own output, so `glog | head` reads it.
pub(crate) fn passthrough(
    shell: &mut dyn Shell,
    io: &mut Io<'_>,
    base: &[&str],
    args: &[String],
) -> Result<i32, PluginError> {
    if to_terminal(io) {
        let words: Vec<String> = base
            .iter()
            .map(|word| (*word).to_owned())
            .chain(args.iter().map(|arg| quote(arg)))
            .collect();
        return Ok(shell.run(&format!("git {}", words.join(" "))));
    }
    let output = std::process::Command::new("git")
        .args(base)
        .args(args)
        .current_dir(shell.cwd())
        .env_clear()
        .envs(shell.env())
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(io_error)?;
    io.stdout.write_all(&output.stdout).map_err(io_error)?;
    io.stderr.write_all(&output.stderr).map_err(io_error)?;
    Ok(output.status.code().unwrap_or(1))
}

fn not_a_repo(io: &mut Io<'_>, name: &str) -> Result<i32, PluginError> {
    writeln!(io.stderr, "{name}: not in a git repository").map_err(io_error)?;
    Ok(1)
}

/// `(branch, "2 days ago · subject")`, the most recent commit first.
pub fn branches(listing: &str) -> Vec<(String, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let name = fields.next().filter(|name| !name.is_empty())?;
            let when = fields.next().unwrap_or_default();
            let subject = fields.next().unwrap_or_default();
            Some((name.to_owned(), format!("{when} · {subject}")))
        })
        .collect()
}

fn branch_listing(cwd: &Path) -> Option<String> {
    git(
        cwd,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "refs/heads",
            "--format=%(refname:short)%09%(committerdate:relative)%09%(subject)",
        ],
    )
}

pub struct Switch;

impl Command for Switch {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return passthrough(shell, io, &["switch"], &args[1..]);
        }
        let Some(listing) = branch_listing(shell.cwd()) else {
            return not_a_repo(io, "gsw");
        };
        let items = branches(&listing)
            .into_iter()
            .map(|(value, detail)| PickItem {
                value,
                detail,
                tags: 0,
            })
            .collect();
        let pick = Pick {
            title: "branch".to_owned(),
            items,
            ..Pick::default()
        };
        let Some(branch) = shell
            .pick(pick)
            .and_then(|picked| picked.into_iter().next())
        else {
            return Ok(1);
        };
        Ok(shell.run(&format!("git switch {}", quote(&branch))))
    }
}

/// `gsw <Tab>`: the branches, newest first.
pub struct SwitchCompleter;

impl Completer for SwitchCompleter {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let listing = branch_listing(ctx.cwd).unwrap_or_default();
        Ok(branches(&listing)
            .into_iter()
            .map(|(name, detail)| {
                Candidate::described(name, detail).icon(hzksh_api::icons::KIND_BRANCH)
            })
            .collect())
    }
}

/// `("abc1234 subject", "3 hours ago · author")` per commit.
pub fn commits(listing: &str) -> Vec<(String, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(4, '\t');
            let hash = fields.next().filter(|hash| !hash.is_empty())?;
            let when = fields.next().unwrap_or_default();
            let author = fields.next().unwrap_or_default();
            let subject = fields.next().unwrap_or_default();
            Some((format!("{hash} {subject}"), format!("{when} · {author}")))
        })
        .collect()
}

pub struct Log;

impl Command for Log {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return passthrough(
                shell,
                io,
                &["log", "--oneline", "--decorate", "--graph"],
                &args[1..],
            );
        }
        let Some(listing) = git(
            shell.cwd(),
            &["log", "-n", "500", "--format=%h%x09%ar%x09%an%x09%s"],
        ) else {
            return not_a_repo(io, "glog");
        };
        let items = commits(&listing)
            .into_iter()
            .map(|(value, detail)| PickItem {
                value,
                detail,
                tags: 0,
            })
            .collect();
        let pick = Pick {
            title: "commit".to_owned(),
            items,
            ..Pick::default()
        };
        let Some(picked) = shell
            .pick(pick)
            .and_then(|picked| picked.into_iter().next())
        else {
            return Ok(1);
        };
        let hash = picked.split(' ').next().unwrap_or_default().to_owned();
        let status = shell.run(&format!("git show {}", quote(&hash)));
        if shell.command_names().iter().any(|name| name == "clipcopy")
            && shell.run(&format!("printf %s {} | clipcopy", quote(&hash))) == 0
        {
            writeln!(
                io.stdout,
                "{}",
                hzksh_api::ui::tr(&format!("copied {hash}"))
            )
            .map_err(io_error)?;
        }
        Ok(status)
    }
}

/// `("stash@{0} subject", "2 days ago · 3 files changed")` per stash.
pub fn stashes(listing: &str) -> Vec<(String, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let name = fields.next().filter(|name| !name.is_empty())?;
            let when = fields.next().unwrap_or_default();
            let subject = fields.next().unwrap_or_default();
            Some((format!("{name} {subject}"), when.to_owned()))
        })
        .collect()
}

/// What to do with the stash picked.
const STASH_ACTIONS: [(&str, &str); 4] = [
    ("apply", "puts the changes back and keeps the stash"),
    ("pop", "puts the changes back and drops the stash"),
    ("show", "shows its diff"),
    ("drop", "deletes it"),
];

pub struct Stash;

impl Command for Stash {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return passthrough(shell, io, &["stash"], &args[1..]);
        }
        let Some(listing) = git(
            shell.cwd(),
            &["stash", "list", "--format=%gd%x09%cr%x09%gs"],
        ) else {
            return not_a_repo(io, "gstash");
        };
        let found = stashes(&listing);
        if found.is_empty() {
            writeln!(io.stderr, "{}", hzksh_api::ui::tr("gstash: no stashes")).map_err(io_error)?;
            return Ok(1);
        }
        let cwd = shell.cwd().to_owned();
        let items = found
            .into_iter()
            .map(|(value, when)| {
                let name = value.split(' ').next().unwrap_or_default().to_owned();
                // The summary line of `git stash show --stat`: 3 files changed…
                let stat = git(&cwd, &["stash", "show", "--stat", &name]).unwrap_or_default();
                let summary = stat.lines().last().unwrap_or_default().trim().to_owned();
                PickItem {
                    value,
                    detail: format!("{when} · {summary}"),
                    tags: 0,
                }
            })
            .collect();
        let pick = Pick {
            title: "stash".to_owned(),
            items,
            ..Pick::default()
        };
        let Some(picked) = shell
            .pick(pick)
            .and_then(|picked| picked.into_iter().next())
        else {
            return Ok(1);
        };
        let name = picked.split(' ').next().unwrap_or_default().to_owned();
        let actions = STASH_ACTIONS
            .iter()
            .map(|(action, what)| PickItem {
                value: (*action).to_owned(),
                detail: hzksh_api::ui::tr(what),
                tags: 0,
            })
            .collect();
        let pick = Pick {
            title: name.clone(),
            items: actions,
            ..Pick::default()
        };
        let Some(action) = shell
            .pick(pick)
            .and_then(|picked| picked.into_iter().next())
        else {
            return Ok(1);
        };
        let command = match action.as_str() {
            "show" => format!("git stash show --patch {}", quote(&name)),
            other => format!("git stash {other} {}", quote(&name)),
        };
        Ok(shell.run(&command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_become_items() {
        assert_eq!(
            branches("main\t2 days ago\tfix: x\nfeat/y\t3 weeks ago\tfeat: y\n"),
            [
                ("main".to_owned(), "2 days ago · fix: x".to_owned()),
                ("feat/y".to_owned(), "3 weeks ago · feat: y".to_owned())
            ]
        );
        assert_eq!(
            commits("abc1234\t3 hours ago\tAna\tfix: tabs\tand more\n")[0],
            (
                "abc1234 fix: tabs\tand more".to_owned(),
                "3 hours ago · Ana".to_owned()
            )
        );
        assert_eq!(
            stashes("stash@{0}\t5 minutes ago\tWIP on main: abc wip\n")[0].0,
            "stash@{0} WIP on main: abc wip"
        );
        assert!(branches("\n").is_empty());
    }
}
