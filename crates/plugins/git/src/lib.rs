//! Git aliases, plus the helper functions they call
//! (`git_current_branch`, `git_main_branch`, `git_develop_branch`) as
//! native commands that read the repository in-process, and two of their
//! own: `gcob NAME` (a new branch from the up-to-date main branch) and
//! `gprune` (deletes the local branches already merged into it).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod aliases;
mod bisect;
mod blame;
mod conflicts;
mod picker;
mod staging;
mod worktree;

use std::path::Path;

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

pub use aliases::ALIASES;

pub struct Git;

impl Plugin for Git {
    fn name(&self) -> &'static str {
        "git"
    }

    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        for (name, value) in ALIASES {
            registry.alias(name, value);
        }
        registry.command("git_current_branch", BranchCommand(current_branch));
        registry.command("git_main_branch", BranchCommand(main_branch));
        registry.command("git_develop_branch", BranchCommand(develop_branch));
        registry.command("gcob", NewBranch);
        registry.command("gprune", Prune);
        registry.command("gsw", picker::Switch);
        registry.completer("gsw", picker::SwitchCompleter);
        registry.command("glog", picker::Log);
        registry.command("gstash", picker::Stash);
        registry.command("gadd", staging::Add);
        registry.command("grestore", staging::Restore);
        registry.command("gfixup", staging::Fixup);
        registry.command("gconf", conflicts::Conflicts);
        registry.command("gwt", worktree::Worktrees);
        registry.command("gbisect", bisect::Bisect);
        registry.command("gblame", blame::Blame);
        Ok(())
    }
}

/// `None` = not a repository (prints nothing, status 1). `Some((name, ok))`
/// prints `name`; `ok = false` marks a fallback guess, status 1.
type Lookup = fn(&gix::Repository) -> Option<(String, bool)>;

struct BranchCommand(Lookup);

impl Command for BranchCommand {
    fn run(
        &self,
        _: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let Some((name, found)) = lookup(shell.cwd(), self.0) else {
            return Ok(1);
        };
        writeln!(io.stdout, "{name}").map_err(|e| PluginError::new("IO_ERROR", e.to_string()))?;
        Ok(if found { 0 } else { 1 })
    }
}

fn lookup(dir: &Path, find: Lookup) -> Option<(String, bool)> {
    let repo = gix::discover(dir).ok()?;
    find(&repo)
}

fn has_ref(repo: &gix::Repository, name: &str) -> bool {
    repo.try_find_reference(name).ok().flatten().is_some()
}

fn current_branch(repo: &gix::Repository) -> Option<(String, bool)> {
    let name = repo.head_name().ok()??;
    Some((name.shorten().to_string(), true))
}

/// First of the usual default-branch names that exists locally or on
/// origin/upstream, then the remote HEAD, then `master`.
fn main_branch(repo: &gix::Repository) -> Option<(String, bool)> {
    const NAMES: [&str; 6] = ["main", "trunk", "mainline", "default", "stable", "master"];
    for prefix in ["refs/heads", "refs/remotes/origin", "refs/remotes/upstream"] {
        if let Some(name) = NAMES
            .iter()
            .find(|n| has_ref(repo, &format!("{prefix}/{n}")))
        {
            return Some(((*name).to_owned(), true));
        }
    }
    for remote in ["origin", "upstream"] {
        let head = repo
            .try_find_reference(format!("refs/remotes/{remote}/HEAD").as_str())
            .ok()
            .flatten();
        let target = head.and_then(|r| r.target().try_name().map(|n| n.shorten().to_string()));
        if let Some(branch) = target
            .as_deref()
            .and_then(|t| t.strip_prefix(&format!("{remote}/")))
        {
            return Some((branch.to_owned(), true));
        }
    }
    Some(("master".to_owned(), false))
}

fn develop_branch(repo: &gix::Repository) -> Option<(String, bool)> {
    const NAMES: [&str; 4] = ["dev", "devel", "develop", "development"];
    let found = NAMES
        .iter()
        .find(|n| has_ref(repo, &format!("refs/heads/{n}")));
    Some(match found {
        Some(name) => ((*name).to_owned(), true),
        None => ("develop".to_owned(), false),
    })
}

fn io_error(error: std::io::Error) -> PluginError {
    PluginError::new("IO_ERROR", error.to_string())
}

/// `'text'` for the shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `gcob NAME`: fetches the main branch from `origin` and starts `NAME`
/// from it; without a remote (or offline), from the local main branch.
struct NewBranch;

