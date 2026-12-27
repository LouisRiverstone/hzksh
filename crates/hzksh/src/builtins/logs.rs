//! `logs [UNIT] [-p LEVEL] [--since TIME] [-n LINES] [-f] [PATTERN]`: the
//! system's logs, from journald when systemd runs, else from the files of
//! `/var/log` (Alpine, WSL without systemd), filtered and painted as `hl -l`
//! paints them. `-f` follows them until Ctrl+C.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use hzksh_api::ui::{Colors, Role};
use regex::bytes::{Regex, RegexBuilder};

use super::io_error;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;
use crate::sysread::Root;

const USAGE: &str = "usage: logs [UNIT] [-p LEVEL] [--since TIME] [-n LINES] [-f] [PATTERN]";
/// Lines shown when no `--since` says from when.
const LINES: usize = 200;
/// How often followed files are looked at.
const POLL: Duration = Duration::from_millis(250);
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// The files most systems log everything to, when no unit has its own.
const GENERAL: [&str; 6] = [
    "syslog",
    "messages",
    "daemon.log",
    "kern.log",
    "auth.log",
    "user.log",
];

/// What was asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub unit: Option<String>,
    /// 0 (emerg) to 7 (debug): this level and the ones above it.
    pub priority: Option<u8>,
    /// Seconds back from now.
    pub since: Option<u64>,
    pub lines: Option<usize>,
    pub follow: bool,
    pub pattern: Option<String>,
}

/// A level by its syslog number or name (`err`, `error`, `warn`…).
pub fn priority(word: &str) -> Option<u8> {
    if let Ok(number) = word.parse::<u8>() {
        return (number <= 7).then_some(number);
    }
    let level = match word.to_ascii_lowercase().as_str() {
        "emerg" | "emergency" | "panic" => 0,
        "alert" => 1,
        "crit" | "critical" | "fatal" => 2,
        "err" | "error" => 3,
        "warning" | "warn" => 4,
        "notice" => 5,
        "info" => 6,
        "debug" | "trace" => 7,
        _ => return None,
    };
    Some(level)
}

/// `30s`, `10m`, `2h`, `1d` in seconds; a bare number is minutes.
pub fn since(word: &str) -> Option<u64> {
    let at = word
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(word.len());
    let (number, unit) = word.split_at(at);
    let number: u64 = number.parse().ok()?;
    let scale = match unit {
        "s" | "sec" => 1,
        "" | "m" | "min" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return None,
    };
    number.checked_mul(scale)
}

/// The words after `logs`. One word left is the unit when `is_unit` knows
/// it, the pattern otherwise; two are the unit and the pattern.
pub fn parse(args: &[String], is_unit: &dyn Fn(&str) -> bool) -> Result<Query, String> {
    let usage = || USAGE.to_owned();
    let mut query = Query::default();
    let mut words: Vec<&str> = Vec::new();
    let mut rest = args.iter().skip(1);
    let mut only_words = false;
    while let Some(arg) = rest.next() {
        let mut value = |name: &str| -> Result<String, String> {
            match arg.strip_prefix(&format!("{name}=")) {
                Some(value) => Ok(value.to_owned()),
                None => rest.next().cloned().ok_or_else(usage),
            }
        };
        match arg.as_str() {
            word if only_words || !word.starts_with('-') || word == "-" => words.push(word),
            "--" => only_words = true,
            "-f" | "--follow" => query.follow = true,
            flag if flag == "-p" || flag.starts_with("--priority") => {
                let level = value(if flag == "-p" { "-p" } else { "--priority" })?;
                query.priority = Some(priority(&level).ok_or_else(|| {
                    tr(&format!(
                        "logs: {level}: not a level (emerg, alert, crit, err, warning, notice, info, debug)"
                    ))
                    .into_owned()
                })?);
            }
            flag if flag.starts_with("--since") => {
                let when = value("--since")?;
                query.since = Some(since(&when).ok_or_else(|| {
                    tr(&format!("logs: {when}: not a time like 30s, 10m, 2h or 1d")).into_owned()
                })?);
            }
            flag if flag == "-n" || flag.starts_with("--lines") => {
                let count = value(if flag == "-n" { "-n" } else { "--lines" })?;
                query.lines = Some(count.parse().map_err(|_| usage())?);
            }
            _ => return Err(usage()),
        }
    }
    match words.as_slice() {
        [] => {}
        [word] if is_unit(word) => query.unit = Some((*word).to_owned()),
        [word] => query.pattern = Some((*word).to_owned()),
        [unit, pattern] => {
            query.unit = Some((*unit).to_owned());
            query.pattern = Some((*pattern).to_owned());
        }
        _ => return Err(usage()),
    }
    Ok(query)
}

