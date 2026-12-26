//! `stopwatch`: counts the time on one line until Enter; each Space notes a
//! lap with its own time and the total so far.

use std::io::Write;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const STOPWATCH_USAGE: &str = "STOPWATCH_USAGE";

/// `01:02.3`, or `1:02:03.4` past an hour.
pub fn clock(time: Duration) -> String {
    let tenths = time.as_millis() / 100;
    let (hours, minutes) = (tenths / 36_000, tenths / 600 % 60);
    let (seconds, tenth) = (tenths / 10 % 60, tenths % 10);
    match hours {
        0 => format!("{minutes:02}:{seconds:02}.{tenth}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}.{tenth}"),
    }
}

/// What a key does to the watch.
#[derive(Debug, PartialEq, Eq)]
enum Press {
    Lap,
    Stop,
    Nothing,
}

fn press(code: KeyCode, modifiers: KeyModifiers) -> Press {
    match code {
        KeyCode::Char(' ') => Press::Lap,
        KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => Press::Stop,
        KeyCode::Char('c' | 'd') if modifiers.contains(KeyModifiers::CONTROL) => Press::Stop,
        _ => Press::Nothing,
    }
}

/// `stopwatch`
pub fn stopwatch(_: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.len() > 1 {
        return Err(ShellError::new(STOPWATCH_USAGE, "usage: stopwatch"));
    }
    if !crate::picker::at_terminal(io) {
        return Err(ShellError::new(
            STOPWATCH_USAGE,
            "stopwatch: needs a terminal to read Space and Enter",
        ));
    }
    let out = &mut io.stdout;
    writeln!(out, "{}", tr("Space: lap · Enter: stop")).map_err(io_error)?;
    crossterm::terminal::enable_raw_mode().map_err(io_error)?;
    let result = run(out);
    let _ = crossterm::terminal::disable_raw_mode();
    result.map(|()| 0)
}

fn run(out: &mut Box<dyn Write>) -> Result<(), ShellError> {
    let started = Instant::now();
    let mut last_lap = Duration::ZERO;
    let mut laps = 0;
    loop {
        let now = started.elapsed();
        write!(out, "\r\x1b[K{}", clock(now)).map_err(io_error)?;
        out.flush().map_err(io_error)?;
        if !event::poll(Duration::from_millis(100)).map_err(io_error)? {
            continue;
        }
        let Event::Key(key) = event::read().map_err(io_error)? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let now = started.elapsed();
        match press(key.code, key.modifiers) {
            Press::Nothing => {}
            Press::Lap => {
                laps += 1;
                let lap = tr(&format!("lap {laps}")).into_owned();
                write!(
                    out,
                    "\r\x1b[K{lap}  {}  ({})\r\n",
                    clock(now - last_lap),
                    clock(now)
                )
                .map_err(io_error)?;
                last_lap = now;
            }
            Press::Stop => {
                let total = tr("total").into_owned();
                write!(out, "\r\x1b[K{total}  {}\r\n", clock(now)).map_err(io_error)?;
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_a_clock() {
        assert_eq!(clock(Duration::from_millis(0)), "00:00.0");
        assert_eq!(clock(Duration::from_millis(62_340)), "01:02.3");
        assert_eq!(clock(Duration::from_secs(3_723)), "1:02:03.0");
    }

    #[test]
    fn space_laps_and_enter_stops() {
        let none = KeyModifiers::NONE;
        assert_eq!(press(KeyCode::Char(' '), none), Press::Lap);
        assert_eq!(press(KeyCode::Enter, none), Press::Stop);
        assert_eq!(
            press(KeyCode::Char('c'), KeyModifiers::CONTROL),
            Press::Stop
        );
        assert_eq!(press(KeyCode::Char('c'), none), Press::Nothing);
    }
}
