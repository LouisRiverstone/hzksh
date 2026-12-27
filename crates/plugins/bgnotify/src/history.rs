//! The notices the shell showed, for `notifs`: the last [`KEEP`] in
//! `$XDG_STATE_HOME/hzksh/notifs`, one per line, each with when, what made
//! it (`timer`, `remind`, `later`, `waitfor`, `pomodoro`, `command`), the
//! status when there is one, the command that made it and its text. Shells
//! and their background jobs add to the file at the same time, so each
//! addition holds a lock beside it and replaces the file whole.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many notices are kept.
pub const KEEP: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Unix seconds.
    pub at: u64,
    pub source: String,
    pub status: Option<i32>,
    /// The line that made it, to run again.
    pub command: String,
    pub text: String,
}

impl Notice {
    /// A notice made now.
    pub fn now(source: &str, status: Option<i32>, command: &str, text: &str) -> Notice {
        Notice {
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_secs())
                .unwrap_or(0),
            source: source.to_owned(),
            status,
            command: command.to_owned(),
            text: text.to_owned(),
        }
    }
}

/// Where the notices are kept.
pub fn file(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let base = var("XDG_STATE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| Path::new(&home).join(".local/state")))?;
    Some(base.join("hzksh/notifs"))
}

/// A field on one line: tabs and line ends would split it.
fn field(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

/// `AT\tSOURCE\tSTATUS\tCOMMAND\tTEXT`, `-` for no status.
pub fn line(notice: &Notice) -> String {
    let status = notice
        .status
        .map_or_else(|| "-".to_owned(), |status| status.to_string());
    format!(
        "{}\t{}\t{status}\t{}\t{}\n",
        notice.at,
        field(&notice.source),
        field(&notice.command),
        field(&notice.text)
    )
}

/// The notices of the file's text, oldest first; broken lines are skipped.
pub fn parse(text: &str) -> Vec<Notice> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(5, '\t');
            let at = fields.next()?.parse().ok()?;
            let source = fields.next()?.to_owned();
            let status = match fields.next()? {
                "-" => None,
                status => Some(status.parse().ok()?),
            };
            let command = fields.next()?.to_owned();
            let text = fields.next()?.to_owned();
            Some(Notice {
                at,
                source,
                status,
                command,
                text,
            })
        })
        .collect()
}

/// The notices kept, oldest first.
pub fn read(var: &dyn Fn(&str) -> Option<String>) -> Vec<Notice> {
    file(var)
        .and_then(|file| fs::read_to_string(file).ok())
        .map(|text| parse(&text))
        .unwrap_or_default()
}

/// `old` with `notice` added, only the last [`KEEP`] kept.
pub fn appended(old: &str, notice: &Notice) -> String {
    let notices = parse(old);
    let skip = (notices.len() + 1).saturating_sub(KEEP);
    let mut text: String = notices.iter().skip(skip).map(line).collect();
    text.push_str(&line(notice));
    text
}

/// Adds `notice` to the file. Failing to keep it never stops the notice.
pub fn record(var: &dyn Fn(&str) -> Option<String>, notice: &Notice) {
    let Some(path) = file(var) else {
        return;
    };
    let _ = write(&path, notice);
}

fn write(path: &Path, notice: &Notice) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    let old = fs::read_to_string(path).unwrap_or_default();
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let written = File::create(&temporary).and_then(|mut file| {
        file.write_all(appended(&old, notice).as_bytes())?;
        file.sync_all()
    });
    let renamed = written.and_then(|()| fs::rename(&temporary, path));
    if renamed.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    renamed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(at: u64) -> Notice {
        Notice {
            at,
            source: "timer".to_owned(),
            status: None,
            command: "timer 1m 'tea'".to_owned(),
            text: "tea".to_owned(),
        }
    }

    #[test]
    fn a_notice_round_trips_through_its_line() {
        let mut long = notice(5);
        long.source = "command".to_owned();
        long.status = Some(2);
        long.command = "make\tall".to_owned();
        long.text = "make failed\nafter 1m".to_owned();
        let text = line(&notice(4)) + &line(&long) + "broken\n1\tx\tnot a number\tc\tt\n";
        let read = parse(&text);
        assert_eq!(read.len(), 2);
        assert_eq!(read[0], notice(4));
        assert_eq!(read[1].status, Some(2));
        assert_eq!(read[1].command, "make all");
        assert_eq!(read[1].text, "make failed after 1m");
    }

    #[test]
    fn only_the_last_ones_are_kept() {
        let old: String = (0..KEEP as u64).map(|at| line(&notice(at))).collect();
        let kept = parse(&appended(&old, &notice(999)));
        assert_eq!(kept.len(), KEEP);
        assert_eq!(kept[0].at, 1);
        assert_eq!(kept[KEEP - 1].at, 999);
    }

    #[test]
    fn recording_adds_to_the_file_under_the_state_folder() {
        let dir = hzksh_testdir::TempDir::new("notifs");
        let state = dir.display().to_string();
        let var = |name: &str| (name == "XDG_STATE_HOME").then(|| state.clone());
        record(&var, &notice(1));
        record(&var, &notice(2));
        let kept = read(&var);
        let leftovers: Vec<_> = fs::read_dir(dir.join("hzksh"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert_eq!(kept, vec![notice(1), notice(2)]);
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }
}