/// journald keeps the logs: systemd runs and `journalctl` is there.
pub fn journald(root: &Root, has_journalctl: bool) -> bool {
    has_journalctl
        && (root.path("/run/systemd/system").is_dir() || root.path("/run/systemd/journal").is_dir())
}

/// A systemd unit by that name (`nginx` or `nginx.service`), the system's
/// or the user's (`home`).
pub fn unit_exists(root: &Root, home: Option<&Path>, name: &str) -> bool {
    let mut dirs: Vec<PathBuf> = [
        "/etc/systemd/system",
        "/run/systemd/system",
        "/usr/lib/systemd/system",
        "/lib/systemd/system",
        "/usr/lib/systemd/user",
    ]
    .iter()
    .map(|dir| root.path(dir))
    .collect();
    dirs.extend(home.map(|home| home.join(".config/systemd/user")));
    dirs.iter()
        .any(|dir| dir.join(name).exists() || dir.join(format!("{name}.service")).exists())
}

/// How many of the journal's lines matching the pattern are shown, when
/// they are counted here: with a pattern and no `--since`.
pub fn journal_last(query: &Query) -> Option<usize> {
    query.pattern.as_ref()?;
    match (query.lines, query.since) {
        (Some(lines), _) => Some(lines),
        (None, None) => Some(LINES),
        (None, Some(_)) => None,
    }
}

/// What `journalctl` is asked: the pattern is filtered here, as some
/// builds of journalctl have no `--grep`.
pub fn journal_args(query: &Query) -> Vec<String> {
    let mut args = vec!["--no-pager".to_owned()];
    if let Some(unit) = &query.unit {
        args.extend(["-u".to_owned(), unit.clone()]);
    }
    if let Some(level) = query.priority {
        args.extend(["-p".to_owned(), level.to_string()]);
    }
    if let Some(seconds) = query.since {
        args.push(format!("--since=-{seconds}s"));
    }
    // With a pattern the last lines are counted here, after the filter:
    // journalctl gives everything (`-f` alone would give only 10).
    match (journal_last(query), query.since) {
        (Some(_), None) if query.follow => args.extend(["-n".to_owned(), "all".to_owned()]),
        (Some(_), _) => {}
        (None, None) => args.extend(["-n".to_owned(), query.lines.unwrap_or(LINES).to_string()]),
        (None, Some(_)) => args.extend(
            query
                .lines
                .map(|lines| ["-n".to_owned(), lines.to_string()])
                .into_iter()
                .flatten(),
        ),
    }
    if query.follow {
        args.push("-f".to_owned());
    }
    args
}

/// The files of `/var/log` to read: the unit's own (`nginx.log`,
/// `nginx/`) when it has them, else the general ones, else every `*.log`.
/// True when the lines still have to be the unit's (`nginx[12]:`).
pub fn log_files(root: &Root, unit: Option<&str>) -> (Vec<PathBuf>, bool) {
    let dir = root.path("/var/log");
    let current = |path: &Path| {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        // Not rotated (`.1`, `.gz`) nor binary (`wtmp`, `lastlog`).
        path.is_file()
            && !name.ends_with(".gz")
            && !name.ends_with(".xz")
            && !name.ends_with(".zst")
            && !name
                .rsplit('.')
                .next()
                .is_some_and(|end| end.parse::<u32>().is_ok())
            && !matches!(name, "wtmp" | "btmp" | "lastlog" | "faillog")
    };
    let listed = |dir: &Path| -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| current(path))
            .collect();
        found.sort();
        found
    };
    if let Some(unit) = unit {
        let name = unit.strip_suffix(".service").unwrap_or(unit);
        let own: Vec<PathBuf> = [dir.join(format!("{name}.log")), dir.join(name)]
            .into_iter()
            .flat_map(|path| match path.is_dir() {
                true => listed(&path),
                false => vec![path]
                    .into_iter()
                    .filter(|path| current(path))
                    .collect(),
            })
            .collect();
        if !own.is_empty() {
            return (own, false);
        }
    }
    let general: Vec<PathBuf> = GENERAL
        .iter()
        .map(|name| dir.join(name))
        .filter(|path| current(path))
        .collect();
    let files = match general.is_empty() {
        true => listed(&dir)
            .into_iter()
            .filter(|path| path.extension().is_some_and(|end| end == "log"))
            .collect(),
        false => general,
    };
    (files, unit.is_some())
}

