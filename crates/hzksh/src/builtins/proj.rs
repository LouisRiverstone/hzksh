//! `proj [QUERY]`: the git repositories under `[projects] roots`, most
//! used first (by the `z` visits inside each), with their branch, whether
//! they have changes and their last commit. Enter goes into one, Alt+E
//! opens it in the editor.
//!
//! The list comes from a cache in the data folder: opening the picker
//! never walks the disk. A stale cache is shown as it is and refreshed in
//! the background; only the first run, with no cache yet, waits for it.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::picker::{Action, ActionKey};
use crate::shell::Shell;

const USAGE: &str = "usage: proj [QUERY] | proj -l | proj --refresh";
/// How deep under a root a repository is looked for.
const DEPTH: usize = 4;
/// Folders looked at in one refresh, at most.
const MAX_DIRS: usize = 20_000;
/// A cache older than this is refreshed in the background.
const STALE: Duration = Duration::from_secs(60);
const GIT_LIMIT: Duration = Duration::from_secs(5);

/// One repository as the cache keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub path: PathBuf,
    pub branch: String,
    pub dirty: bool,
    /// The last commit, in seconds since 1970; 0 with no commit.
    pub time: i64,
    pub subject: String,
}

impl Repo {
    fn line(&self) -> String {
        let clean = |text: &str| text.replace(['\t', '\n', '\r'], " ");
        format!(
            "{}\t{}\t{}\t{}\t{}\n",
            self.path.display(),
            clean(&self.branch),
            u8::from(self.dirty),
            self.time,
            clean(&self.subject)
        )
    }
}

/// The cache's lines; broken ones are skipped.
pub fn parse(text: &str) -> Vec<Repo> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let path = PathBuf::from(fields.next().filter(|path| !path.is_empty())?);
            Some(Repo {
                path,
                branch: fields.next()?.to_owned(),
                dirty: fields.next()? == "1",
                time: fields.next()?.parse().ok()?,
                subject: fields.next().unwrap_or_default().to_owned(),
            })
        })
        .collect()
}

fn format(repos: &[Repo]) -> String {
    repos.iter().map(Repo::line).collect()
}

fn expand(text: &str, home: &Path) -> PathBuf {
    match text.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if text == "~" => home.to_owned(),
        None => PathBuf::from(text),
    }
}

/// `[projects] roots`, `~/projects` when unset.
pub fn roots(config: &crate::config::Config, home: &Path) -> Vec<PathBuf> {
    let set: Option<Vec<PathBuf>> = config
        .section("projects")
        .and_then(|table| table.get("roots"))
        .and_then(toml::Value::as_array)
        .map(|roots| {
            roots
                .iter()
                .filter_map(toml::Value::as_str)
                .map(|text| expand(text, home))
                .collect()
        });
    set.unwrap_or_else(|| vec![home.join("projects")])
}

/// Folders a repository is never looked for in.
fn skipped(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target" | "vendor" | "dist")
}

/// The repositories under `roots`, nearest first; one inside another is
/// not looked for.
pub fn find(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut seen = 0;
    let mut queue: std::collections::VecDeque<(PathBuf, usize)> =
        roots.iter().map(|root| (root.clone(), 0)).collect();
    while let Some((dir, depth)) = queue.pop_front() {
        seen += 1;
        if seen > MAX_DIRS {
            break;
        }
        if dir.join(".git").symlink_metadata().is_ok() {
            if !found.contains(&dir) {
                found.push(dir);
            }
            continue;
        }
        if depth >= DEPTH {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| !skipped(&entry.file_name().to_string_lossy()))
            .map(|entry| entry.path())
            .collect();
        subdirs.sort();
        queue.extend(subdirs.into_iter().map(|sub| (sub, depth + 1)));
    }
    found
}

/// Branch, changes and last commit of the repository at `path`, asked of git.
pub fn describe(path: &Path) -> Repo {
    let dir = path.to_string_lossy();
    let git = |args: &[&str]| {
        let mut words = vec!["git", "-C", dir.as_ref()];
        words.extend_from_slice(args);
        crate::clean::output_within(&words, GIT_LIMIT)
    };
    let status = git(&["status", "--porcelain", "-b"]).unwrap_or_default();
    let mut lines = status.lines();
    let branch = lines
        .next()
        .and_then(|head| head.strip_prefix("## "))
        .map(|head| {
            let head = head.split("...").next().unwrap_or(head);
            head.strip_prefix("No commits yet on ")
                .unwrap_or(head)
                .split(' ')
                .next()
                .unwrap_or_default()
                .to_owned()
        })
        .unwrap_or_default();
    let dirty = lines.next().is_some();
    let last = git(&["log", "-1", "--format=%ct%x09%s"]).unwrap_or_default();
    let (time, subject) = last.trim_end().split_once('\t').unwrap_or(("0", ""));
    Repo {
        path: path.to_owned(),
        branch,
        dirty,
        time: time.parse().unwrap_or(0),
        subject: subject.to_owned(),
    }
}

