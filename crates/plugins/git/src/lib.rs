//! oh-my-zsh's git plugin: its aliases, plus the helper functions they call
//! (`git_current_branch`, `git_main_branch`, `git_develop_branch`) as
//! native commands that read the repository in-process.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod aliases;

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
        Ok(())
    }
}

/// `None` = not a repository (prints nothing, status 1). `Some((name, ok))`
/// prints `name`; `ok = false` marks a fallback guess, status 1 as in omz.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_with(branches: &[&str]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hzksh-git-plugin-{}-{}",
            std::process::id(),
            branches.join("-")
        ));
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
