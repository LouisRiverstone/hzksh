//! Secrets on demand: `[secrets]` names a command that prints each one
//! (`OPENAI_API_KEY = "pass show openai"`). `with NAME... -- cmd` gives the
//! values to that one command, and `for = [...]` gives them to the commands
//! listed whenever they run. A value is read when first needed, kept in
//! memory only (never in the shell's variables, so `env`, `set` and the
//! history never see it) and read again once `keep` has passed.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::ShellError;
use crate::exec::{Assigned, Assignment};
use crate::shell::Shell;

pub const SECRET_UNKNOWN: &str = "SECRET_UNKNOWN";
pub const SECRET_FAILED: &str = "SECRET_FAILED";
pub const WITH_USAGE: &str = "WITH_USAGE";

/// How long a value is kept unless `keep` says otherwise.
const DEFAULT_KEEP: Duration = Duration::from_secs(15 * 60);

/// Values read, and when each stops being kept.
#[derive(Default)]
pub struct Cache(HashMap<String, (String, Instant)>);

/// Names only: a debug print or a crash report never shows a value.
impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

impl Cache {
    /// Forgets every value: the next use reads them again.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Forgets one value: its next use reads it again.
    pub fn forget(&mut self, name: &str) {
        self.0.remove(name);
    }
}

/// One `[secrets]` entry.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub command: String,
    /// Commands that get the value without `with`.
    pub commands: Vec<String>,
    pub keep: Duration,
}

/// `15m`, `1h`, `30s`, `2d`, or a bare number of seconds.
pub fn parse_keep(text: &str) -> Option<Duration> {
    let text = text.trim();
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let number: u64 = digits.parse().ok()?;
    let unit = match &text[digits.len()..] {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return None,
    };
    // Past `u32::MAX` seconds (136 years) adding it to the clock overflows.
    let seconds = number
        .checked_mul(unit)
        .filter(|seconds| *seconds <= u64::from(u32::MAX))?;
    Some(Duration::from_secs(seconds))
}

/// The entry `[secrets] name` holds, or why it cannot be used.
pub fn entry(value: &toml::Value) -> Result<Entry, String> {
    if let Some(command) = value.as_str() {
        return Ok(Entry {
            command: command.to_owned(),
            commands: Vec::new(),
            keep: DEFAULT_KEEP,
        });
    }
    let Some(table) = value.as_table() else {
        return Err("expected a command, or a table with `command`".to_owned());
    };
    let command = table
        .get("command")
        .and_then(toml::Value::as_str)
        .ok_or("has no `command` that prints the secret")?;
    let commands = match table.get("for") {
        None => Vec::new(),
        Some(list) => list
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .ok_or("`for` is a list of command names")?,
    };
    let keep = match table.get("keep") {
        None => DEFAULT_KEEP,
        Some(keep) => keep
            .as_str()
            .and_then(parse_keep)
            .ok_or("`keep` is a time like \"15m\", \"1h\" or \"0\"")?,
    };
    if let Some(key) = table
        .keys()
        .find(|key| !["command", "for", "keep"].contains(&key.as_str()))
    {
        return Err(format!(
            "unknown key `{key}`: an entry has `command`, `for` and `keep`"
        ));
    }
    Ok(Entry {
        command: command.to_owned(),
        commands,
        keep,
    })
}

fn entries(shell: &Shell) -> Option<&toml::Table> {
    shell.config.section("secrets")
}

/// Runs the entry's command and returns what it printed, without the
/// final newline. Its stdin and stderr stay on the terminal, so a password
/// prompt still works.
fn read(shell: &Shell, name: &str, entry: &Entry) -> Result<String, ShellError> {
    let failed = |why: String| {
        ShellError::new(
            SECRET_FAILED,
            format!("secret {name}: `{}` {why}", entry.command),
        )
    };
    let mut child = Command::new("/bin/sh")
        .args(["-c", &entry.command])
        .env_clear()
        .envs(shell.vars.exported())
        .current_dir(&shell.cwd)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| failed(format!("did not start: {error}")))?;
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout
            .read_to_string(&mut out)
            .map_err(|error| failed(format!("printed something unreadable: {error}")))?;
    }
    let status = child.wait().map_err(|error| failed(error.to_string()))?;
    if !status.success() {
        return Err(failed(format!("failed ({status})")));
    }
    let value = out.strip_suffix('\n').unwrap_or(&out);
    let value = value.strip_suffix('\r').unwrap_or(value);
    if value.is_empty() {
        return Err(failed("printed nothing".to_owned()));
    }
    Ok(value.to_owned())
}

