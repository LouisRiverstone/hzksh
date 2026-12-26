//! `cron`: the lines of your crontab and the timers of systemd in a
//! picker, each with when it runs next ("tomorrow 09:00") and how the last
//! run went when systemd knows it. `cron add` writes a line after showing
//! its next three runs and asking; `cron rm` takes one out with the picker.
//!
//! Schedules are cron's five fields (`*/15 * * * *`), its `@hourly`-style
//! names, or a few words: `every day 9:00`, `every 15 minutes`,
//! `every monday 8:30`, `weekdays 18:00` (and the same in Portuguese).

use std::io::Write;
use std::process::{Command, Stdio};

use jiff::ToSpan;
use jiff::civil::{Date, DateTime};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: cron [add [-y] SCHEDULE COMMAND... | rm | list]";
/// The prefix of a user timer's value in the list, as `svc` shows them.
const USER: &str = "user:";
/// How far ahead a schedule is searched: Feb 29 on a Monday can take years.
const SEARCH_DAYS: i64 = 366 * 8;

fn usage() -> ShellError {
    ShellError::new("BUILTIN_USAGE", USAGE)
}

/// When a crontab line runs: one bit per allowed value of each field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    minutes: u64,
    hours: u32,
    days: u32,
    months: u16,
    weekdays: u8,
    /// The day-of-month field started with `*`: then only the weekday
    /// counts (and the other way round), as cron does.
    any_day: bool,
    any_weekday: bool,
    /// `@reboot`: at startup, never at a time.
    reboot: bool,
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// A number or a three-letter name (`names[0]` is `first`).
fn value(text: &str, first: u32, names: &[&str]) -> Option<u32> {
    if let Ok(number) = text.parse() {
        return Some(number);
    }
    let lower = text.to_ascii_lowercase();
    let at = names.iter().position(|name| *name == lower)?;
    u32::try_from(at).ok().map(|at| at + first)
}

/// One field (`*/15`, `1-5`, `mon,wed`, `9`) as a bit set of `min..=max`.
fn field(text: &str, min: u32, max: u32, names: &[&str]) -> Option<u64> {
    let mut bits = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().ok().filter(|s| *s > 0)?),
            None => (part, 1),
        };
        let (low, high) = match range.split_once('-') {
            _ if range == "*" => (min, max),
            Some((low, high)) => (value(low, min, names)?, value(high, min, names)?),
            None if part.contains('/') => (value(range, min, names)?, max),
            None => {
                let one = value(range, min, names)?;
                (one, one)
            }
        };
        if low < min || high > max || low > high {
            return None;
        }
        let mut at = low;
        while at <= high {
            bits |= 1 << at;
            at += step;
        }
    }
    Some(bits)
}

/// Weekday bits with `7` folded onto `0`.
fn sunday_once(bits: u64) -> u64 {
    (bits | (bits >> 7)) & 0x7f
}

impl Schedule {
    /// Five fields or one of cron's `@` names.
    pub fn parse(text: &str) -> Option<Schedule> {
        let text = text.trim();
        let fields = match text {
            "@yearly" | "@annually" => "0 0 1 1 *",
            "@monthly" => "0 0 1 * *",
            "@weekly" => "0 0 * * 0",
            "@daily" | "@midnight" => "0 0 * * *",
            "@hourly" => "0 * * * *",
            "@reboot" => {
                return Some(Schedule {
                    minutes: 0,
                    hours: 0,
                    days: 0,
                    months: 0,
                    weekdays: 0,
                    any_day: true,
                    any_weekday: true,
                    reboot: true,
                });
            }
            _ => text,
        };
        let parts: Vec<&str> = fields.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = parts[..] else {
            return None;
        };
        Some(Schedule {
            minutes: field(minute, 0, 59, &[])?,
            hours: u32::try_from(field(hour, 0, 23, &[])?).ok()?,
            days: u32::try_from(field(day, 1, 31, &[])?).ok()?,
            months: u16::try_from(field(month, 1, 12, &MONTHS)?).ok()?,
            // `7` is Sunday too.
            weekdays: u8::try_from(sunday_once(field(weekday, 0, 7, &WEEKDAYS)?)).ok()?,
            any_day: day.starts_with('*'),
            any_weekday: weekday.starts_with('*'),
            reboot: false,
        })
    }