/// Which lines of a log file are shown.
pub struct Filter {
    pattern: Option<Regex>,
    unit: Option<Regex>,
    priority: Option<u8>,
    /// Lines from before this are left out.
    after: Option<jiff::Timestamp>,
    now: jiff::Zoned,
    levels: Regex,
    iso: Regex,
    bsd: Regex,
}

impl Filter {
    /// For journald only the pattern is left to check; for files all of it.
    pub fn new(
        query: &Query,
        files: bool,
        unit_lines: bool,
        now: jiff::Zoned,
    ) -> Result<Self, String> {
        let pattern = query.pattern.as_deref().map(compile).transpose()?;
        let unit = match (files && unit_lines, &query.unit) {
            (true, Some(unit)) => {
                let name = unit.strip_suffix(".service").unwrap_or(unit);
                Regex::new(&format!(r"\b{}(\[\d+\])?:", regex::escape(name))).ok()
            }
            _ => None,
        };
        let after = match (files, query.since) {
            (true, Some(seconds)) => now
                .timestamp()
                .checked_sub(jiff::SignedDuration::from_secs(
                    i64::try_from(seconds).unwrap_or(i64::MAX),
                ))
                .ok(),
            _ => None,
        };
        let fixed = |pattern: &str| Regex::new(pattern).map_err(|error| error.to_string());
        Ok(Filter {
            pattern,
            unit,
            priority: query.priority.filter(|_| files),
            after,
            now,
            levels: fixed(
                r"(?i)\b(emerg|emergency|panic|alert|crit|critical|fatal|err|error|warn|warning|notice|info|debug|trace)\b",
            )?,
            iso: fixed(
                r"^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2}:\d{2})(?:[.,]\d+)?(Z|[+-]\d{2}:?\d{2})?",
            )?,
            bsd: fixed(r"^([A-Z][a-z]{2}) +(\d{1,2}) (\d{2}:\d{2}:\d{2})")?,
        })
    }

    /// When the line was written, by its leading date: ISO 8601 or the
    /// syslog `Dec 27 10:00:01` (this year, or last year when that would
    /// be ahead of now).
    fn when(&self, line: &[u8]) -> Option<jiff::Timestamp> {
        fn text(part: Option<regex::bytes::Match<'_>>) -> Option<&str> {
            part.and_then(|part| std::str::from_utf8(part.as_bytes()).ok())
        }
        let zone = self.now.time_zone().clone();
        if let Some(found) = self.iso.captures(line) {
            let (date, time) = (text(found.get(1))?, text(found.get(2))?);
            return match text(found.get(3)) {
                Some(offset) => format!("{date}T{time}{offset}").parse().ok(),
                None => {
                    let civil: jiff::civil::DateTime = format!("{date}T{time}").parse().ok()?;
                    civil.to_zoned(zone).ok().map(|at| at.timestamp())
                }
            };
        }
        let found = self.bsd.captures(line)?;
        let month = MONTHS
            .iter()
            .position(|name| Some(*name) == text(found.get(1)))?;
        let month = i8::try_from(month + 1).ok()?;
        let day: i8 = text(found.get(2))?.parse().ok()?;
        let time: jiff::civil::Time = text(found.get(3))?.parse().ok()?;
        let at = |year: i16| {
            jiff::civil::Date::new(year, month, day)
                .ok()?
                .to_datetime(time)
                .to_zoned(zone.clone())
                .ok()
                .map(|at| at.timestamp())
        };
        let this_year = at(self.now.year())?;
        let ahead = self
            .now
            .timestamp()
            .checked_add(jiff::SignedDuration::from_hours(24))
            .ok()?;
        match this_year > ahead {
            true => at(self.now.year() - 1),
            false => Some(this_year),
        }
    }

