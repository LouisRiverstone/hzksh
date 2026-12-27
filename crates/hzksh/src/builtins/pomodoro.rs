//! `pomodoro [FOCUS/BREAK[/LONG]]`: focus and break in turn, a long break
//! after every fourth focus. It waits in the queue of `timer` and `later`
//! (`later list` shows it, `pomodoro stop` or `later cancel` ends it): one
//! background job sleeps until each change, rings the bell and says the new
//! phase at the prompt and on the desktop. The phase is worked out from
//! when it started, so the `pomodoro` segment and the job always agree.
//! Each focus that ends is kept in `$XDG_STATE_HOME/hzksh/pomodoro` for
//! `pomodoro stats`.

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::io_error;
use super::later::{self, Kind};
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const POMODORO_USAGE: &str = "POMODORO_USAGE";
const POMODORO_NONE: &str = "POMODORO_NONE";

/// The running pomodoro's plan, `START FOCUS BREAK LONG` in seconds, for
/// the segment; unset when none runs.
pub const POMODORO_VAR: &str = "HZKSH_POMODORO";

/// Focus cycles before the long break.
const CYCLES: u64 = 4;

/// Days of finished focus kept for `pomodoro stats`.
const KEEP_DAYS: i64 = 14;

/// How long each phase lasts, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub focus: u64,
    pub rest: u64,
    pub long: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Focus,
    Break,
    LongBreak,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Phase::Focus => "focus",
            Phase::Break => "break",
            Phase::LongBreak => "long break",
        }
    }
}

/// Where a pomodoro is after `elapsed` seconds: the phase, the focus
/// cycle it belongs to (1 to 4) and the seconds left in it.
pub fn phase_at(plan: Plan, elapsed: u64) -> (Phase, u64, u64) {
    let period = CYCLES * plan.focus + (CYCLES - 1) * plan.rest + plan.long;
    let mut at = elapsed % period.max(1);
    for cycle in 1..=CYCLES {
        if at < plan.focus {
            return (Phase::Focus, cycle, plan.focus - at);
        }
        at -= plan.focus;
        let (phase, length) = match cycle == CYCLES {
            true => (Phase::LongBreak, plan.long),
            false => (Phase::Break, plan.rest),
        };
        if at < length {
            return (phase, cycle, length - at);
        }
        at -= length;
    }
    (Phase::Focus, 1, plan.focus)
}

/// `25m/5m` or `25m/5m/20m`; the long break is three short ones unless
/// given.
fn parse_plan(text: &str) -> Option<Plan> {
    let parts: Vec<&str> = text.split('/').collect();
    let length = |text: &str| {
        crate::vault::parse_keep(text)
            .filter(|length| !length.is_zero())
            .map(|length| length.as_secs())
    };
    let (focus, rest) = match parts.as_slice() {
        [focus, rest] | [focus, rest, _] => (length(focus)?, length(rest)?),
        _ => return None,
    };
    let long = match parts.get(2) {
        Some(long) => length(long)?,
        None => rest * 3,
    };
    Some(Plan { focus, rest, long })
}

/// `START FOCUS BREAK LONG`, as [`POMODORO_VAR`] and the job's arguments
/// hold it.
pub fn parse_state(text: &str) -> Option<(u64, Plan)> {
    let numbers: Vec<u64> = text
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let [start, focus, rest, long] = numbers.as_slice() else {
        return None;
    };
    (*focus > 0 && *rest > 0 && *long > 0).then_some((
        *start,
        Plan {
            focus: *focus,
            rest: *rest,
            long: *long,
        },
    ))
}

