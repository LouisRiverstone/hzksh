//! `every`, `retry` and `bench`: run a command again and again. The command
//! is the rest of the line (`every 2s df -h`), or one quoted string that is
//! shell code (`every 1s 'ps aux | grep node'`). Ctrl+C stops them.

use std::io::Write;
use std::time::{Duration, Instant};

use super::io_error;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

fn usage(message: &str) -> ShellError {
    ShellError::new("BUILTIN_USAGE", message.to_owned())
}

/// `2s`, `500ms`, `1.5`, `1m` (a bare number is seconds).
pub fn duration(text: &str) -> Option<Duration> {
    let (number, unit) = match text.find(|c: char| c.is_ascii_alphabetic()) {
        Some(at) => text.split_at(at),
        None => (text, "s"),
    };
    let value: f64 = number
        .parse()
        .ok()
        .filter(|value: &f64| *value >= 0.0 && value.is_finite())?;
    let seconds = match unit {
        "ms" => value / 1000.0,
        "s" => value,
        "m" => value * 60.0,
        "h" => value * 3600.0,
        _ => return None,
    };
    // Past `u32::MAX` seconds (136 years) adding it to the clock overflows.
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|time| time.as_secs() <= u64::from(u32::MAX))
}

/// `12.3 ms`, `1.20 s`, `850 µs`.
pub fn human(time: Duration) -> String {
    let seconds = time.as_secs_f64();
    match seconds {
        s if s >= 1.0 => format!("{s:.2} s"),
        s if s >= 0.001 => format!("{:.1} ms", s * 1000.0),
        s => format!("{:.0} µs", s * 1_000_000.0),
    }
}

/// The shell code to run: one argument as is, several quoted word by word.
pub(super) fn code(words: &[String]) -> String {
    match words {
        [one] => one.clone(),
        _ => words
            .iter()
            .map(|word| super::core::quote(word))
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// Sleeps `time`, waking for Ctrl+C; `false` when interrupted.
pub(super) fn pause(time: Duration) -> bool {
    let until = Instant::now() + time;
    while Instant::now() < until {
        if jobs::interrupted() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20).min(until - Instant::now()));
    }
    !jobs::interrupted()
}

/// The options found (letter and value) and the command after them.
type Split<'a> = (Vec<(char, &'a str)>, &'a [String]);

/// Splits `-x VALUE` options (each letter in `takes`) from the command.
fn options<'a>(args: &'a [String], takes: &str) -> Result<Split<'a>, ShellError> {
    let mut found = Vec::new();
    let mut rest = &args[1..];
    while let Some(first) = rest.first() {
        let mut letters = first.chars();
        let (Some('-'), Some(letter), None) = (letters.next(), letters.next(), letters.next())
        else {
            break;
        };
        if !takes.contains(letter) {
            break;
        }
        let value = rest
            .get(1)
            .ok_or_else(|| usage(&format!("-{letter} needs a value")))?;
        found.push((letter, value.as_str()));
        rest = &rest[2..];
    }
    if rest.first().is_some_and(|word| word == "--") {
        rest = &rest[1..];
    }
    Ok((found, rest))
}

fn count(value: &str, name: &str) -> Result<u32, ShellError> {
    value
        .parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| usage(&format!("{name}: {value}: not a count")))
}

/// Lines of `now` that are new or differ from the same line of `before`,
/// marked.
pub fn mark_changes(before: Option<&str>, now: &str) -> Vec<(bool, String)> {
    let old: Vec<&str> = before
        .map(|text| text.lines().collect())
        .unwrap_or_default();
    now.lines()
        .enumerate()
        .map(|(at, line)| {
            (
                before.is_some() && old.get(at) != Some(&line),
                line.to_owned(),
            )
        })
        .collect()
}

