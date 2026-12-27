//! `gwt` with no arguments: the worktrees of the repository in a picker,
//! each with its branch, whether it has changes and its last commit.
//! Enter goes into one, Alt+N makes one from a branch in a folder beside
//! the repository, Del removes one after asking (never one with changes).
//! With arguments it runs `git worktree`, as the alias did.

use std::path::{Path, PathBuf};

use hzksh_api::{Command, Io, Pick, PickAction, PickActionKey, PickItem, PluginError, Shell};

use crate::quote;
use crate::staging::{git, io_error};

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Worktree {
    pub path: String,
    /// `None` when detached (or bare).
    pub branch: Option<String>,
    pub head: String,
    pub bare: bool,
}

/// The entries of `git worktree list --porcelain`, the main one first.
pub fn worktrees(porcelain: &str) -> Vec<Worktree> {
    let mut found: Vec<Worktree> = Vec::new();
    for line in porcelain.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            found.push(Worktree {
                path: path.to_owned(),
                ..Worktree::default()
            });
            continue;
        }
        let Some(last) = found.last_mut() else {
            continue;
        };
        if let Some(head) = line.strip_prefix("HEAD ") {
            last.head = head.to_owned();
        }
        if let Some(branch) = line.strip_prefix("branch ") {
            let short = branch.strip_prefix("refs/heads/").unwrap_or(branch);
            last.branch = Some(short.to_owned());
        }
        if line == "bare" {
            last.bare = true;
        }
    }
    found
}

/// The folder a new worktree of `branch` goes in: beside the main one,
/// named after both (`repo-feat-x` for `feat/x`).
pub fn sibling_dir(main: &Path, branch: &str) -> Option<PathBuf> {
    let name = main.file_name()?.to_string_lossy();
    let branch = branch.replace(['/', '\\'], "-");
    Some(main.parent()?.join(format!("{name}-{branch}")))
}

/// Whether the worktree in `path` has changes not committed (untracked
/// files count); `None` when git cannot tell.
fn dirty(path: &Path) -> Option<bool> {
    git(path, &["status", "--porcelain"]).map(|out| !out.trim().is_empty())
}

fn listing(cwd: &Path) -> Option<Vec<Worktree>> {
    git(cwd, &["worktree", "list", "--porcelain"]).map(|out| worktrees(&out))
}

/// `branch · changes · 2 days ago · subject`.
fn detail(tree: &Worktree) -> String {
    let path = Path::new(&tree.path);
    let branch = match (&tree.branch, tree.bare) {
        (_, true) => hzksh_api::ui::tr("bare"),
        (Some(branch), _) => branch.clone(),
        (None, _) => format!("@{}", tree.head.get(..7).unwrap_or(&tree.head)),
    };
    let state = match dirty(path) {
        Some(true) => hzksh_api::ui::tr("changes"),
        Some(false) => hzksh_api::ui::tr("clean"),
        None => hzksh_api::ui::tr("missing"),
    };
    let last = git(path, &["log", "-1", "--format=%cr · %s"]).unwrap_or_default();
    let last = last.trim_end();
    match last.is_empty() {
        true => format!("{branch} · {state}"),
        false => format!("{branch} · {state} · {last}"),
    }
}

/// Its status and last commits, beside the list.
fn preview(path: &str) -> Vec<String> {
    let path = Path::new(path);
    let mut lines: Vec<String> = git(path, &["status", "--short", "--branch"])
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    lines.push(String::new());
    let log = git(path, &["log", "-n", "20", "--format=%h %s"]).unwrap_or_default();
    lines.extend(log.lines().map(str::to_owned));
    lines
}

fn say(io: &mut Io<'_>, text: &str) -> Result<(), PluginError> {
    writeln!(io.stdout, "{}", hzksh_api::ui::tr(text)).map_err(io_error)
}

fn complain(io: &mut Io<'_>, text: &str) -> Result<i32, PluginError> {
    writeln!(io.stderr, "{}", hzksh_api::ui::tr(text)).map_err(io_error)?;
    Ok(1)
}

/// `confirm` asks (no away from a terminal, or on Ctrl+C).
fn confirm(shell: &mut dyn Shell, question: &str) -> bool {
    let question = hzksh_api::ui::tr(question);
    shell.run(&format!("confirm {}", quote(&question))) == 0
}

pub struct Worktrees;

impl Command for Worktrees {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 {
            return crate::picker::passthrough(shell, io, &["worktree"], &args[1..]);
        }
        let cwd = shell.cwd().to_owned();
        let Some(trees) = listing(&cwd) else {
            return complain(io, "gwt: not in a git repository");
        };
        if !crate::staging::interactive(io) {
            for tree in &trees {
                writeln!(io.stdout, "{}\t{}", tree.path, detail(tree)).map_err(io_error)?;
            }
            return Ok(0);
        }
        let actions = [
            PickAction::new(PickActionKey::Alt('n'), hzksh_api::ui::tr("new")),
            PickAction::new(PickActionKey::Delete, hzksh_api::ui::tr("remove")),
        ];
        loop {
            let Some(trees) = listing(shell.cwd()) else {
                return Ok(1);
            };
            let pick = Pick {
                title: "worktree".to_owned(),
                items: trees
                    .iter()
                    .map(|tree| PickItem {
                        value: tree.path.clone(),
                        detail: detail(tree),
                        tags: 0,
                    })
                    .collect(),
                ..Pick::default()
            };
            let Some(picked) = shell.pick_with_actions(pick, Some(&preview), &actions) else {
                return Ok(1);
            };
            let chosen = picked.values.into_iter().next();
            match picked.action {
                None => {
                    let Some(path) = chosen else {
                        return Ok(1);
                    };
                    shell.chdir(Path::new(&path))?;
                    return Ok(0);
                }
                Some(0) => return create(io, shell, &trees),
                Some(_) => {
                    let Some(path) = chosen else {
                        continue;
                    };
                    remove(io, shell, &trees, &path)?;
                }
            }
        }
    }
}

