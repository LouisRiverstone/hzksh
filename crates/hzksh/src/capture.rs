//! `[terminal] keep_output`: what each command line wrote, kept for `out`
//! and Alt+O. The line's stdout and stderr go to a pty the shell opens once
//! per session, so programs still see a terminal (colors, columns); a thread
//! copies everything from it to the real terminal and keeps the text.
//! Input stays on the real terminal, so Ctrl+C, Ctrl+Z and job control work
//! as without it.

use std::collections::VecDeque;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nix::sys::termios::{LocalFlags, OutputFlags, SetArg, Termios, tcgetattr, tcsetattr};

/// The most kept of one line's output: its end, where errors are.
const KEEP_BYTES: usize = 128 * 1024;
/// How many lines' output stay (`out 1` to `out 5`).
const KEEP_LINES: usize = 5;

/// Programs that draw the whole screen or set terminal modes on their
/// output: they run with the real terminal, not the pty.
pub const FULL_SCREEN: [&str; 30] = [
    "vi", "vim", "nvim", "view", "nano", "emacs", "micro", "hx", "helix", "less", "more", "most",
    "man", "top", "htop", "btop", "tmux", "screen", "ssh", "mosh", "fzf", "watch", "nnn", "ranger",
    "lazygit", "tig", "mc", "k9s", "zellij", "sudoedit",
];

#[derive(Default)]
struct State {
    /// Bytes of the line running now.
    current: Vec<u8>,
    /// Set when the line switched to the alternate screen: nothing kept.
    screen: bool,
    /// End markers the copier has passed.
    seen: u64,
}

/// Written to the pty after a line: once the copier reaches it, all the
/// line wrote before it is on the screen (a pty hands bytes over through a
/// queue, so "nothing pending" says nothing). Never shown.
const MARK: &[u8] = b"\x1b]777;hzksh-end\x07";

pub struct Capture {
    slave: OwnedFd,
    /// The slave's modes at rest, restored after every line.
    rest: Termios,
    state: Arc<Mutex<State>>,
    /// End markers written.
    sent: u64,
    /// Recent lines' output, newest first.
    pub kept: VecDeque<Vec<u8>>,
    /// The last typed line's output is `kept[0]`.
    fresh: bool,
}

pub(crate) fn window_size(fd: RawFd) -> Option<nix::libc::winsize> {
    let mut size: nix::libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: TIOCGWINSZ writes one winsize into the pointer given.
    let done = unsafe { nix::libc::ioctl(fd, nix::libc::TIOCGWINSZ, &mut size) };
    (done == 0).then_some(size)
}

fn set_window_size(fd: RawFd, size: &nix::libc::winsize) {
    // SAFETY: TIOCSWINSZ reads one winsize from the pointer given.
    let _ = unsafe { nix::libc::ioctl(fd, nix::libc::TIOCSWINSZ, size) };
}

/// `bytes` split at the end markers: the text to show, how many markers
/// it held, and a tail that may be the start of one (kept for the next
/// read).
fn take_marks(bytes: &[u8]) -> (Vec<u8>, u64, Vec<u8>) {
    let mut shown = Vec::with_capacity(bytes.len());
    let mut marks = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at..].starts_with(MARK) {
            marks += 1;
            at += MARK.len();
            continue;
        }
        let rest = &bytes[at..];
        if rest.len() < MARK.len() && MARK.starts_with(rest) {
            return (shown, marks, rest.to_vec());
        }
        shown.push(bytes[at]);
        at += 1;
    }
    (shown, marks, Vec::new())
}

/// Whether a chunk switches to the alternate screen (`ESC[?1049h`,
/// `ESC[?47h`, `ESC[?1047h`).
fn enters_screen(bytes: &[u8]) -> bool {
    [&b"\x1b[?1049h"[..], b"\x1b[?47h", b"\x1b[?1047h"]
        .iter()
        .any(|needle| bytes.windows(needle.len()).any(|window| window == *needle))
}

impl Capture {
    /// Opens the pty and starts the copier. `terminal` is the real one.
    pub fn open(terminal: RawFd) -> Option<Capture> {
        let size = window_size(terminal);
        let real = tcgetattr(std::io::stdin().as_fd()).ok()?;
        let mut rest = real.clone();
        // The real terminal turns `\n` into `\r\n` already.
        rest.output_flags.remove(OutputFlags::OPOST);
        let pair = nix::pty::openpty(size.as_ref(), Some(&rest)).ok()?;
        let copier_master = pair.master;
        let state = Arc::new(Mutex::new(State::default()));
        let copier_state = Arc::clone(&state);
        let slave_fd = pair.slave.as_raw_fd();
        std::thread::Builder::new()
            .name("hzksh-output".into())
            .spawn(move || copy(&copier_master, slave_fd, terminal, &copier_state))
            .ok()?;
        Some(Capture {
            slave: pair.slave,
            rest,
            state,
            sent: 0,
            kept: VecDeque::new(),
            fresh: false,
        })
    }

    /// The pty for the line's stdout and stderr, from a clean start.
    pub fn begin(&self) -> Option<OwnedFd> {
        if let Ok(mut state) = self.state.lock() {
            state.current.clear();
            state.screen = false;
        }
        self.slave.try_clone().ok()
    }