/// The value of secret `name`, from memory while it is kept.
pub fn value(shell: &mut Shell, name: &str) -> Result<String, ShellError> {
    let Some(raw) = entries(shell).and_then(|table| table.get(name)) else {
        return Err(ShellError::new(
            SECRET_UNKNOWN,
            format!("no secret named {name}: add it under [secrets] in config.toml"),
        ));
    };
    let entry = entry(raw)
        .map_err(|why| ShellError::new(SECRET_FAILED, format!("[secrets] {name}: {why}")))?;
    if let Some((value, until)) = shell.vault.0.get(name)
        && Instant::now() < *until
    {
        return Ok(value.clone());
    }
    let value = read(shell, name, &entry)?;
    if !entry.keep.is_zero() {
        shell.vault.0.insert(
            name.to_owned(),
            (value.clone(), Instant::now() + entry.keep),
        );
    }
    Ok(value)
}

fn assigned(name: &str, value: String) -> Assigned {
    Assigned {
        name: name.to_owned(),
        index: None,
        append: false,
        value: Assignment::Text(value),
    }
}

/// Before a command runs: takes `with NAME... --` off its words and gives
/// it those secrets, plus the ones whose `for` lists it.
pub fn inject(shell: &mut Shell, args: &mut Vec<String>) -> Result<Vec<Assigned>, ShellError> {
    let mut given = Vec::new();
    if args.first().is_some_and(|word| word == "with") {
        let Some(end) = args.iter().position(|word| word == "--") else {
            return Err(ShellError::new(
                WITH_USAGE,
                "usage: with NAME... -- COMMAND [ARGS...]",
            ));
        };
        if end == 1 || end + 1 == args.len() {
            return Err(ShellError::new(
                WITH_USAGE,
                "usage: with NAME... -- COMMAND [ARGS...]",
            ));
        }
        let names: Vec<String> = args.drain(..=end).skip(1).take(end - 1).collect();
        for name in names {
            let value = value(shell, &name)?;
            given.push(assigned(&name, value));
        }
    }
    let Some(program) = args.first() else {
        return Ok(given);
    };
    let program = program.rsplit('/').next().unwrap_or(program).to_owned();
    let wanted: Vec<String> = entries(shell)
        .into_iter()
        .flatten()
        .filter(|(name, _)| !given.iter().any(|done| &done.name == *name))
        .filter(|(_, raw)| entry(raw).is_ok_and(|entry| entry.commands.contains(&program)))
        .map(|(name, _)| name.clone())
        .collect();
    for name in wanted {
        let value = value(shell, &name)?;
        given.push(assigned(&name, value));
    }
    Ok(given)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_debug_print_shows_no_value() {
        let mut cache = Cache::default();
        cache
            .0
            .insert("KEY".to_owned(), ("hunter2".to_owned(), Instant::now()));
        let shown = format!("{cache:?}");
        assert!(shown.contains("KEY") && !shown.contains("hunter2"));
    }

    #[test]
    fn keep_reads_plain_times() {
        assert_eq!(parse_keep("15m"), Some(Duration::from_secs(900)));
        assert_eq!(parse_keep("2h"), Some(Duration::from_secs(7200)));
        assert_eq!(parse_keep("0"), Some(Duration::ZERO));
        assert_eq!(parse_keep("soon"), None);
        assert_eq!(parse_keep("5w"), None);
        // `[secrets] keep` this long would overflow the clock.
        assert_eq!(parse_keep("18446744073709551615"), None);
        assert_eq!(parse_keep("999999999999999999d"), None);
    }

    #[test]
    fn entries_are_a_command_or_a_table() {
        let plain: toml::Value = "pass show x".into();
        assert_eq!(entry(&plain).unwrap().keep, DEFAULT_KEEP);
        let table: toml::Table = r#"x = { command = "op read y", for = ["aider"], keep = "1h" }"#
            .parse()
            .unwrap();
        let read = entry(&table["x"]).unwrap();
        assert_eq!(read.commands, ["aider"]);
        assert_eq!(read.keep, Duration::from_secs(3600));
        let bad: toml::Table = r#"x = { command = "a", fro = ["b"] }"#.parse().unwrap();
        assert!(entry(&bad["x"]).unwrap_err().contains("`fro`"));
        let none: toml::Table = r#"x = { keep = "1h" }"#.parse().unwrap();
        assert!(entry(&none["x"]).is_err());
    }
}
