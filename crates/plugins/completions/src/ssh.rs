//! ssh, scp, sftp, rsync, mosh: hosts from `~/.ssh/config` (`Host` lines
//! without wildcards, and the files its `Include` lines name) and
//! `~/.ssh/known_hosts` (unhashed entries). For scp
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

/// One host of the ssh config, with what it connects to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<String>,
}

impl Host {
    /// `me@10.0.0.1:2222`, from what the config says; empty when nothing.
    pub fn target(&self) -> String {
        let mut out = String::new();
        if let Some(user) = &self.user {
            out.push_str(user);
            out.push('@');
        }
        match &self.hostname {
            Some(hostname) => out.push_str(hostname),
            None if out.is_empty() && self.port.is_none() => return out,
            None => out.push_str(&self.name),
        }
        if let Some(port) = &self.port {
            out.push(':');
            out.push_str(port);
        }
        out
    }
}

/// How deep `Include` may nest, so a file including itself ends.
const INCLUDE_DEPTH: usize = 16;

/// `*` and `?` in a file name, as ssh's `Include` reads them.
fn wildcard(pattern: &[char], name: &[char]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some('*'), _) => {
            wildcard(&pattern[1..], name) || (!name.is_empty() && wildcard(pattern, &name[1..]))
        }
        (Some('?'), Some(_)) => wildcard(&pattern[1..], &name[1..]),
        (Some(p), Some(n)) if p == n => wildcard(&pattern[1..], &name[1..]),
        _ => false,
    }
}

/// The files one `Include` word names: `~/` is HOME, a relative path is
/// under `~/.ssh`, and wildcards in the file name match, sorted.
fn included(word: &str, home: &Path) -> Vec<std::path::PathBuf> {
    let path = match word.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if word.starts_with('/') => std::path::PathBuf::from(word),
        None => home.join(".ssh").join(word),
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let pattern: Vec<char> = name.chars().collect();
    let Some(dir) = path.parent() else {
        return Vec::new();
    };
    let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name: Vec<char> = entry.file_name().to_string_lossy().chars().collect();
            wildcard(&pattern, &name)
        })
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