fn state_text(start: u64, plan: Plan) -> String {
    format!("{start} {} {} {}", plan.focus, plan.rest, plan.long)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// `25m`, `1h 30m`, `4m 10s`: the units that are not zero at the end are
/// left out.
fn length(seconds: u64) -> String {
    let mut text = hzksh_seg_duration::format_duration(Duration::from_secs(seconds));
    while let Some(short) = [" 0s", " 0m", " 0h"]
        .iter()
        .find_map(|zero| text.strip_suffix(zero))
    {
        text = short.to_owned();
    }
    text
}

/// A length as `pomodoro` reads it back: `25m`, or `90s`.
fn spec(seconds: u64) -> String {
    match seconds % 60 {
        0 => format!("{}m", seconds / 60),
        _ => format!("{seconds}s"),
    }
}

/// The segment's text: `focus 24m` or `break 4m`.
pub fn segment_text(state: &str, now: u64) -> Option<String> {
    let (start, plan) = parse_state(state)?;
    let (phase, _, left) = phase_at(plan, now.checked_sub(start)?);
    Some(format!("{} {}", tr(phase.label()), length(left)))
}

/// What the job says when a phase begins.
pub fn announcement(phase: Phase, cycle: u64, left: u64) -> String {
    let time = length(left);
    match phase {
        Phase::Focus => tr(&format!("focus {cycle} of {CYCLES} for {time}")).into_owned(),
        Phase::Break => tr(&format!("break for {time}")).into_owned(),
        Phase::LongBreak => tr(&format!("long break for {time}")).into_owned(),
    }
}

/// Where finished focus cycles are kept.
fn stats_file(shell: &Shell) -> Option<PathBuf> {
    let base = shell
        .var("XDG_STATE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            shell
                .var("HOME")
                .map(|home| PathBuf::from(home).join(".local/state"))
        })?;
    Some(base.join("hzksh/pomodoro"))
}

/// The cycles of the file: `END FOCUS` per line, in seconds.
fn read_cycles(text: &str) -> Vec<(i64, u64)> {
    text.lines()
        .filter_map(|line| {
            let (end, focus) = line.split_once(' ')?;
            Some((end.parse().ok()?, focus.trim().parse().ok()?))
        })
        .collect()
}

/// Adds a finished focus, dropping what is older than [`KEEP_DAYS`].
fn record_cycle(shell: &Shell, end: i64, focus: u64) {
    let Some(file) = stats_file(shell) else {
        return;
    };
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let since = end - KEEP_DAYS * 86_400;
    let mut text: String = read_cycles(&old)
        .into_iter()
        .filter(|(at, _)| *at >= since)
        .map(|(at, length)| format!("{at} {length}\n"))
        .collect();
    text.push_str(&format!("{end} {focus}\n"));
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = crate::fsx::write_atomic(&file, text.as_bytes());
}

/// When today and this week (from Monday) began, in Unix seconds.
pub fn day_and_week(now: i64, zone: &jiff::tz::TimeZone) -> Option<(i64, i64)> {
    let today = jiff::Timestamp::from_second(now)
        .ok()?
        .to_zoned(zone.clone())
        .start_of_day()
        .ok()?;
    let back = i64::from(today.weekday().to_monday_zero_offset());
    let monday = today.checked_sub(jiff::Span::new().days(back)).ok()?;
    Some((
        today.timestamp().as_second(),
        monday.timestamp().as_second(),
    ))
}

/// Cycles and focus seconds since `since`.
pub fn tally(cycles: &[(i64, u64)], since: i64) -> (usize, u64) {
    cycles
        .iter()
        .filter(|(end, _)| *end >= since)
        .fold((0, 0), |(count, total), (_, focus)| {
            (count + 1, total + focus)
        })
}

/// The plan of the pomodoro waiting in the queue, with its number.
fn running(shell: &mut Shell) -> Option<(usize, u64, Plan)> {
    later::prune(shell);
    shell
        .later
        .iter()
        .find(|pending| pending.kind == Kind::Pomodoro)
        .and_then(|pending| {
            parse_state(&pending.what).map(|(start, plan)| (pending.id, start, plan))
        })
}

/// Before each prompt (through `later::publish`): `$HZKSH_POMODORO` and
/// the time of the next change in the queue.
pub fn publish(shell: &mut Shell) {
    let now = now_secs();
    let mut state = None;
    for pending in shell
        .later
        .iter_mut()
        .filter(|pending| pending.kind == Kind::Pomodoro)
    {
        let Some((start, plan)) = parse_state(&pending.what) else {
            continue;
        };
        let (_, _, left) = phase_at(plan, now.saturating_sub(start));
        pending.due = SystemTime::now() + Duration::from_secs(left);
        state = Some(state_text(start, plan));
    }
    match state {
        Some(state) => shell.vars.set(POMODORO_VAR, &state),
        None => {
            shell.vars.unset(POMODORO_VAR);
        }
    }
}

