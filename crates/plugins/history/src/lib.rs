//! `history [-t FORMAT] [n]`: prints the last `n` commands (default 50),
//! oldest first, each with its number, when it started, how long it took
//! and its status when it failed. `-t` sets the time format (`%H:%M`; empty
//! leaves the time out). `history -d N` deletes entry `N`, `history -c`
//! clears the history. Aliases: `hl` pages through the whole history, `hs <text>` searches it,
//! `hsi <text>` searches ignoring case.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::ui::{Colors, Role};
use hzksh_api::{Command, HistoryEntry, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

/// When each command started, unless `-t` says otherwise.
const TIME_FORMAT: &str = "%Y-%m-%d %H:%M";

/// More entries than any history holds: "all of it".
const ALL: usize = 1_000_000;

/// `history [n]`: the last `n` commands (default 50), oldest first.
pub struct History;

impl Plugin for History {
    fn name(&self) -> &'static str {
        "history"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("history", PrintHistory);
        registry.alias("hl", &format!("history {ALL} | less"));
        registry.alias("hs", &format!("history {ALL} | grep"));
        registry.alias("hsi", &format!("history {ALL} | grep -i"));
        Ok(())
    }
}

struct PrintHistory;

impl Command for PrintHistory {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let mut args = &args[1..];
        let mut format = TIME_FORMAT.to_owned();
        if args.first().map(String::as_str) == Some("-t") {
            let Some(given) = args.get(1) else {
                writeln!(io.stderr, "history: -t: missing format, like '%H:%M'")
                    .map_err(PluginError::from)?;
                return Ok(2);
            };
            format.clone_from(given);
            args = &args[2..];
        }
        match args.first().map(String::as_str) {
            Some("-c") => {
                shell.clear_history()?;
                Ok(0)
            }
            Some("-d") => delete(args.get(1), io, shell),
            Some(n) => match n.parse::<usize>() {
                Ok(n) => print(n, &format, io, shell),
                Err(_) => {
                    writeln!(io.stderr, "history: not a number: {n}").map_err(PluginError::from)?;
                    Ok(2)
                }
            },
            None => print(50, &format, io, shell),
        }
    }
}

/// How long a command took: `35ms`, `1.2s`, `2m03s`.
pub fn took(millis: u64) -> String {
    match millis {
        ms if ms < 1000 => format!("{ms}ms"),
        ms if ms < 60_000 => format!("{:.1}s", ms as f64 / 1000.0),
        ms => format!("{}m{:02}s", ms / 60_000, (ms % 60_000) / 1000),
    }
}

/// `started` (milliseconds since 1970) in local time, as `format` says.
fn when(started: Option<i64>, format: &str) -> Option<String> {
    let stamp = jiff::Timestamp::from_millisecond(started?).ok()?;
    let zoned = stamp.to_zoned(jiff::tz::TimeZone::system());
    Some(zoned.strftime(format).to_string())
}

/// The columns after the number: time, duration and status, each padded so
/// the commands line up.
pub fn details(
    entry: &HistoryEntry,
    time: Option<&str>,
    time_width: usize,
    colors: &Colors,
) -> String {
    let mut out = String::new();
    if time_width > 0 {
        let time = time.unwrap_or_default();
        out.push_str(&colors.paint(Role::Muted, &format!("{time:<time_width$}")));
        out.push_str("  ");
    }
    let duration = entry.duration.map(took).unwrap_or_default();
    out.push_str(&colors.paint(Role::Muted, &format!("{duration:>6}")));
    out.push(' ');
    let status = match entry.status {
        Some(status) if status != 0 => format!("✗{status:<3}"),
        _ => "    ".to_owned(),
    };
    out.push_str(&colors.paint(Role::Error, &status));
    out.push(' ');
    out
}

fn print(
    limit: usize,
    format: &str,
    io: &mut Io<'_>,
    shell: &mut dyn Shell,
) -> Result<i32, PluginError> {
    let colors = Colors::new(shell, io.color);
    let entries = shell.history_entries(limit);
    if entries.iter().any(|entry| entry.number.is_some()) {
        let times: Vec<Option<String>> = entries
            .iter()
            .map(|entry| {
                (!format.is_empty())
                    .then(|| when(entry.started, format))
                    .flatten()
            })
            .collect();
        let width = match format.is_empty() {
            true => 0,
            false => times
                .iter()
                .flatten()
                .map(|time| time.chars().count())
                .max()
                .unwrap_or(0),
        };
        for (entry, time) in entries.iter().zip(&times).rev() {
            let number = entry.number.map(|n| format!("{n:>5}")).unwrap_or_default();
            let number = colors.paint(Role::Muted, &number);
            let details = details(entry, time.as_deref(), width, &colors);
            writeln!(io.stdout, "{number}  {details}{}", entry.command)
                .map_err(PluginError::from)?;
        }
        return Ok(0);
    }
    for (number, entry) in shell.history_numbered(limit).iter().rev() {
        let number = format!("{number:>5}");
        let number = colors.paint(Role::Muted, &number);
        writeln!(io.stdout, "{number}  {entry}").map_err(PluginError::from)?;
    }
    Ok(0)
}