/// Reads an ssh config into `out`: `Host` names without patterns (`*`,
/// `?`, `!`), with the `HostName`, `User` and `Port` under them, and the
/// files its `Include` lines name.
fn read_config(text: &str, home: &Path, depth: usize, out: &mut Vec<Host>) {
    let mut current: Vec<usize> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let value = value.trim_start_matches(|c: char| c.is_whitespace() || c == '=');
        let first = || value.split_whitespace().next().map(str::to_owned);
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                current.clear();
                for name in value.split_whitespace() {
                    if name.contains(['*', '?', '!']) {
                        continue;
                    }
                    let at = match out.iter().position(|host| host.name == name) {
                        Some(at) => at,
                        None => {
                            out.push(Host {
                                name: name.to_owned(),
                                ..Host::default()
                            });
                            out.len() - 1
                        }
                    };
                    current.push(at);
                }
            }
            "match" => current.clear(),
            // The first value given wins, as in ssh.
            "hostname" | "user" | "port" => {
                for at in &current {
                    let host = &mut out[*at];
                    let field = match key.to_ascii_lowercase().as_str() {
                        "hostname" => &mut host.hostname,
                        "user" => &mut host.user,
                        _ => &mut host.port,
                    };
                    if field.is_none() {
                        *field = first();
                    }
                }
            }
            "include" if depth < INCLUDE_DEPTH => {
                for word in value.split_whitespace() {
                    for file in included(word, home) {
                        if let Ok(text) = std::fs::read_to_string(&file) {
                            read_config(&text, home, depth + 1, out);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// The hosts of an ssh config and the files it includes.
pub fn config_entries(text: &str, home: &Path) -> Vec<Host> {
    let mut out = Vec::new();
    read_config(text, home, 0, &mut out);
    out
}

/// `Host` names of an ssh config, without patterns (`*`, `?`, `!`).
pub fn config_hosts(text: &str) -> Vec<String> {
    config_entries(text, Path::new("/nonexistent"))
        .into_iter()
        .map(|host| host.name)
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

/// Every known host: `~/.ssh/config` (with what it includes) first, then
/// the unhashed names of `~/.ssh/known_hosts`, once each. `sshp` lists the
/// same hosts.
pub fn host_list(home: &Path) -> Vec<Host> {
    let read =
        |name: &str| std::fs::read_to_string(home.join(".ssh").join(name)).unwrap_or_default();
    let mut all = config_entries(&read("config"), home);
    for name in known_hosts(&read("known_hosts")) {
        if !all.iter().any(|host| host.name == name) {
            all.push(Host {
                name,
                ..Host::default()
            });
        }
    }
    all
}

/// The names of [`host_list`].
pub fn hosts(home: &Path) -> Vec<String> {
    host_list(home).into_iter().map(|host| host.name).collect()
}

/// The host a command line connects to, if it is `ssh`, `mosh`, `sftp`,
/// `scp`, `rsync` or `hzksh ssh`: the first word that is not an option,
/// without the user and the remote path (for scp and rsync, only a word
/// with `:`).
pub fn host_in(line: &str) -> Option<String> {
    // The first command of the line: `ssh pi; echo done` connects to pi.
    let first = line.split([';', '|', '&', '\n']).next().unwrap_or_default();
    let mut words = first.split_whitespace();
    let mut program = words.next()?;
    if program == "hzksh" {
        program = words.next().filter(|word| *word == "ssh")?;
    }
    let program = program.rsplit('/').next().unwrap_or(program);
    if !COMMANDS.contains(&program) && program != "sshp" {
        return None;
    }
    let copies = matches!(program, "scp" | "rsync");
    while let Some(word) = words.next() {
        if WITH_VALUE.contains(&word) {
            words.next();
            continue;
        }
        if word.starts_with('-') {
            continue;
        }
        if copies && !word.contains(':') {
            continue;
        }
        let host = word.split(':').next().unwrap_or(word);
        let host = host.rsplit('@').next().unwrap_or(host);
        let host = host.trim_matches(|c| c == '\'' || c == '"');
        return (!host.is_empty() && !host.contains('/')).then(|| host.to_owned());
    }
    None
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
    fn includes_are_followed_and_targets_kept() {
        let home = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hz-ssh-include-{}", std::process::id())),
        );
        let ssh = home.join(".ssh");
        std::fs::create_dir_all(ssh.join("config.d")).unwrap();
        std::fs::write(
            ssh.join("config"),
            "Include config.d/*.conf ~/extra\nHost work\n  HostName 10.0.0.1\n  User me\n  Port 2222\n  User other\n",
        )
        .unwrap();
        std::fs::write(ssh.join("config.d/a.conf"), "Host pi\n HostName=pi.local\n").unwrap();
        std::fs::write(ssh.join("config.d/skip.txt"), "Host no\n").unwrap();
        // Including itself stops at the depth limit.
        std::fs::write(home.join("extra"), "Host box\nInclude ~/extra\n").unwrap();
        std::fs::write(
            ssh.join("known_hosts"),
            "box ssh-ed25519 A\n|1|hashed= ssh-rsa A\nseen.example ssh-rsa A\n",
        )
        .unwrap();
        let list = host_list(&home);
        let names: Vec<&str> = list.iter().map(|host| host.name.as_str()).collect();
        assert_eq!(names, ["pi", "box", "work", "seen.example"]);
        assert_eq!(list[0].target(), "pi.local");
        assert_eq!(list[2].target(), "me@10.0.0.1:2222");
        assert_eq!(list[3].target(), "");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_host_of_a_command_line() {
        assert_eq!(host_in("ssh -p 22 me@pi"), Some("pi".to_owned()));
        assert_eq!(host_in("ssh pi; echo done"), Some("pi".to_owned()));
        assert_eq!(host_in("ssh box&& ls"), Some("box".to_owned()));
        assert_eq!(host_in("hzksh ssh --rc work"), Some("work".to_owned()));
        assert_eq!(host_in("scp ./a pi:/tmp/"), Some("pi".to_owned()));
        assert_eq!(
            host_in("rsync -av dir/ me@box:backup/"),
            Some("box".to_owned())
        );
        assert_eq!(host_in("mosh -- laptop"), Some("laptop".to_owned()));
        assert_eq!(host_in("scp a b"), None);
        assert_eq!(host_in("ls pi"), None);
        assert_eq!(host_in("hzksh doctor"), None);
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
