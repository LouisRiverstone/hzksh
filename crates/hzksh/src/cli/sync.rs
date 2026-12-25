//! `hzksh sync`: the configuration kept in a git repository, to carry it
//! between computers. The repository lives in `<data>/hzksh/sync`; each
//! sync copies the local files into it, commits, pulls, copies back what
//! changed elsewhere and pushes. History never goes in, and a file with a
//! line that looks like a secret is left out.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ShellError;
use crate::i18n::tr;

const SYNC_USAGE: &str = "SYNC_USAGE";
const SYNC_FAILED: &str = "SYNC_FAILED";

/// What is synced: the name in the repository and the local file.
fn entries(config: &Path, data: &Path, home: &Path) -> Vec<(String, PathBuf)> {
    let mut list: Vec<(String, PathBuf)> = ["config.toml", "snippets.toml", "plugins.toml"]
        .iter()
        .map(|name| (format!("config/{name}"), config.join(name)))
        .collect();
    list.push(("hzkshrc".to_owned(), home.join(".hzkshrc")));
    list.push(("data/marks.toml".to_owned(), data.join("marks.toml")));
    list
}

/// Theme files: every file in `<config>/themes`, and in the repository's.
fn theme_entries(config: &Path, repo: &Path) -> Vec<(String, PathBuf)> {
    let mut names: Vec<String> = [config.join("themes"), repo.join("config/themes")]
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            (
                format!("config/themes/{name}"),
                config.join("themes").join(&name),
            )
        })
        .collect()
}

/// The first line of `text` that looks like a secret, 1-based.
pub fn secret_line(text: &str) -> Option<usize> {
    let secrets = crate::secrets::Secrets::default();
    let private = super::bug_report::masked_config(text);
    let mut section = String::new();
    text.lines()
        .zip(private.lines())
        .position(|(line, masked)| {
            if let Some(name) = line.trim().strip_prefix('[') {
                section = name.trim_end_matches(']').trim().to_owned();
            }
            // `[secrets]` holds the commands that fetch keys, not the keys.
            let assigned = section != "secrets"
                && line.trim_start().starts_with(|c: char| c != '#')
                && line != masked
                && line.split_once('=').is_some_and(|(_, value)| {
                    let value = value.trim().trim_matches('"');
                    // A command or an empty value is not a secret itself.
                    !value.is_empty() && value != "…" && !value.contains(' ')
                });
            assigned || secrets.found_in(line)
        })
        .map(|at| at + 1)
}

