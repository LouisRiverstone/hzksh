//! `hzksh history import [FILE...]`: brings the history of another shell
//! into hzksh's, so moving over does not start from an empty Up arrow.
//!
//! Understands plain files (one command per line, `#<time>` lines before a
//! command), files of `: <time>:<seconds>;command` lines (commands
//! continued with a trailing `\`, special bytes escaped) and files of
//! `- cmd: command` / `  when: <time>` entries.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use reedline::{
    History, HistoryItem, HistoryTimestamp, SearchDirection, SearchQuery, SqliteBackedHistory,
};

use crate::ShellError;

/// One imported command and when it ran, in seconds since the epoch.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub command: String,
    pub time: Option<i64>,
}

/// The byte that escapes special bytes in `: <time>:<seconds>;` files: the
/// next byte is the real one with bit 5 flipped.
const ESCAPE: u8 = 0x83;

fn unescape(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut iter = bytes.iter();
    while let Some(&byte) = iter.next() {
        match (byte, iter.as_slice().first()) {
            (ESCAPE, Some(&next)) => {
                out.push(next ^ 0x20);
                iter.next();
            }
            _ => out.push(byte),
        }
    }
    out
}

/// A line as text: one that is UTF-8 is taken as it is (`ƒ` holds the
/// escape byte; escaping a UTF-8 character leaves it invalid), else its
/// escapes are undone.
fn decode(line: &[u8]) -> String {
    match std::str::from_utf8(line) {
        Ok(text) => text.to_owned(),
        Err(_) => String::from_utf8_lossy(&unescape(line)).into_owned(),
    }
}

/// `: 1700000000:0;command` as its time and command.
fn timed_line(line: &str) -> Option<(i64, &str)> {
    let rest = line.strip_prefix(": ")?;
    let (stamp, command) = rest.split_once(';')?;
    let (time, _) = stamp.split_once(':')?;
    Some((time.trim().parse().ok()?, command))
}

/// Whether `line` continues on the next one: it ends in an odd number of
/// backslashes.
fn continues(line: &str) -> bool {
    line.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1
}

