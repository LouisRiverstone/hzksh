//! ssh, scp, sftp, rsync, mosh: hosts from `~/.ssh/config` (`Host` lines
//! without wildcards) and `~/.ssh/known_hosts` (unhashed entries). For scp
//! and rsync, `host:/dir/pa` completes on the remote machine, asked over ssh
//! without a password prompt and remembered for half a minute.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

pub const COMMANDS: [&str; 5] = ["ssh", "scp", "sftp", "rsync", "mosh"];

/// ssh options that take a value: the word after one is not a host.
const WITH_VALUE: &[&str] = &[
    "-b", "-c", "-D", "-E", "-e", "-F", "-I", "-i", "-J", "-L", "-l", "-m", "-O", "-o", "-p", "-Q",
    "-R", "-S", "-W", "-w", "-P",
];

/// `Host` names of an ssh config, without patterns (`*`, `?`, `!`).
pub fn config_hosts(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (key, value) = line.split_once(|c: char| c.is_whitespace() || c == '=')?;
            key.eq_ignore_ascii_case("host").then_some(value)
        })
        .flat_map(str::split_whitespace)
        .filter(|host| !host.contains(['*', '?', '!']))
        .map(String::from)
        .collect()
}

/// Hosts of a `known_hosts`: `a,b`, and `[host]:port` as `host`; hashed
/// (`|1|...`) and `@cert-authority` lines are skipped.
pub fn known_hosts(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| !line.starts_with(['#', '|', '@']))
        .filter_map(|line| line.split_whitespace().next())
        .flat_map(|field| field.split(','))
        .map(|host| match host.strip_prefix('[') {
            Some(rest) => rest.split(']').next().unwrap_or(rest),
            None => host,
        })
        .filter(|host| !host.is_empty())
        .map(String::from)
        .collect()
}

/// Every known host, config first, once each.
pub fn hosts(home: &Path) -> Vec<String> {
    let read =
        |name: &str| std::fs::read_to_string(home.join(".ssh").join(name)).unwrap_or_default();
    let mut all = config_hosts(&read("config"));
    for host in known_hosts(&read("known_hosts")) {
        if !all.contains(&host) {
            all.push(host);
        }
    }
    all
}

/// How long a remote listing is reused.
const REMOTE_FRESH: Duration = Duration::from_secs(30);
/// How long ssh may take to answer.
const REMOTE_TIMEOUT: Duration = Duration::from_secs(4);

type Listings = HashMap<String, (Instant, Vec<String>)>;
static LISTINGS: Mutex<Option<Listings>> = Mutex::new(None);

/// `host:dir/part` → (`host`, `dir/`, `part`); `None` when the word is a
/// local path (a `/` before the `:`).
pub fn remote_parts(word: &str) -> Option<(&str, &str, &str)> {
    let (host, path) = word.split_once(':')?;
    if host.is_empty() || host.contains('/') {
        return None;
    }
    let cut = path.rfind('/').map_or(0, |at| at + 1);
    Some((host, &path[..cut], &path[cut..]))
}

/// `text` in single quotes for the remote shell.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The entries of `dir` on `host` (directories end in `/`), from the cache
/// while fresh.
fn remote_entries(host: &str, dir: &str, cwd: &Path) -> Vec<String> {
    let key = format!("{host}:{dir}");
    if let Ok(cache) = LISTINGS.lock()
        && let Some((at, entries)) = cache.as_ref().and_then(|cache| cache.get(&key))
        && at.elapsed() < REMOTE_FRESH
    {
        return entries.clone();
    }
    let listed = if dir.is_empty() { "." } else { dir };
    let command = format!("ls -1Ap -- {}", quoted(listed));
    let args = [
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=3",
        host,
        command.as_str(),
    ];
    let entries = super::lines_within("ssh", &args, cwd, REMOTE_TIMEOUT);
    if let Ok(mut cache) = LISTINGS.lock() {
        cache
            .get_or_insert_with(HashMap::new)
            .insert(key, (Instant::now(), entries.clone()));
    }
    entries
}

