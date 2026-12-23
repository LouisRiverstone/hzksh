//! `hzksh record [FILE]`: runs an interactive hzksh in a pseudo-terminal
//! and saves what it shows, with timings, as an asciicast v2 file that
//! terminal players replay. `exit` (or Ctrl+D) ends the recording.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::time::Instant;

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::pty::{Winsize, openpty};

use crate::ShellError;

fn error(message: impl Into<String>) -> ShellError {
    ShellError::new("RECORD_FAILED", message)
}

/// `text` as a JSON string, quotes included.
pub fn json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The first line of the file: size, start time and the terminal type.
pub fn header(width: u16, height: u16, started: i64, term: &str) -> String {
    format!(
        "{{\"version\": 2, \"width\": {width}, \"height\": {height}, \"timestamp\": {started}, \"env\": {{\"SHELL\": \"hzksh\", \"TERM\": {}}}}}",
        json(term)
    )
}

/// Bytes read so far that end in the middle of a UTF-8 character keep the
/// tail for the next read; the rest goes out as text.
fn take_text(pending: &mut Vec<u8>) -> String {
    let valid = match std::str::from_utf8(pending) {
        Ok(_) => pending.len(),
        Err(cut) if cut.error_len().is_none() => cut.valid_up_to(),
        Err(_) => pending.len(),
    };
    let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
    pending.drain(..valid);
    text
}

fn size() -> (u16, u16) {
    // A terminal that does not say its size counts as 80×24.
    match crossterm::terminal::size() {
        Ok((width, height)) if width > 0 && height > 0 => (width, height),
        _ => (80, 24),
    }
}

pub fn run(args: &[String]) -> Result<(), ShellError> {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("usage: hzksh record [FILE]   (default: hzksh-DATE.cast in this directory)");
        return Ok(());
    }
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return Err(error("hzksh record: needs a terminal"));
    }
    let name = match args.first() {
        Some(name) => name.clone(),
        None => format!(
            "hzksh-{}.cast",
            jiff::Zoned::now().strftime("%Y%m%d-%H%M%S")
        ),
    };
    let mut out =
        File::create(&name).map_err(|failed| error(format!("hzksh record: {name}: {failed}")))?;
    let (width, height) = size();
    let term = std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".to_owned());
    let started_at = jiff::Timestamp::now().as_second();
    writeln!(out, "{}", header(width, height, started_at, &term))
        .map_err(|failed| error(failed.to_string()))?;

    let window = Winsize {
        ws_row: height,
        ws_col: width,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let pty =
        openpty(Some(&window), None).map_err(|failed| error(format!("hzksh record: {failed}")))?;
    let slave: OwnedFd = pty.slave;
    let me = std::env::current_exe().unwrap_or_else(|_| "hzksh".into());
    let mut command = std::process::Command::new(me);
    command
        .arg("-i")
        .env("HZKSH_RECORDING", &name)
        .stdin(
            slave
                .try_clone()
                .map_err(|failed| error(failed.to_string()))?,
        )
        .stdout(
            slave
                .try_clone()
                .map_err(|failed| error(failed.to_string()))?,
        )
        .stderr(slave);
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(|| {
            nix::unistd::setsid().map_err(std::io::Error::from)?;
            if nix::libc::ioctl(0, nix::libc::TIOCSCTTY as _, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .map_err(|failed| error(format!("hzksh record: {failed}")))?;
    // The command holds our copies of the terminal's other end: while they
    // stay open, the end of the shell never reaches us.
    drop(command);
    eprintln!("hzksh: recording to {name}; `exit` stops");

    crossterm::terminal::enable_raw_mode().map_err(|failed| error(failed.to_string()))?;
    let master = File::from(pty.master);
    let result = pump(&master, &mut out, Instant::now());
    let _ = crossterm::terminal::disable_raw_mode();
    let _ = child.wait();
    result?;
    eprintln!("hzksh: saved {name}");
    Ok(())
}

/// Copies keys to the shell and its output to the screen and the file
/// until the shell closes the terminal.
fn pump(master: &File, out: &mut File, started: Instant) -> Result<(), ShellError> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut buffer = [0u8; 8192];
    let mut pending = Vec::new();
    // shortcut: the size is read at the start only; a resized window keeps
    // recording at the old size.
    loop {
        let mut fds = [
            PollFd::new(stdin.as_fd(), PollFlags::POLLIN),
            PollFd::new(master.as_fd(), PollFlags::POLLIN),
        ];
        match poll(&mut fds, PollTimeout::NONE) {
            Ok(_) => {}
            Err(nix::errno::Errno::EINTR) => continue,
            Err(failed) => return Err(error(failed.to_string())),
        }
        let keys = fds[0].revents().unwrap_or(PollFlags::empty());
        let shown = fds[1].revents().unwrap_or(PollFlags::empty());
        if shown.intersects(PollFlags::POLLIN | PollFlags::POLLHUP | PollFlags::POLLERR) {
            let read = (&*master).read(&mut buffer).unwrap_or(0);
            if read == 0 {
                return Ok(());
            }
            let _ = stdout.write_all(&buffer[..read]);
            let _ = stdout.flush();
            pending.extend_from_slice(&buffer[..read]);
            let text = take_text(&mut pending);
            if !text.is_empty() {
                let at = started.elapsed().as_secs_f64();
                writeln!(out, "[{at:.6}, \"o\", {}]", json(&text))
                    .map_err(|failed| error(failed.to_string()))?;
            }
        }
        if keys.contains(PollFlags::POLLIN) {
            let read = nix::unistd::read(stdin.as_fd(), &mut buffer).unwrap_or(0);
            if read == 0 {
                return Ok(());
            }
            let _ = (&*master).write_all(&buffer[..read]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_text_and_header() {
        assert_eq!(json("a\"b\\c\n\x1b[0m"), "\"a\\\"b\\\\c\\n\\u001b[0m\"");
        assert_eq!(
            header(80, 24, 1700000000, "xterm"),
            "{\"version\": 2, \"width\": 80, \"height\": 24, \"timestamp\": 1700000000, \"env\": {\"SHELL\": \"hzksh\", \"TERM\": \"xterm\"}}"
        );
    }

    #[test]
    fn split_characters_wait_for_their_end() {
        let mut pending = "aé".as_bytes()[..2].to_vec();
        assert_eq!(take_text(&mut pending), "a");
        pending.extend_from_slice(&"é".as_bytes()[1..]);
        assert_eq!(take_text(&mut pending), "é");
        assert!(pending.is_empty());
    }
}
