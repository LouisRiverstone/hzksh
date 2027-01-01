//! `standup [DAYS]`: your commits since the last working day, in every
//! repository `proj` knows and in the one you are in, grouped by project.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hzksh_api::ui::{Colors, Role};
use jiff::civil::Weekday;
use jiff::{ToSpan, Zoned};

use super::io_error;
use super::proj::{load, tilde};
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: standup [DAYS]";
const NO_AUTHOR: &str =
    "standup: no git email; set one with: git config --global user.email you@example.com";
const GIT_LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
struct Commit {
    hash: String,
    time: i64,
    subject: String,
}

/// Midnight of the first day looked at: `days` days back, or the last
/// working day (Friday on Saturday, Sunday and Monday).
fn since(now: &Zoned, days: Option<u32>) -> i64 {
    let back = days.map_or_else(
        || match now.weekday() {
            Weekday::Monday => 3,
            Weekday::Sunday => 2,
            _ => 1,
        },
        i64::from,
    );
    now.date()
        .checked_sub(back.days())
        .and_then(|day| day.to_zoned(now.time_zone().clone()))
        .map_or(0, |start| start.timestamp().as_second())
}

/// The lines of `git log --format=%h%x09%ct%x09%s`; others are skipped.
fn parse(log: &str) -> Vec<Commit> {
    log.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            Some(Commit {
                hash: fields.next().filter(|hash| !hash.is_empty())?.to_owned(),
                time: fields.next()?.parse().ok()?,
                subject: fields.next()?.replace(|c: char| c.is_control(), " "),
            })
        })
        .collect()
}

fn git(repo: &Path, args: &[&str]) -> Option<String> {
    let dir = repo.to_string_lossy();
    let mut words = vec!["git", "-C", dir.as_ref()];
    words.extend_from_slice(args);
    crate::clean::output_within(&words, GIT_LIMIT)
}

/// The commits of the repository's own `user.email` since `start`, on any
/// branch; `None` when it has no email.
fn mine(repo: &Path, start: i64) -> Option<Vec<Commit>> {
    let email = git(repo, &["config", "user.email"])?;
    let email = email.trim();
    if email.is_empty() {
        return None;
    }
    // The angle brackets keep `ana@x.org` from matching `joana@x.org`.
    let author = format!("--author=<{email}>");
    let since = format!("--since=@{start}");
    let log = git(
        repo,
        &[
            "log",
            // Stashes are not work to tell about.
            "--exclude=refs/stash",
            "--all",
            "--no-merges",
            "-F",
            &author,
            &since,
            "--max-count=200",
            "--format=%h%x09%ct%x09%s",
        ],
    );
    Some(parse(&log.unwrap_or_default()))
}

fn at(time: i64, format: &str) -> String {
    jiff::Timestamp::from_second(time)
        .map(|at| {
            at.to_zoned(jiff::tz::TimeZone::system())
                .strftime(format)
                .to_string()
        })
        .unwrap_or_default()
}

/// One project: at a terminal a heading and a line per commit, in a pipe
/// `project<TAB>hash<TAB>day time<TAB>subject`.
fn report(name: &str, branch: &str, commits: &[Commit], terminal: bool, colors: &Colors) -> String {
    if !terminal {
        return commits
            .iter()
            .map(|commit| {
                let when = at(commit.time, "%Y-%m-%d %H:%M");
                format!("{name}\t{}\t{when}\t{}\n", commit.hash, commit.subject)
            })
            .collect();
    }
    let mut out = colors.strong(None, name);
    if !branch.is_empty() {
        out.push_str("  ");
        out.push_str(&colors.paint(Role::Accent, branch));
    }
    out.push('\n');
    for commit in commits {
        out.push_str(&format!(
            "  {}  {}  {}\n",
            colors.paint(Role::Muted, &commit.hash),
            colors.paint(Role::Muted, &at(commit.time, "%a %H:%M")),
            commit.subject
        ));
    }
    out
}

/// The repositories of `proj` and the one the shell is in.
fn repositories(shell: &Shell) -> Vec<PathBuf> {
    let mut repos: Vec<PathBuf> = load(shell, false)
        .into_iter()
        .map(|repo| repo.path)
        .filter(|path| path.is_dir())
        .collect();
    let here = git(&shell.cwd, &["rev-parse", "--show-toplevel"]);
    let Some(here) = here.map(|top| PathBuf::from(top.trim_end_matches('\n'))) else {
        return repos;
    };
    // git answers with the real path; the list may go through a link.
    let real = |path: &Path| path.canonicalize().ok();
    let listed = repos.iter().any(|repo| real(repo) == real(&here));
    if !listed {
        repos.insert(0, here);
    }
    repos
}

