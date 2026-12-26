//! `hzksh stats [--here] [--days N] [--top N]`: what the history says about
//! how the shell is used: the commands run most, the slowest and the ones
//! that fail most.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reedline::{History, SearchDirection, SearchQuery, SqliteBackedHistory};

use crate::ShellError;

const USAGE: &str = "usage: hzksh stats [--here] [--days N] [--top N]";

/// One command as the history has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub command: String,
    pub duration: Option<Duration>,
    pub status: Option<i64>,
    /// Seconds since the epoch.
    pub started: Option<i64>,
}

/// The program a command line runs: its first word, past `sudo`, `env`
/// assignments and the like.
pub fn program(line: &str) -> Option<&str> {
    line.split_whitespace().find(|word| {
        !matches!(
            *word,
            "sudo" | "doas" | "time" | "nohup" | "command" | "env" | "exec"
        ) && !word.contains('=')
    })
}

#[derive(Debug, Default, PartialEq)]
pub struct Counts {
    pub runs: usize,
    pub failed: usize,
    pub timed: usize,
    pub total: Duration,
}

/// Counts per program, and the total of commands counted.
pub fn count(runs: &[Run]) -> HashMap<String, Counts> {
    let mut by_program: HashMap<String, Counts> = HashMap::new();
    for run in runs {
        let Some(name) = program(&run.command) else {
            continue;
        };
        let counts = by_program.entry(name.to_owned()).or_default();
        counts.runs += 1;
        if run.status.is_some_and(|status| status != 0) {
            counts.failed += 1;
        }
        if let Some(duration) = run.duration {
            counts.timed += 1;
            counts.total += duration;
        }
    }
    by_program
}

fn human(duration: Duration) -> String {
    let secs = duration.as_secs_f64();
    match secs {
        s if s < 1.0 => format!("{:.0} ms", s * 1000.0),
        s if s < 60.0 => format!("{s:.1} s"),
        s => format!("{:.0}m {:.0}s", (s / 60.0).floor(), s % 60.0),
    }
}

/// The three tables, `top` rows each.
pub fn report(by_program: &HashMap<String, Counts>, top: usize, total: usize) -> String {
    let mut out = String::new();
    let mut used: Vec<(&String, &Counts)> = by_program.iter().collect();
    used.sort_by(|a, b| b.1.runs.cmp(&a.1.runs).then(a.0.cmp(b.0)));
    out.push_str(&format!("Most used ({total} commands)\n"));
    for (name, counts) in used.iter().take(top) {
        let share = counts.runs as f64 * 100.0 / total.max(1) as f64;
        out.push_str(&format!("  {:>6}  {share:>4.1}%  {name}\n", counts.runs));
    }
    let mut slow: Vec<(&String, Duration)> = by_program
        .iter()
        .filter(|(_, counts)| counts.timed >= 2)
        .map(|(name, counts)| {
            (
                name,
                counts.total / u32::try_from(counts.timed).unwrap_or(1),
            )
        })
        .collect();
    slow.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    if !slow.is_empty() {
        out.push_str("\nSlowest on average (run 2 times or more)\n");
        for (name, average) in slow.iter().take(top) {
            out.push_str(&format!("  {:>8}  {name}\n", human(*average)));
        }
    }
    let mut failing: Vec<(&String, &Counts)> = by_program
        .iter()
        .filter(|(_, counts)| counts.failed > 0)
        .collect();
    failing.sort_by(|a, b| b.1.failed.cmp(&a.1.failed).then(a.0.cmp(b.0)));
    if !failing.is_empty() {
        out.push_str("\nFail most\n");
        for (name, counts) in failing.iter().take(top) {
            let rate = counts.failed as f64 * 100.0 / counts.runs as f64;
            out.push_str(&format!(
                "  {:>6}  {rate:>5.1}% of {:<6} {name}\n",
                counts.failed, counts.runs
            ));
        }
    }
    out
}

fn number(args: &[String], index: usize) -> Result<u64, ShellError> {
    args.get(index + 1)
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| ShellError::new("USAGE", USAGE))
}

/// The commands of the history, oldest first: only those run in `cwd`
/// when given, only those started after `since` (seconds since the
/// epoch) when given.
pub fn read(cwd: Option<&std::path::Path>, since: Option<u64>) -> Result<Vec<Run>, ShellError> {
    let home = std::env::var("HOME").ok();
    let file = crate::editor::history_path(home.as_deref())
        .filter(|file| file.exists())
        .ok_or_else(|| ShellError::new("HISTORY_UNAVAILABLE", "no history yet"))?;
    let history = SqliteBackedHistory::with_file(file, None, None)
        .map_err(|error| ShellError::new("HISTORY_UNAVAILABLE", error.to_string()))?;
    let mut query = SearchQuery::everything(SearchDirection::Forward, None);
    query.filter.cwd_exact = cwd.map(|cwd| cwd.to_string_lossy().into_owned());
    Ok(history
        .search(query)
        .unwrap_or_default()
        .into_iter()
        .map(|item| Run {
            command: item.command_line,
            duration: item.duration,
            status: item.exit_status,
            started: item.start_timestamp.map(|time| time.to_millis() / 1000),
        })
        .filter(|run| match (since, run.started) {
            (Some(since), Some(started)) => u64::try_from(started).is_ok_and(|s| s >= since),
            (Some(_), None) => false,
            (None, _) => true,
        })
        .collect())
}

/// `hzksh stats`
pub fn run(args: &[String]) -> Result<(), ShellError> {
    let mut here = false;
    let mut days: Option<u64> = None;
    let mut top = 10;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--here" => here = true,
            "--days" => {
                days = Some(number(args, index)?);
                index += 1;
            }
            "--top" => {
                top = usize::try_from(number(args, index)?).unwrap_or(10);
                index += 1;
            }
            _ => return Err(ShellError::new("USAGE", USAGE)),
        }
        index += 1;
    }
    let since = days.map(|days| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        now.as_secs().saturating_sub(days * 86_400)
    });
    let cwd = match here {
        true => Some(
            std::env::current_dir().map_err(|error| ShellError::new("CWD", error.to_string()))?,
        ),
        false => None,
    };
    let runs = read(cwd.as_deref(), since)?;
    if runs.is_empty() {
        match days {
            Some(days) => println!(
                "no commands with a start time in the last {days} days (commands run before \
                 hzksh 0.9 have none)"
            ),
            None => println!("no commands in the history for that"),
        }
        return Ok(());
    }
    let counted = count(&runs);
    let total = counted.values().map(|counts| counts.runs).sum();
    print!("{}", report(&counted, top, total));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: &str, ms: u64, status: i64) -> Run {
        Run {
            command: command.to_owned(),
            duration: Some(Duration::from_millis(ms)),
            status: Some(status),
            started: None,
        }
    }

    #[test]
    fn commands_count_by_program() {
        assert_eq!(program("sudo FOO=1 apt install jq"), Some("apt"));
        let runs = [
            run("git status", 20, 0),
            run("git push", 2000, 1),
            run("cargo test", 9000, 0),
            run("cargo test -q", 7000, 101),
        ];
        let counted = count(&runs);
        assert_eq!(counted["git"].runs, 2);
        assert_eq!(counted["cargo"].failed, 1);
        let text = report(&counted, 5, 4);
        assert!(text.starts_with("Most used (4 commands)\n       2  50.0%  cargo\n"));
        assert!(text.contains("     8.0 s  cargo\n"));
        assert!(text.contains("      1   50.0% of 2      cargo\n"));
    }
}
