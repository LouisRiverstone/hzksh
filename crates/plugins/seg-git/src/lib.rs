//! `git` prompt segment: branch, ahead/behind, stash, conflicts, staged,
//! unstaged and untracked counts, read in-process with gix.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use gix::status::index_worktree::Item as WorktreeItem;
use gix::status::plumbing::index_as_worktree::EntryStatus;
use hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};

/// Gray, for a repository too big to look into.
const UNKNOWN: u8 = 244;
const GIT_STATUS_FAILED: &str = "GIT_STATUS_FAILED";

pub struct GitStatus;

impl Plugin for GitStatus {
    fn name(&self) -> &'static str {
        "git-status"
    }

    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let color = |key: &str, default: i64| u8::try_from(config.int(key, default)).unwrap_or(0);
        registry.segment(GitSegment {
            options: Options {
                untracked: config.bool("untracked", true),
                max_index: usize::try_from(config.int("max_index", 0)).unwrap_or(0),
            },
            clean: color("clean", 76),
            dirty: color("dirty", 178),
            conflict: color("conflict", 196),
        });
        Ok(())
    }
}

/// `[plugins.git-status]` settings that bound the work on big repositories.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Count untracked files (`untracked = false` skips the walk).
    pub untracked: bool,
    /// Above this many index entries only the branch is shown; 0: no limit.
    pub max_index: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            untracked: true,
            max_index: 0,
        }
    }
}