    /// Waits for what the line wrote to reach the terminal, keeps it, and
    /// puts the pty back to rest. Nothing is kept for a full-screen program
    /// or a line that wrote nothing.
    pub fn end(&mut self) {
        self.sent += 1;
        let _ = nix::unistd::write(self.slave.as_fd(), MARK);
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(1) {
            let seen = self
                .state
                .lock()
                .map(|state| state.seen)
                .unwrap_or(u64::MAX);
            if seen >= self.sent {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = tcsetattr(self.slave.as_fd(), SetArg::TCSANOW, &self.rest);
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let bytes = std::mem::take(&mut state.current);
        self.fresh = !(state.screen || bytes.is_empty());
        if !self.fresh {
            return;
        }
        self.kept.push_front(bytes);
        self.kept.truncate(KEEP_LINES);
    }

    /// What the last typed line wrote; `None` when it wrote nothing or ran
    /// outside the pty.
    pub fn last(&self) -> Option<String> {
        self.fresh.then(|| self.text(1)).flatten()
    }

    /// A line is running without the pty: nothing kept is the last one's.
    pub fn skipped(&mut self) {
        self.fresh = false;
    }

    /// The output of the `n`th line back (1 = the last), as plain text:
    /// colors and other escapes removed, `\r\n` as `\n`.
    pub fn text(&self, n: usize) -> Option<String> {
        let bytes = self.kept.get(n.checked_sub(1)?)?;
        Some(plain(&String::from_utf8_lossy(bytes)))
    }
}

/// Text without terminal escapes and carriage returns: a line redrawn with
/// `\r` (a progress bar) keeps only what was drawn last.
pub fn plain(text: &str) -> String {
    let stripped = crate::prompt::style::strip_ansi(text);
    stripped
        .split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            line.rsplit('\r').next().unwrap_or(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The copier: master → real terminal, keeping the bytes; on the way it
/// follows the real window's size and, when a program puts the pty in raw
/// mode, puts the real terminal in the same mode (the shell restores it
/// after the job).
fn copy(master: &OwnedFd, slave: RawFd, terminal: RawFd, state: &Mutex<State>) {
    let mut out = std::io::stdout();
    let mut buffer = [0u8; 16 * 1024];
    let mut size = window_size(terminal);
    let mut mirrored = false;
    let mut tail: Vec<u8> = Vec::new();
    loop {
        let mut fds = [nix::poll::PollFd::new(
            master.as_fd(),
            nix::poll::PollFlags::POLLIN,
        )];
        let ready = nix::poll::poll(&mut fds, nix::poll::PollTimeout::from(25u8)).unwrap_or(0);
        let now = window_size(terminal);
        if let Some(now) = now
            && size.is_none_or(|old| old.ws_col != now.ws_col || old.ws_row != now.ws_row)
        {
            set_window_size(master.as_raw_fd(), &now);
            size = Some(now);
        }
        // SAFETY: the slave fd lives as long as the Capture, which lives as
        // long as the shell.
        let slave_fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(slave) };
        if let Ok(modes) = tcgetattr(slave_fd) {
            let raw = !modes.local_flags.contains(LocalFlags::ICANON);
            if raw && !mirrored {
                // SAFETY: the terminal fd is the shell's own, open for its life.
                let real = unsafe { std::os::fd::BorrowedFd::borrow_raw(terminal) };
                let _ = tcsetattr(real, SetArg::TCSANOW, &modes);
            }
            mirrored = raw;
        }
        if ready <= 0 {
            continue;
        }
        let read = nix::unistd::read(master.as_fd(), &mut buffer).unwrap_or(0);
        if read > 0 {
            tail.extend_from_slice(&buffer[..read]);
            let (chunk, marks, rest) = take_marks(&tail);
            tail = rest;
            let _ = out.write_all(&chunk).and_then(|()| out.flush());
            if let Ok(mut state) = state.lock() {
                state.screen |= enters_screen(&chunk);
                state.current.extend_from_slice(&chunk);
                let over = state.current.len().saturating_sub(KEEP_BYTES);
                state.current.drain(..over);
                state.seen += marks;
            }
        }
        if read == 0 {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Whether a line runs through the pty: not when it starts with a program
/// that draws the whole screen, or one the user listed.
pub fn wanted(line: &str, skip: &[String]) -> bool {
    // The program itself: past assignments, wrappers and their options.
    let first = line
        .split_whitespace()
        .find(|word| {
            !word.contains('=')
                && !word.starts_with('-')
                && !matches!(
                    *word,
                    "sudo" | "command" | "exec" | "env" | "nohup" | "time" | "doas"
                )
        })
        .unwrap_or_default();
    let name = first.rsplit('/').next().unwrap_or(first);
    !FULL_SCREEN.contains(&name) && !skip.iter().any(|own| own == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_text_is_plain() {
        assert_eq!(
            plain("\x1b[31merror\x1b[0m: x\r\n50%\r100%\r\n"),
            "error: x\n100%\n"
        );
        assert!(enters_screen(b"abc\x1b[?1049hdef"));
        let (shown, marks, tail) = take_marks(b"ab\x1b]777;hzksh-end\x07cd\x1b]777;hz");
        assert_eq!(
            (shown.as_slice(), marks, tail.as_slice()),
            (&b"abcd"[..], 1, &b"\x1b]777;hz"[..])
        );
        assert!(!enters_screen(b"\x1b[31m"));
        assert!(wanted("cargo build", &[]));
        assert!(!wanted("vim a.rs", &[]));
        assert!(!wanted("sudo -E nvim /etc/x", &[]));
        assert!(!wanted("EDITOR=x less file", &[]));
        assert!(!wanted("k9s", &[]));
        assert!(!wanted("mytui --x", &["mytui".to_owned()]));
    }
}