/// `history -d N`: removes entry `N`, as `history` numbers it.
fn delete(
    number: Option<&String>,
    io: &mut Io<'_>,
    shell: &mut dyn Shell,
) -> Result<i32, PluginError> {
    let Some(text) = number else {
        writeln!(io.stderr, "history: -d: missing entry number").map_err(PluginError::from)?;
        return Ok(2);
    };
    let Ok(number) = text.parse::<i64>() else {
        writeln!(io.stderr, "history: -d: not a number: {text}").map_err(PluginError::from)?;
        return Ok(2);
    };
    if shell.delete_history(number)? {
        return Ok(0);
    }
    writeln!(io.stderr, "history: {number}: no such entry").map_err(PluginError::from)?;
    Ok(1)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    /// A history of numbered entries, newest first.
    struct Fake(PathBuf, Vec<(i64, String)>);

    impl Shell for Fake {
        fn cwd(&self) -> &Path {
            &self.0
        }
        fn chdir(&mut self, _: &Path) -> Result<(), PluginError> {
            Ok(())
        }
        fn var(&self, _: &str) -> Option<String> {
            None
        }
        fn set_var(&mut self, _: &str, _: &str, _: bool) {}
        fn unset_var(&mut self, _: &str) {}
        fn last_status(&self) -> i32 {
            0
        }
        fn history(&self, limit: usize) -> Vec<String> {
            self.history_numbered(limit)
                .into_iter()
                .map(|(_, e)| e)
                .collect()
        }
        fn history_numbered(&self, limit: usize) -> Vec<(i64, String)> {
            self.1.iter().take(limit).cloned().collect()
        }
        fn clear_history(&mut self) -> Result<(), PluginError> {
            self.1.clear();
            Ok(())
        }
        fn delete_history(&mut self, number: i64) -> Result<bool, PluginError> {
            let before = self.1.len();
            self.1.retain(|(n, _)| *n != number);
            Ok(self.1.len() < before)
        }
        fn env(&self) -> Vec<(String, String)> {
            Vec::new()
        }
    }

    fn run(shell: &mut Fake, args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let (mut stdin, mut stdout, mut stderr) = (std::io::empty(), Vec::new(), Vec::new());
        let mut io = Io {
            stdin: &mut stdin,
            stdout: &mut stdout,
            stderr: &mut stderr,
            color: false,
        };
        let status = PrintHistory.run(&args, &mut io, shell).unwrap();
        let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
        (status, text(stdout), text(stderr))
    }

    #[test]
    fn details_line_up_and_show_failures() {
        let entry = |duration: u64, status: i64| HistoryEntry {
            duration: Some(duration),
            status: Some(status),
            ..HistoryEntry::default()
        };
        let colors = Colors::default();
        assert_eq!(details(&entry(35, 0), None, 0, &colors), "  35ms      ");
        assert_eq!(
            details(&entry(1250, 2), Some("12:00"), 5, &colors),
            "12:00    1.2s ✗2   "
        );
        assert_eq!(took(123_000), "2m03s");
    }

    #[test]
    fn numbers_stay_with_entries_and_entries_can_go() {
        let entries = [(7, "ls"), (5, "pwd"), (4, "cd /")];
        let entries = entries.iter().map(|(n, e)| (*n, (*e).to_owned())).collect();
        let mut shell = Fake(PathBuf::from("/"), entries);
        assert_eq!(
            run(&mut shell, &["history"]).1,
            "    4  cd /\n    5  pwd\n    7  ls\n"
        );
        assert_eq!(run(&mut shell, &["history", "-d", "5"]).0, 0);
        assert_eq!(
            run(&mut shell, &["history", "2"]).1,
            "    4  cd /\n    7  ls\n"
        );
        let (status, _, error) = run(&mut shell, &["history", "-d", "5"]);
        assert_eq!((status, error.as_str()), (1, "history: 5: no such entry\n"));
        assert_eq!(run(&mut shell, &["history", "-d", "x"]).0, 2);
        assert_eq!(run(&mut shell, &["history", "-c"]).0, 0);
        assert_eq!(run(&mut shell, &["history"]).1, "");
    }
}