/// `every [-n COUNT] INTERVAL COMMAND`: runs the command every interval on a
/// cleared screen, the lines that changed since the last run in reverse.
pub fn every(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    const USAGE: &str = "usage: every [-n COUNT] INTERVAL COMMAND...";
    let (found, rest) = options(args, "n")?;
    let times = match found.iter().find(|(letter, _)| *letter == 'n') {
        Some((_, value)) => Some(count(value, "every")?),
        None => None,
    };
    let [interval, command @ ..] = rest else {
        return Err(usage(USAGE));
    };
    if command.is_empty() {
        return Err(usage(USAGE));
    }
    let typed = interval;
    // `every 0` would run it again and again with no pause.
    let interval = duration(interval)
        .filter(|interval| !interval.is_zero())
        .ok_or_else(|| usage(&format!("every: {interval}: not a time like 2s or 500ms")))?;
    let code = code(command);
    // A folder nobody else could have made first: a name in the shared
    // temporary directory could be a link to one of the user's files.
    let dir = crate::fsx::private_temp_dir("hzksh-every")
        .map_err(|error| ShellError::new("EVERY_TEMP", error.to_string()))?;
    let file = dir.join("output");
    let quoted = super::core::quote(&file.to_string_lossy());
    let screen =
        std::io::IsTerminal::is_terminal(&std::io::stdout()) && crate::error::no_color_unset();
    let mut previous: Option<String> = None;
    let mut runs = 0;
    // A write that fails ends the loop too: the folder goes either way.
    let mut run = || -> Result<i32, ShellError> {
        Ok(loop {
            let started = jiff::Zoned::now().strftime("%H:%M:%S").to_string();
            let status = crate::exec::run_line(shell, &format!("{{ {code}\n}} > {quoted} 2>&1"));
            let output = std::fs::read_to_string(&file).unwrap_or_default();
            if screen {
                write!(io.stdout, "\x1b[H\x1b[2J").map_err(io_error)?;
            }
            let header = format!("every {typed}: {code}    {started}");
            writeln!(io.stdout, "{header}\n").map_err(io_error)?;
            for (changed, line) in mark_changes(previous.as_deref(), &output) {
                match changed && screen {
                    true => writeln!(io.stdout, "\x1b[7m{line}\x1b[27m"),
                    false => writeln!(io.stdout, "{line}"),
                }
                .map_err(io_error)?;
            }
            io.stdout.flush().map_err(io_error)?;
            previous = Some(output);
            runs += 1;
            if times.is_some_and(|times| runs >= times) {
                break status;
            }
            if !pause(interval) {
                break jobs::STATUS_INTERRUPTED;
            }
        })
    };
    let status = run();
    let _ = std::fs::remove_dir_all(&dir);
    status
}

/// `retry [-n TIMES] [-d DELAY] COMMAND`: runs the command until it works,
/// at most TIMES (5) in all, waiting DELAY (1s), then twice as long each
/// time, up to a minute.
pub fn retry(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    const USAGE: &str = "usage: retry [-n TIMES] [-d DELAY] COMMAND...";
    let (found, command) = options(args, "nd")?;
    if command.is_empty() {
        return Err(usage(USAGE));
    }
    let mut times = 5;
    let mut delay = Duration::from_secs(1);
    for (letter, value) in found {
        match letter {
            'n' => times = count(value, "retry")?,
            _ => {
                delay = duration(value)
                    .ok_or_else(|| usage(&format!("retry: {value}: not a time like 2s")))?
            }
        }
    }
    let code = code(command);
    let mut attempt = 1;
    loop {
        let status = crate::exec::run_line(shell, &code);
        if status == 0 || attempt >= times || jobs::interrupted() {
            return Ok(status);
        }
        writeln!(
            io.stderr,
            "retry: exit {status}; attempt {} of {times} in {}",
            attempt + 1,
            human(delay)
        )
        .map_err(io_error)?;
        if !pause(delay) {
            return Ok(jobs::STATUS_INTERRUPTED);
        }
        delay = (delay * 2).min(Duration::from_secs(60));
        attempt += 1;
    }
}

