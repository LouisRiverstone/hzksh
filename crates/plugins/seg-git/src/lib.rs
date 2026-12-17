//! `git` prompt segment: branch, ahead/behind, stash, conflicts, staged,
//! unstaged and untracked counts, read in-process with gix.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use gix::status::index_worktree::Item as WorktreeItem;
use gix::status::plumbing::index_as_worktree::EntryStatus;
use hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};

const GIT_STATUS_FAILED: &str = "GIT_STATUS_FAILED";

pub struct GitStatus;

impl Plugin for GitStatus {
    fn name(&self) -> &'static str {
        "git-status"
    }

    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let color = |key: &str, default: i64| u8::try_from(config.int(key, default)).unwrap_or(0);
        registry.segment(GitSegment {
            clean: color("clean", 76),
            dirty: color("dirty", 178),
            conflict: color("conflict", 196),
        });
        Ok(())
    }
}

struct GitSegment {
    clean: u8,
    dirty: u8,
    conflict: u8,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub branch: String,
    pub ahead: usize,
    pub behind: usize,
    pub stash: usize,
    pub conflicts: usize,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    /// Rebase, merge, cherry-pick... in progress.
    pub action: Option<String>,
}

fn failed(error: impl std::fmt::Display) -> PluginError {
    PluginError::new(GIT_STATUS_FAILED, error.to_string())
}

fn branch_name(repo: &gix::Repository) -> Result<String, PluginError> {
    if let Some(name) = repo.head_name().map_err(failed)? {
        return Ok(name.shorten().to_string());
    }
    let id = repo.head_id().map_err(failed)?;
    Ok(format!("@{}", id.shorten_or_id()))
}

/// Commits on HEAD not on its upstream, and the reverse.
fn ahead_behind(repo: &gix::Repository) -> Option<(usize, usize)> {
    let head_name = repo.head_name().ok()??;
    let upstream = repo
        .branch_remote_tracking_ref_name(head_name.as_ref(), gix::remote::Direction::Fetch)?
        .ok()?;
    let upstream_id = repo
        .find_reference(upstream.as_ref())
        .ok()?
        .into_fully_peeled_id()
        .ok()?
        .detach();
    let head_id = repo.head_id().ok()?.detach();
    let count = |repo: &gix::Repository, tip: gix::ObjectId, hidden: gix::ObjectId| {
        repo.rev_walk([tip])
            .with_hidden([hidden])
            .all()
            .map(Iterator::count)
            .ok()
    };
    // Both directions at once: each walk parses commits on its own.
    let other = repo.clone();
    std::thread::scope(|scope| {
        let behind = scope.spawn(move || count(&other, upstream_id, head_id));
        let ahead = count(repo, head_id, upstream_id);
        Some((ahead?, behind.join().ok()??))
    })
}

fn stash_count(git_dir: &Path) -> usize {
    std::fs::read_to_string(git_dir.join("logs/refs/stash"))
        .map(|log| log.lines().count())
        .unwrap_or(0)
}

fn action(repo: &gix::Repository) -> Option<String> {
    use gix::state::InProgress;
    let name = match repo.state()? {
        InProgress::Rebase | InProgress::RebaseInteractive => "rebase",
        InProgress::Merge => "merge",
        InProgress::CherryPick | InProgress::CherryPickSequence => "cherry-pick",
        InProgress::Revert | InProgress::RevertSequence => "revert",
        InProgress::Bisect => "bisect",
        InProgress::ApplyMailbox | InProgress::ApplyMailboxRebase => "am",
    };
    Some(name.to_owned())
}

pub fn summarize(dir: &Path) -> Result<Summary, PluginError> {
    let repo = gix::discover(dir).map_err(failed)?;
    let mut summary = Summary {
        branch: branch_name(&repo)?,
        stash: stash_count(repo.git_dir()),
        action: action(&repo),
        ..Summary::default()
    };
    // Counting ahead/behind walks history (~3ms per side without a
    // commit-graph); it runs while the worktree is scanned.
    let walker = repo.clone();
    let counted = std::thread::scope(|scope| {
        let ahead_behind = scope.spawn(move || ahead_behind(&walker));
        let scanned = count_changes(&repo, &mut summary);
        (ahead_behind.join().ok().flatten(), scanned)
    });
    if let (Some((ahead, behind)), _) = counted {
        summary.ahead = ahead;
        summary.behind = behind;
    }
    counted.1.map(|()| summary)
}