    fn runs_on(&self, date: Date) -> bool {
        let month = self.months & (1 << date.month()) != 0;
        let day = self.days & (1 << date.day()) != 0;
        let weekday = self.weekdays & (1 << date.weekday().to_sunday_zero_offset()) != 0;
        let either = match (self.any_day, self.any_weekday) {
            (true, true) => true,
            (true, false) => weekday,
            (false, true) => day,
            (false, false) => day || weekday,
        };
        month && either
    }

    /// The first run after `from` (to the minute).
    pub fn next_after(&self, from: DateTime) -> Option<DateTime> {
        if self.reboot {
            return None;
        }
        let start = from
            .checked_add(1.minute())
            .ok()?
            .with()
            .second(0)
            .subsec_nanosecond(0)
            .build()
            .ok()?;
        let first = start.date();
        for offset in 0..SEARCH_DAYS {
            let date = first.checked_add(offset.days()).ok()?;
            if !self.runs_on(date) {
                continue;
            }
            for hour in (0..24i8).filter(|h| self.hours & (1 << h) != 0) {
                for minute in (0..60i8).filter(|m| self.minutes & (1 << m) != 0) {
                    let at = date.at(hour, minute, 0, 0);
                    if at >= start {
                        return Some(at);
                    }
                }
            }
        }
        None
    }

    pub fn next_runs(&self, from: DateTime, count: usize) -> Vec<DateTime> {
        let mut runs = Vec::new();
        let mut at = from;
        while runs.len() < count {
            let Some(next) = self.next_after(at) else {
                break;
            };
            runs.push(next);
            at = next;
        }
        runs
    }
}