/// Mean, smallest, largest and standard deviation of `times`.
pub fn stats(times: &[Duration]) -> (Duration, Duration, Duration, Duration) {
    let seconds: Vec<f64> = times.iter().map(Duration::as_secs_f64).collect();
    let n = seconds.len().max(1) as f64;
    let mean = seconds.iter().sum::<f64>() / n;
    let variance = seconds.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / n;
    let pick = |f: fn(f64, f64) -> f64| seconds.iter().copied().reduce(f).unwrap_or(0.0);
    (
        Duration::from_secs_f64(mean),
        Duration::from_secs_f64(pick(f64::min)),
        Duration::from_secs_f64(pick(f64::max)),
        Duration::from_secs_f64(variance.sqrt()),
    )
}

/// `bench [-n RUNS] [-w WARMUP] COMMAND`: runs the command RUNS (10) times,
/// its output thrown away, after WARMUP (0) runs not counted.
pub fn bench(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    const USAGE: &str = "usage: bench [-n RUNS] [-w WARMUP] COMMAND...";
    let (found, command) = options(args, "nw")?;
    if command.is_empty() {
        return Err(usage(USAGE));
    }
    let mut runs = 10;
    let mut warmup = 0;
    for (letter, value) in found {
        match letter {
            'n' => runs = count(value, "bench")?,
            _ => {
                warmup = value
                    .parse::<u32>()
                    .map_err(|_| usage(&format!("bench: {value}: not a count")))?
            }
        }
    }
    let code = format!("{{ {}\n}} >/dev/null 2>&1", code(command));
    let mut times = Vec::new();
    let mut failed = 0;
    for run in 0..warmup + runs {
        let started = Instant::now();
        let status = crate::exec::run_line(shell, &code);
        let took = started.elapsed();
        if jobs::interrupted() {
            return Ok(jobs::STATUS_INTERRUPTED);
        }
        if run < warmup {
            continue;
        }
        failed += u32::from(status != 0);
        times.push(took);
    }
    let (mean, min, max, deviation) = stats(&times);
    writeln!(
        io.stdout,
        "{runs} runs: {} ± {}  (min {}, max {})",
        human(mean),
        human(deviation),
        human(min),
        human(max)
    )
    .map_err(io_error)?;
    if failed > 0 {
        writeln!(io.stdout, "{failed} of them failed").map_err(io_error)?;
    }
    Ok(i32::from(failed > 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_their_text() {
        assert_eq!(duration("2s"), Some(Duration::from_secs(2)));
        assert_eq!(duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(duration("1.5"), Some(Duration::from_millis(1500)));
        assert_eq!(duration("1m"), Some(Duration::from_secs(60)));
        assert_eq!(duration("2x"), None);
        assert_eq!(duration("-1"), None);
        assert_eq!(human(Duration::from_millis(1200)), "1.20 s");
        assert_eq!(human(Duration::from_micros(12_300)), "12.3 ms");
        assert_eq!(human(Duration::from_micros(850)), "850 µs");
    }

    #[test]
    fn changed_lines_and_statistics() {
        let marks = mark_changes(Some("a\nb\n"), "a\nc\nd\n");
        assert_eq!(
            marks,
            [
                (false, "a".to_owned()),
                (true, "c".to_owned()),
                (true, "d".to_owned())
            ]
        );
        assert!(
            mark_changes(None, "a\n")
                .iter()
                .all(|(changed, _)| !changed)
        );
        let (mean, min, max, deviation) =
            stats(&[Duration::from_millis(10), Duration::from_millis(30)]);
        assert_eq!(
            (mean, min, max),
            (
                Duration::from_millis(20),
                Duration::from_millis(10),
                Duration::from_millis(30)
            )
        );
        assert_eq!(deviation, Duration::from_millis(10));
        assert_eq!(code(&["ls".to_owned(), "a b".to_owned()]), "ls 'a b'");
        assert_eq!(code(&["ps | grep x".to_owned()]), "ps | grep x");
    }
}