/// `pomodoro [FOCUS/BREAK[/LONG]]`, `pomodoro stop`, `pomodoro stats`
pub fn pomodoro(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || {
        ShellError::new(
            POMODORO_USAGE,
            "usage: pomodoro [FOCUS/BREAK[/LONG]] (25m/5m) | pomodoro stop | pomodoro stats",
        )
    };
    match args.get(1).map(String::as_str) {
        // Run by the job: seconds until the next change.
        Some("--wait") => {
            let (start, plan) = parse_state(&args[2..].join(" ")).ok_or_else(usage)?;
            let (_, _, left) = phase_at(plan, now_secs().saturating_sub(start));
            writeln!(io.stdout, "{left}").map_err(io_error)?;
            Ok(0)
        }
        // Run by the job when a phase begins.
        Some("--now") => {
            let (start, plan) = parse_state(&args[2..].join(" ")).ok_or_else(usage)?;
            let now = now_secs();
            let (phase, cycle, left) = phase_at(plan, now.saturating_sub(start));
            if phase != Phase::Focus {
                record_cycle(shell, i64::try_from(now).unwrap_or(0), plan.focus);
            }
            let title = tr("pomodoro").into_owned();
            let text = announcement(phase, cycle, left);
            writeln!(io.stderr, "\x07\n\u{23f2} {title}: {text}").map_err(io_error)?;
            hzksh_plugin_bgnotify::notify(&later::notify_method(shell), &title, &text, &*shell);
            let from = format!(
                "pomodoro {}/{}/{}",
                spec(plan.focus),
                spec(plan.rest),
                spec(plan.long)
            );
            later::record(shell, "pomodoro", None, &from, &text);
            Ok(0)
        }
        Some("stop") => {
            let Some((id, _, _)) = running(shell) else {
                return Err(ShellError::new(POMODORO_NONE, "pomodoro: none is running"));
            };
            if let Some(at) = shell.later.iter().position(|pending| pending.id == id) {
                later::stop(shell.later.remove(at).pid);
            }
            later::publish(shell);
            Ok(0)
        }
        Some("stats") => stats(shell, io),
        None if running(shell).is_some() => status(shell, io),
        None => start(
            shell,
            io,
            Plan {
                focus: 25 * 60,
                rest: 5 * 60,
                long: 15 * 60,
            },
        ),
        Some(text) => {
            let plan = parse_plan(text).ok_or_else(usage)?;
            start(shell, io, plan)
        }
    }
}

fn start(shell: &mut Shell, io: &mut StdIo, plan: Plan) -> Result<i32, ShellError> {
    if running(shell).is_some() {
        return Err(ShellError::new(
            POMODORO_USAGE,
            "pomodoro: one is already running; pomodoro stop ends it",
        ));
    }
    let start = now_secs();
    let state = state_text(start, plan);
    let line = format!(
        "{{ while :; do command sleep \"$(builtin pomodoro --wait {state})\" || break; \
         builtin pomodoro --now {state}; done; }} &"
    );
    let due = SystemTime::now() + Duration::from_secs(plan.focus);
    let id = later::add_job(shell, due, &line, state, Kind::Pomodoro);
    later::publish(shell);
    writeln!(
        io.stdout,
        "{}",
        tr(&format!(
            "pomodoro {id}: focus {}, break {}, a long break of {} after every {CYCLES}; pomodoro stop ends it",
            length(plan.focus),
            length(plan.rest),
            length(plan.long)
        ))
    )
    .map_err(io_error)?;
    Ok(0)
}

fn status(shell: &mut Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    let Some((_, start, plan)) = running(shell) else {
        return Err(ShellError::new(POMODORO_NONE, "pomodoro: none is running"));
    };
    let (phase, cycle, left) = phase_at(plan, now_secs().saturating_sub(start));
    writeln!(
        io.stdout,
        "{}",
        tr(&format!(
            "{}, {} left (cycle {cycle} of {CYCLES})",
            tr(phase.label()),
            length(left)
        ))
    )
    .map_err(io_error)?;
    Ok(0)
}