/// Walks the roots and asks git about each repository.
pub fn scan(roots: &[PathBuf]) -> Vec<Repo> {
    find(roots).iter().map(|path| describe(path)).collect()
}

fn cache_file(shell: &Shell) -> Option<PathBuf> {
    let data = hzksh_api::paths::data_home(&|name| shell.var(name))?;
    Some(data.join("hzksh/projects"))
}

fn write_cache(file: &Path, repos: &[Repo]) {
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = crate::fsx::write_atomic(file, format(repos).as_bytes());
}

fn stale(file: &Path) -> bool {
    std::fs::metadata(file)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_none_or(|age| age > STALE)
}

/// The `z` score of each repository: the visits to it and to folders
/// inside it, weighted by how recent they are.
pub fn ranked(mut repos: Vec<Repo>, visits: &[hzksh_plugin_z::Entry], now: u64) -> Vec<Repo> {
    let score = |repo: &Repo| -> f64 {
        visits
            .iter()
            .filter(|visit| visit.path.starts_with(&repo.path))
            .map(|visit| visit.score(now))
            .sum()
    };
    let mut scored: Vec<(f64, Repo)> = repos.drain(..).map(|repo| (score(&repo), repo)).collect();
    scored.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then(b.1.time.cmp(&a.1.time))
            .then(a.1.path.cmp(&b.1.path))
    });
    scored.into_iter().map(|(_, repo)| repo).collect()
}