    /// The most severe level a line names, as syslog numbers it.
    fn level(&self, line: &[u8]) -> Option<u8> {
        self.levels
            .find_iter(line)
            .filter_map(|word| priority(std::str::from_utf8(word.as_bytes()).ok()?))
            .min()
    }

    /// Whether `line` is shown. `recent` carries whether the last dated
    /// line was recent enough, for the lines without a date that follow.
    pub fn keep(&self, line: &[u8], recent: &mut bool) -> bool {
        if let Some(after) = self.after {
            if let Some(when) = self.when(line) {
                *recent = when >= after;
            }
            if !*recent {
                return false;
            }
        }
        if self.unit.as_ref().is_some_and(|unit| !unit.is_match(line)) {
            return false;
        }
        if let Some(wanted) = self.priority
            && !self.level(line).is_some_and(|level| level <= wanted)
        {
            return false;
        }
        self.pattern
            .as_ref()
            .is_none_or(|pattern| pattern.is_match(line))
    }
}

/// A pattern with no capital letter ignores case, as in `hl`.
fn compile(pattern: &str) -> Result<Regex, String> {
    let smart = !pattern.chars().any(char::is_uppercase);
    RegexBuilder::new(pattern)
        .case_insensitive(smart)
        .build()
        .map_err(|error| {
            let reason = error.to_string();
            let reason = reason.lines().last().unwrap_or_default().trim().to_owned();
            tr(&format!("logs: {pattern}: not a valid pattern: {reason}")).into_owned()
        })
}

/// Writes `line` painted; false when the reader went away (`| head`).
fn emit(
    line: &[u8],
    paint: &dyn Fn(&[u8]) -> Vec<u8>,
    out: &mut dyn Write,
) -> Result<bool, ShellError> {
    let body = line.strip_suffix(b"\n").unwrap_or(line);
    let written = out
        .write_all(&paint(body))
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    match written {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(io_error(error)),
    }
}

/// Runs `command` (journalctl) and passes on the lines `filter` keeps, as
/// they come, until it ends or `stop` says so. With `last`, only the last
/// that many of what it had written before it first paused (its backlog)
/// are shown, then the rest as it comes. Its status, or 130 when stopped.
pub fn stream(
    mut command: Command,
    filter: &Filter,
    last: Option<usize>,
    paint: &dyn Fn(&[u8]) -> Vec<u8>,
    out: &mut dyn Write,
    stop: &dyn Fn() -> bool,
) -> Result<i32, ShellError> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(io_error)?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(1);
    };
    let (sender, receiver) = mpsc::channel::<Vec<u8>>();
    let reader = std::thread::spawn(move || {
        let mut input = BufReader::new(stdout);
        loop {
            let mut line = Vec::new();
            match input.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) if sender.send(line).is_err() => return,
                Ok(_) => {}
            }
        }
    });
    let mut recent = true;
    let mut backlog: Option<VecDeque<Vec<u8>>> = last.map(|_| VecDeque::new());
    // The backlog's lines, written once it is whole; false when the reader
    // went away.
    let flush = |backlog: &mut Option<VecDeque<Vec<u8>>>, out: &mut dyn Write| {
        for line in backlog.take().into_iter().flatten() {
            if !emit(&line, paint, out)? {
                return Ok(false);
            }
        }
        Ok::<bool, ShellError>(true)
    };
    let outcome: Result<Option<i32>, ShellError> = loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) if !filter.keep(&line, &mut recent) => {}
            Ok(line) => match (&mut backlog, last) {
                (Some(kept), Some(last)) => {
                    kept.push_back(line);
                    if kept.len() > last {
                        kept.pop_front();
                    }
                }
                _ => match emit(&line, paint, out) {
                    Ok(true) => {}
                    Ok(false) => break Ok(Some(0)),
                    Err(error) => break Err(error),
                },
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {
                match flush(&mut backlog, out) {
                    Ok(true) => {}
                    Ok(false) => break Ok(Some(0)),
                    Err(error) => break Err(error),
                }
                if stop() {
                    break Ok(Some(jobs::STATUS_INTERRUPTED));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => match flush(&mut backlog, out) {
                Ok(true) => break Ok(None),
                Ok(false) => break Ok(Some(0)),
                Err(error) => break Err(error),
            },
        }
    };
    if !matches!(outcome, Ok(None)) {
        let _ = child.kill();
    }
    let status = child.wait().map_err(io_error)?;
    drop(receiver);
    let _ = reader.join();
    Ok(outcome?.unwrap_or_else(|| status.code().unwrap_or(1)))
}

