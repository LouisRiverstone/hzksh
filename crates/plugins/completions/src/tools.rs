//! gh and helm (their own `__complete`), the package managers (apt, dnf,
//! pacman, apk) with installed and available packages, rustup and
//! terraform.

use std::path::Path;
use std::time::Duration;

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

use crate::{described, lines_of, lines_within};

/// Listing every package a repository has can take a moment.
const PACKAGE_LIST: Duration = Duration::from_secs(4);

/// Programs built with cobra answer `prog __complete words...` with
/// `value<TAB>description` lines and a final `:directive`.
pub struct Cobra(pub &'static str);

impl Completer for Cobra {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let mut args: Vec<&str> = vec!["__complete"];
        args.extend(
            ctx.words
                .iter()
                .skip(1)
                .take(ctx.current.saturating_sub(1))
                .map(String::as_str),
        );
        args.push(ctx.current_word());
        Ok(cobra_candidates(&lines_of(self.0, &args, ctx.cwd)))
    }
}

pub fn cobra_candidates(lines: &[String]) -> Vec<Candidate> {
    lines
        .iter()
        .take_while(|line| !line.starts_with(':'))
        .filter(|line| !line.is_empty())
        .map(|line| match line.split_once('\t') {
            Some((value, about)) => Candidate::described(value, about),
            None => Candidate::new(line.as_str()),
        })
        .collect()
}

/// The first word after the command that is not an option.
fn subcommand<'a>(ctx: &'a CompletionCtx<'_>) -> Option<&'a str> {
    ctx.words
        .iter()
        .take(ctx.current)
        .skip(1)
        .map(String::as_str)
        .find(|word| !word.starts_with('-'))
}

pub struct Apt;

const APT_COMMANDS: &[(&str, &str)] = &[
    ("autoremove", "Remove packages nothing needs"),
    ("full-upgrade", "Upgrade, removing packages if needed"),
    ("install", "Install packages"),
    ("list", "List packages"),
    ("purge", "Remove packages and their config"),
    ("reinstall", "Install packages again"),
    ("remove", "Remove packages"),
    ("search", "Search package descriptions"),
    ("show", "Show package details"),
    ("update", "Download package lists"),
    ("upgrade", "Upgrade installed packages"),
];

impl Completer for Apt {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let Some(sub) = subcommand(ctx) else {
            return Ok(described(APT_COMMANDS));
        };
        let word = ctx.current_word();
        let names = match sub {
            "install" | "reinstall" | "show" => {
                available("apt-cache", &["--no-generate", "pkgnames", word], ctx.cwd)
            }
            "remove" | "purge" => installed("dpkg-query", &["-W", "-f", "${Package}\n"], ctx.cwd),
            _ => Vec::new(),
        };
        Ok(packages(names, word))
    }
}

pub struct Dnf;

const DNF_COMMANDS: &[(&str, &str)] = &[
    ("autoremove", "Remove packages nothing needs"),
    ("info", "Show package details"),
    ("install", "Install packages"),
    ("list", "List packages"),
    ("reinstall", "Install packages again"),
    ("remove", "Remove packages"),
    ("search", "Search packages"),
    ("upgrade", "Upgrade packages"),
];

impl Completer for Dnf {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let Some(sub) = subcommand(ctx) else {
            return Ok(described(DNF_COMMANDS));
        };
        let word = ctx.current_word();
        let pattern = format!("{word}*");
        let names = match sub {
            "install" | "info" => available(
                "dnf",
                &["-Cq", "repoquery", "--qf", "%{name}\n", &pattern],
                ctx.cwd,
            ),
            "remove" | "reinstall" | "upgrade" => {
                installed("rpm", &["-qa", "--qf", "%{NAME}\n"], ctx.cwd)
            }
            _ => Vec::new(),
        };
        Ok(packages(names, word))
    }
}

pub struct Pacman;

const PACMAN_OPERATIONS: &[(&str, &str)] = &[
    ("-S", "Install packages"),
    ("-Syu", "Upgrade the system"),
    ("-R", "Remove packages"),
    ("-Rns", "Remove packages and what only they needed"),
    ("-Q", "Query installed packages"),
    ("-Ss", "Search the repositories"),
    ("-Si", "Show package details"),
];