/// `\n` and `\\` in a `- cmd:` value.
fn unescape_listed(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (c, chars.clone().next()) {
            ('\\', Some('n')) => {
                out.push('\n');
                chars.next();
            }
            ('\\', Some('\\')) => {
                out.push('\\');
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

fn parse_listed(text: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    for line in text.lines() {
        if let Some(command) = line.strip_prefix("- cmd: ") {
            entries.push(Entry {
                command: unescape_listed(command),
                time: None,
            });
        } else if let Some(time) = line.trim_start().strip_prefix("when: ")
            && let Some(last) = entries.last_mut()
        {
            last.time = time.trim().parse().ok();
        }
    }
    entries
}

/// One command per line, each one timed (`: <time>:<seconds>;`), after a
/// `#<time>` line, or bare: a file may mix them. Where it has timed ones, a
/// line ending in `\` goes on in the next.
fn parse_lines(bytes: &[u8]) -> Vec<Entry> {
    let lines = || {
        bytes
            .split(|b| *b == b'\n')
            .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
    };
    let timed = lines().any(|line| timed_line(&String::from_utf8_lossy(line)).is_some());
    let mut entries: Vec<Entry> = Vec::new();
    let (mut open, mut stamp) = (false, None);
    for line in lines() {
        let line = match timed {
            true => decode(line),
            false => String::from_utf8_lossy(line).into_owned(),
        };
        if open && let Some(last) = entries.last_mut() {
            last.command.push('\n');
            last.command.push_str(&line);
        } else if let Some((time, command)) = timed_line(&line) {
            entries.push(Entry {
                command: command.to_owned(),
                time: Some(time),
            });
        } else if let Some(time) = line.strip_prefix('#')
            && let Ok(time) = time.trim().parse::<i64>()
        {
            stamp = Some(time);
            continue;
        } else {
            entries.push(Entry {
                command: line.clone(),
                time: stamp.take(),
            });
        }
        open = timed && continues(&line);
        if open && let Some(last) = entries.last_mut() {
            last.command.pop();
        }
    }
    entries
}

/// The commands in a history file, oldest first, in whichever format it is.
pub fn parse(bytes: &[u8]) -> Vec<Entry> {
    let entries = if bytes.starts_with(b"- cmd: ") {
        parse_listed(&String::from_utf8_lossy(bytes))
    } else {
        parse_lines(bytes)
    };
    entries
        .into_iter()
        .map(|entry| Entry {
            command: entry.command.trim().to_owned(),
            time: entry.time,
        })
        .filter(|entry| !entry.command.is_empty())
        .collect()
}

/// The history files found in `home` when none are named.
fn default_files(home: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::env::var_os("HISTFILE")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    files.push(home.join(".bash_history"));
    files.retain(|file| file.is_file());
    files.dedup();
    files
}

/// `hzksh history import [FILE...]`
pub fn run(args: &[String]) -> Result<(), ShellError> {
    let usage = || ShellError::new("USAGE", "usage: hzksh history import [FILE...]");
    let Some((command, files)) = args.split_first() else {
        return Err(usage());
    };
    if command != "import" {
        return Err(usage());
    }
    let home = std::env::var("HOME").ok().filter(|home| !home.is_empty());
    let Some(target) = crate::editor::history_path(home.as_deref()) else {
        return Err(ShellError::new(
            "HISTORY_UNAVAILABLE",
            "no history file: HOME is not set",
        ));
    };
    let files: Vec<PathBuf> = match files.is_empty() {
        true => home
            .map(|home| default_files(Path::new(&home)))
            .unwrap_or_default(),
        false => files.iter().map(PathBuf::from).collect(),
    };
    if files.is_empty() {
        return Err(ShellError::new(
            "HISTORY_IMPORT_NOTHING",
            "no history file found: name one, as in `hzksh history import ~/.bash_history`",
        ));
    }
    crate::editor::keep_private(&target);
    let mut history = SqliteBackedHistory::with_file(target.clone(), None, None)
        .map_err(|error| ShellError::new("HISTORY_UNAVAILABLE", error.to_string()))?;
    let mut known: HashSet<String> = history
        .search(SearchQuery::everything(SearchDirection::Forward, None))
        .unwrap_or_default()
        .into_iter()
        .map(|item| item.command_line)
        .collect();
    for file in &files {
        let bytes = std::fs::read(file).map_err(|error| {
            ShellError::new(
                "HISTORY_IMPORT_UNREADABLE",
                format!("{}: {error}", file.display()),
            )
        })?;
        let entries = parse(&bytes);
        let total = entries.len();
        // A command run many times is kept once, at its last run: that is
        // where Up finds it.
        let mut fresh: Vec<Entry> = entries
            .into_iter()
            .rev()
            .filter(|entry| known.insert(entry.command.clone()))
            .collect();
        fresh.reverse();
        let mut added = 0usize;
        for entry in fresh {
            let mut item = HistoryItem::from_command_line(entry.command);
            item.start_timestamp = entry
                .time
                .map(|seconds| HistoryTimestamp::from_millis(seconds.saturating_mul(1000)));
            history
                .save(item)
                .map_err(|error| ShellError::new("HISTORY_UNAVAILABLE", error.to_string()))?;
            added += 1;
        }
        println!(
            "{}{}: {added} commands added, of {total} (the others repeat or were already there)",
            crate::theme::icon_prefix(hzksh_api::icons::MSG_OK),
            file.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(text: &[u8]) -> Vec<(String, Option<i64>)> {
        parse(text)
            .into_iter()
            .map(|entry| (entry.command, entry.time))
            .collect()
    }

    #[test]
    fn plain_files_with_and_without_times() {
        assert_eq!(
            commands(b"ls\n#1700000000\ngit status\n\necho a\n"),
            [
                ("ls".to_owned(), None),
                ("git status".to_owned(), Some(1_700_000_000)),
                ("echo a".to_owned(), None),
            ]
        );
    }

    #[test]
    fn timed_lines_continued_and_escaped() {
        let text = b": 1700000000:0;ls -la\n: 1700000005:2;for i in 1 2; do\\\necho $i\\\ndone\n: 1700000009:0;echo \x83\xa3\n";
        let parsed = commands(text);
        assert_eq!(parsed[0], ("ls -la".to_owned(), Some(1_700_000_000)));
        assert_eq!(
            parsed[1],
            (
                "for i in 1 2; do\necho $i\ndone".to_owned(),
                Some(1_700_000_005)
            )
        );
        assert_eq!(
            parsed[2].0, "echo \u{fffd}",
            "a lone escaped byte is not UTF-8"
        );
        assert_eq!(parsed.len(), 3);
    }

    #[test]
    fn escaped_bytes_rebuild_utf8() {
        // "ã" is C3 A3: 83 83 is the escaped form of A3.
        assert_eq!(commands(b": 1:0;echo \xc3\x83\x83\n")[0].0, "echo ã");
    }

    #[test]
    fn a_file_may_mix_formats() {
        assert_eq!(
            commands(b"ls\n: 1700000000:0;cd /\n#1700000001\npwd\n"),
            [
                ("ls".to_owned(), None),
                ("cd /".to_owned(), Some(1_700_000_000)),
                ("pwd".to_owned(), Some(1_700_000_001)),
            ]
        );
    }

    #[test]
    fn utf8_with_the_escape_byte_is_left_alone() {
        // "ƒ" is C6 92, "Ã" is C3 83.
        let parsed = commands(": 1:0;echo ƒ Ã x\n".as_bytes());
        assert_eq!(parsed[0].0, "echo ƒ Ã x");
    }

    #[test]
    fn listed_entries() {
        let text = b"- cmd: git push\n  when: 1700000000\n- cmd: echo a\\nb\n  when: 1700000001\n  paths:\n    - x\n";
        assert_eq!(
            commands(text),
            [
                ("git push".to_owned(), Some(1_700_000_000)),
                ("echo a\nb".to_owned(), Some(1_700_000_001)),
            ]
        );
    }
}