impl Command for NewBranch {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let Some(name) = args.get(1) else {
            writeln!(io.stderr, "usage: gcob NAME").map_err(io_error)?;
            return Ok(2);
        };
        let Some((main, _)) = lookup(shell.cwd(), main_branch) else {
            writeln!(io.stderr, "gcob: not in a git repository").map_err(io_error)?;
            return Ok(1);
        };
        let has_origin = gix::discover(shell.cwd())
            .ok()
            .is_some_and(|repo| repo.find_remote("origin").is_ok());
        let fetched =
            has_origin && shell.run(&format!("git fetch --quiet origin {}", quote(&main))) == 0;
        let start = match fetched {
            true => format!("origin/{main}"),
            false => main,
        };
        // `--no-track`: the new branch must not push to the main one.
        Ok(shell.run(&format!(
            "git switch --no-track --create {} {}",
            quote(name),
            quote(&start)
        )))
    }
}

/// Branches that are never pruned, besides the current one.
const KEPT: [&str; 5] = ["main", "master", "develop", "dev", "trunk"];

/// The merged branches from `git branch --merged` output that may go.
pub fn prunable(listing: &str, main: &str) -> Vec<String> {
    listing
        .lines()
        // `* current` and `+ checked out in another worktree` stay.
        .filter(|line| !line.starts_with('*') && !line.starts_with('+'))
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != main && !KEPT.contains(name))
        .map(str::to_owned)
        .collect()
}

/// `gprune [-y]`: deletes the local branches merged into the main branch,
/// after listing them and asking (`-y` does not ask).
struct Prune;

impl Command for Prune {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let Some((main, _)) = lookup(shell.cwd(), main_branch) else {
            writeln!(io.stderr, "gprune: not in a git repository").map_err(io_error)?;
            return Ok(1);
        };
        let out = std::process::Command::new("git")
            .args(["branch", "--merged", &main])
            .current_dir(shell.cwd())
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(io_error)?;
        if !out.status.success() {
            io.stderr.write_all(&out.stderr).map_err(io_error)?;
            return Ok(1);
        }
        let names = prunable(&String::from_utf8_lossy(&out.stdout), &main);
        if names.is_empty() {
            writeln!(io.stdout, "gprune: no branches merged into {main}").map_err(io_error)?;
            return Ok(0);
        }
        writeln!(io.stdout, "merged into {main}:").map_err(io_error)?;
        for name in &names {
            writeln!(io.stdout, "  {name}").map_err(io_error)?;
        }
        let sure = args.iter().any(|arg| arg == "-y");
        if !sure {
            write!(io.stdout, "Delete these {} branches? [y/N] ", names.len()).map_err(io_error)?;
            io.stdout.flush().map_err(io_error)?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer).map_err(io_error)?;
            if !matches!(
                answer.trim().to_lowercase().as_str(),
                "y" | "yes" | "s" | "sim"
            ) {
                return Ok(1);
            }
        }
        let list: Vec<String> = names.iter().map(|name| quote(name)).collect();
        // `-d` refuses a branch that is not merged, so nothing is lost.
        Ok(shell.run(&format!("git branch -d {}", list.join(" "))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_with(branches: &[&str]) -> hzksh_testdir::TempDir {
        let dir = hzksh_testdir::TempDir::at(std::env::temp_dir().join(format!(
            "hzksh-git-plugin-{}-{}",
            std::process::id(),
            branches.join("-")
        )));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        git(&["init", "-q", "-b", "feature"]);
        git(&["commit", "-q", "--allow-empty", "-m", "x"]);
        for branch in branches {
            git(&["branch", branch]);
        }
        dir
    }

    #[test]
    fn prunes_merged_branches_but_not_main_or_the_current_one() {
        let listing = "  feat/a\n* feat/current\n  main\n  develop\n+ in-worktree\n  fix/b\n";
        assert_eq!(prunable(listing, "main"), ["feat/a", "fix/b"]);
        assert_eq!(prunable("  trunk\n  x\n", "trunk"), ["x"]);
    }

    #[test]
    fn finds_main_and_develop_branches() {
        let dir = repo_with(&["trunk", "devel"]);
        assert_eq!(lookup(&dir, current_branch), Some(("feature".into(), true)));
        assert_eq!(lookup(&dir, main_branch), Some(("trunk".into(), true)));
        assert_eq!(lookup(&dir, develop_branch), Some(("devel".into(), true)));
        std::fs::remove_dir_all(dir).unwrap();

        let bare = repo_with(&[]);
        assert_eq!(lookup(&bare, main_branch), Some(("master".into(), false)));
        assert_eq!(
            lookup(&bare, develop_branch),
            Some(("develop".into(), false))
        );
        std::fs::remove_dir_all(bare).unwrap();

        assert_eq!(lookup(Path::new("/"), main_branch), None);
    }

    #[test]
    fn alias_names_are_unique() {
        let mut names: Vec<&str> = ALIASES.iter().map(|(n, _)| *n).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total);
        assert!(total > 150);
    }
}