/// Lower case without accents, for the words of a schedule.
fn plain_word(word: &str) -> String {
    word.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' => 'a',
            'é' | 'ê' => 'e',
            'í' => 'i',
            'ó' | 'ô' | 'õ' => 'o',
            'ú' => 'u',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

fn weekday_word(word: &str) -> Option<u8> {
    let word = word.strip_suffix("-feira").unwrap_or(word);
    let days: [(&[&str], u8); 7] = [
        (&["sunday", "sun", "domingo"], 0),
        (&["monday", "mon", "segunda"], 1),
        (&["tuesday", "tue", "terca"], 2),
        (&["wednesday", "wed", "quarta"], 3),
        (&["thursday", "thu", "quinta"], 4),
        (&["friday", "fri", "sexta"], 5),
        (&["saturday", "sat", "sabado"], 6),
    ];
    let found = |word: &str| {
        days.iter()
            .find(|(names, _)| names.contains(&word))
            .map(|(_, day)| *day)
    };
    found(word).or_else(|| word.strip_suffix('s').and_then(found))
}

/// `9:00`, `21:15`, `9h`, `9h30`, `9am`, `7pm` as hour and minute.
fn time_word(word: &str) -> Option<(u32, u32)> {
    let (text, offset) = match (word.strip_suffix("am"), word.strip_suffix("pm")) {
        (Some(hour), _) => (hour, Some(0)),
        (_, Some(hour)) => (hour, Some(12)),
        _ => (word, None),
    };
    let (hour, minute) = match text.split_once([':', 'h']) {
        Some((hour, "")) => (hour.parse::<u32>().ok()?, 0),
        Some((hour, minute)) if minute.len() == 2 => {
            (hour.parse::<u32>().ok()?, minute.parse::<u32>().ok()?)
        }
        Some(_) => return None,
        None if offset.is_some() => (text.parse::<u32>().ok()?, 0),
        None => return None,
    };
    let hour = match offset {
        Some(add) if (1..=12).contains(&hour) => hour % 12 + add,
        Some(_) => return None,
        None => hour,
    };
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// A few words as cron's five fields: `every day 9:00` is `0 9 * * *`.
pub fn from_words(text: &str) -> Option<String> {
    const NOISE: [&str; 13] = [
        "every", "each", "at", "on", "todo", "toda", "todos", "todas", "a", "cada", "as", "de", "e",
    ];
    let mut count: Option<u32> = None;
    let mut unit: Option<&str> = None;
    let mut weekdays: Vec<u8> = Vec::new();
    let mut daily = false;
    let mut time: Option<(u32, u32)> = None;
    for word in text.split_whitespace().map(plain_word) {
        let word = word.trim_end_matches(',');
        match word {
            w if NOISE.contains(&w) => {}
            "minute" | "minutes" | "minuto" | "minutos" => unit = Some("minute"),
            "hour" | "hours" | "hourly" | "hora" | "horas" => unit = Some("hour"),
            "day" | "days" | "daily" | "dia" | "dias" => daily = true,
            "weekday" | "weekdays" | "workday" | "workdays" | "uteis" | "util" => {
                weekdays.extend(1..=5);
            }
            w if w.parse::<u32>().is_ok() && count.is_none() => count = w.parse().ok(),
            w => match (weekday_word(w), time_word(w)) {
                (Some(day), _) => weekdays.push(day),
                (_, Some(at)) if time.is_none() => time = Some(at),
                _ => return None,
            },
        }
    }
    // `every 0 minutes` is no schedule, not every minute.
    if count == Some(0) {
        return None;
    }
    let every = count;
    match unit {
        Some(_) if daily || !weekdays.is_empty() || time.is_some() => None,
        Some("minute") => match every {
            Some(n) if n < 60 => Some(format!("*/{n} * * * *")),
            Some(_) => None,
            None => Some("* * * * *".to_owned()),
        },
        Some(_) => match every {
            Some(n) if n < 24 => Some(format!("0 */{n} * * *")),
            Some(_) => None,
            None => Some("0 * * * *".to_owned()),
        },
        None if count.is_some() => None,
        None if !daily && weekdays.is_empty() => None,
        None => {
            let (hour, minute) = time.unwrap_or((0, 0));
            weekdays.sort_unstable();
            weekdays.dedup();
            let days = match weekdays.is_empty() {
                true => "*".to_owned(),
                false => weekdays
                    .iter()
                    .map(u8::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            };
            Some(format!("{minute} {hour} * * {days}"))
        }
    }
}

/// The five fields (or `@name`) a schedule given to `cron add` stands for.
pub fn expression(text: &str) -> Option<String> {
    let text = text.trim();
    if Schedule::parse(text).is_some() {
        return Some(text.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    from_words(text).filter(|fields| Schedule::parse(fields).is_some())
}

/// A crontab line split in its schedule and its command; `None` for
/// comments, blank lines and variables (`MAILTO=...`).
pub fn split_line(line: &str) -> Option<(Schedule, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    if line.starts_with('@') {
        let (name, command) = line.split_once(char::is_whitespace)?;
        return Some((Schedule::parse(name)?, command.trim_start()));
    }
    let mut rest = line;
    for _ in 0..5 {
        let (_, after) = rest.trim_start().split_once(char::is_whitespace)?;
        rest = after;
    }
    let fields = &line[..line.len() - rest.len()];
    Some((Schedule::parse(fields)?, rest.trim_start()))
}

/// `today 09:00`, `tomorrow 09:00`, else the date: in local time.
pub fn when(at: DateTime, now: DateTime) -> String {
    let time = at.strftime("%H:%M").to_string();
    if at.date() == now.date() {
        return tr(&format!("today {time}")).into_owned();
    }
    if now.date().tomorrow().is_ok_and(|day| day == at.date()) {
        return tr(&format!("tomorrow {time}")).into_owned();
    }
    at.strftime("%Y-%m-%d %H:%M").to_string()
}

fn local(stamp_micros: i64) -> Option<DateTime> {
    let stamp = jiff::Timestamp::from_microsecond(stamp_micros).ok()?;
    Some(stamp.to_zoned(jiff::tz::TimeZone::system()).datetime())
}

/// What `cron` lists: a crontab line or a timer of systemd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The crontab line, or the timer (`user:` for yours).
    pub value: String,
    pub next: Option<DateTime>,
    /// `@reboot`.
    pub at_startup: bool,
    pub last: Option<String>,
    /// The line's place in the crontab; `None` for a timer.
    pub line: Option<usize>,
}

impl Entry {
    fn detail(&self, now: DateTime) -> String {
        let next = match (self.next, self.at_startup) {
            (Some(at), _) => when(at, now),
            (None, true) => tr("at every startup (@reboot)").into_owned(),
            (None, false) => tr("no next run").into_owned(),
        };
        match &self.last {
            Some(last) => format!("{next}  {last}"),
            None => next,
        }
    }
}

/// The entries of a crontab's text, with their next runs after `now`.
pub fn crontab_entries(text: &str, now: DateTime) -> Vec<Entry> {
    text.lines()
        .enumerate()
        .filter_map(|(at, line)| {
            let (schedule, _) = split_line(line)?;
            Some(Entry {
                value: line.trim().to_owned(),
                next: schedule.next_after(now),
                at_startup: schedule.reboot,
                last: None,
                line: Some(at),
            })
        })
        .collect()
}

/// `systemctl list-timers --output=json`: each timer, the unit it starts
/// and when it runs next and ran last (µs since the epoch).
pub fn timers(json: &str) -> Vec<(String, String, Option<i64>, Option<i64>)> {
    let Ok(serde_json::Value::Array(rows)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    let micros = |row: &serde_json::Value, key: &str| row[key].as_i64().filter(|at| *at > 0);
    rows.iter()
        .filter_map(|row| {
            let unit = row["unit"].as_str()?.to_owned();
            let activates = row["activates"].as_str().unwrap_or_default().to_owned();
            Some((unit, activates, micros(row, "next"), micros(row, "last")))
        })
        .collect()
}

/// `systemctl show -p Id -p Result -p ExecMainStatus`: each unit's result
/// and exit status.
pub fn results(text: &str) -> Vec<(String, String, String)> {
    text.split("\n\n")
        .filter_map(|block| {
            let get = |key: &str| {
                block
                    .lines()
                    .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
                    .map(str::to_owned)
            };
            Some((get("Id")?, get("Result")?, get("ExecMainStatus")?))
        })
        .collect()
}

/// How the last run went, in words.
fn last_run(at: DateTime, now: DateTime, result: Option<&(String, String, String)>) -> String {
    let when = when(at, now);
    match result {
        Some((_, result, status)) if result != "success" || status != "0" => {
            tr(&format!("last run {when}: failed, status {status}")).into_owned()
        }
        Some(_) => tr(&format!("last run {when}: ok")).into_owned(),
        None => tr(&format!("last run {when}")).into_owned(),
    }
}

fn program(shell: &Shell, name: &str) -> Option<Command> {
    let path = shell.var("PATH").unwrap_or_default();
    let found = hzksh_api::find_program(&path, name)?;
    let mut command = Command::new(found);
    command
        .current_dir(&shell.cwd)
        .env_clear()
        .envs(shell.vars.exported())
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    Some(command)
}

fn stdout_of(command: Option<Command>) -> Option<String> {
    let ran = command?.output().ok()?;
    ran.status
        .success()
        .then(|| String::from_utf8_lossy(&ran.stdout).into_owned())
}

fn timer_entries(shell: &Shell, now: DateTime) -> Vec<Entry> {
    let mut found = Vec::new();
    for user in [false, true] {
        let scope: &[&str] = if user { &["--user"] } else { &[] };
        let list = program(shell, "systemctl").map(|mut command| {
            command
                .args(scope)
                .args(["list-timers", "--all", "--no-pager", "--output=json"]);
            command
        });
        let Some(json) = stdout_of(list) else {
            continue;
        };
        let timers = timers(&json);
        let units: Vec<&str> = timers
            .iter()
            .map(|(_, activates, _, _)| activates.as_str())
            .filter(|unit| !unit.is_empty())
            .collect();
        let shown = match units.is_empty() {
            true => None,
            false => program(shell, "systemctl").map(|mut command| {
                command.args(scope).args([
                    "show",
                    "-p",
                    "Id",
                    "-p",
                    "Result",
                    "-p",
                    "ExecMainStatus",
                    "--",
                ]);
                command.args(&units);
                command
            }),
        };
        let results = stdout_of(shown)
            .map(|text| results(&text))
            .unwrap_or_default();
        for (unit, activates, next, last) in timers {
            let result = results.iter().find(|(id, _, _)| *id == activates);
            found.push(Entry {
                value: match user {
                    true => format!("{USER}{unit}"),
                    false => unit,
                },
                next: next.and_then(local),
                at_startup: false,
                last: last.and_then(local).map(|at| last_run(at, now, result)),
                line: None,
            });
        }
    }
    found
}

/// The crontab's text: empty when there is none yet; `None` when
/// `crontab` is not installed or cannot be read.
fn read_crontab(shell: &Shell) -> Option<String> {
    let mut command = program(shell, "crontab")?;
    command.arg("-l");
    let ran = command.output().ok()?;
    if ran.status.success() {
        return Some(String::from_utf8_lossy(&ran.stdout).into_owned());
    }
    // "no crontab for USER": nothing written yet.
    String::from_utf8_lossy(&ran.stderr)
        .contains("no crontab")
        .then(String::new)
}

fn write_crontab(shell: &Shell, text: &str) -> Result<(), ShellError> {
    let failed = || {
        ShellError::new(
            "CRON_WRITE",
            tr("cron: crontab did not take the new table; nothing changed").into_owned(),
        )
    };
    let mut command = program(shell, "crontab").ok_or_else(missing)?;
    command.arg("-").stdin(Stdio::piped()).stdout(Stdio::null());
    let mut child = command.spawn().map_err(io_error)?;
    if let Some(mut input) = child.stdin.take() {
        input.write_all(text.as_bytes()).map_err(io_error)?;
    }
    let done = child.wait_with_output().map_err(io_error)?;
    if !done.status.success() {
        return Err(failed());
    }
    Ok(())
}

fn missing() -> ShellError {
    ShellError::new(
        "CRON_MISSING",
        tr("cron: crontab is not installed: install cron (apt install cron, dnf install cronie, pacman -S cronie, apk add cronie)")
            .into_owned(),
    )
}

fn now() -> DateTime {
    jiff::Zoned::now().datetime()
}

/// Everything `cron` lists, soonest first; never-scheduled ones last.
fn entries(shell: &Shell, now: DateTime) -> Vec<Entry> {
    let mut all = read_crontab(shell)
        .map(|text| crontab_entries(&text, now))
        .unwrap_or_default();
    all.extend(timer_entries(shell, now));
    all.sort_by_key(|entry| (entry.next.is_none(), entry.next));
    all
}

/// The crontab without line `at`.
fn without_line(text: &str, at: usize) -> String {
    let mut kept: String = text
        .lines()
        .enumerate()
        .filter(|(index, _)| *index != at)
        .map(|(_, line)| format!("{line}\n"))
        .collect();
    if kept.trim().is_empty() {
        kept.clear();
    }
    kept
}

/// Takes the crontab line of `entry` out after asking.
fn remove(shell: &Shell, entry: &Entry, io: &mut StdIo) -> Result<i32, ShellError> {
    let Some(at) = entry.line else {
        let unit = match entry.value.strip_prefix(USER) {
            Some(name) => format!("{name} --user"),
            None => entry.value.clone(),
        };
        let text = tr(&format!(
            "cron: {} is a systemd timer: svc disable {unit} turns it off",
            entry.value
        ))
        .into_owned();
        writeln!(io.stderr, "{text}").map_err(io_error)?;
        return Ok(1);
    };
    let question = tr(&format!("remove {} from the crontab?", entry.value)).into_owned();
    if !super::ask::agrees(io, &question)? {
        return Ok(1);
    }
    let text = read_crontab(shell).ok_or_else(missing)?;
    // The table may have changed since it was listed.
    if text.lines().nth(at).map(str::trim) != Some(entry.value.as_str()) {
        return Err(ShellError::new(
            "CRON_CHANGED",
            tr("cron: the crontab changed meanwhile; run cron again").into_owned(),
        ));
    }
    write_crontab(shell, &without_line(&text, at))?;
    writeln!(
        io.stderr,
        "{}",
        crate::ui::done_line(&entry.value, true, false)
    )
    .map_err(io_error)?;
    Ok(0)
}

fn pick(shell: &Shell, entries: &[Entry], now: DateTime, delete: bool) -> Option<(usize, bool)> {
    use hzksh_api::{PickAction, PickActionKey};
    let items = entries
        .iter()
        .map(|entry| hzksh_api::PickItem {
            value: entry.value.clone(),
            detail: entry.detail(now),
            tags: 0,
        })
        .collect();
    let pick = hzksh_api::Pick {
        title: "cron".to_owned(),
        items,
        ..hzksh_api::Pick::default()
    };
    let actions = match delete {
        true => vec![PickAction::new(PickActionKey::Delete, "remove")],
        false => Vec::new(),
    };
    let chosen = crate::picker::run_with_actions(pick, &shell.cwd, None, &actions)?;
    let value = chosen.values.into_iter().next()?;
    let at = entries.iter().position(|entry| entry.value == value)?;
    Some((at, chosen.action.is_some()))
}

fn add(shell: &Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let (yes, rest) = match args.first().map(String::as_str) {
        Some("-y" | "--yes") => (true, &args[1..]),
        _ => (false, args),
    };
    let [schedule, command @ ..] = rest else {
        return Err(usage());
    };
    if command.is_empty() {
        return Err(usage());
    }
    let current = match program(shell, "crontab") {
        Some(_) => read_crontab(shell),
        None => return Err(missing()),
    };
    let Some(fields) = expression(schedule) else {
        return Err(ShellError::new(
            "CRON_SCHEDULE",
            tr(&format!(
                "cron: {schedule}: not a schedule like '*/15 * * * *', @hourly or 'every day 9:00'"
            ))
            .into_owned(),
        ));
    };
    let line = format!("{fields} {}", super::tools::code(command));
    let now = now();
    let schedule = Schedule::parse(&fields).ok_or_else(usage)?;
    writeln!(io.stderr, "{line}").map_err(io_error)?;
    let runs = schedule.next_runs(now, 3);
    if runs.is_empty() {
        let never = match schedule.reboot {
            true => tr("at every startup (@reboot)"),
            false => tr("no next run"),
        };
        writeln!(io.stderr, "  {never}").map_err(io_error)?;
    }
    for run in runs {
        writeln!(io.stderr, "  {}", when(run, now)).map_err(io_error)?;
    }
    let question = tr("add it to the crontab?").into_owned();
    if !yes && !super::ask::agrees(io, &question)? {
        return Ok(1);
    }
    let Some(mut text) = current else {
        return Err(ShellError::new(
            "CRON_READ",
            tr("cron: could not read the crontab; nothing changed").into_owned(),
        ));
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&line);
    text.push('\n');
    write_crontab(shell, &text)?;
    writeln!(
        io.stderr,
        "{}",
        crate::ui::done_line(&tr("added to the crontab"), true, false)
    )
    .map_err(io_error)?;
    Ok(0)
}

pub fn cron(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let sub = args.get(1).map(String::as_str);
    if sub == Some("add") {
        return add(shell, &args[2..], io);
    }
    let now = now();
    match (sub, args.len()) {
        (None | Some("list"), 1 | 2) | (Some("rm"), 2) => {}
        _ => return Err(usage()),
    }
    let removing = sub == Some("rm");
    let mut all = entries(shell, now);
    if removing {
        if program(shell, "crontab").is_none() {
            return Err(missing());
        }
        all.retain(|entry| entry.line.is_some());
    }
    if sub == Some("list") || !crate::picker::at_terminal(io) {
        if removing {
            return Err(ShellError::new(
                "CRON_TERMINAL",
                tr("cron rm: picks the line on a terminal").into_owned(),
            ));
        }
        for entry in &all {
            writeln!(io.stdout, "{}\t{}", entry.value, entry.detail(now)).map_err(io_error)?;
        }
        return Ok(0);
    }
    if all.is_empty() {
        let text = tr("cron: nothing scheduled: cron add 'every day 9:00' COMMAND adds a line");
        writeln!(io.stderr, "{text}").map_err(io_error)?;
        return Ok(1);
    }
    let Some((at, delete)) = pick(shell, &all, now, !removing) else {
        return Ok(1);
    };
    if removing || delete {
        return remove(shell, &all[at], io);
    }
    writeln!(io.stdout, "{}", all[at].value).map_err(io_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn at(text: &str) -> DateTime {
        text.parse().unwrap()
    }

    #[test]
    fn schedules_read_cron_fields_and_names() {
        let every_15 = Schedule::parse("*/15 * * * *").unwrap();
        assert_eq!(
            every_15.next_runs(at("2026-12-26T10:07"), 3),
            [
                at("2026-12-26T10:15"),
                at("2026-12-26T10:30"),
                at("2026-12-26T10:45")
            ]
        );
        let workdays = Schedule::parse("30 8 * * mon-fri").unwrap();
        // 2026-12-26 is a Saturday.
        assert_eq!(
            workdays.next_after(at("2026-12-26T10:00")),
            Some(at("2026-12-28T08:30"))
        );
        let sunday = Schedule::parse("0 0 * * 7").unwrap();
        assert_eq!(
            sunday.next_after(at("2026-12-26T10:00")),
            Some(at("2026-12-27T00:00"))
        );
        // Day of month and weekday both given: either one.
        let either = Schedule::parse("0 12 1 * 1").unwrap();
        assert_eq!(
            either.next_after(at("2026-12-26T13:00")),
            Some(at("2026-12-28T12:00"))
        );
        let leap = Schedule::parse("0 0 29 feb *").unwrap();
        assert_eq!(
            leap.next_after(at("2026-12-26T10:00")),
            Some(at("2028-02-29T00:00"))
        );
        assert_eq!(
            Schedule::parse("@hourly")
                .unwrap()
                .next_after(at("2026-12-26T10:00")),
            Some(at("2026-12-26T11:00"))
        );
        assert!(
            Schedule::parse("@reboot")
                .unwrap()
                .next_after(at("2026-12-26T10:00"))
                .is_none()
        );
        for bad in [
            "* * * *",
            "60 * * * *",
            "* 24 * * *",
            "*/0 * * * *",
            "5-1 * * * *",
            "@often",
        ] {
            assert!(Schedule::parse(bad).is_none(), "{bad}");
        }
        assert!(date(2026, 12, 26).at(0, 0, 0, 0) < at("2026-12-26T10:00"));
    }

    #[test]
    fn words_become_fields() {
        for (words, fields) in [
            ("every day 9:00", "0 9 * * *"),
            ("todo dia às 9:00", "0 9 * * *"),
            ("every 15 minutes", "*/15 * * * *"),
            ("a cada 15 minutos", "*/15 * * * *"),
            ("every hour", "0 * * * *"),
            ("toda hora", "0 * * * *"),
            ("every 2 hours", "0 */2 * * *"),
            ("every monday 8:30", "30 8 * * 1"),
            ("toda segunda-feira 8h30", "30 8 * * 1"),
            ("weekdays 6pm", "0 18 * * 1,2,3,4,5"),
            ("dias úteis 18h", "0 18 * * 1,2,3,4,5"),
            ("sábado e domingo 10:00", "0 10 * * 0,6"),
            ("*/15 * * * *", "*/15 * * * *"),
            ("@daily", "@daily"),
        ] {
            assert_eq!(expression(words).as_deref(), Some(fields), "{words}");
        }
        for bad in [
            "every 90 minutes",
            "every 0 minutes",
            "every 0 hours",
            "sometimes",
            "every day 25:00",
            "every hour 9:00",
            "9:00",
        ] {
            assert_eq!(expression(bad), None, "{bad}");
        }
    }

    #[test]
    fn crontab_lines_and_readable_dates() {
        let text = "MAILTO=me\n# backups\n0 9 * * * backup.sh --all\n@reboot start.sh\n";
        let found = crontab_entries(text, at("2026-12-26T10:00"));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].value, "0 9 * * * backup.sh --all");
        assert_eq!(found[0].line, Some(2));
        assert_eq!(found[0].detail(at("2026-12-26T10:00")), "tomorrow 09:00");
        assert_eq!(
            found[1].detail(at("2026-12-26T10:00")),
            "at every startup (@reboot)"
        );
        assert_eq!(split_line("0 9 * * *   x  y").unwrap().1, "x  y");
        assert_eq!(
            when(at("2026-12-26T18:00"), at("2026-12-26T10:00")),
            "today 18:00"
        );
        assert_eq!(
            when(at("2027-01-02T08:00"), at("2026-12-26T10:00")),
            "2027-01-02 08:00"
        );
        assert_eq!(
            without_line(text, 2),
            "MAILTO=me\n# backups\n@reboot start.sh\n"
        );
        assert_eq!(without_line("0 9 * * * x\n", 0), "");
    }

    #[test]
    fn timers_and_their_last_result() {
        let json = r#"[{"next":1767171600000000,"left":1,"last":1767085200000000,"passed":2,"unit":"backup.timer","activates":"backup.service"},{"next":null,"left":null,"last":null,"passed":null,"unit":"idle.timer","activates":"idle.service"}]"#;
        let found = timers(json);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, "backup.timer");
        assert_eq!(found[0].2, Some(1_767_171_600_000_000));
        assert_eq!(found[1].2, None);
        let shown = "Id=backup.service\nResult=exit-code\nExecMainStatus=3\n\nId=idle.service\nResult=success\nExecMainStatus=0\n";
        let results = results(shown);
        assert_eq!(
            results[0],
            ("backup.service".into(), "exit-code".into(), "3".into())
        );
        let now = at("2026-12-26T10:00");
        assert_eq!(
            last_run(at("2026-12-26T08:00"), now, Some(&results[0])),
            "last run today 08:00: failed, status 3"
        );
        assert_eq!(
            last_run(at("2026-12-26T08:00"), now, Some(&results[1])),
            "last run today 08:00: ok"
        );
    }

    /// Fake `crontab` and `systemctl` in a PATH of their own, never the
    /// real ones: the table lives in a file of the temporary folder.
    #[test]
    fn add_list_and_a_missing_crontab_use_only_the_fakes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::fsx::private_temp_dir("hzksh-cron").unwrap();
        let fake = |name: &str, body: &str| {
            let file = dir.join(name);
            std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let table = dir.join("table");
        let mut shell = Shell::new(crate::shell::Vars::default(), dir.clone());
        crate::builtins::install(&mut shell);
        let empty = dir.join("empty");
        std::fs::create_dir(&empty).unwrap();
        shell.vars.set("PATH", &empty.to_string_lossy());
        let run = |shell: &mut Shell, line: &str| crate::exec::capture(shell, line).unwrap();
        assert_eq!(
            run(&mut shell, "cron add -y @hourly x 2>/dev/null; echo $?"),
            "1\n"
        );
        fake(
            "crontab",
            &format!(
                r#"T={}
case "$1" in
  -l) [ -f "$T" ] || {{ echo "no crontab for me" >&2; exit 1; }}; exec /bin/cat "$T";;
  -) exec /bin/cat > "$T";;
esac"#,
                table.display()
            ),
        );
        fake(
            "systemctl",
            r#"case "$*" in
  *--user*) exit 1;;
  *list-timers*) echo '[{"next":4102488000000000,"last":1767085200000000,"unit":"backup.timer","activates":"backup.service"}]';;
  *show*) printf 'Id=backup.service\nResult=exit-code\nExecMainStatus=3\n';;
esac"#,
        );
        shell.vars.set("PATH", &dir.to_string_lossy());
        // No terminal and no -y: asked, the answer is no, nothing written.
        assert_eq!(
            run(
                &mut shell,
                "cron add 'every day 9:00' echo hi </dev/null 2>/dev/null; echo $?"
            ),
            "1\n"
        );
        assert!(!table.exists());
        assert_eq!(
            run(
                &mut shell,
                "cron add -y 'todo dia 9:00' echo hi 2>/dev/null; echo $?"
            ),
            "0\n"
        );
        assert_eq!(
            std::fs::read_to_string(&table).unwrap(),
            "0 9 * * * echo hi\n"
        );
        run(
            &mut shell,
            "cron add -y '*/5 * * * *' 'date >> log' 2>/dev/null",
        );
        assert_eq!(
            std::fs::read_to_string(&table).unwrap(),
            "0 9 * * * echo hi\n*/5 * * * * date >> log\n"
        );
        assert_eq!(
            run(
                &mut shell,
                "cron add -y 'now and then' x 2>/dev/null; echo $?"
            ),
            "1\n"
        );
        // A date that never comes is shown as such, not as a startup line.
        assert_eq!(
            run(&mut shell, "cron add '0 0 30 2 *' x 2>&1 </dev/null"),
            "0 0 30 2 * x\n  no next run\n"
        );
        let listed = run(&mut shell, "cron list");
        let lines: Vec<&str> = listed.lines().collect();
        assert_eq!(lines.len(), 3, "{listed}");
        assert!(
            lines[..2]
                .iter()
                .any(|line| line.starts_with("*/5 * * * * date >> log\t"))
        );
        assert!(
            lines[..2]
                .iter()
                .any(|line| line.starts_with("0 9 * * * echo hi\t"))
        );
        assert!(lines[2].starts_with("backup.timer\t2100-01-01"), "{listed}");
        assert!(lines[2].ends_with(": failed, status 3"), "{listed}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
