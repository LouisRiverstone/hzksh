//! git: subcommands with descriptions, branches/tags/remotes where they
//! go (read with gix, no process), paths otherwise.

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

const SUBCOMMANDS: &[(&str, &str)] = &[
    ("add", "Add file contents to the index"),
    ("bisect", "Find the commit that introduced a bug"),
    ("blame", "Show who changed each line of a file"),
    ("branch", "List, create, or delete branches"),
    ("checkout", "Switch branches or restore files"),
    ("cherry-pick", "Apply the changes of existing commits"),
    ("clean", "Remove untracked files"),
    ("clone", "Clone a repository into a new directory"),
    ("commit", "Record changes to the repository"),
    ("config", "Get and set options"),
    ("diff", "Show changes between commits and the working tree"),
    ("fetch", "Download objects and refs from a remote"),
    ("grep", "Print lines matching a pattern"),
    ("init", "Create an empty repository"),
    ("log", "Show commit logs"),
    ("merge", "Join two or more histories"),
    ("mv", "Move or rename a file"),
    ("pull", "Fetch and integrate with another branch"),
    ("push", "Update remote refs"),
    ("rebase", "Reapply commits on top of another base"),
    ("reflog", "Manage reflog information"),
    ("remote", "Manage tracked repositories"),
    ("reset", "Reset HEAD to a state"),
    ("restore", "Restore working tree files"),
    ("revert", "Revert existing commits"),
    ("rm", "Remove files from the working tree and index"),
    ("show", "Show objects"),
    ("stash", "Stash away changes"),
    ("status", "Show the working tree status"),
    ("submodule", "Manage submodules"),
    ("switch", "Switch branches"),
    ("tag", "Create, list, delete or verify tags"),
    ("worktree", "Manage multiple working trees"),
];

const STASH: &[(&str, &str)] = &[
    ("apply", "Apply a stash"),
    ("clear", "Remove all stashes"),
    ("drop", "Remove a stash"),
    ("list", "List stashes"),
    ("pop", "Apply and remove a stash"),
    ("push", "Save local changes"),
    ("show", "Show the changes in a stash"),
];

const REMOTE: &[(&str, &str)] = &[
    ("add", "Add a remote"),
    ("remove", "Remove a remote"),
    ("rename", "Rename a remote"),
    ("set-url", "Change a remote's URL"),
    ("show", "Show information about a remote"),
    ("-v", "List remotes with URLs"),
];

/// Commands whose arguments are revisions rather than paths.
const TAKES_REFS: [&str; 11] = [
    "checkout",
    "switch",
    "merge",
    "rebase",
    "branch",
    "cherry-pick",
    "log",
    "diff",
    "reset",
    "show",
    "revert",
];

#[derive(Default)]
pub struct Refs {
    pub branches: Vec<String>,
    pub remote_branches: Vec<String>,
    pub tags: Vec<String>,
    pub remotes: Vec<String>,
}

pub fn refs(dir: &std::path::Path) -> Option<Refs> {
    let repo = gix::discover(dir).ok()?;
    let references = repo.references().ok()?;
    let mut found = Refs::default();
    for reference in references.all().ok()?.flatten() {
        let name = reference.name();
        let full = name.as_bstr().to_string();
        let short = name.shorten().to_string();
        match full {
            f if f.starts_with("refs/heads/") => found.branches.push(short),
            f if f.starts_with("refs/remotes/") && !f.ends_with("/HEAD") => {
                found.remote_branches.push(short);
            }
            f if f.starts_with("refs/tags/") => found.tags.push(short),
            _ => {}
        }
    }
    found.remotes = repo
        .remote_names()
        .iter()
        .map(ToString::to_string)
        .collect();
    Some(found)
}

pub struct Git;

impl Completer for Git {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current <= 1 {
            return Ok(super::described(SUBCOMMANDS));
        }
        let sub = ctx.words[1].as_str();
        if ctx.current_word().starts_with('-') {
            return Ok(Vec::new());
        }
        match sub {
            "stash" if ctx.current == 2 => return Ok(super::described(STASH)),
            "remote" if ctx.current == 2 => return Ok(super::described(REMOTE)),
            _ => {}
        }
        let after_dashdash = ctx.words[..ctx.current].iter().any(|w| w == "--");
        let Some(refs) = refs(ctx.cwd) else {
            return Ok(Vec::new());
        };
        let mark = |list: Vec<String>, kind: &str| -> Vec<Candidate> {
            use hzksh_api::icons::{KIND_BRANCH, KIND_REMOTE, KIND_TAG};
            let icon = match kind {
                "tag" => KIND_TAG,
                "remote" => KIND_REMOTE,
                _ => KIND_BRANCH,
            };
            list.into_iter()
                .map(|r| Candidate::described(r, kind).icon(icon))
                .collect()
        };
        match sub {
            "push" | "pull" | "fetch" if ctx.current == 2 => Ok(mark(refs.remotes, "remote")),
            "push" | "pull" | "fetch" => Ok(mark(refs.branches, "branch")),
            "tag" => Ok(mark(refs.tags, "tag")),
            s if TAKES_REFS.contains(&s) && !after_dashdash => {
                let mut all = mark(refs.branches, "branch");
                all.extend(mark(refs.remote_branches, "remote branch"));
                all.extend(mark(refs.tags, "tag"));
                Ok(all)
            }
            _ => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_words(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn subcommands_then_refs() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-gitcomp-{}", std::process::id())),
        );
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
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "x"]);
        git(&["branch", "feature"]);
        git(&["tag", "v1"]);

        let complete = |words: &[&str]| -> Vec<String> {
            let words = ctx_words(words);
            let ctx = CompletionCtx {
                words: &words,
                current: words.len() - 1,
                cwd: &dir,
            };
            Git.complete(&ctx)
                .unwrap()
                .into_iter()
                .map(|c| c.value)
                .collect()
        };
        assert!(complete(&["git", "ch"]).contains(&"checkout".to_owned()));
        assert_eq!(
            complete(&["git", "checkout", ""]),
            ["feature", "main", "v1"]
        );
        assert_eq!(complete(&["git", "add", ""]), Vec::<String>::new(), "paths");
        assert_eq!(
            complete(&["git", "checkout", "--", ""]),
            Vec::<String>::new()
        );
        assert!(complete(&["git", "stash", ""]).contains(&"pop".to_owned()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