/// Prints the kept lines of each file (the last `lines` of them when
/// given), a `==> file <==` line before each when there are several.
/// Returns where each file was read to, for `-f`.
pub fn read_files(
    files: &[PathBuf],
    filter: &Filter,
    lines: Option<usize>,
    paint: &dyn Fn(&[u8]) -> Vec<u8>,
    out: &mut dyn Write,
    errors: &mut dyn Write,
) -> Result<Vec<u64>, ShellError> {
    let mut read_to = Vec::new();
    for path in files {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(why) => {
                writeln!(errors, "logs: {}: {why}", path.display()).map_err(io_error)?;
                read_to.push(u64::MAX);
                continue;
            }
        };
        let mut kept: VecDeque<Vec<u8>> = VecDeque::new();
        let mut recent = true;
        let mut input = BufReader::new(&mut file);
        let mut line = Vec::new();
        let mut at = 0;
        loop {
            line.clear();
            let read = input.read_until(b'\n', &mut line).map_err(io_error)?;
            // A line still being written is read again when it is whole.
            if read == 0 || !line.ends_with(b"\n") {
                break;
            }
            at += read as u64;
            if !filter.keep(&line, &mut recent) {
                continue;
            }
            kept.push_back(line.clone());
            if lines.is_some_and(|lines| kept.len() > lines) {
                kept.pop_front();
            }
        }
        read_to.push(at);
        if files.len() > 1 && !kept.is_empty() {
            let title = format!("==> {} <==", path.display());
            if !emit(title.as_bytes(), &|text| text.to_vec(), out)? {
                return Ok(read_to);
            }
        }
        for line in kept {
            if !emit(&line, paint, out)? {
                return Ok(read_to);
            }
        }
    }
    Ok(read_to)
}

/// Prints what is added to `files` past `read_to`, as it comes, until
/// `stop` says so; a file that got shorter (rotated, emptied) is read
/// again from its start.
pub fn follow_files(
    files: &[PathBuf],
    mut read_to: Vec<u64>,
    filter: &Filter,
    paint: &dyn Fn(&[u8]) -> Vec<u8>,
    out: &mut dyn Write,
    poll: Duration,
    stop: &mut dyn FnMut() -> bool,
) -> Result<i32, ShellError> {
    let mut recent = true;
    loop {
        for (path, at) in files.iter().zip(read_to.iter_mut()) {
            let Ok(mut file) = File::open(path) else {
                continue;
            };
            let size = file.metadata().map_or(0, |meta| meta.len());
            if size < *at {
                *at = 0;
            }
            if size == *at || file.seek(SeekFrom::Start(*at)).is_err() {
                continue;
            }
            let mut added = Vec::new();
            let _ = (&mut file).take(size - *at).read_to_end(&mut added);
            // Only whole lines: the rest waits for its end.
            let whole = added
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |end| end + 1);
            *at += whole as u64;
            for line in added[..whole].split_inclusive(|byte| *byte == b'\n') {
                if filter.keep(line, &mut recent) && !emit(line, paint, out)? {
                    return Ok(0);
                }
            }
        }
        if stop() {
            return Ok(jobs::STATUS_INTERRUPTED);
        }
        std::thread::sleep(poll);
    }
}

fn program(shell: &Shell, name: &str) -> Option<Command> {
    let path = hzksh_api::Shell::var(shell, "PATH").unwrap_or_default();
    let found = hzksh_api::find_program(&path, name)?;
    let mut command = Command::new(found);
    command
        .current_dir(&shell.cwd)
        .env_clear()
        .envs(shell.vars.exported());
    Some(command)
}