fn visits(shell: &Shell) -> Vec<hzksh_plugin_z::Entry> {
    hzksh_api::paths::data_home(&|name| shell.var(name))
        .and_then(|data| std::fs::read_to_string(data.join("hzksh/dirs")).ok())
        .map(|text| hzksh_plugin_z::parse(&text))
        .unwrap_or_default()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn day(time: i64) -> String {
    match time {
        0 => String::new(),
        time => jiff::Timestamp::from_second(time)
            .map(|at| {
                at.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%Y-%m-%d")
                    .to_string()
            })
            .unwrap_or_default(),
    }
}

/// `~/projects/api` for a path under HOME.
fn tilde(path: &Path, home: Option<&Path>) -> String {
    crate::config_check::tilde(path, home)
}

fn detail(repo: &Repo) -> String {
    let branch = match repo.dirty {
        true => format!("{}*", repo.branch),
        false => repo.branch.clone(),
    };
    [branch, day(repo.time), repo.subject.clone()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("  ")
}

/// The repositories to show: the cache, refreshed in the background when
/// stale; with no cache, a scan now.
fn load(shell: &Shell, refresh: bool) -> Vec<Repo> {
    let home = shell.var("HOME").map(PathBuf::from).unwrap_or_default();
    let roots = roots(&shell.config, &home);
    let Some(file) = cache_file(shell) else {
        return scan(&roots);
    };
    let cached = std::fs::read_to_string(&file).ok().map(|text| parse(&text));
    match cached {
        Some(repos) if !refresh => {
            if stale(&file) {
                std::thread::spawn(move || write_cache(&file, &scan(&roots)));
            }
            repos
        }
        _ => {
            let repos = scan(&roots);
            write_cache(&file, &repos);
            repos
        }
    }
}

pub fn proj(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new("BUILTIN_USAGE", USAGE);
    let (list, refresh, query) = match args.get(1).map(String::as_str) {
        Some("-l" | "--list") if args.len() == 2 => (true, false, String::new()),
        Some("--refresh") if args.len() == 2 => (true, true, String::new()),
        Some(flag) if flag.starts_with('-') => return Err(usage()),
        _ => (false, false, args[1..].join(" ")),
    };
    let repos: Vec<Repo> = load(shell, refresh)
        .into_iter()
        .filter(|repo| repo.path.is_dir())
        .collect();
    let repos = ranked(repos, &visits(shell), now());
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let home = shell.var("HOME").map(PathBuf::from);
    if list || !interactive {
        for repo in &repos {
            writeln!(
                io.stdout,
                "{}\t{}",
                tilde(&repo.path, home.as_deref()),
                detail(repo)
            )
            .map_err(io_error)?;
        }
        return Ok(0);
    }
    if repos.is_empty() {
        let home = home.unwrap_or_default();
        let roots: Vec<String> = roots(&shell.config, &home)
            .iter()
            .map(|root| tilde(root, Some(&home)))
            .collect();
        writeln!(
            io.stderr,
            "{}",
            crate::i18n::tr(&format!(
                "proj: no git repository under {}; set [projects] roots in config.toml",
                roots.join(", ")
            ))
        )
        .map_err(io_error)?;
        return Ok(1);
    }
    let shown: Vec<String> = repos
        .iter()
        .map(|repo| tilde(&repo.path, home.as_deref()))
        .collect();
    let items = repos
        .iter()
        .zip(&shown)
        .map(|(repo, value)| hzksh_api::PickItem {
            value: value.clone(),
            detail: detail(repo),
            tags: 0,
        })
        .collect();
    let pick = hzksh_api::Pick {
        title: "proj".to_owned(),
        query,
        items,
        ..hzksh_api::Pick::default()
    };
    let full = |value: &str| -> Option<PathBuf> {
        let at = shown.iter().position(|shown| shown == value)?;
        Some(repos[at].path.clone())
    };
    let preview = |value: &str| -> Vec<String> {
        let Some(path) = full(value) else {
            return Vec::new();
        };
        let dir = path.to_string_lossy();
        let mut lines: Vec<String> = Vec::new();
        for args in [
            &["status", "-sb"][..],
            &["log", "--oneline", "--no-decorate", "-15"][..],
        ] {
            let mut words = vec!["git", "-C", dir.as_ref()];
            words.extend_from_slice(args);
            if let Some(text) = crate::clean::output_within(&words, GIT_LIMIT) {
                lines.extend(text.lines().map(str::to_owned));
                lines.push(String::new());
            }
        }
        lines
    };
    let actions = [Action::new(
        ActionKey::Alt('e'),
        crate::i18n::tr("open in the editor").into_owned(),
    )];
    let cwd = shell.cwd.clone();
    let Some(chosen) = crate::picker::run_with_actions(pick, &cwd, Some(&preview), &actions) else {
        return Ok(1);
    };
    let Some(path) = chosen.values.first().and_then(|value| full(value)) else {
        return Ok(1);
    };
    let quoted = super::quote(&path.to_string_lossy());
    let line = match chosen.action {
        Some(_) => format!("cd -- {quoted} && ${{VISUAL:-${{EDITOR:-vi}}}} ."),
        None => format!("cd -- {quoted}"),
    };
    io.stdout.flush().map_err(io_error)?;
    Ok(crate::exec::run_line(shell, &line))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(path: &str, time: i64) -> Repo {
        Repo {
            path: PathBuf::from(path),
            branch: "main".into(),
            dirty: false,
            time,
            subject: "init".into(),
        }
    }

    #[test]
    fn the_cache_reads_back_what_it_wrote() {
        let mut odd = repo("/p/a b", 1_700_000_000);
        odd.subject = "fix:\ttabs".into();
        odd.dirty = true;
        let back = parse(&format(&[odd.clone(), repo("/p/c", 0)]));
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].subject, "fix: tabs");
        assert!(back[0].dirty);
        assert_eq!(back[1], repo("/p/c", 0));
        assert!(parse("broken line\n\n/p\tmain\t0\tnot-a-number\t\n").is_empty());
    }

    #[test]
    fn repositories_are_found_under_the_roots_and_not_inside_each_other() {
        let root = crate::fsx::private_temp_dir("proj-find").unwrap();
        for dir in [
            "a/.git",
            "a/inner/.git",
            "group/b/.git",
            "node_modules/c/.git",
            ".hidden/d/.git",
            "1/2/3/4/5/.git",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        // A worktree's .git is a file.
        std::fs::create_dir_all(root.join("wt")).unwrap();
        std::fs::write(root.join("wt/.git"), "gitdir: elsewhere\n").unwrap();
        let found = find(std::slice::from_ref(&root));
        let names: Vec<String> = found
            .iter()
            .map(|path| path.strip_prefix(&root).unwrap().display().to_string())
            .collect();
        assert_eq!(names, ["a", "wt", "group/b"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_most_visited_come_first_then_the_latest_commit() {
        let visits = hzksh_plugin_z::parse("/p/old/src\t9\t1000\n/p/none-here\t50\t1000\n");
        let order: Vec<PathBuf> = ranked(
            vec![
                repo("/p/new", 300),
                repo("/p/old", 100),
                repo("/p/mid", 200),
            ],
            &visits,
            1000,
        )
        .into_iter()
        .map(|repo| repo.path)
        .collect();
        assert_eq!(
            order,
            ["/p/old", "/p/new", "/p/mid"].map(PathBuf::from).to_vec()
        );
    }

    #[test]
    fn roots_default_to_the_projects_folder_and_expand_the_tilde() {
        let home = Path::new("/home/me");
        let none = crate::config::Config::default();
        assert_eq!(roots(&none, home), [PathBuf::from("/home/me/projects")]);
        let set = crate::config::Config::parse("[projects]\nroots = [\"~/work\", \"/srv/git\"]\n")
            .unwrap();
        assert_eq!(
            roots(&set, home),
            [PathBuf::from("/home/me/work"), PathBuf::from("/srv/git")]
        );
    }

    #[test]
    fn a_repository_tells_its_branch_changes_and_last_commit() {
        let dir = crate::fsx::private_temp_dir("proj-git").unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false)
        };
        if !git(&["init", "-q", "-b", "trunk"]) {
            return;
        }
        std::fs::write(dir.join("a"), "1").unwrap();
        git(&["add", "a"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "first",
        ]);
        let clean = describe(&dir);
        assert_eq!(
            (clean.branch.as_str(), clean.dirty, clean.subject.as_str()),
            ("trunk", false, "first")
        );
        assert!(clean.time > 0);
        std::fs::write(dir.join("a"), "2").unwrap();
        assert!(describe(&dir).dirty);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