impl Completer for Pacman {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let word = ctx.current_word();
        let operation = ctx
            .words
            .iter()
            .skip(1)
            .take(ctx.current.saturating_sub(1))
            .find(|w| w.starts_with('-'));
        let Some(operation) = operation.filter(|_| !word.starts_with('-')) else {
            return Ok(described(PACMAN_OPERATIONS));
        };
        let names = match operation.chars().nth(1) {
            Some('S') => available("pacman", &["-Slq"], ctx.cwd),
            Some('R' | 'Q') => installed("pacman", &["-Qq"], ctx.cwd),
            _ => Vec::new(),
        };
        Ok(packages(names, word))
    }
}

pub struct Apk;

const APK_COMMANDS: &[(&str, &str)] = &[
    ("add", "Install packages"),
    ("del", "Remove packages"),
    ("fix", "Repair packages"),
    ("info", "Show package details"),
    ("search", "Search packages"),
    ("update", "Download package lists"),
    ("upgrade", "Upgrade installed packages"),
];

impl Completer for Apk {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let Some(sub) = subcommand(ctx) else {
            return Ok(described(APK_COMMANDS));
        };
        let word = ctx.current_word();
        let names = match sub {
            "add" => available("apk", &["search", "-q", &format!("{word}*")], ctx.cwd),
            "del" | "fix" | "info" => installed("apk", &["info", "-q"], ctx.cwd),
            _ => Vec::new(),
        };
        Ok(packages(names, word))
    }
}

fn available(program: &str, args: &[&str], cwd: &Path) -> Vec<String> {
    lines_within(program, args, cwd, PACKAGE_LIST)
}

fn installed(program: &str, args: &[&str], cwd: &Path) -> Vec<String> {
    lines_of(program, args, cwd)
}

/// Package names starting with `word`, sorted, each once.
fn packages(mut names: Vec<String>, word: &str) -> Vec<Candidate> {
    names.retain(|name| name.starts_with(word));
    names.sort_unstable();
    names.dedup();
    names.into_iter().map(Candidate::new).collect()
}

pub struct Rustup;

const RUSTUP_COMMANDS: &[(&str, &str)] = &[
    ("component", "Add or remove components"),
    ("default", "Set the default toolchain"),
    ("doc", "Open the documentation"),
    ("override", "Pick a toolchain for a directory"),
    ("run", "Run a command with a toolchain"),
    ("self", "Update or remove rustup"),
    ("show", "Show the active toolchain"),
    ("target", "Add or remove targets"),
    ("toolchain", "Install or remove toolchains"),
    ("update", "Update toolchains"),
    ("which", "Show which binary runs"),
];

impl Completer for Rustup {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let words: Vec<&str> = ctx
            .words
            .iter()
            .take(ctx.current)
            .skip(1)
            .map(String::as_str)
            .filter(|word| !word.starts_with('-'))
            .collect();
        let list = |args: &[&str]| lines_of("rustup", args, ctx.cwd);
        let found = match words.as_slice() {
            [] => return Ok(described(RUSTUP_COMMANDS)),
            ["default" | "run" | "update"] | ["toolchain", "uninstall"] | ["override", "set"] => {
                toolchains(&list(&["toolchain", "list"]))
            }
            ["toolchain"] => names(&["install", "list", "uninstall", "link"]),
            ["component"] | ["target"] => names(&["add", "list", "remove"]),
            ["component", "add"] => not_installed(&list(&["component", "list"])),
            ["component", "remove"] => {
                installed_marked(&list(&["component", "list", "--installed"]))
            }
            ["target", "add"] => not_installed(&list(&["target", "list"])),
            ["target", "remove"] => installed_marked(&list(&["target", "list", "--installed"])),
            _ => Vec::new(),
        };
        Ok(found)
    }
}

fn names(list: &[&str]) -> Vec<Candidate> {
    list.iter().map(|name| Candidate::new(*name)).collect()
}

/// `stable-x86_64-unknown-linux-gnu (default)` → the toolchain name.
pub fn toolchains(lines: &[String]) -> Vec<Candidate> {
    lines
        .iter()
        .filter_map(|line| line.split_whitespace().next())
        .map(Candidate::new)
        .collect()
}