fn stats(shell: &mut Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    let cycles = stats_file(shell)
        .and_then(|file| std::fs::read_to_string(file).ok())
        .map(|text| read_cycles(&text))
        .unwrap_or_default();
    let now = i64::try_from(now_secs()).unwrap_or(0);
    let (today, week) = day_and_week(now, &jiff::tz::TimeZone::system())
        .unwrap_or((now - 86_400, now - 7 * 86_400));
    for (label, since) in [("today", today), ("this week", week)] {
        let (count, focus) = tally(&cycles, since);
        let line = tr(&format!("{count} cycles, {} of focus", length(focus))).into_owned();
        writeln!(io.stdout, "{:<10} {line}", tr(label)).map_err(io_error)?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: Plan = Plan {
        focus: 25,
        rest: 5,
        long: 15,
    };

    #[test]
    fn phases_alternate_with_a_long_break_after_the_fourth_focus() {
        assert_eq!(phase_at(PLAN, 0), (Phase::Focus, 1, 25));
        assert_eq!(phase_at(PLAN, 24), (Phase::Focus, 1, 1));
        assert_eq!(phase_at(PLAN, 25), (Phase::Break, 1, 5));
        assert_eq!(phase_at(PLAN, 30), (Phase::Focus, 2, 25));
        // Three focus and three breaks, then the fourth focus.
        assert_eq!(phase_at(PLAN, 90), (Phase::Focus, 4, 25));
        assert_eq!(phase_at(PLAN, 115), (Phase::LongBreak, 4, 15));
        assert_eq!(phase_at(PLAN, 129), (Phase::LongBreak, 4, 1));
        // A whole round is 4×25 + 3×5 + 15: it starts again.
        assert_eq!(phase_at(PLAN, 130), (Phase::Focus, 1, 25));
    }

    #[test]
    fn plans_are_two_or_three_lengths() {
        assert_eq!(
            parse_plan("25m/5m"),
            Some(Plan {
                focus: 1500,
                rest: 300,
                long: 900
            })
        );
        assert_eq!(
            parse_plan("50m/10m/30m"),
            Some(Plan {
                focus: 3000,
                rest: 600,
                long: 1800
            })
        );
        assert_eq!(parse_plan("25m"), None);
        assert_eq!(parse_plan("25m/0"), None);
        assert_eq!(parse_plan("soon/5m"), None);
        assert_eq!(parse_plan("1/2/3/4"), None);
    }

    #[test]
    fn the_state_round_trips_and_feeds_the_segment() {
        let state = state_text(1_000, PLAN);
        assert_eq!(parse_state(&state), Some((1_000, PLAN)));
        assert_eq!(parse_state("1 2 3"), None);
        assert_eq!(parse_state("1 0 3 4"), None);
        assert_eq!(segment_text(&state, 1_010).as_deref(), Some("focus 15s"));
        assert_eq!(segment_text(&state, 1_027).as_deref(), Some("break 3s"));
        assert_eq!(segment_text(&state, 999), None);
    }

    #[test]
    fn announcements_name_the_phase_and_its_length() {
        assert_eq!(announcement(Phase::Focus, 2, 1500), "focus 2 of 4 for 25m");
        assert_eq!(announcement(Phase::Break, 1, 300), "break for 5m");
        assert_eq!(announcement(Phase::LongBreak, 4, 900), "long break for 15m");
        assert_eq!(length(3600), "1h");
        assert_eq!(length(5400), "1h 30m");
        assert_eq!(length(250), "4m 10s");
        assert_eq!(
            parse_plan(&format!("{}/{}", spec(1500), spec(250))).map(|plan| plan.rest),
            Some(250)
        );
    }

    #[test]
    fn stats_count_today_and_since_monday() {
        let zone = jiff::tz::TimeZone::UTC;
        // Wednesday 2026-12-23 10:00 UTC.
        let now = 1_798_020_000;
        let (today, week) = day_and_week(now, &zone).unwrap();
        assert_eq!(today, 1_797_984_000);
        assert_eq!(week, today - 2 * 86_400);
        let cycles = read_cycles(&format!(
            "{} 1500\n{} 1500\n{} 3000\nnot a line\n{} 1500\n",
            today + 60,
            today - 60,
            week + 1,
            week - 1
        ));
        assert_eq!(tally(&cycles, today), (1, 1500));
        assert_eq!(tally(&cycles, week), (3, 6000));
    }

    #[test]
    fn finished_focus_is_kept_for_two_weeks() {
        let dir = hzksh_testdir::TempDir::new("pomodoro");
        let mut shell = Shell::new(crate::shell::Vars::default(), std::env::temp_dir());
        shell.vars.set("XDG_STATE_HOME", &dir.display().to_string());
        let file = dir.join("hzksh/pomodoro");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "100 1500\n2000000 1500\n").unwrap();
        record_cycle(&shell, 2_000_100, 1500);
        let kept = std::fs::read_to_string(&file).unwrap();
        assert_eq!(kept, "2000000 1500\n2000100 1500\n");
    }
}