/// Alt+N: a branch not checked out yet, in a new folder beside the main
/// worktree; the shell goes into it.
fn create(io: &mut Io<'_>, shell: &mut dyn Shell, trees: &[Worktree]) -> Result<i32, PluginError> {
    let Some(main) = trees.first().map(|tree| PathBuf::from(&tree.path)) else {
        return Ok(1);
    };
    let listing = git(
        shell.cwd(),
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "refs/heads",
            "--format=%(refname:short)%09%(committerdate:relative)%09%(subject)",
        ],
    )
    .unwrap_or_default();
    let items: Vec<PickItem> = crate::picker::branches(&listing)
        .into_iter()
        .filter(|(name, _)| {
            !trees
                .iter()
                .any(|tree| tree.branch.as_deref() == Some(name))
        })
        .map(|(value, detail)| PickItem {
            value,
            detail,
            tags: 0,
        })
        .collect();
    if items.is_empty() {
        return complain(io, "gwt: every branch is already in a worktree");
    }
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
    let Some(dir) = sibling_dir(&main, &branch) else {
        return Ok(1);
    };
    let shown = dir.to_string_lossy().into_owned();
    if dir.exists() {
        return complain(io, &format!("gwt: {shown} already exists"));
    }
    let status = shell.run(&format!(
        "git worktree add {} {}",
        quote(&shown),
        quote(&branch)
    ));
    if status != 0 {
        return Ok(status);
    }
    shell.chdir(&dir)?;
    Ok(0)
}

/// Del: removes the worktree after asking; never the main one nor one
/// with changes not committed.
fn remove(
    io: &mut Io<'_>,
    shell: &mut dyn Shell,
    trees: &[Worktree],
    path: &str,
) -> Result<(), PluginError> {
    if trees.first().is_some_and(|tree| tree.path == path) {
        say(io, "gwt: the main worktree stays")?;
        return Ok(());
    }
    if dirty(Path::new(path)) == Some(true) {
        say(
            io,
            &format!("gwt: {path} has changes not committed; it stays"),
        )?;
        return Ok(());
    }
    if !confirm(shell, &format!("remove the worktree {path}?")) {
        return Ok(());
    }
    // Out of it first: a folder that is gone is no place to stay in.
    if shell.cwd().starts_with(path)
        && let Some(main) = trees.first()
    {
        shell.chdir(Path::new(&main.path))?;
    }
    shell.run(&format!("git worktree remove {}", quote(path)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "worktree /r/app\nHEAD 1111111111\nbranch refs/heads/main\n\nworktree /r/app-feat-x\nHEAD 2222222222\nbranch refs/heads/feat/x\n\nworktree /r/app-old\nHEAD 3333333333\ndetached\nprunable gitdir file points to non-existent location\n\n";

    #[test]
    fn the_porcelain_listing_becomes_worktrees() {
        let found = worktrees(LIST);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].path, "/r/app");
        assert_eq!(found[1].branch.as_deref(), Some("feat/x"));
        assert_eq!(found[2].branch, None);
        assert_eq!(found[2].head, "3333333333");
        assert!(worktrees("worktree /b\nbare\n")[0].bare);
        assert!(worktrees("").is_empty());
    }

    #[test]
    fn a_new_worktree_goes_beside_the_main_one() {
        assert_eq!(
            sibling_dir(Path::new("/r/app"), "feat/x"),
            Some(PathBuf::from("/r/app-feat-x"))
        );
        assert_eq!(sibling_dir(Path::new("/"), "x"), None);
    }

    #[test]
    fn a_real_repository_lists_its_worktrees_and_their_changes() {
        let base = hzksh_testdir::TempDir::new("gwt");
        let repo = base.join("app");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("f"), "1").unwrap();
        run(&["add", "f"]);
        run(&["commit", "-qm", "first"]);
        run(&["branch", "feat/x"]);
        let dir = sibling_dir(&repo, "feat/x").unwrap();
        run(&["worktree", "add", "-q", dir.to_str().unwrap(), "feat/x"]);
        let trees = listing(&dir).unwrap();
        assert_eq!(trees.len(), 2);
        assert_eq!(trees[1].branch.as_deref(), Some("feat/x"));
        let shown = detail(&trees[1]);
        assert!(shown.starts_with("feat/x · clean · "), "{shown}");
        assert!(shown.ends_with("first"), "{shown}");
        std::fs::write(dir.join("new"), "x").unwrap();
        assert_eq!(dirty(&dir), Some(true));
        assert!(detail(&trees[1]).contains(" · changes · "));
        assert!(
            preview(dir.to_str().unwrap())
                .iter()
                .any(|line| line.ends_with("first"))
        );
    }
}