/// Components or targets without `(installed)`.
fn not_installed(lines: &[String]) -> Vec<Candidate> {
    lines
        .iter()
        .filter(|line| !line.contains("(installed)"))
        .filter_map(|line| line.split_whitespace().next())
        .map(Candidate::new)
        .collect()
}

fn installed_marked(lines: &[String]) -> Vec<Candidate> {
    lines
        .iter()
        .filter_map(|line| line.split_whitespace().next())
        .map(Candidate::new)
        .collect()
}

pub struct Terraform;

const TERRAFORM_COMMANDS: &[(&str, &str)] = &[
    ("apply", "Create or update infrastructure"),
    ("console", "Try expressions"),
    ("destroy", "Destroy the infrastructure"),
    ("fmt", "Format the configuration"),
    ("import", "Bring existing resources under management"),
    ("init", "Prepare the working directory"),
    ("output", "Show output values"),
    ("plan", "Show the changes apply would make"),
    ("providers", "Show the providers used"),
    ("refresh", "Update the state from real resources"),
    ("show", "Show the state or a plan"),
    ("state", "Change the state"),
    ("taint", "Mark a resource to be replaced"),
    ("validate", "Check the configuration"),
    ("workspace", "Manage workspaces"),
];

impl Completer for Terraform {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let words: Vec<&str> = ctx
            .words
            .iter()
            .take(ctx.current)
            .skip(1)
            .map(String::as_str)
            .filter(|word| !word.starts_with('-'))
            .collect();
        let found = match words.as_slice() {
            [] => described(TERRAFORM_COMMANDS),
            ["workspace"] => names(&["delete", "list", "new", "select", "show"]),
            ["workspace", "select" | "delete"] => {
                workspaces(&lines_of("terraform", &["workspace", "list"], ctx.cwd))
            }
            ["state"] => names(&["list", "mv", "pull", "push", "rm", "show"]),
            ["state", "show" | "rm" | "mv"] | ["taint" | "untaint"] => {
                names_of(&lines_of("terraform", &["state", "list"], ctx.cwd))
            }
            _ => Vec::new(),
        };
        Ok(found)
    }
}

/// `* default` / `  staging` → workspace names.
pub fn workspaces(lines: &[String]) -> Vec<Candidate> {
    lines
        .iter()
        .map(|line| line.trim_start_matches('*').trim())
        .filter(|name| !name.is_empty())
        .map(Candidate::new)
        .collect()
}

fn names_of(lines: &[String]) -> Vec<Candidate> {
    lines
        .iter()
        .map(|line| Candidate::new(line.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(found: &[Candidate]) -> Vec<&str> {
        found.iter().map(|c| c.value.as_str()).collect()
    }

    #[test]
    fn cobra_lines_until_the_directive() {
        let lines: Vec<String> = [
            "pr\tManage pull requests",
            "repo",
            ":4",
            "Completion ended with directive",
        ]
        .map(str::to_owned)
        .to_vec();
        let found = cobra_candidates(&lines);
        assert_eq!(values(&found), ["pr", "repo"]);
        assert_eq!(
            found[0].description.as_deref(),
            Some("Manage pull requests")
        );
    }

    #[test]
    fn toolchains_workspaces_and_packages() {
        let lines = [
            "stable-x86_64-unknown-linux-gnu (default)".to_owned(),
            "nightly-x86_64-unknown-linux-gnu".to_owned(),
        ];
        assert_eq!(
            values(&toolchains(&lines)),
            [
                "stable-x86_64-unknown-linux-gnu",
                "nightly-x86_64-unknown-linux-gnu"
            ]
        );
        let lines = ["* default".to_owned(), "  staging".to_owned()];
        assert_eq!(values(&workspaces(&lines)), ["default", "staging"]);
        let names = [
            "vim".to_owned(),
            "git".to_owned(),
            "vim-tiny".to_owned(),
            "vim".to_owned(),
        ];
        assert_eq!(values(&packages(names.to_vec(), "vi")), ["vim", "vim-tiny"]);
    }
}