pub fn logs(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = |message: String| ShellError::new("BUILTIN_USAGE", message);
    let root = Root::real();
    let journal = program(shell, "journalctl");
    let journald = journald(&root, journal.is_some());
    let home = hzksh_api::Shell::var(shell, "HOME").map(PathBuf::from);
    let is_unit = |word: &str| match journald {
        true => unit_exists(&root, home.as_deref(), word),
        false => !log_files(&root, Some(word)).1,
    };
    let query = parse(args, &is_unit).map_err(usage)?;
    let color = io.tty() && crate::error::no_color_unset();
    let colors = Colors::new(&*shell, color);
    let mut patterns = Vec::new();
    if let Some(pattern) = &query.pattern {
        patterns.push((compile(pattern).map_err(usage)?, Role::Error));
    }
    patterns.extend(super::hl::log_patterns());
    let paint = |line: &[u8]| match colors.enabled() {
        true => super::hl::paint_line(line, &patterns, &colors),
        false => line.to_vec(),
    };
    let now = jiff::Zoned::now();
    if let (true, Some(mut command)) = (journald, journal) {
        command.args(journal_args(&query));
        let filter = Filter::new(&query, false, false, now).map_err(usage)?;
        return jobs::catching_interrupts(|| {
            stream(
                command,
                &filter,
                journal_last(&query),
                &paint,
                &mut io.stdout,
                &jobs::interrupted,
            )
        });
    }
    let (files, unit_lines) = log_files(&root, query.unit.as_deref());
    if files.is_empty() {
        writeln!(
            io.stderr,
            "{}",
            tr("logs: no journald here and no log files in /var/log")
        )
        .map_err(io_error)?;
        return Ok(1);
    }
    let filter = Filter::new(&query, true, unit_lines, now).map_err(usage)?;
    let lines = query.lines.or(query.since.is_none().then_some(LINES));
    let read_to = read_files(
        &files,
        &filter,
        lines,
        &paint,
        &mut io.stdout,
        &mut io.stderr,
    )?;
    if !query.follow {
        return Ok(0);
    }
    jobs::catching_interrupts(|| {
        follow_files(
            &files,
            read_to,
            &filter,
            &paint,
            &mut io.stdout,
            POLL,
            &mut jobs::interrupted,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysread::fake;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    fn now() -> jiff::Zoned {
        "2026-12-27T12:00:00+00:00[UTC]".parse().unwrap()
    }

    fn plain(line: &[u8]) -> Vec<u8> {
        line.to_vec()
    }

    #[test]
    fn a_word_is_the_unit_when_one_has_that_name() {
        let is_unit = |word: &str| word == "nginx";
        let query = parse(&words("logs nginx -p err --since 10m"), &is_unit).unwrap();
        assert_eq!(query.unit.as_deref(), Some("nginx"));
        assert_eq!((query.priority, query.since), (Some(3), Some(600)));
        let query = parse(&words("logs timeout -f"), &is_unit).unwrap();
        assert_eq!(
            (query.unit, query.pattern.as_deref(), query.follow),
            (None, Some("timeout"), true)
        );
        let query = parse(&words("logs sshd Failed --since=2h -n 5"), &is_unit).unwrap();
        assert_eq!(query.unit.as_deref(), Some("sshd"));
        assert_eq!(
            (query.pattern.as_deref(), query.since, query.lines),
            (Some("Failed"), Some(7200), Some(5))
        );
        assert!(parse(&words("logs -p loud"), &is_unit).is_err());
        assert!(parse(&words("logs --since soon"), &is_unit).is_err());
        assert!(parse(&words("logs a b c"), &is_unit).is_err());
        assert!(parse(&words("logs -x"), &is_unit).is_err());
        assert_eq!(priority("warn"), Some(4));
        assert_eq!(priority("8"), None);
        assert_eq!(since("1d"), Some(86_400));
        assert_eq!(since("30s"), Some(30));
    }

    #[test]
    fn journalctl_is_asked_for_the_unit_the_level_and_the_time() {
        let query = Query {
            unit: Some("nginx".to_owned()),
            priority: Some(3),
            since: Some(600),
            follow: true,
            ..Query::default()
        };
        assert_eq!(
            journal_args(&query),
            words("--no-pager -u nginx -p 3 --since=-600s -f")
        );
        assert_eq!(journal_args(&Query::default()), words("--no-pager -n 200"));
        // A pattern is counted after the filter: journalctl gives it all.
        let pattern = Query {
            pattern: Some("timeout".to_owned()),
            ..Query::default()
        };
        assert_eq!(journal_args(&pattern), words("--no-pager"));
        assert_eq!(journal_last(&pattern), Some(200));
        let following = Query {
            follow: true,
            ..pattern.clone()
        };
        assert_eq!(journal_args(&following), words("--no-pager -n all -f"));
        let recent = Query {
            since: Some(60),
            ..pattern
        };
        assert_eq!(journal_last(&recent), None);
    }

    #[test]
    fn journald_only_where_systemd_runs() {
        let (root, dir) = fake("logs-journald", &[("/run/systemd/journal/socket", "")]);
        assert!(journald(&root, true));
        assert!(!journald(&root, false));
        let (bare, bare_dir) = fake("logs-no-systemd", &[("/var/log/messages", "")]);
        assert!(!journald(&bare, true));
        let (units, units_dir) = fake(
            "logs-units",
            &[("/usr/lib/systemd/system/nginx.service", "[Unit]\n")],
        );
        assert!(unit_exists(&units, None, "nginx"));
        assert!(unit_exists(&units, None, "nginx.service"));
        assert!(!unit_exists(&units, None, "timeout"));
        for dir in [dir, bare_dir, units_dir] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn the_journal_lines_are_filtered_by_the_pattern_and_the_last_kept() {
        let dir = hzksh_testdir::TempDir::new("logs-journalctl");
        let fake = dir.join("journalctl");
        std::fs::write(
            &fake,
            "#!/bin/sh\necho \"asked: $*\" >&2\nprintf 'Dec 27 10:00:01 host nginx[1]: upstream timed out\\nDec 27 10:00:02 host nginx[1]: started\\nDec 27 10:00:03 host nginx[1]: timed out again\\n'\nexit 3\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let query = Query {
            pattern: Some("timed out".to_owned()),
            ..Query::default()
        };
        let filter = Filter::new(&query, false, false, now()).unwrap();
        let mut command = Command::new(&fake);
        command.env_clear().stderr(Stdio::null());
        let mut out = Vec::new();
        let status = stream(command, &filter, Some(1), &plain, &mut out, &|| false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Dec 27 10:00:03 host nginx[1]: timed out again\n"
        );
        assert_eq!(status, 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_follow_that_is_stopped_stops_journalctl() {
        let dir = hzksh_testdir::TempDir::new("logs-follow-journal");
        let fake = dir.join("journalctl");
        std::fs::write(&fake, "#!/bin/sh\necho first\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let filter = Filter::new(&Query::default(), false, false, now()).unwrap();
        let mut command = Command::new(&fake);
        command.env("PATH", "/usr/bin:/bin");
        let mut out = Vec::new();
        let asked = std::cell::Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() > 3
        };
        let status = stream(command, &filter, None, &plain, &mut out, &stop).unwrap();
        assert_eq!(status, jobs::STATUS_INTERRUPTED);
        assert_eq!(out, b"first\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    const SYSLOG: &str = "Dec 27 10:00:01 host sshd[9]: Failed password for root\n\
        Dec 27 11:55:00 host nginx[12]: error: upstream timed out\n\
        Dec 27 11:56:00 host cron[7]: (root) CMD (run-parts)\n\
        Dec 27 11:58:00 host nginx[12]: info: reloaded\n\
        \x20 a continuation line\n";

    #[test]
    fn files_are_found_for_a_unit_or_for_everything() {
        let (root, dir) = fake(
            "logs-files",
            &[
                ("/var/log/messages", SYSLOG),
                ("/var/log/messages.1", ""),
                ("/var/log/messages.2.gz", ""),
                ("/var/log/nginx/access.log", ""),
                ("/var/log/nginx/error.log", ""),
                ("/var/log/nginx/error.log.1", ""),
                ("/var/log/wtmp", ""),
            ],
        );
        let (own, tagged) = log_files(&root, Some("nginx.service"));
        let names: Vec<String> = own
            .iter()
            .map(|path| path.strip_prefix(&dir).unwrap().display().to_string())
            .collect();
        assert_eq!(
            names,
            ["var/log/nginx/access.log", "var/log/nginx/error.log"]
        );
        assert!(!tagged);
        let (general, tagged) = log_files(&root, Some("sshd"));
        assert_eq!(general, [dir.join("var/log/messages")]);
        assert!(tagged);
        let (all, tagged) = log_files(&root, None);
        assert_eq!(all, [dir.join("var/log/messages")]);
        assert!(!tagged);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn file_lines_are_kept_by_unit_level_time_and_pattern() {
        let (root, dir) = fake("logs-filter", &[("/var/log/messages", SYSLOG)]);
        let files = [root.path("/var/log/messages")];
        let shown = |query: &Query, tagged: bool, lines: Option<usize>| {
            let filter = Filter::new(query, true, tagged, now()).unwrap();
            let mut out = Vec::new();
            let mut errors = Vec::new();
            read_files(&files, &filter, lines, &plain, &mut out, &mut errors).unwrap();
            String::from_utf8(out).unwrap()
        };
        let nginx = Query {
            unit: Some("nginx".to_owned()),
            ..Query::default()
        };
        assert_eq!(
            shown(&nginx, true, None),
            "Dec 27 11:55:00 host nginx[12]: error: upstream timed out\nDec 27 11:58:00 host nginx[12]: info: reloaded\n"
        );
        let errors = Query {
            priority: Some(3),
            ..Query::default()
        };
        assert_eq!(
            shown(&errors, false, None),
            "Dec 27 11:55:00 host nginx[12]: error: upstream timed out\n"
        );
        // Ten minutes before noon: 11:55 on, the undated line with them.
        let recent = Query {
            since: Some(600),
            ..Query::default()
        };
        assert_eq!(shown(&recent, false, None).lines().count(), 4);
        let pattern = Query {
            pattern: Some("FAILED".to_owned()),
            ..Query::default()
        };
        assert_eq!(shown(&pattern, false, None), "");
        let pattern = Query {
            pattern: Some("failed".to_owned()),
            ..Query::default()
        };
        assert_eq!(shown(&pattern, false, None).lines().count(), 1);
        assert_eq!(shown(&Query::default(), false, Some(2)).lines().count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dates_are_read_in_iso_and_syslog_forms() {
        let filter = Filter::new(&Query::default(), true, false, now()).unwrap();
        let at = |line: &str| filter.when(line.as_bytes()).map(|at| at.to_string());
        assert_eq!(
            at("2026-12-27T11:00:00.123+01:00 host x: y").as_deref(),
            Some("2026-12-27T10:00:00Z")
        );
        assert_eq!(
            at("2026-12-27 11:00:00 x").as_deref(),
            Some("2026-12-27T11:00:00Z")
        );
        assert_eq!(
            at("Dec 27 11:00:00 host x").as_deref(),
            Some("2026-12-27T11:00:00Z")
        );
        // A December line read in early January is from last year.
        let january = Filter::new(
            &Query::default(),
            true,
            false,
            "2027-01-02T00:00:00+00:00[UTC]".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(
            january
                .when(b"Dec 31 23:00:00 host x")
                .map(|at| at.to_string())
                .as_deref(),
            Some("2026-12-31T23:00:00Z")
        );
        assert_eq!(at("no date here"), None);
    }

    #[test]
    fn following_prints_what_is_added_and_starts_over_after_rotation() {
        let dir = hzksh_testdir::TempDir::new("logs-follow");
        let log = dir.join("app.log");
        std::fs::write(&log, "old line\n").unwrap();
        let filter = Filter::new(&Query::default(), true, false, now()).unwrap();
        let read_to = vec![9];
        let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        file.write_all(b"new line\nhalf").unwrap();
        let mut out = Vec::new();
        let mut polls = 0;
        let mut stop = || {
            polls += 1;
            if polls == 1 {
                // Rotated: a shorter file in its place.
                std::fs::write(&log, "fresh\n").unwrap();
            }
            polls > 1
        };
        let status = follow_files(
            std::slice::from_ref(&log),
            read_to,
            &filter,
            &plain,
            &mut out,
            Duration::from_millis(1),
            &mut stop,
        )
        .unwrap();
        assert_eq!(status, jobs::STATUS_INTERRUPTED);
        assert_eq!(String::from_utf8(out).unwrap(), "new line\nfresh\n");
        let _ = std::fs::remove_dir_all(dir);
    }
}