struct GitSegment {
    options: Options,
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
    /// The branch's page on the `origin` host, when it has a web page.
    pub web: Option<String>,
    /// The index is over `max_index`: nothing was counted.
    pub skipped: bool,
    /// The folder's name when it is a linked worktree, not the main one.
    pub worktree: Option<String>,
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

/// Stashes are shared by every worktree: their log is in the common dir.
fn stash_count(common_dir: &Path) -> usize {
    std::fs::read_to_string(common_dir.join("logs/refs/stash"))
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

/// The entry count in the index header, without reading the entries.
fn index_entries(index: &Path) -> Option<usize> {
    use std::io::Read;
    let mut header = [0; 12];
    std::fs::File::open(index)
        .ok()?
        .read_exact(&mut header)
        .ok()?;
    let count = header.strip_prefix(b"DIRC")?.get(4..)?;
    usize::try_from(u32::from_be_bytes(count.try_into().ok()?)).ok()
}

/// Whether the repository's config asks not to look for untracked files.
fn hides_untracked(repo: &gix::Repository) -> bool {
    let config = repo.config_snapshot();
    config.boolean("hzksh.untracked") == Some(false)
        || config
            .string("status.showUntrackedFiles")
            .is_some_and(|value| {
                let value = value.to_string().to_ascii_lowercase();
                matches!(value.as_str(), "no" | "false" | "off" | "0")
            })
}

/// The name of the folder of a linked worktree (`git worktree add`).
fn linked_worktree(repo: &gix::Repository) -> Option<String> {
    if !matches!(repo.kind(), gix::repository::Kind::LinkedWorkTree) {
        return None;
    }
    let name = repo.workdir()?.file_name()?;
    Some(name.to_string_lossy().into_owned())
}

pub fn summarize(dir: &Path, options: Options) -> Result<Summary, PluginError> {
    let repo = gix::discover(dir).map_err(failed)?;
    let mut summary = Summary {
        branch: branch_name(&repo)?,
        stash: stash_count(repo.common_dir()),
        action: action(&repo),
        worktree: linked_worktree(&repo),
        ..Summary::default()
    };
    summary.web = repo
        .config_snapshot()
        .string("remote.origin.url")
        .and_then(|url| web_page(&url.to_string(), &summary.branch));
    if options.max_index > 0
        && index_entries(&repo.index_path()).is_some_and(|count| count > options.max_index)
    {
        summary.stash = 0;
        summary.skipped = true;
        return Ok(summary);
    }
    let untracked = options.untracked && !hides_untracked(&repo);
    // Counting ahead/behind walks history (~3ms per side without a
    // commit-graph); it runs while the worktree is scanned.
    let walker = repo.clone();
    let counted = std::thread::scope(|scope| {
        let ahead_behind = scope.spawn(move || ahead_behind(&walker));
        let scanned = count_changes(&repo, &mut summary, untracked);
        (ahead_behind.join().ok().flatten(), scanned)
    });
    if let (Some((ahead, behind)), _) = counted {
        summary.ahead = ahead;
        summary.behind = behind;
    }
    counted.1.map(|()| summary)
}

/// The web page of `branch` for a remote URL: `git@host:owner/repo.git`,
/// `ssh://git@host/owner/repo` and `https://host/owner/repo` all give
/// `https://host/owner/repo`, then the branch path of the known hosts.
pub fn web_page(remote: &str, branch: &str) -> Option<String> {
    let remote = remote.trim().trim_end_matches('/');
    let remote = remote.strip_suffix(".git").unwrap_or(remote);
    let (host, path) = match remote.split_once("://") {
        Some((scheme, rest)) => {
            if !matches!(scheme, "https" | "http" | "ssh" | "git") {
                return None;
            }
            let rest = rest.rsplit_once('@').map_or(rest, |(_, after)| after);
            let (host, path) = rest.split_once('/')?;
            // `ssh://host:22/...`: the web page has no port.
            let host = match scheme {
                "https" | "http" => host,
                _ => host.split(':').next()?,
            };
            (host.to_owned(), path.to_owned())
        }
        None => {
            let (user_host, path) = remote.split_once(':')?;
            let host = user_host.rsplit_once('@').map_or(user_host, |(_, h)| h);
            (host.to_owned(), path.to_owned())
        }
    };
    if host.is_empty() || path.is_empty() || host.contains('/') {
        return None;
    }
    let base = format!("https://{host}/{path}");
    let detached = branch.starts_with('@');
    let tree = match () {
        _ if detached => return Some(base),
        _ if host.contains("gitlab") => "/-/tree/",
        _ if host.contains("bitbucket") => "/src/",
        _ => "/tree/",
    };
    Some(format!("{base}{tree}{branch}"))
}

/// Staged, unstaged, untracked and conflicted entries.
fn count_changes(
    repo: &gix::Repository,
    summary: &mut Summary,
    untracked: bool,
) -> Result<(), PluginError> {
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
        .untracked_files(match untracked {
            true => gix::status::UntrackedFiles::Files,
            false => gix::status::UntrackedFiles::None,
        })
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
        GIT_WORKTREE,
    };
    let mut text = summary.branch.clone();
    if let Some(name) = &summary.worktree {
        text.push_str(&format!(" {GIT_WORKTREE}{name}"));
    }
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
        let summary = summarize(cwd, self.options)?;
        let color = match (summary.conflicts, summary.staged + summary.unstaged) {
            (1.., _) => self.conflict,
            (0, 1..) => self.dirty,
            _ => self.clean,
        };
        // Nothing was counted: not known to be clean.
        let color = if summary.skipped { UNKNOWN } else { color };
        let color = if summary.action.is_some() {
            self.conflict
        } else {
            color
        };
        let mut out = SegmentOut::new(describe(&summary), color).icon(hzksh_api::icons::GIT_BRANCH);
        if summary.skipped {
            out = out.muted("?");
        }
        Ok(Some(match summary.web {
            Some(url) => out.link(url),
            None => out,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_urls_become_branch_pages() {
        let page = |url: &str| web_page(url, "main");
        let github = Some("https://github.com/me/repo/tree/main".to_owned());
        assert_eq!(page("git@github.com:me/repo.git"), github);
        assert_eq!(page("https://github.com/me/repo.git"), github);
        assert_eq!(page("https://token@github.com/me/repo"), github);
        assert_eq!(page("ssh://git@github.com:22/me/repo.git"), github);
        assert_eq!(
            page("git@gitlab.com:group/sub/repo.git").as_deref(),
            Some("https://gitlab.com/group/sub/repo/-/tree/main")
        );
        assert_eq!(
            web_page("git@github.com:me/repo", "@abc123").as_deref(),
            Some("https://github.com/me/repo")
        );
        assert_eq!(page("/srv/git/repo.git"), None);
        assert_eq!(page("file:///srv/repo"), None);
    }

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
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-git-{}", std::process::id())),
        );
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

        let summary = summarize(&dir, Options::default()).unwrap();
        assert_eq!(summary.branch, "trunk");
        assert_eq!(
            (summary.staged, summary.unstaged, summary.untracked),
            (1, 1, 1)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_linked_worktree_counts_the_shared_stashes() {
        let base = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-git-stash-{}", std::process::id())),
        );
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap()
                .status;
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("f"), "1").unwrap();
        git(&["add", "f"]);
        git(&["commit", "-qm", "one"]);
        std::fs::write(repo.join("f"), "2").unwrap();
        git(&["stash", "-q"]);
        git(&["worktree", "add", "-q", "../linked"]);
        let linked = summarize(&base.join("linked"), Options::default()).unwrap();
        assert_eq!(linked.stash, 1);
        assert_eq!(linked.worktree.as_deref(), Some("linked"));
        assert!(describe(&linked).contains(&format!("{}linked", hzksh_api::icons::GIT_WORKTREE)));
        assert_eq!(summarize(&repo, Options::default()).unwrap().worktree, None);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn big_repos_and_the_settings_that_bound_the_work() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-git-big-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap()
                .status;
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "fresh"]);
        std::fs::write(dir.join("a"), "1").unwrap();
        // Unborn HEAD: the branch HEAD points to, nothing fails.
        let summary = summarize(&dir, Options::default()).unwrap();
        assert_eq!((summary.branch.as_str(), summary.untracked), ("fresh", 1));

        git(&["add", "a"]);
        git(&["commit", "-qm", "one"]);
        std::fs::write(dir.join("a"), "2").unwrap();
        std::fs::write(dir.join("b"), "new").unwrap();
        let count = |options| {
            let summary = summarize(&dir, options).unwrap();
            (summary.unstaged, summary.untracked, summary.skipped)
        };
        let no_untracked = Options {
            untracked: false,
            ..Options::default()
        };
        assert_eq!(count(no_untracked), (1, 0, false));
        for (key, value) in [
            ("status.showUntrackedFiles", "no"),
            ("hzksh.untracked", "false"),
        ] {
            git(&["config", key, value]);
            assert_eq!(count(Options::default()), (1, 0, false), "{key}");
            git(&["config", "--unset", key]);
        }
        assert_eq!(count(Options::default()), (1, 1, false));
        let limit = |max_index| Options {
            max_index,
            ..Options::default()
        };
        // One entry in the index: at the limit it counts, above it does not.
        assert_eq!(count(limit(1)), (1, 1, false));
        std::fs::write(dir.join("c"), "3").unwrap();
        git(&["add", "c"]);
        assert_eq!(count(limit(1)), (0, 0, true));

        git(&["checkout", "-q", "--detach"]);
        let branch = summarize(&dir, Options::default()).unwrap().branch;
        assert!(branch.starts_with('@') && branch.len() >= 8, "{branch}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