pub fn standup(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let days = match args {
        [_] => Some(None),
        [_, days] => days
            .parse::<u32>()
            .ok()
            .filter(|days| (1..=365).contains(days))
            .map(Some),
        _ => None,
    };
    let Some(days) = days else {
        writeln!(io.stderr, "{}", tr(USAGE)).map_err(io_error)?;
        return Ok(2);
    };
    let start = since(&Zoned::now(), days);
    let home = shell.var("HOME").map(PathBuf::from);
    let terminal = io.tty();
    let colors = Colors::new(&*shell, terminal && crate::error::no_color_unset());
    let (mut found, mut authored, mut seen) = (false, false, HashSet::new());
    let repos = repositories(shell);
    for repo in &repos {
        if crate::exec::jobs::interrupted() {
            break;
        }
        let Some(mut commits) = mine(repo, start) else {
            continue;
        };
        authored = true;
        // Two clones or worktrees of one repository share commits.
        commits.retain(|commit| seen.insert((commit.hash.clone(), commit.time)));
        if commits.is_empty() {
            continue;
        }
        found = true;
        let branch = git(repo, &["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_default();
        let name = tilde(repo, home.as_deref());
        let text = report(&name, branch.trim(), &commits, terminal, &colors);
        io.stdout.write_all(text.as_bytes()).map_err(io_error)?;
    }
    if found {
        return Ok(0);
    }
    let why = match !authored && !repos.is_empty() {
        true => NO_AUTHOR.to_owned(),
        false => format!("standup: no commits since {}", at(start, "%Y-%m-%d")),
    };
    writeln!(io.stderr, "{}", tr(&why)).map_err(io_error)?;
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn midnight(day: &str) -> i64 {
        let day: jiff::civil::Date = day.parse().unwrap();
        day.to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_second()
    }

    fn noon(day: &str) -> Zoned {
        let day: jiff::civil::Date = day.parse().unwrap();
        day.at(12, 0, 0, 0)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap()
    }

    #[test]
    fn standup_looks_back_to_the_last_working_day() {
        // 2026-12-28 is a Monday.
        for (today, days, first) in [
            ("2026-12-28", None, "2026-12-25"),
            ("2026-12-29", None, "2026-12-28"),
            ("2027-01-01", None, "2026-12-31"),
            ("2027-01-02", None, "2027-01-01"),
            ("2027-01-03", None, "2027-01-01"),
            ("2026-12-29", Some(7), "2026-12-22"),
        ] {
            assert_eq!(since(&noon(today), days), midnight(first), "{today}");
        }
    }

    #[test]
    fn standup_prints_tabs_in_a_pipe_and_a_heading_at_a_terminal() {
        let commits = parse("abc123\t0\tfix: a\tb\nnoise\n");
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].subject, "fix: a b");
        let piped = report("~/api", "main", &commits, false, &Colors::default());
        let fields: Vec<&str> = piped.trim_end().split('\t').collect();
        assert_eq!((fields.len(), fields[0], fields[1]), (4, "~/api", "abc123"));
        let shown = report("~/api", "main", &commits, true, &Colors::default());
        assert!(shown.starts_with("~/api  main\n  abc123  "), "{shown}");
    }

    #[test]
    fn standup_lists_only_your_commits_on_every_branch() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-standup-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |email: &str, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("HOME", dir.as_os_str())
                .env("XDG_CONFIG_HOME", dir.as_os_str())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", email)
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", email)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        let commit = |email: &str, subject: &str| {
            run(email, &["commit", "-q", "--allow-empty", "-m", subject]);
        };
        run("ana@x.org", &["init", "-q", "-b", "main"]);
        run("ana@x.org", &["config", "user.email", "ana@x.org"]);
        commit("ana@x.org", "one");
        commit("joana@x.org", "not mine");
        run("ana@x.org", &["checkout", "-q", "-b", "side"]);
        commit("ana@x.org", "two");
        run("ana@x.org", &["checkout", "-q", "main"]);
        let mut subjects: Vec<String> = mine(&dir, 100_000_000)
            .unwrap()
            .into_iter()
            .map(|commit| commit.subject)
            .collect();
        subjects.sort();
        assert_eq!(subjects, ["one", "two"]);
        assert_eq!(mine(&dir, 4_000_000_000).unwrap(), []);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