/// Staged, unstaged, untracked and conflicted entries.
fn count_changes(repo: &gix::Repository, summary: &mut Summary) -> Result<(), PluginError> {
    let Some(_) = repo.workdir() else {
        return Ok(());
    };
    // Index entries above which the status scan is spread over threads:
    // below it, starting the threads costs more than the scan (5ms vs 1ms
    // on a 100-file repo).
    const PARALLEL_FROM: usize = 5_000;
    let index = repo.index_or_empty().map_err(failed)?;
    let threads = match index.entries().len() < PARALLEL_FROM {
        true => Some(1),
        false => None,
    };
    let changes = repo
        .status(gix::progress::Discard)
        .map_err(failed)?
        .index(gix::worktree::IndexPersistedOrInMemory::Persisted(index))
        .index_worktree_rewrites(None)
        .index_worktree_options_mut(|options| options.thread_limit = threads)
        .untracked_files(gix::status::UntrackedFiles::Files)
        .into_iter(None)
        .map_err(failed)?;
    for change in changes.flatten() {
        match change {
            gix::status::Item::TreeIndex(_) => summary.staged += 1,
            gix::status::Item::IndexWorktree(WorktreeItem::DirectoryContents { .. }) => {
                summary.untracked += 1;
            }
            gix::status::Item::IndexWorktree(WorktreeItem::Modification {
                status: EntryStatus::Conflict { .. },
                ..
            }) => summary.conflicts += 1,
            gix::status::Item::IndexWorktree(_) => summary.unstaged += 1,
        }
    }
    Ok(())
}

/// Text in lean style: `main ⇣1⇡2 *1 ~1 +1 !2 ?3`, with the marks as
/// named icons (the shell draws them as the user's icon mode allows).
pub fn describe(summary: &Summary) -> String {
    use hzksh_api::icons::{
        GIT_AHEAD, GIT_BEHIND, GIT_CONFLICT, GIT_MODIFIED, GIT_STAGED, GIT_STASH, GIT_UNTRACKED,
    };
    let mut text = summary.branch.clone();
    let mut push = |count: usize, marker: &str, glue: &str| {
        if count > 0 {
            text.push_str(&format!("{glue}{marker}{count}"));
        }
    };
    push(summary.behind, GIT_BEHIND, " ");
    push(
        summary.ahead,
        GIT_AHEAD,
        if summary.behind > 0 { "" } else { " " },
    );
    push(summary.stash, GIT_STASH, " ");
    push(summary.conflicts, GIT_CONFLICT, " ");
    push(summary.staged, GIT_STAGED, " ");
    push(summary.unstaged, GIT_MODIFIED, " ");
    push(summary.untracked, GIT_UNTRACKED, " ");
    if let Some(action) = &summary.action {
        text.push(' ');
        text.push_str(action);
    }
    text
}

impl Segment for GitSegment {
    fn name(&self) -> &'static str {
        "git"
    }
    fn side(&self) -> Side {
        Side::Left
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.find_up(".git").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(cwd) = ctx.dir.cwd() else {
            return Ok(None);
        };
        let summary = summarize(cwd)?;
        let color = match (summary.conflicts, summary.staged + summary.unstaged) {
            (1.., _) => self.conflict,
            (0, 1..) => self.dirty,
            _ => self.clean,
        };
        let color = if summary.action.is_some() {
            self.conflict
        } else {
            color
        };
        Ok(Some(
            SegmentOut::new(describe(&summary), color).icon(hzksh_api::icons::GIT_BRANCH),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_in_lean_style() {
        let summary = Summary {
            branch: "main".into(),
            ahead: 2,
            behind: 1,
            stash: 1,
            staged: 1,
            unstaged: 2,
            untracked: 3,
            ..Summary::default()
        };
        assert_eq!(
            describe(&summary),
            "main \u{f433}1\u{f431}2 \u{f51e}1 \u{f457}1 \u{f459}2 \u{f420}3"
        );
        let ahead_only = Summary {
            branch: "dev".into(),
            ahead: 4,
            ..Summary::default()
        };
        assert_eq!(describe(&ahead_only), "dev \u{f431}4");
    }

    #[test]
    fn reads_a_real_repository() {
        let dir = std::env::temp_dir().join(format!("hzksh-git-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(status.status.success(), "{status:?}");
        };
        git(&["init", "-q", "-b", "trunk"]);
        std::fs::write(dir.join("a"), "1").unwrap();
        git(&["add", "a"]);
        git(&["commit", "-qm", "one"]);
        std::fs::write(dir.join("a"), "2").unwrap();
        std::fs::write(dir.join("b"), "new").unwrap();
        std::fs::write(dir.join("c"), "staged").unwrap();
        git(&["add", "c"]);

        let summary = summarize(&dir).unwrap();
        assert_eq!(summary.branch, "trunk");
        assert_eq!(
            (summary.staged, summary.unstaged, summary.untracked),
            (1, 1, 1)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