pub struct Ssh(pub &'static str);

impl Ssh {
    /// Whether a host was already given before the current word.
    fn has_host(ctx: &CompletionCtx<'_>) -> bool {
        let mut words = ctx.words[1..ctx.current.min(ctx.words.len())].iter();
        while let Some(word) = words.next() {
            if WITH_VALUE.contains(&word.as_str()) {
                words.next();
                continue;
            }
            if !word.starts_with('-') {
                return true;
            }
        }
        false
    }
}

impl Completer for Ssh {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let word = ctx.current_word();
        let previous = ctx.current.checked_sub(1).and_then(|i| ctx.words.get(i));
        if word.starts_with('-') || previous.is_some_and(|p| WITH_VALUE.contains(&p.as_str())) {
            return Ok(Vec::new());
        }
        let Some(home) = std::env::var_os("HOME") else {
            return Ok(Vec::new());
        };
        let copies = matches!(self.0, "scp" | "rsync");
        if copies && let Some((host, dir, part)) = remote_parts(word) {
            let found = remote_entries(host, dir, ctx.cwd)
                .into_iter()
                .filter(|entry| entry.starts_with(part))
                .map(|entry| {
                    let candidate = Candidate::new(format!("{host}:{dir}{entry}"));
                    match entry.ends_with('/') {
                        true => candidate.icon(hzksh_api::icons::FOLDER),
                        false => candidate,
                    }
                })
                .collect();
            return Ok(found);
        }
        // scp/rsync: a word with `/` is a local path; an empty one too,
        // so local files stay one Tab away.
        if copies && (word.is_empty() || word.contains(['/', ':'])) {
            return Ok(Vec::new());
        }
        if !copies && Self::has_host(ctx) {
            return Ok(Vec::new());
        }
        let (user, typed) = match word.split_once('@') {
            Some((user, host)) => (format!("{user}@"), host),
            None => (String::new(), word),
        };
        let found: Vec<Candidate> = hosts(Path::new(&home))
            .into_iter()
            .filter(|host| host.starts_with(typed))
            .map(|host| match copies {
                true => Candidate::new(format!("{user}{host}:")),
                false => Candidate::new(format!("{user}{host}")),
            })
            .map(|candidate| candidate.icon(hzksh_api::icons::KIND_HOST))
            .collect();
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_from_config_and_known_hosts() {
        let config =
            "Host work prod-*\n  HostName 10.0.0.1\nhost=pi\nMatch all\nHost !bad laptop\n";
        assert_eq!(config_hosts(config), ["work", "pi", "laptop"]);
        let known = "github.com,140.82.1.1 ssh-ed25519 AAA\n|1|abc= ssh-rsa AAA\n[git.local]:2222 ssh-rsa A\n@cert-authority *.x ssh-rsa A\n";
        assert_eq!(
            known_hosts(known),
            ["github.com", "140.82.1.1", "git.local"]
        );
    }

    #[test]
    fn remote_words_split_into_host_dir_and_part() {
        assert_eq!(remote_parts("pi:/var/lo"), Some(("pi", "/var/", "lo")));
        assert_eq!(remote_parts("me@pi:"), Some(("me@pi", "", "")));
        assert_eq!(remote_parts("pi:notes/a"), Some(("pi", "notes/", "a")));
        assert_eq!(remote_parts("./a:b"), None);
        assert_eq!(remote_parts("plain"), None);
        assert_eq!(quoted("it's"), r"'it'\''s'");
    }

    #[test]
    fn only_the_host_position_completes() {
        let ctx = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        let words = ctx(&["ssh", "-i", "key", "work", ""]);
        let c = CompletionCtx {
            words: &words,
            current: 4,
            cwd: Path::new("/"),
        };
        assert!(Ssh::has_host(&c));
        let words = ctx(&["ssh", "-p", "22", ""]);
        let c = CompletionCtx {
            words: &words,
            current: 3,
            cwd: Path::new("/"),
        };
        assert!(!Ssh::has_host(&c));
    }
}
