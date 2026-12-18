//! The interactive shell in a real pseudo-terminal: Ctrl+C, Ctrl+Z,
//! `fg`/`bg`, resizing and pasting, as a person at a terminal does them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::pty::{Winsize, openpty};

struct Term {
    master: std::fs::File,
    child: Child,
    home: PathBuf,
    seen: String,
}

fn winsize(cols: u16) -> Winsize {
    Winsize {
        ws_row: 30,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Term {
    fn start(name: &str) -> Term {
        let mut term = Term::start_with(name, &[]);
        term.wait_for("❯");
        term.settle();
        term
    }

    /// Starts hzksh with `env` added, without waiting for anything.
    fn start_with(name: &str, env: &[(&str, &str)]) -> Term {
        let home = std::env::temp_dir().join(format!("hzksh-term-{name}-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".config/hzksh")).unwrap();
        // No update check, no blank lines: less to wait for and to read.
        std::fs::write(
            home.join(".config/hzksh/config.toml"),
            "[update]\ncheck = false\n[prompt]\nadd_newline = false\ntransient = false\n",
        )
        .unwrap();
        std::fs::write(home.join(".hzkshrc"), "RC_RAN=yes\n").unwrap();
        let pty = openpty(&winsize(80), None).unwrap();
        let slave: OwnedFd = pty.slave;
        let fd = |f: &OwnedFd| Stdio::from(f.try_clone().unwrap());
        let mut command = Command::new(env!("CARGO_BIN_EXE_hzksh"));
        command
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "xterm-256color")
            .envs(env.iter().copied())
            .stdin(fd(&slave))
            .stdout(fd(&slave))
            .stderr(fd(&slave));
        // SAFETY: between fork and exec only async-signal-safe calls:
        // a new session with the pty as its controlling terminal.
        unsafe {
            command.pre_exec(|| {
                nix::unistd::setsid().map_err(std::io::Error::from)?;
                // The request's integer type differs between Linux and macOS.
                #[allow(clippy::useless_conversion)]
                let tiocsctty = nix::libc::TIOCSCTTY.into();
                if nix::libc::ioctl(0, tiocsctty, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        drop(slave);
        Term {
            master: std::fs::File::from(pty.master),
            child,
            home,
            seen: String::new(),
        }
    }

    /// Lets the editor get back to reading keys: it discards what was typed
    /// while it switched the terminal mode.
    fn settle(&mut self) {
        self.read(Duration::from_millis(400));
    }

    /// Reads what the shell writes for up to `wait`, answering cursor
    /// position queries as a terminal would.
    fn read(&mut self, wait: Duration) {
        let end = Instant::now() + wait;
        let mut buffer = [0u8; 65536];
        while Instant::now() < end {
            let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(self.master.as_raw_fd()) };
            let mut fds = [PollFd::new(fd, PollFlags::POLLIN)];
            if poll(&mut fds, PollTimeout::from(50u8)).unwrap_or(0) == 0 {
                continue;
            }
            let Ok(n) = self.master.read(&mut buffer) else {
                return;
            };
            if n == 0 {
                return;
            }
            let text = String::from_utf8_lossy(&buffer[..n]).into_owned();
            if text.contains("\x1b[6n") {
                self.master.write_all(b"\x1b[1;1R").unwrap();
            }
            self.seen.push_str(&text);
        }
    }

    /// Waits until `text` shows up after what was already checked, and
    /// returns everything up to it; panics with everything seen after 10 s.
    fn wait_for(&mut self, text: &str) -> String {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if let Some(at) = self.seen.find(text) {
                return self.seen.drain(..at + text.len()).collect();
            }
            self.read(Duration::from_millis(100));
        }
        panic!("never saw {text:?} in {:?}", self.seen);
    }

    fn send(&mut self, bytes: &str) {
        self.master.write_all(bytes.as_bytes()).unwrap();
        self.master.flush().unwrap();
    }

    fn resize(&mut self, cols: u16) {
        let size = winsize(cols);
        // SAFETY: TIOCSWINSZ reads one `winsize` from the pointer.
        let rc = unsafe {
            nix::libc::ioctl(
                self.master.as_raw_fd(),
                nix::libc::TIOCSWINSZ,
                &raw const size,
            )
        };
        assert_eq!(rc, 0);
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn ctrl_c_drops_the_line_and_stops_the_command() {
    let mut term = Term::start("ctrlc");
    // 4002, not something the prompt's clock can show.
    term.send("echo $((4000+2))");
    term.settle();
    term.send("\x03");
    term.settle();
    term.send("echo ok$((50+5))\r");
    let before = term.wait_for("ok55");
    term.settle();
    assert!(!before.contains("4002"), "the cancelled line ran");
    assert!(!term.seen.contains("4002"), "the cancelled line ran");
    term.send("sleep 30\r");
    term.read(Duration::from_millis(500));
    let started = Instant::now();
    term.send("\x03");
    term.settle();
    term.send("echo back$((6*7))\r");
    term.wait_for("back42");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "sleep was not interrupted"
    );
}

#[test]
fn ctrl_z_stops_and_fg_bg_resume() {
    let mut term = Term::start("ctrlz");
    term.send("sleep 30\r");
    term.read(Duration::from_millis(500));
    term.send("\x1a");
    term.settle();
    term.send("jobs\r");
    term.wait_for("suspended");
    term.settle();
    term.send("bg\r");
    term.settle();
    term.send("jobs\r");
    term.wait_for("running");
    term.settle();
    term.send("fg\r");
    term.read(Duration::from_millis(500));
    term.send("\x03");
    term.settle();
    term.send("jobs; echo none$((1+1))\r");
    term.wait_for("none2");
}

#[test]
fn resizing_updates_columns() {
    let mut term = Term::start("resize");
    term.resize(123);
    term.read(Duration::from_millis(300));
    term.send("echo cols=$COLUMNS\r");
    term.wait_for("cols=123");
}

#[test]
fn pasted_lines_run_as_typed() {
    let mut term = Term::start("paste");
    term.send("\x1b[200~echo one$((1+0))\necho two$((1+1))\x1b[201~");
    term.read(Duration::from_millis(300));
    assert!(!term.seen.contains("one1\r\n"), "ran before Enter");
    term.send("\r");
    term.wait_for("one1");
    term.wait_for("two2");
}

#[test]
fn a_leading_space_keeps_a_line_out_of_history() {
    let mut term = Term::start("space");
    term.send(" echo hidden$((1+1))\r");
    term.wait_for("hidden2");
    term.settle();
    term.send("echo shown$((2+2))\r");
    term.wait_for("shown4");
    term.settle();
    term.send("history; echo end$((3+3))\r");
    let listed = term.wait_for("end6");
    assert!(listed.contains("echo shown"), "{listed:?}");
    assert!(!listed.contains("echo hidden"), "{listed:?}");
}

#[test]
fn an_internal_error_reopens_in_safe_mode() {
    // Debug builds fail on purpose with HZKSH_TEST_PANIC set.
    let mut term = Term::start_with("panic", &[("HZKSH_TEST_PANIC", "1")]);
    let before = term.wait_for("❯");
    assert!(before.contains("reopening in safe mode"), "{before:?}");
    assert!(before.contains("safe mode: no plugins"), "{before:?}");
    term.settle();
    term.send("echo rc=${RC_RAN:-no} mark=${HZKSH_RECOVERED:-unset}$((1+1))\r");
    term.wait_for("rc=no mark=unset2");
}

#[test]
fn a_second_internal_error_falls_back_to_sh() {
    let mut term = Term::start_with("panic-sh", &[("HZKSH_TEST_PANIC", "always")]);
    term.wait_for("opening /bin/sh");
    term.settle();
    term.send("echo fallback$((6*7))\r");
    term.wait_for("fallback42");
}