fn git(repo: &Path, args: &[&str]) -> Result<String, ShellError> {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo);
    // A computer with no git identity can still commit its config.
    if git_quiet(repo, &["config", "user.email"]).is_none() {
        command.args(["-c", "user.name=hzksh", "-c", "user.email=hzksh@localhost"]);
    }
    let output = command
        .args(args)
        .output()
        .map_err(|error| ShellError::new(SYNC_FAILED, format!("git: {error}")))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(ShellError::new(
            SYNC_FAILED,
            format!("git {}: {why}", args.first().copied().unwrap_or_default()),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_quiet(repo: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !text.is_empty()).then_some(text)
}

/// Local files into the repository. Returns the names left out because a
/// line looks like a secret.
fn export(list: &[(String, PathBuf)], repo: &Path) -> Vec<String> {
    let mut left_out = Vec::new();
    for (name, local) in list {
        let target = repo.join(name);
        let Ok(bytes) = std::fs::read(local) else {
            continue;
        };
        if let Some(line) = secret_line(&String::from_utf8_lossy(&bytes)) {
            left_out.push(
                tr(&format!(
                    "{name}: line {line} looks like a secret; the file stays out of the sync"
                ))
                .into_owned(),
            );
            continue;
        }
        if std::fs::read(&target).is_ok_and(|old| old == bytes) {
            continue;
        }
        let _ = target.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(&target, &bytes);
    }
    left_out
}

/// Repository files over the local ones that differ. The old local file
/// is kept as `<file>.before-sync`. Returns the names updated.
fn import(list: &[(String, PathBuf)], repo: &Path) -> Vec<String> {
    let mut updated = Vec::new();
    for (name, local) in list {
        let Ok(bytes) = std::fs::read(repo.join(name)) else {
            continue;
        };
        let old = std::fs::read(local).ok();
        if old.as_deref() == Some(bytes.as_slice()) {
            continue;
        }
        // Left out of the export: the repository's copy is older than this.
        if old
            .as_deref()
            .is_some_and(|old| secret_line(&String::from_utf8_lossy(old)).is_some())
        {
            continue;
        }
        if old.is_some() {
            let mut keep = local.as_os_str().to_owned();
            keep.push(".before-sync");
            let _ = std::fs::copy(local, PathBuf::from(keep));
        }
        let _ = local.parent().map(std::fs::create_dir_all);
        if std::fs::write(local, &bytes).is_ok() {
            updated.push(name.clone());
        }
    }
    updated
}

struct Places {
    repo: PathBuf,
    config: PathBuf,
    data: PathBuf,
    home: PathBuf,
}

impl Places {
    fn list(&self) -> Vec<(String, PathBuf)> {
        let mut list = entries(&self.config, &self.data, &self.home);
        list.extend(theme_entries(&self.config, &self.repo));
        list
    }
}

fn places() -> Result<Places, ShellError> {
    let var = |name: &str| std::env::var(name).ok();
    let missing = || ShellError::new(SYNC_FAILED, "HOME is not set");
    let home = var("HOME").map(PathBuf::from).ok_or_else(missing)?;
    let data = hzksh_api::paths::data_home(&var)
        .ok_or_else(missing)?
        .join("hzksh");
    let config = hzksh_api::paths::config_home(&var)
        .ok_or_else(missing)?
        .join("hzksh");
    Ok(Places {
        repo: data.join("sync"),
        config,
        data,
        home,
    })
}

fn say(lines: &[String]) {
    for line in lines {
        println!("{line}");
    }
}

/// Commit what changed here, take what changed elsewhere, send the result.
fn sync(places: &Places) -> Result<(), ShellError> {
    let left_out = export(&places.list(), &places.repo);
    say(&left_out);
    git(&places.repo, &["add", "-A"])?;
    if git_quiet(&places.repo, &["status", "--porcelain"]).is_some() {
        let message = format!("sync from {}", crate::config::this_host());
        git(&places.repo, &["commit", "-q", "-m", &message])?;
    }
    let has_remote_branch = git_quiet(&places.repo, &["ls-remote", "--heads", "origin"]).is_some();
    if has_remote_branch
        && let Err(error) = git(&places.repo, &["pull", "-q", "--rebase", "origin", "HEAD"])
    {
        let conflicted = git_quiet(&places.repo, &["diff", "--name-only", "--diff-filter=U"]);
        let _ = git(&places.repo, &["rebase", "--abort"]);
        let Some(files) = conflicted else {
            return Err(error);
        };
        return Err(ShellError::new(
            SYNC_FAILED,
            tr(&format!(
                "the same file changed here and on another computer: {}. Your files are untouched; join the changes in {} with `git pull --rebase`, then run hzksh sync",
                files.lines().collect::<Vec<_>>().join(", "),
                places.repo.display()
            ))
            .into_owned(),
        ));
    }
    let updated = import(&places.list(), &places.repo);
    for name in &updated {
        println!("{}", tr(&format!("updated from the repository: {name}")));
    }
    git(&places.repo, &["push", "-q", "origin", "HEAD"])?;
    println!("{}", tr("in sync"));
    Ok(())
}

pub fn run(args: &[String]) -> Result<(), ShellError> {
    let usage = || {
        ShellError::new(
            SYNC_USAGE,
            "usage: hzksh sync [init URL | clone URL | status]",
        )
    };
    let places = places()?;
    let ready = places.repo.join(".git").is_dir();
    match args {
        [] if ready => sync(&places),
        [] => Err(ShellError::new(
            SYNC_FAILED,
            tr("sync is not set up: hzksh sync init URL (a new, empty repository) or hzksh sync clone URL (one another computer filled)").into_owned(),
        )),
        [verb, url] if verb == "init" || verb == "clone" => {
            if ready {
                return Err(ShellError::new(
                    SYNC_FAILED,
                    tr(&format!("sync is already set up in {}", places.repo.display())).into_owned(),
                ));
            }
            let parent = places.data.clone();
            std::fs::create_dir_all(&parent).map_err(|error| ShellError::new(SYNC_FAILED, error.to_string()))?;
            git(&parent, &["clone", "-q", url, "sync"])?;
            let filled = git_quiet(&places.repo, &["rev-parse", "HEAD"]).is_some();
            if verb == "init" && filled {
                let _ = std::fs::remove_dir_all(&places.repo);
                return Err(ShellError::new(
                    SYNC_FAILED,
                    tr(&format!("{url} already holds a configuration: take it with hzksh sync clone")).into_owned(),
                ));
            }
            if verb == "clone" {
                for name in import(&places.list(), &places.repo) {
                    println!("{}", tr(&format!("updated from the repository: {name}")));
                }
            }
            sync(&places)
        }
        [verb] if verb == "status" && ready => {
            let status = git(&places.repo, &["status", "-sb"])?;
            print!("{status}");
            let changed: Vec<String> = places
                .list()
                .into_iter()
                .filter(|(name, local)| {
                    let here = std::fs::read(local).ok();
                    let secret = here
                        .as_deref()
                        .is_some_and(|bytes| secret_line(&String::from_utf8_lossy(bytes)).is_some());
                    if secret {
                        println!("{}", tr(&format!("left out, a line looks like a secret: {name}")));
                    }
                    !secret && here.is_some() && here != std::fs::read(places.repo.join(name)).ok()
                })
                .map(|(name, _)| name)
                .collect();
            for name in changed {
                println!("{}", tr(&format!("changed here: {name}")));
            }
            Ok(())
        }
        _ => Err(usage()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_keep_a_file_out() {
        assert_eq!(secret_line("[prompt]\nlines = 2\n"), None);
        assert_eq!(secret_line("[ai]\napi_key = \"sk-abc123\"\n"), Some(2));
        // The command that fetches a secret is not the secret.
        assert_eq!(
            secret_line("[secrets]\nOPENAI_API_KEY = \"pass show openai\"\n"),
            None
        );
        assert_eq!(secret_line("# token = here\n"), None);
        let fetched =
            "[secrets]\nGITHUB_TOKEN = { command = \"gh auth token\" }\nX_KEY = \"vault\"\n";
        assert_eq!(secret_line(fetched), None);
    }
}
