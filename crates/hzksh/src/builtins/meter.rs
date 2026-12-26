//! `meter [-l] [FILE]`: copies its input to its output unchanged and shows,
//! on stderr, how much went through, how fast and for how long. Reading a
//! file (or a file redirected in), it knows the size and shows a bar and the
//! time left; `-l` counts lines instead of bytes. Away from a terminal it
//! only copies. The data goes through in pieces: nothing is held whole.

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::{Io, StdIo};
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: meter [-l] [FILE]";
const PIECE: usize = 64 * 1024;
/// How often the line is redrawn.
const EVERY: Duration = Duration::from_millis(200);

fn usage() -> ShellError {
    ShellError::new("BUILTIN_USAGE", USAGE)
}

/// What went through so far.
#[derive(Debug, Clone, Copy, Default)]
pub struct Count {
    pub bytes: u64,
    pub lines: u64,
}

/// `0:07`, `12:30`, `1:02:03`.
pub fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    match seconds {
        s if s < 3600 => format!("{}:{:02}", s / 60, s % 60),
        s => format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60),
    }
}

/// `[#######-------]` `width` wide, filled to `share` (0 to 1).
fn bar(share: f64, width: usize) -> String {
    let filled = ((share.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    format!("[{}{}]", "#".repeat(filled), "-".repeat(width - filled))
}

/// The progress line: `1.2 GB  85.3 MB/s  0:14`; with a size, the bar, the
/// share and the time left first; with `lines`, lines instead of bytes.
pub fn line(
    count: Count,
    total: Option<u64>,
    lines: bool,
    took: Duration,
    columns: usize,
) -> String {
    let seconds = took.as_secs_f64().max(0.001);
    let done = match lines {
        true => tr(&format!("{} lines", count.lines)).into_owned(),
        false => super::sizes::size_label(count.bytes),
    };
    let speed = match lines {
        true => tr(&format!(
            "{} lines/s",
            (count.lines as f64 / seconds).round() as u64
        ))
        .into_owned(),
        false => format!(
            "{}/s",
            super::sizes::size_label((count.bytes as f64 / seconds) as u64)
        ),
    };
    let Some(total) = total.filter(|total| *total > 0) else {
        return format!("{done}  {speed}  {}", clock(took));
    };
    let share = count.bytes as f64 / total as f64;
    let left = match count.bytes {
        0 => String::from("?"),
        bytes => {
            let rate = bytes as f64 / seconds;
            clock(Duration::from_secs_f64(
                (total.saturating_sub(bytes) as f64 / rate).min(1e9),
            ))
        }
    };
    let tail = format!(
        "{:>3}%  {done} / {}  {speed}  {}  {}",
        (share * 100.0).floor().min(100.0) as u64,
        super::sizes::size_label(total),
        clock(took),
        tr(&format!("{left} left"))
    );
    let width = unicode_width::UnicodeWidthStr::width(tail.as_str());
    match columns.saturating_sub(width + 3) {
        room if room >= 10 => format!("{} {tail}", bar(share, room.min(40))),
        _ => tail,
    }
}

/// The size of what the descriptor reads, when it is a file.
fn size_of(fd: std::os::fd::BorrowedFd<'_>) -> Option<u64> {
    let stat = nix::sys::stat::fstat(fd).ok()?;
    let file = (stat.st_mode & nix::libc::S_IFMT) == nix::libc::S_IFREG;
    file.then_some(u64::try_from(stat.st_size).ok()?)
}

fn stdin_size(io: &StdIo) -> Option<u64> {
    match &io.streams.0[0] {
        Io::Fd(fd) => size_of(fd.as_fd()),
        Io::Inherit => size_of(std::io::stdin().as_fd()),
    }
}

pub fn meter(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut lines = false;
    let mut file = None;
    for word in &args[1..] {
        match word.as_str() {
            "-l" | "--lines" => lines = true,
            "-" => {}
            option if option.starts_with('-') => return Err(usage()),
            _ if file.is_some() => return Err(usage()),
            name => file = Some(name.to_owned()),
        }
    }
    let mut opened = None;
    let total = match &file {
        Some(name) => {
            let path = super::trash::absolute(&shell.cwd, name);
            let handle = match std::fs::File::open(&path) {
                Ok(handle) => handle,
                Err(error) => {
                    let why = tr(&error.to_string()).into_owned();
                    writeln!(io.stderr, "meter: {name}: {why}").map_err(io_error)?;
                    return Ok(1);
                }
            };
            let size = size_of(handle.as_fd());
            opened = Some(handle);
            size
        }
        None => stdin_size(io),
    };
    let show = io.stderr_tty();
    let started = Instant::now();
    let mut drawn = started;
    let mut count = Count::default();
    let mut piece = vec![0u8; PIECE];
    let draw = |count: Count, err: &mut Box<dyn Write>, end: &str| {
        let columns = crossterm::terminal::size()
            .ok()
            .filter(|(columns, _)| *columns > 0)
            .map_or(80, |(columns, _)| usize::from(columns));
        let text = line(count, total, lines, started.elapsed(), columns);
        // `\r` and erase to the end: a shorter line leaves nothing behind.
        let _ = write!(err, "\r{text}\x1b[K{end}");
        let _ = err.flush();
    };
    loop {
        let read = match &mut opened {
            Some(handle) => handle.read(&mut piece),
            None => io.stdin.read(&mut piece),
        };
        let read = match read {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error(error)),
        };
        match io.stdout.write_all(&piece[..read]) {
            Ok(()) => {}
            // The reader went away (`| head`): done, as `cat` would be.
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => break,
            Err(error) => return Err(io_error(error)),
        }
        count.bytes += read as u64;
        if lines {
            count.lines += piece[..read].iter().filter(|byte| **byte == b'\n').count() as u64;
        }
        if show && drawn.elapsed() >= EVERY {
            drawn = Instant::now();
            draw(count, &mut io.stderr, "");
        }
    }
    io.stdout.flush().map_err(io_error)?;
    if show {
        draw(count, &mut io.stderr, "\n");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_read_short() {
        assert_eq!(clock(Duration::from_secs(7)), "0:07");
        assert_eq!(clock(Duration::from_secs(750)), "12:30");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn the_line_shows_speed_and_with_a_size_the_bar_and_time_left() {
        let count = Count {
            bytes: 50 * 1024 * 1024,
            lines: 0,
        };
        let two = Duration::from_secs(2);
        assert_eq!(
            line(count, None, false, two, 80),
            "50.0 MB  25.0 MB/s  0:02"
        );
        let full = line(count, Some(100 * 1024 * 1024), false, two, 80);
        assert!(full.starts_with("[#"), "{full}");
        assert!(
            full.ends_with(" 50%  50.0 MB / 100.0 MB  25.0 MB/s  0:02  0:02 left"),
            "{full}"
        );
        let narrow = line(count, Some(100 * 1024 * 1024), false, two, 30);
        assert!(narrow.starts_with(" 50%"), "{narrow}");
        let lines = Count {
            bytes: 10,
            lines: 30,
        };
        assert_eq!(
            line(lines, None, true, two, 80),
            "30 lines  15 lines/s  0:02"
        );
    }

    #[test]
    fn bars_fill_to_their_share() {
        assert_eq!(bar(0.5, 10), "[#####-----]");
        assert_eq!(bar(2.0, 4), "[####]");
        assert_eq!(bar(-1.0, 3), "[---]");
    }
}
