//! The interactive shell in a real pseudo-terminal: Ctrl+C, Ctrl+Z,
//! `fg`/`bg`, resizing and pasting, as a person at a terminal does them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::pty::{Winsize, openpty};

struct Term {
    master: std::fs::File,
    child: Child,
    home: PathBuf,
    seen: String,
}

fn winsize(cols: u16) -> Winsize {
    sized(cols, 30)
}

fn sized(cols: u16, rows: u16) -> Winsize {
    Winsize {
        ws_row: rows,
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
        Term::start_sized(name, env, sized(80, 30))
    }

    /// [`Term::start_with`] on a terminal of `size`.
    fn start_sized(name: &str, env: &[(&str, &str)], size: Winsize) -> Term {
        Term::start_binary(name, env, size, Path::new(env!("CARGO_BIN_EXE_hzksh")))
    }

    /// The HOME a session named `name` gets, to fill before it starts.
    /// Homes live on tmpfs when there is one: the shell opens its SQLite
    /// history before the first prompt, and on a busy disk each fsync can
    /// stall for seconds, so a full test run used to time out at random.
    fn home_for(name: &str) -> PathBuf {
        let shm = Path::new("/dev/shm");
        let base = if shm.is_dir() {
            shm.to_path_buf()
        } else {
            std::env::temp_dir()
        };
        base.join(format!("hzksh-term-{name}-{}", std::process::id()))
    }

    /// [`Term::start_sized`] running `binary`.
    fn start_binary(name: &str, env: &[(&str, &str)], size: Winsize, binary: &Path) -> Term {
        let home = Term::home_for(name);
        std::fs::create_dir_all(home.join(".config/hzksh")).unwrap();
        // No update check, no blank lines: less to wait for and to read.
        std::fs::write(
            home.join(".config/hzksh/config.toml"),
            "[update]\ncheck = false\n[prompt]\nadd_newline = false\ntransient = false\n",
        )
        .unwrap();
        std::fs::write(home.join(".hzkshrc"), "RC_RAN=yes\n").unwrap();
        let pty = openpty(&size, None).unwrap();
        // Tests run in parallel: without this every shell inherits the pty
        // masters of the others.
        for end in [&pty.master, &pty.slave] {
            fcntl(end, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).unwrap();
        }
        let slave: OwnedFd = pty.slave;
        let fd = |f: &OwnedFd| Stdio::from(f.try_clone().unwrap());
        let mut command = Command::new(binary);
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
    /// returns everything up to it; panics with everything seen after 30 s.
    /// The margin is for a loaded machine (the gate runs these next to the
    /// rest of the suite); a passing test never waits that long.
    fn wait_for(&mut self, text: &str) -> String {
        let end = Instant::now() + Duration::from_secs(30);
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
        self.resize_to(winsize(cols));
    }

    fn resize_to(&mut self, size: Winsize) {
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

impl Term {
    /// Resident memory of the shell, in kB.
    fn rss_kb(&self) -> u64 {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.child.id())).unwrap();
        status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|kb| kb.parse().ok())
            .unwrap()
    }

    /// Runs `line` and waits for the marker it prints.
    fn run(&mut self, line: &str, marker: &str) {
        self.send(&format!("{line}\r"));
        self.wait_for(marker);
    }
}

impl Drop for Term {
    /// Runs even when the test fails: the shell, then what it left running
    /// in its session (a `timer` waits in a background job the shell does
    /// not stop when killed).
    fn drop(&mut self) {
        let session = self.child.id();
        let _ = self.child.kill();
        let _ = self.child.wait();
        kill_session(session);
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// The processes of session `session` (the shell started it with
/// `setsid`), from `/proc`; empty where there is none.
fn session_members(session: u32) -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| {
            // After the name in parentheses: state, ppid, pgrp, session.
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .and_then(|(_, rest)| rest.split_whitespace().nth(3)?.parse::<u32>().ok())
                    == Some(session)
            })
        })
        .collect()
}

/// Kills what is left of session `session` and waits, up to two seconds,
/// for it to be gone.
fn kill_session(session: u32) {
    use nix::sys::signal::{Signal, kill};
    for pid in session_members(session) {
        let _ = kill(nix::unistd::Pid::from_raw(pid), Signal::SIGKILL);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while !session_members(session).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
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
fn several_jobs_are_picked_and_say_where_and_how_long() {
    let mut term = Term::start("jobpick");
    term.send("sleep 41\r");
    term.read(Duration::from_millis(500));
    term.send("\x1a");
    // The first Ctrl+Z says how to get the job back; the next does not.
    term.wait_for("`fg` brings it back");
    term.settle();
    term.send("sleep 42\r");
    term.read(Duration::from_millis(500));
    term.send("\x1a");
    let shown = term.wait_for("suspended  sleep 42");
    assert!(!shown.contains("`fg` brings it back"), "{shown:?}");
    term.settle();
    term.read(Duration::from_millis(300));
    assert!(
        !term.seen.contains("`fg` brings it back"),
        "{:?}",
        term.seen
    );
    term.send("jobs\r");
    // Each job with the folder it started in and how long it has run.
    let dir = std::env::current_dir().unwrap();
    term.wait_for("sleep 41");
    term.wait_for(&dir.display().to_string());
    term.settle();
    // `bg` with two stopped jobs: a list, most recent first.
    term.send("bg\r");
    term.wait_for("go on in the background");
    term.settle();
    term.send("41");
    term.read(Duration::from_millis(300));
    term.send("\r");
    term.wait_for("continued  sleep 41");
    term.settle();
    term.send("jobs -r\r");
    term.wait_for("running");
    term.wait_for("sleep 41");
    term.settle();
    term.send("kill %1 %2; kill -CONT %2; sleep 0.3; echo gone$((2+3))\r");
    term.wait_for("gone5");
    // The next prompt tells how each one ended.
    term.send("\r");
    term.wait_for("exit 143 after");
}

#[test]
fn pictures_show_in_the_terminal_and_in_the_file_preview() {
    let mut term = Term::start_sized("pictures", &[("HZKSH_IMAGES", "sixel")], sized(120, 30));
    // A 1×1 PNG.
    let png = [
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let folder = term.home.join("pics");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("dot.png"), png).unwrap();
    term.settle();
    term.send(&format!("cd {}\r", folder.display()));
    term.settle();
    term.send("imgcat dot.png\r");
    term.wait_for("\x1bP0;1;0q\"1;1;1;1");
    term.settle();
    // Piped, a line that says what it is.
    term.send("imgcat dot.png | cat\r");
    term.wait_for("PNG, 70 B]");
    term.settle();
    // The file picker draws the selected picture next to the list.
    term.send("\x14");
    term.wait_for("[image 1×1, PNG, 70 B]");
    term.wait_for("\x1bP0;1;0q");
    term.send("\x1b");
    term.settle();
}

#[test]
fn project_tasks_are_picked_with_how_their_last_run_went() {
    let mut term = Term::start("tasks");
    let project = term.home.join("proj");
    std::fs::create_dir_all(project.join("sub")).unwrap();
    std::fs::write(
        project.join(".hzksh.toml"),
        "[tasks]\ngreet = \"echo hello-from-$(basename $PWD)\"\nbreak = \"false\"\n",
    )
    .unwrap();
    term.settle();
    // The project's file is asked about once: never use it, the tasks are
    // read anyway.
    term.send(&format!("cd {}\r", project.join("sub").display()));
    term.read(Duration::from_millis(600));
    term.send("v\r");
    term.settle();
    // The only task starting with `gr`: completed in the line.
    term.send("t gr\t");
    term.wait_for("eet");
    term.send("\r");
    term.wait_for("hello-from-proj");
    term.settle();
    term.send("t break\r");
    term.settle();
    // The list says how each one went last time.
    term.send("t\r");
    term.wait_for("last time failed with 1 after 0s");
    term.send("greet\r");
    term.wait_for("hello-from-proj");
    term.settle();
    term.send("echo still-in-$(basename $PWD)\r");
    term.wait_for("still-in-sub");
}

#[test]
fn onchange_runs_again_when_a_watched_file_changes() {
    let mut term = Term::start("onchange");
    let project = term.home.join("watched");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/a.rs"), "a").unwrap();
    std::fs::write(project.join("notes.txt"), "a").unwrap();
    term.settle();
    term.send(&format!("cd {}\r", project.display()));
    term.settle();
    term.send("onchange --no-clear 'src/**/*.rs' -- echo run-done\r");
    term.wait_for("run-done");
    term.wait_for("waiting for changes");
    // A file outside the pattern changes nothing; one inside runs again.
    std::fs::write(project.join("notes.txt"), "changed").unwrap();
    term.read(Duration::from_millis(800));
    assert!(!term.seen.contains("run-done"), "{:?}", term.seen);
    std::fs::write(project.join("src/a.rs"), "changed").unwrap();
    term.wait_for("src/a.rs");
    term.wait_for("run-done");
    term.send("\x03");
    term.settle();
    term.send("echo stopped$((1+1)) $?\r");
    term.wait_for("stopped2");
}

#[test]
fn each_runs_in_parallel_shows_progress_and_stops_on_ctrl_c() {
    let mut term = Term::start("each");
    term.settle();
    term.send("each -j2 'echo got {}' a b c\r");
    term.wait_for("3 done in");
    term.settle();
    term.send("each -j2 'sleep {}' 30 31 32\r");
    term.wait_for("0/3");
    let started = Instant::now();
    term.send("\x03");
    term.settle();
    term.send("echo back$((40+2))\r");
    term.wait_for("back42");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "each did not stop"
    );
}

#[test]
fn git_pickers_stage_throw_away_and_fix_up_with_the_diff_beside() {
    let mut term = Term::start_sized("gitstage", &[], sized(120, 30));
    let repo = term.home.join("repo");
    let home = term.home.clone();
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("HOME", &home)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        String::from_utf8_lossy(&status.stdout).into_owned()
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@example.com"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join("b.txt"), "keep\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "first"]);
    std::fs::write(repo.join("c.txt"), "c\n").unwrap();
    git(&["add", "c.txt"]);
    git(&["commit", "-qm", "second"]);
    std::fs::write(repo.join("a.txt"), "one\nfixed-line\n").unwrap();
    std::fs::write(repo.join("b.txt"), "oops\n").unwrap();
    term.settle();
    term.send(&format!("cd {}\r", repo.display()));
    term.settle();
    // gadd: the diff of the selected file beside the list.
    term.send("gadd\r");
    term.wait_for("+fixed-line");
    term.send("a.txt");
    term.read(Duration::from_millis(300));
    term.send("\r");
    term.settle();
    assert!(git(&["diff", "--cached", "--name-only"]).contains("a.txt"));
    // grestore asks before throwing b.txt's change away.
    term.send("grestore\r");
    term.wait_for("-keep");
    term.send("\r");
    term.wait_for("[y/N]");
    term.send("y\r");
    term.settle();
    assert_eq!(
        std::fs::read_to_string(repo.join("b.txt")).unwrap(),
        "keep\n"
    );
    // gfixup puts the staged line into the first commit.
    term.send("gfixup\r");
    term.wait_for("commit to fix");
    term.send("first");
    term.read(Duration::from_millis(300));
    term.send("\r");
    term.read(Duration::from_millis(1500));
    term.send("echo fixed$((1+1))\r");
    term.wait_for("fixed2");
    let log = git(&["log", "--format=%s"]);
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        ["second", "first"],
        "{log}"
    );
    let first = git(&["show", "HEAD~1:a.txt"]);
    assert_eq!(first, "one\nfixed-line\n");
}

/// `dsh`, `kctx`, `kns` and `kpod` pick from what fake `docker` and
/// `kubectl` list, and run the command for the choice.
#[test]
fn container_and_cluster_pickers_run_the_command_for_the_choice() {
    use std::os::unix::fs::PermissionsExt;
    let bin = Term::home_for("pods").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    fake(
        "docker",
        r#"case "$1" in
  ps) printf 'web\tnginx:1.27\tUp 2 hours\ndb\tpostgres:17\tUp 3 hours\n' ;;
  logs) echo "LOG-OF $*" ;;
  *) echo "RAN docker $*" ;;
esac"#,
    );
    fake(
        "kubectl",
        r#"case "$*" in
  "config get-contexts -o name") printf 'dev\nprod\n' ;;
  "config current-context") echo prod ;;
  "get namespaces -o name") printf 'namespace/default\nnamespace/team\n' ;;
  "config view --minify -o jsonpath={..namespace}") printf team ;;
  "get pods --no-headers") echo 'api-1 1/1 Running 0 4d' ;;
  *) echo "RAN kubectl $*" ;;
esac"#,
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut term = Term::start_sized("pods", &[("PATH", &path)], sized(120, 30));
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    term.settle();
    keys(&mut term, "dsh\r");
    term.wait_for("nginx:1.27");
    keys(&mut term, "db");
    term.wait_for("LOG-OF logs --tail 40 db");
    keys(&mut term, "\r");
    term.wait_for("RAN docker exec -it db sh -c");
    keys(&mut term, "kctx\r");
    term.wait_for("current");
    keys(&mut term, "dev");
    keys(&mut term, "\r");
    term.wait_for("RAN kubectl config use-context dev");
    keys(&mut term, "kns\r");
    term.wait_for("namespace");
    keys(&mut term, "default");
    keys(&mut term, "\r");
    term.wait_for("--current --namespace default");
    keys(&mut term, "kpod\r");
    term.wait_for("api-1");
    keys(&mut term, "\r");
    term.wait_for("follows its logs");
    keys(&mut term, "\r");
    term.wait_for("RAN kubectl logs -f --tail 200 api-1");
}

/// With the output kept, an error with an obvious next step gets it in one
/// line, at most three times; a command from another system needs no kept
/// output.
#[test]
fn errors_with_a_next_step_get_a_hint_three_times() {
    let name = "hints";
    let xdg = Term::home_for(name).join("xdg");
    std::fs::create_dir_all(xdg.join("hzksh")).unwrap();
    std::fs::write(
        xdg.join("hzksh/config.toml"),
        "[update]\ncheck = false\n[prompt]\nadd_newline = false\ntransient = false\n\
         [terminal]\nkeep_output = true\n",
    )
    .unwrap();
    let mut term = Term::start_with(name, &[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]);
    term.wait_for("❯");
    term.settle();
    let fail = "sh -c 'echo \"listen EADDRINUSE: address already in use :::3000\" >&2; exit 1'";
    for _ in 0..3 {
        term.send(&format!("{fail}\r"));
        term.wait_for("shows what holds it");
        term.settle();
        term.seen.clear();
    }
    term.send(&format!("{fail}; echo done$((1+1))\r"));
    term.wait_for("done2");
    term.settle();
    assert!(!term.seen.contains("shows what holds it"), "a fourth hint");
    term.send("cls\r");
    term.wait_for("from another system");
}

/// What the shell copies is kept (secrets left out); `cliphist` copies one
/// again and Alt+Shift+V puts one in the line. A fake `wl-copy` stands in
/// for the clipboard.
#[test]
fn copied_texts_come_back_from_the_clipboard_history() {
    use std::os::unix::fs::PermissionsExt;
    let home = Term::home_for("cliphist");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("wl-copy");
    std::fs::write(&fake, "#!/bin/sh\ncat > \"$HOME/clip\"\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut term = Term::start_with("cliphist", &[("PATH", &path), ("WAYLAND_DISPLAY", "fake")]);
    term.settle();
    term.run("clipcopy first-text; clipcopy 'export GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789'; clipcopy second-text; echo copied$((1+2))", "copied3");
    term.run(
        "cliphist -l | tr -d ' ' | paste -sd, -",
        "1second-text,2first-text",
    );
    term.send("cliphist\r");
    term.wait_for("copied before");
    term.send("first");
    term.read(Duration::from_millis(300));
    term.send("\r");
    term.settle();
    assert_eq!(
        std::fs::read_to_string(home.join("clip")).unwrap(),
        "first-text"
    );
    term.send("echo pasted:");
    term.send("\x1bV");
    term.wait_for("copied before");
    term.read(Duration::from_millis(300));
    term.send("\r");
    term.settle();
    term.send("\r");
    term.wait_for("pasted:first-text");
}

/// Notes belong to the project the shell is in; coming back to it says how
/// many are open, and the `notes` segment shows the count.
#[test]
fn project_notes_are_kept_outside_and_announced_on_entry() {
    let name = "notes";
    let home = Term::home_for(name);
    std::fs::create_dir_all(home.join("proj/.git")).unwrap();
    std::fs::create_dir_all(home.join("proj/src")).unwrap();
    let xdg = home.join("xdg");
    std::fs::create_dir_all(xdg.join("hzksh")).unwrap();
    std::fs::write(
        xdg.join("hzksh/config.toml"),
        "[update]\ncheck = false\n[prompt]\nadd_newline = false\ntransient = false\nright = [\"notes\"]\n",
    )
    .unwrap();
    let mut term = Term::start_with(name, &[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]);
    term.settle();
    term.run(
        "cd ~/proj/src && note rotate the S3 key && note -- done is a word",
        "noted, 2 open",
    );
    term.run(
        "note done 1; note | tr -s ' ' | head -1",
        "1 done is a word",
    );
    term.run("note", "1 done (`note all` shows them)");
    term.run("cd ~ && echo left$((1+1))", "left2");
    term.send("cd ~/proj\r");
    term.wait_for("1 open notes here");
    // The `notes` segment on the right: its icon, then the count.
    term.wait_for("\u{f249}");
    let mut inside: Vec<String> = home
        .join("proj")
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    inside.sort();
    assert_eq!(
        inside,
        [".git", "src"],
        "nothing is written into the project"
    );
    assert!(home.join(".local/share/hzksh/notes").is_dir());
}

/// A line starting with `=` converts units, moves dates and writes bases,
/// with the value shown while it is typed.
#[test]
fn the_calculator_converts_units_dates_and_bases() {
    let mut term = Term::start("calcunits");
    term.settle();
    term.send("= 5 km in mi");
    term.wait_for("3.106856 mi");
    term.send("\r");
    term.settle();
    term.run("= 255 in hex", "0xff");
    term.run("= 2027-03-01 - 2026-12-01", "90 days");
    term.run("= 2027-03-01 + 2w", "2027-03-15, Monday");
    term.run("= 5 km in kg", "km does not convert to kg");
}

/// Once the history has some use in it, the first prompt of the day shows
/// one tip; the next session that day shows none, and `hzksh tips` marks
/// the one shown. The later sessions run inside the first, same HOME.
#[test]
fn a_tip_shows_once_a_day_for_what_was_never_used() {
    let mut term = Term::start("tips");
    term.settle();
    assert!(!term.seen.contains("tip:"), "no tip with an empty history");
    // Distinct lines: the history keeps one of each.
    for n in 0..50 {
        term.send(&format!(": {n}\r"));
    }
    term.run("echo filled$((1+1))", "filled2");
    let binary = env!("CARGO_BIN_EXE_hzksh");
    term.send(&format!("{binary}\r"));
    term.wait_for("Alt+P searches everything");
    term.settle();
    term.send("exit\r");
    term.settle();
    term.seen.clear();
    term.send(&format!("{binary}\r"));
    term.settle();
    term.send("exit\r");
    term.settle();
    assert!(!term.seen.contains("tip:"), "a second tip the same day");
    term.run(&format!("LC_ALL=C {binary} tips | grep -c '✓'"), "1");
    term.run(
        &format!("LC_ALL=C {binary} tips | grep '✓' | cut -c1-20"),
        "✓ Alt+P searches",
    );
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

/// A long session must not grow without bound: the memory after many
/// commands stays near the memory after the first ones.
#[test]
#[cfg(target_os = "linux")]
fn memory_stays_flat_over_a_long_session() {
    let mut term = Term::start("soak");
    // Ten lines typed ahead at a time, then wait for the last one.
    let batch = |term: &mut Term, from: usize| {
        let lines: String = (from..from + 10)
            .map(|i| format!("x{}=$(printf %0200d {i}); echo w$((i+{i}))z\r", i % 20))
            .collect();
        term.send(&lines);
        term.wait_for(&format!("w{}z", from + 9));
    };
    for from in (0..60).step_by(10) {
        batch(&mut term, from);
    }
    let warm = term.rss_kb();
    for from in (60..400).step_by(10) {
        batch(&mut term, from);
    }
    let grown = term.rss_kb().saturating_sub(warm);
    // Measured: about 1 MB over 2000 commands in a release build.
    assert!(
        grown < 4096,
        "grew {grown} kB over 340 commands (from {warm} kB)"
    );
}

#[test]
fn a_tiny_terminal_and_resizes_keep_the_prompt_working() {
    let mut term = Term::start_sized("tiny", &[], sized(20, 5));
    term.wait_for("❯");
    term.settle();
    term.run("echo $((6*7))", "42");
    for (cols, rows) in [(8, 2), (200, 60), (1, 1), (40, 10)] {
        term.resize_to(sized(cols, rows));
        term.read(Duration::from_millis(150));
    }
    term.run("echo cols=$COLUMNS", "cols=40");
}

#[test]
fn a_dumb_terminal_and_the_c_locale_still_run_commands() {
    for (name, env) in [
        ("dumb", [("TERM", "dumb"), ("LANG", "en_US.UTF-8")]),
        ("clocale", [("TERM", "xterm-256color"), ("LANG", "C")]),
    ] {
        let mut term = Term::start_with(name, &env);
        term.read(Duration::from_millis(1500));
        term.run("echo ok$((1+1))", "ok2");
    }
}

/// A segment whose program hangs (a `node` that never answers, a slow
/// disk) must not hold back the prompt.
#[test]
fn a_hanging_segment_does_not_hold_the_prompt() {
    let bin = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-slow-bin-{}", std::process::id())),
    );
    std::fs::create_dir_all(&bin).unwrap();
    let node = bin.join("node");
    std::fs::write(&node, "#!/bin/sh\nsleep 20\necho v1.0.0\n").unwrap();
    let mut permissions = std::fs::metadata(&node).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&node, permissions).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let mut term = Term::start_with("slowseg", &[("PATH", &path)]);
    term.wait_for("❯");
    term.settle();
    let project = term.home.join("app");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("package.json"), "{}").unwrap();
    let started = Instant::now();
    term.run(
        &format!("cd {}; echo in$((1+1))app", project.display()),
        "in2app",
    );
    term.wait_for("❯");
    term.run("echo next$((2+2))", "next4");
    let took = started.elapsed();
    let _ = std::fs::remove_dir_all(&bin);
    assert!(
        took < Duration::from_secs(5),
        "the prompt waited {took:?} for a hanging segment"
    );
}

/// Histories written by earlier releases open, keep their commands and
/// take new ones.
#[test]
fn history_written_by_earlier_releases_still_opens() {
    for version in ["0.8.0", "0.9.1"] {
        let name = format!("oldhist-{}", version.replace('.', ""));
        let data = Term::home_for(&name).join(".local/share/hzksh");
        std::fs::create_dir_all(&data).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("tests/fixtures/history-{version}.db"));
        std::fs::copy(fixture, data.join("history.db")).unwrap();
        let mut term = Term::start(&name);
        // The brackets keep each line from matching itself.
        term.run(
            "n=$(history | grep -c 'on[e]-0'); echo found$n; echo new$((40+2))",
            "found1",
        );
        term.send("exit\r");
        let _ = term.child.wait();
        // A second session (its own HOME) opens the file the first one left.
        let reopened = format!("{name}-again");
        let next = Term::home_for(&reopened).join(".local/share/hzksh");
        std::fs::create_dir_all(&next).unwrap();
        std::fs::copy(data.join("history.db"), next.join("history.db")).unwrap();
        let mut again = Term::start(&reopened);
        again.run("n=$(history | grep -c 'ech[o] new'); echo kept$n", "kept1");
    }
}

/// An update replaces the binary while shells are open: the open ones go
/// on running, and new ones start the new binary.
#[test]
fn an_open_session_survives_the_binary_being_replaced() {
    let bin = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-swap-bin-{}", std::process::id())),
    );
    std::fs::create_dir_all(&bin).unwrap();
    let binary = bin.join("hzksh");
    std::fs::copy(env!("CARGO_BIN_EXE_hzksh"), &binary).unwrap();
    let mut term = Term::start_binary("swap", &[], sized(80, 30), &binary);
    term.wait_for("❯");
    term.settle();
    term.run("echo before$((1+1))", "before2");
    // What install.sh does: a new file next to the old one, then a rename.
    let staged = bin.join(".hzksh.new");
    std::fs::copy(env!("CARGO_BIN_EXE_hzksh"), &staged).unwrap();
    std::fs::rename(&staged, &binary).unwrap();
    term.run(
        "echo after$((2+2)); ls / >/dev/null; echo still$((3+3))",
        "still6",
    );
    term.run(
        &format!("{} -c 'echo child$((4+4))'", binary.display()),
        "child8",
    );
    // `reload` starts the binary now in place, in the same terminal.
    term.send("reload\r");
    term.settle();
    term.run("echo alive$((6+6))", "alive12");
    drop(term);
    let _ = std::fs::remove_dir_all(&bin);
}

/// Enter inside an open block starts the next line indented, and the block
/// runs once it is closed.
#[test]
fn enter_inside_a_block_indents_the_next_line() {
    let mut term = Term::start("indent");
    for line in [
        "if true; then",
        "for x in a b; do",
        "echo got$x",
        "done",
        "fi",
    ] {
        // Key by key, the way a person types.
        for c in line.chars() {
            term.send(&c.to_string());
            term.read(Duration::from_millis(15));
        }
        term.read(Duration::from_millis(150));
        term.send("\r");
        term.read(Duration::from_millis(250));
    }
    term.wait_for("gotb");
    // The history keeps the lines as they were typed, indent included.
    term.send("history | tail -n 6 | sed 's/^/H:/'; echo end$((1+1))\r");
    let seen = term.wait_for("end2");
    let lines: Vec<&str> = seen
        .split("H:")
        .skip(1)
        .map(|line| line.split('\r').next().unwrap_or_default())
        .collect();
    for expected in ["  for x in a b; do", "    echo got$x", "  done", "fi"] {
        assert!(lines.contains(&expected), "{expected:?} not in {lines:?}");
    }
}

/// Alt+S puts a snippet in the line with its first blank selected; Tab goes
/// to the next one with its default selected, then past the snippet.
#[test]
fn a_snippet_is_filled_in_blank_by_blank() {
    let mut term = Term::start("snippet");
    term.run(
        "snip add greet 'echo {{a}}-{{b:two}}-end'; echo saved$((1+1))",
        "saved2",
    );
    // One key at a time: a burst would arrive as a paste.
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    keys(&mut term, "\x1bs");
    term.wait_for("greet");
    keys(&mut term, "\r");
    keys(&mut term, "one");
    keys(&mut term, "\t");
    keys(&mut term, "2");
    keys(&mut term, "\t");
    keys(&mut term, "X");
    term.send("\r");
    term.wait_for("one-2-endX");
    // With no snippet in the line Tab completes as before.
    term.send("ech\t");
    term.read(Duration::from_millis(300));
    term.send(" tab$((2+2))\r");
    term.wait_for("tab4");
}

/// `proj` lists the repositories under the projects folder; Enter goes
/// into one and Alt+E opens it in the editor.
#[test]
fn proj_goes_into_a_project_or_opens_it_in_the_editor() {
    let mut term = Term::start_sized("proj", &[], sized(120, 30));
    for name in ["api", "web"] {
        let repo = term.home.join("projects").join(name);
        std::fs::create_dir_all(repo.join(".git")).unwrap();
    }
    let editor = term.home.join("editor");
    std::fs::write(
        &editor,
        "#!/bin/sh\necho editing-in \"$(basename \"$PWD\")\" \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&editor, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    term.run(
        &format!("export EDITOR={}; echo ready$((1+1))", editor.display()),
        "ready2",
    );
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    term.send("proj web\r");
    // The typed letters are highlighted in the name: wait for the keys line.
    term.wait_for("Alt+E open in the editor");
    keys(&mut term, "\r");
    term.settle();
    term.run("echo in-$(basename $PWD)", "in-web");
    term.settle();
    term.send("proj api\r");
    term.wait_for("Alt+E open in the editor");
    keys(&mut term, "\x1be");
    term.wait_for("editing-in api .");
}

/// `envs` masks secrets and Del unsets the selected variable.
#[test]
fn envs_masks_secrets_and_unsets_with_del() {
    let mut term = Term::start_sized("envs", &[], sized(120, 30));
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    term.run(
        "export HZ_PLAIN=visible HZ_TOKEN=hunter2; echo set$((1+1))",
        "set2",
    );
    term.settle();
    term.send("envs HZ_TOKEN\r");
    let seen = term.wait_for("••••••");
    assert!(!seen.contains("hunter2"), "{seen}");
    keys(&mut term, "\x1b");
    term.settle();
    term.send("envs HZ_PLAIN\r");
    term.wait_for("visible");
    keys(&mut term, "\x1b[3~");
    // The list comes back without it.
    keys(&mut term, "\x1b");
    term.settle();
    term.run("echo plain=${HZ_PLAIN:-gone}", "plain=gone");
}

/// `sshp` lists the hosts of the ssh config and its includes, the most
/// used first, and Enter runs ssh with the one picked.
#[test]
fn sshp_connects_to_the_host_picked() {
    let mut term = Term::start_sized("sshp", &[], sized(120, 30));
    let ssh = term.home.join(".ssh");
    std::fs::create_dir_all(ssh.join("conf.d")).unwrap();
    std::fs::write(
        ssh.join("config"),
        "Include conf.d/*\nHost work\n  User me\n",
    )
    .unwrap();
    std::fs::write(ssh.join("conf.d/pi"), "Host pi\n  HostName pi.local\n").unwrap();
    // A fake ssh: it says where it would go.
    let bin = term.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("ssh"), "#!/bin/sh\necho fake-ssh-to \"$@\"\n").unwrap();
    std::fs::set_permissions(
        bin.join("ssh"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    term.run(
        &format!("export PATH={}:$PATH; echo ready$((1+1))", bin.display()),
        "ready2",
    );
    term.run("ssh work; echo once$((1+1))", "once2");
    term.settle();
    term.send("sshp\r");
    term.wait_for("pi.local");
    term.send("\r");
    // The host used before is first and selected.
    term.wait_for("fake-ssh-to -- work\r\n");
}

/// `recent` lists the files named by commands run here; Enter opens one in
/// the editor and Alt+R puts one in the line.
#[test]
fn recent_files_open_in_the_editor_and_go_in_the_line() {
    let mut term = Term::start("recent");
    let dir = term.home.join("work");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "first line of notes\n").unwrap();
    let editor = term.home.join("editor");
    std::fs::write(&editor, "#!/bin/sh\necho opened \"$@\"\n").unwrap();
    std::fs::set_permissions(&editor, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    term.run(
        &format!(
            "export EDITOR={}; cd {}; echo in$((1+1))",
            editor.display(),
            dir.display()
        ),
        "in2",
    );
    term.run(
        "cat notes.txt gone.txt 2>/dev/null; echo read$((1+1))",
        "read2",
    );
    term.settle();
    term.send("recent\r");
    // The command that named it last beside it.
    term.wait_for("cat notes.txt gone.txt");
    term.send("\r");
    term.wait_for("opened -- notes.txt");
    term.settle();
    term.send("echo pick$((1+1))");
    term.read(Duration::from_millis(300));
    term.send("\x1br");
    term.wait_for("notes.txt");
    term.read(Duration::from_millis(300));
    term.send("\r");
    term.read(Duration::from_millis(300));
    term.send("\r");
    term.wait_for("pick2 notes.txt");
}

/// `ask`, `confirm`, `choose` and `spin` on a terminal: the answer goes to
/// `$( )`, a secret is not echoed, and spin keeps the command's status.
#[test]
fn script_questions_answer_on_the_terminal() {
    let mut term = Term::start("questions");
    term.send("n=$(ask \"Name $((1+1))?\" -d guest); echo \"got:$n:$((2+2))\"\r");
    term.wait_for("Name 2?");
    term.send("Ana\r");
    term.wait_for("got:Ana:4");
    term.send("t=$(ask \"Token $((1+2)):\" --secret); echo \"len:${#t}:$((3+3))\"\r");
    term.wait_for("Token 3:");
    term.send("abc\r");
    let shown = term.wait_for("len:3:6");
    assert!(!shown.contains("abc"), "{shown:?}");
    term.send("confirm \"Go $((2+5))?\" && echo yes$((1+1)) || echo no$((1+1))\r");
    term.wait_for("Go 7?");
    term.send("y\r");
    term.wait_for("yes2");
    term.send("c=$(choose red green blue); echo \"pick:$c:$((4+4))\"\r");
    term.wait_for("blue");
    term.send("gre");
    term.read(Duration::from_millis(300));
    term.send("\r");
    term.wait_for("pick:green:8");
    term.send("spin \"Work $((3+4))\" -- sh -c 'echo hid''den; exit 4'; echo \"st:$?:$((5+5))\"\r");
    let shown = term.wait_for("st:4:10");
    assert!(shown.contains("Work 7"), "{shown:?}");
    assert!(shown.contains("hidden"), "{shown:?}");
}

/// `cron add` asks before writing, and Del in `cron` takes the line out
/// after asking. `crontab` is a fake first in PATH, the table a file.
#[test]
fn cron_adds_and_removes_after_asking() {
    use std::os::unix::fs::PermissionsExt;
    let home = Term::home_for("cron");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let table = home.join("table");
    let crontab = bin.join("crontab");
    std::fs::write(
        &crontab,
        format!(
            "#!/bin/sh\nT={}\ncase \"$1\" in\n  -l) [ -f \"$T\" ] || {{ echo \"no crontab for me\" >&2; exit 1; }}; exec /bin/cat \"$T\";;\n  -) exec /bin/cat > \"$T\";;\nesac\n",
            table.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&crontab, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A systemctl that knows no timer: only the crontab is listed, and
    // the real one is never run.
    let systemctl = bin.join("systemctl");
    std::fs::write(&systemctl, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/bin", bin.display());
    let mut term = Term::start_with("cron", &[("PATH", &path)]);
    term.wait_for("❯");
    term.settle();
    term.send("cron add 'every day 9:00' echo hi\r");
    term.wait_for("add it to the crontab?");
    term.send("y\r");
    term.wait_for("added to the crontab");
    assert_eq!(
        std::fs::read_to_string(&table).unwrap(),
        "0 9 * * * echo hi\n"
    );
    term.settle();
    term.send("cron\r");
    term.wait_for("09:00");
    term.read(Duration::from_millis(300));
    term.send("\x1b[3~");
    term.wait_for("from the crontab?");
    term.send("y\r");
    term.settle();
    term.run("echo gone$((1+1))", "gone2");
    assert_eq!(std::fs::read_to_string(&table).unwrap(), "");
}

/// Tab after `up` completes the name of a folder above, and `up NAME`
/// goes there.
#[test]
fn up_completes_the_folders_above() {
    let mut term = Term::start("up");
    std::fs::create_dir_all(term.home.join("w/sources/app/lib")).unwrap();
    term.run("cd ~/w/sources/app/lib; echo in$((1+1))", "in2");
    term.settle();
    term.send("up sour\t");
    term.wait_for("sources");
    term.read(Duration::from_millis(300));
    term.send("\r");
    term.settle();
    term.run("echo \"at:${PWD##*/}:$((2+2))\"", "at:sources:4");
}

/// `sizes` goes into a folder with Enter, back with Backspace, and Del
/// moves the selected item to the trash after asking.
#[test]
fn sizes_walks_folders_and_trashes_after_asking() {
    let mut term = Term::start_sized("sizes", &[], sized(120, 30));
    let data = term.home.join("data");
    std::fs::create_dir_all(data.join("big")).unwrap();
    std::fs::write(data.join("big/inner.bin"), vec![1u8; 300_000]).unwrap();
    std::fs::write(data.join("small.txt"), "x").unwrap();
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    term.send("sizes ~/data\r");
    term.wait_for("small.txt");
    keys(&mut term, "\r");
    term.wait_for("inner.bin");
    keys(&mut term, "\x7f");
    term.wait_for("small.txt");
    // The biggest is selected: big/.
    keys(&mut term, "\x1b[3~");
    term.wait_for("to the trash? [y/N]");
    keys(&mut term, "y\r");
    term.wait_for("small.txt");
    keys(&mut term, "\x1b");
    term.settle();
    term.run(
        "ls ~/.local/share/Trash/files; echo listed$((1+1))",
        "listed2",
    );
    assert!(!data.join("big").exists());
    assert!(
        term.home
            .join(".local/share/Trash/files/big/inner.bin")
            .exists()
    );
}

/// `ptree NAME` shows the branch of a process the shell started; Del
/// stops it after asking, with TERM.
#[test]
fn ptree_stops_the_picked_process_after_asking() {
    let mut term = Term::start_sized("ptree", &[], sized(120, 30));
    term.run("sleep 301 & echo started$((1+1))", "started2");
    term.send("ptree 'sleep 301'\r");
    term.wait_for("sleep");
    term.send("\x1b[3~");
    term.wait_for("[y/N]");
    term.send("y\r");
    // The job ends by TERM: 128 + 15.
    term.wait_for("exit 143");
}

/// `gpr` lists the open pull requests through gh (a fake one here); Enter
/// checks one out and Alt+O opens it in the browser.
#[test]
fn gpr_checks_out_or_opens_the_request_picked() {
    let mut term = Term::start_sized("gpr", &[], sized(120, 30));
    let repo = term.home.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/me/repo.git\n",
    )
    .unwrap();
    let bin = term.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("gh"),
        "#!/bin/sh\ncase \"$1 $2\" in\n\"pr list\") echo '[{\"number\":12,\"title\":\"Fix the login\",\"headRefName\":\"fix\",\"author\":{\"login\":\"al\"},\"isDraft\":false}]';;\n\"pr diff\") echo '+a changed line';;\n*) echo fake-gh \"$@\";;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(
        bin.join("gh"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    term.run(
        &format!(
            "export PATH={}:$PATH; cd {}; echo ready$((1+1))",
            bin.display(),
            repo.display()
        ),
        "ready2",
    );
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    term.send("gpr\r");
    term.wait_for("Alt+O browser");
    keys(&mut term, "\x1bo");
    term.wait_for("fake-gh pr view 12 --web");
    term.settle();
    term.send("gpr\r");
    term.wait_for("Alt+O browser");
    keys(&mut term, "\r");
    term.wait_for("fake-gh pr checkout 12");
}

/// Alt+W shows the summary of the command under the cursor and keeps the
/// line as it was.
#[test]
fn alt_w_says_what_the_command_does() {
    let mut term = Term::start("whatis");
    term.send("cd /tmp");
    term.read(Duration::from_millis(300));
    term.send("\x1bw");
    term.wait_for("cd: Changes the directory");
    term.send(" && echo here$((1+1))\r");
    term.wait_for("here2");
}

/// Alt+P: a key's entry runs it and says which key it is; a builtin's
/// goes in the line.
#[test]
fn the_palette_runs_keys_and_fills_the_line() {
    let mut term = Term::start("palette");
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    keys(&mut term, "\x1bp");
    term.wait_for("palette");
    for c in "echo [-neE".chars() {
        keys(&mut term, &c.to_string());
    }
    keys(&mut term, "\r");
    term.send("from palette$((3+3))\r");
    term.wait_for("from palette6");
    keys(&mut term, "\x1bp");
    term.wait_for("palette");
    for c in "summary of the command".chars() {
        keys(&mut term, &c.to_string());
    }
    term.send("\r");
    term.wait_for("tip: Alt+W does this");
}

/// A command run before in the same directory shows its usual time in the
/// tab title while it runs.
#[test]
fn the_title_says_how_long_a_command_usually_takes() {
    let mut term = Term::start("estimate");
    for _ in 0..2 {
        term.run("sleep 1.1; echo slept$((1+1))", "slept2");
        term.read(Duration::from_millis(300));
    }
    term.send("sleep 1.1; echo slept$((1+1))\r");
    term.wait_for("sleep 1.1; echo slept$((1+1)) ~1.1s");
}

/// `hzksh tour` opens a practice shell with a history of its own, `next`
/// walks the steps and `exit` removes the practice folder.
#[test]
fn the_tour_walks_its_steps_in_a_practice_shell() {
    let mut term = Term::start("tour");
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    term.run(&format!("{} tour", env!("CARGO_BIN_EXE_hzksh")), "1/7");
    term.read(Duration::from_millis(500));
    // The practice history suggests `git status` for `./dep`.
    keys(&mut term, "./dep");
    keys(&mut term, "\x1b[C");
    term.send("\r");
    term.wait_for("deploying to");
    term.run("next", "2/7");
    term.run("exit", "The practice folder is gone");
}

/// `gsw`, `glog` and `gstash` with no arguments pick from the repository.
#[test]
fn git_commands_pick_branches_commits_and_stashes() {
    let mut term = Term::start("gitpick");
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    term.run(
        "export GIT_PAGER=cat GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=color.ui GIT_CONFIG_VALUE_0=never GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@b GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@b; \
         mkdir \"$HOME/repo\" && cd \"$HOME/repo\" && git init -q -b main && echo one > f && git add f && git commit -qm first-commit \
         && git branch other && echo made$((1+1))",
        "made2",
    );
    keys(&mut term, "gsw\r");
    term.wait_for("other");
    for c in "other".chars() {
        keys(&mut term, &c.to_string());
    }
    term.send("\r");
    term.wait_for("Switched to branch 'other'");
    keys(&mut term, "glog\r");
    term.wait_for("first-commit");
    term.send("\r");
    term.wait_for("+one");
    term.wait_for("copied ");
    term.run(
        "echo two >> f && git stash -q && echo stashed$((1+1))",
        "stashed2",
    );
    keys(&mut term, "gstash\r");
    term.wait_for("stash@{0}");
    keys(&mut term, "\r");
    term.wait_for("puts the changes back");
    for c in "show".chars() {
        keys(&mut term, &c.to_string());
    }
    term.send("\r");
    term.wait_for("+two");
    // Into a pipe they print, as the aliases did, instead of picking.
    term.run(
        "glog | grep -c first-commit; echo piped$((1+1))",
        "1\r\npiped2",
    );
}

/// `gwt` makes a worktree beside the repository with Alt+N, goes into one
/// with Enter and removes one with Del, never while it has changes.
#[test]
fn gwt_makes_enters_and_removes_worktrees() {
    let mut term = Term::start("gwt");
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    term.run(
        "export GIT_PAGER=cat GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@b GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@b; \
         mkdir \"$HOME/app\" && cd \"$HOME/app\" && git init -q -b main && echo one > f && git add f && git commit -qm first-commit \
         && git branch feat/x && echo made$((1+1))",
        "made2",
    );
    keys(&mut term, "gwt\r");
    term.wait_for("clean ·");
    keys(&mut term, "\x1bn");
    term.wait_for("feat/x");
    keys(&mut term, "\r");
    term.run("echo in-$(basename \"$PWD\")", "in-app-feat-x");
    term.run("echo x > new; echo dirty$((1+1))", "dirty2");
    keys(&mut term, "gwt\r");
    for c in "feat-x".chars() {
        keys(&mut term, &c.to_string());
    }
    keys(&mut term, "\x1b[3~");
    term.wait_for("has changes not committed; it stays");
    keys(&mut term, "\x1b");
    term.run("command rm -f new; echo cleaned$((1+1))", "cleaned2");
    keys(&mut term, "gwt\r");
    for c in "feat-x".chars() {
        keys(&mut term, &c.to_string());
    }
    keys(&mut term, "\x1b[3~");
    term.wait_for("[y/N]");
    keys(&mut term, "y\r");
    keys(&mut term, "\x1b");
    term.run(
        "echo at-$(basename \"$PWD\") $(git worktree list | wc -l) $(ls -d ../app-* 2>/dev/null | wc -l)",
        "at-app 1 0",
    );
    // Enter goes into the one picked: the main worktree comes first.
    term.run(
        "git worktree add -q ../app-b -b b && cd ../app-b && echo added$((1+1))",
        "added2",
    );
    keys(&mut term, "gwt\r");
    term.wait_for("app-b");
    keys(&mut term, "\r");
    term.run("echo back-$(basename \"$PWD\")", "back-app");
}

/// `gbisect` finds the commit that broke a check, and goes back to the
/// branch it started from when it is done, and on Ctrl+C both while the
/// check runs and while it asks.
#[test]
fn gbisect_finds_the_bad_commit_and_always_goes_back() {
    let mut term = Term::start("gbisect");
    term.run(
        "export GIT_PAGER=cat GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@b GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@b; \
         mkdir \"$HOME/r\" && cd \"$HOME/r\" && git init -q -b main \
         && for n in 1 2 3 4 5 6 7 8; do if [ $n -ge 5 ]; then echo bad > v; else echo fine > v; fi; echo $n > n; git add .; git commit -qm \"step $n\"; done \
         && first=$(git rev-list --max-parents=0 HEAD) && echo made$((1+1))",
        "made2",
    );
    term.send("gbisect $first HEAD -- grep -q fine v\r");
    term.wait_for("steps left");
    term.wait_for("the first bad commit is");
    term.wait_for("    step 5");
    term.wait_for("back on main");
    term.run("echo at-$(git branch --show-current)-$(cat n)", "at-main-8");
    term.send("gbisect $first HEAD -- sleep 30\r");
    term.wait_for("steps left");
    term.read(Duration::from_millis(500));
    term.send("\x03");
    term.wait_for("gbisect: stopped");
    term.wait_for("back on main");
    term.run(
        "echo still-$(git branch --show-current)-$(cat n)",
        "still-main-8",
    );
    term.send("gbisect $first HEAD\r");
    term.wait_for("is this commit good?");
    term.read(Duration::from_millis(300));
    term.send("\x03");
    term.wait_for("back on main");
    term.run(
        "git bisect log >/dev/null 2>&1 || echo none-$(git branch --show-current)",
        "none-main",
    );
}

/// `gblame` lists each line with its commit; Enter goes to the file as it
/// was before that commit.
#[test]
fn gblame_lists_lines_and_goes_back_before_a_commit() {
    let mut term = Term::start("gblame");
    let keys = |term: &mut Term, keys: &str| {
        term.send(keys);
        term.read(Duration::from_millis(300));
    };
    term.run(
        "export GIT_PAGER=cat GIT_AUTHOR_EMAIL=a@b GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@b; \
         mkdir \"$HOME/r\" && cd \"$HOME/r\" && git init -q -b main && printf 'one\\nlower\\n' > f.txt && git add f.txt \
         && GIT_AUTHOR_NAME=Ana git commit -qm first && printf 'one\\nUPPER\\n' > f.txt && GIT_AUTHOR_NAME=Bia git commit -qam second \
         && echo made$((1+1))",
        "made2",
    );
    keys(&mut term, "gblame f.txt\r");
    term.wait_for("Bia · ");
    for c in "UPPER".chars() {
        keys(&mut term, &c.to_string());
    }
    keys(&mut term, "\r");
    term.wait_for("f.txt @ ");
    term.wait_for("lower");
    keys(&mut term, "\r");
    term.wait_for("the line starts there");
    keys(&mut term, "\x1b");
    term.run(
        "gblame f.txt | grep -c Bia; echo piped$((1+1))",
        "1\r\npiped2",
    );
}

/// `remind` speaks up at the prompt when it is due; `later` runs its
/// command then, and `later list` shows only what is still waiting.
#[test]
fn reminders_and_later_commands_arrive_on_time() {
    let mut term = Term::start("remind");
    term.run("remind 1s stretch your legs", "reminder 1 at");
    term.run("later 1s echo late$((1+1))", "later 2 runs at");
    term.run("later 50s echo never; later list", "command: echo never");
    term.wait_for("reminder: stretch your legs");
    term.wait_for("late2");
    term.run("later cancel 3; later list; echo listed$((1+1))", "listed2");
    term.run("later cancel 3", "nothing waiting as 3");
}

/// A script saved with Windows line endings says why it does not start and
/// offers to fix it; after the fix it runs.
#[test]
fn a_script_with_windows_line_endings_is_explained_and_fixed() {
    let mut term = Term::start("crlf");
    term.run("printf '#!/bin/sh\\r\\necho fixed$((1+1))\\r\\n' > \"$HOME/w.sh\"; chmod +x \"$HOME/w.sh\"; echo made$((1+1))", "made2");
    term.send("\"$HOME/w.sh\"\r");
    term.wait_for("has Windows line endings");
    term.wait_for("[y/N]");
    term.send("y\r");
    term.wait_for("line endings changed; run it again");
    term.run("\"$HOME/w.sh\"", "fixed2");
}

/// Under WSL, a Windows program gets the Linux paths it is given in their
/// Windows form; flags like `/c` stay.
#[test]
fn windows_programs_get_windows_paths() {
    let mut term = Term::start_with("wslargs", &[("WSL_DISTRO_NAME", "Testix")]);
    term.wait_for("❯");
    term.settle();
    term.run("printf '#!/bin/sh\\nprintf \"<%%s>\\\\n\" \"$@\"\\n' > \"$HOME/show.exe\"; chmod +x \"$HOME/show.exe\"; touch \"$HOME/n.txt\"; echo ok$((1+1))", "ok2");
    term.run(
        "\"$HOME/show.exe\" \"$HOME/n.txt\" /c rel.txt",
        "<\\\\wsl.localhost\\Testix\\",
    );
    term.wait_for("n.txt>");
    term.wait_for("</c>");
    term.wait_for("<rel.txt>");
}

/// With `[terminal] keep_output`, a command still writes to a terminal,
/// its output reaches the screen and `out` gives it back for a pipe.
#[test]
fn kept_output_comes_back_through_out() {
    let name = "keep-output";
    let xdg = Term::home_for(name).join("xdg");
    std::fs::create_dir_all(xdg.join("hzksh")).unwrap();
    std::fs::write(
        xdg.join("hzksh/config.toml"),
        "[update]\ncheck = false\n[prompt]\nadd_newline = false\ntransient = false\n\
         [terminal]\nkeep_output = true\n",
    )
    .unwrap();
    let mut term = Term::start_with(name, &[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]);
    term.wait_for("❯");
    term.settle();
    term.run(
        "[ -t 1 ] && echo is-a-tty; printf 'kept1\\nkept2\\n'",
        "kept2",
    );
    term.run("out | tr a-z A-Z", "KEPT2");
    term.run("out 2 | wc -l | tr -d ' ' | sed 's/^/lines:/'", "lines:3");
}

#[test]
fn clean_frees_only_what_was_marked_and_asked_about() {
    let mut term = Term::start("clean");
    let binary = env!("CARGO_BIN_EXE_hzksh");
    let big = vec![1u8; 11 * 1024 * 1024];
    for project in ["old", "new"] {
        let dir = term.home.join(project);
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(dir.join("target/debug/blob"), &big).unwrap();
    }
    term.settle();
    // Saying no leaves everything where it was.
    term.send(&format!("{binary} clean\r"));
    term.wait_for("Tab marks what to free");
    term.send("old/target");
    term.read(Duration::from_millis(300));
    term.send("\t\r");
    term.wait_for("this will run:");
    term.wait_for("[y/N]");
    term.send("n\r");
    term.wait_for("nothing was removed");
    assert!(term.home.join("old/target/debug/blob").exists());
    term.settle();
    // Marked and confirmed: the build folder goes to the trash, the
    // project and the other build folder stay.
    term.send(&format!("{binary} clean\r"));
    term.wait_for("Tab marks what to free");
    term.send("old/target");
    term.read(Duration::from_millis(300));
    term.send("\t\r");
    term.wait_for("[y/N]");
    term.send("y\r");
    term.wait_for("moved to the trash");
    assert!(!term.home.join("old/target").exists());
    assert!(
        term.home
            .join(".local/share/Trash/files/target/debug/blob")
            .exists()
    );
    assert!(term.home.join("old/Cargo.toml").exists());
    assert!(term.home.join("new/target/debug/blob").exists());
    term.settle();
    // --dry-run only lists.
    term.send(&format!("{binary} clean --dry-run\r"));
    term.wait_for("nothing was removed");
    term.read(Duration::from_millis(500));
    assert!(!term.seen.contains("Tab marks"), "{:?}", term.seen);
    assert!(term.home.join("new/target/debug/blob").exists());
}

#[test]
fn clean_reminds_once_and_measures_again_after_the_period() {
    let mut term = Term::start("clean-remind");
    let binary = env!("CARGO_BIN_EXE_hzksh");
    let config = term.home.join(".config/hzksh/config.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("[clean]\nremind = \"30d\"\n");
    std::fs::write(&config, text).unwrap();
    let memory = term.home.join(".local/share/hzksh/clean");
    std::fs::create_dir_all(memory.parent().unwrap()).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let day = 86_400;
    // A measure from a minute ago found 30 GB.
    std::fs::write(
        &memory,
        format!(
            "started={}\nscanned={}\nbytes={}\nshown=0\n",
            now - 60,
            now - 30,
            30u64 << 30
        ),
    )
    .unwrap();
    term.settle();
    term.send(&format!("{binary}\r"));
    term.wait_for("30.0 GB can be freed: `hzksh clean` lists it");
    term.settle();
    term.send("exit\r");
    term.settle();
    let after = std::fs::read_to_string(&memory).unwrap();
    assert!(!after.contains("shown=0"), "{after}");
    assert!(
        after.contains(&format!("started={}", now - 60)),
        "a fresh measure is not redone: {after}"
    );
    // Shown once: the next session says nothing.
    term.seen.clear();
    term.send(&format!("{binary}\r"));
    term.settle();
    term.send("exit\r");
    term.settle();
    assert!(!term.seen.contains("can be freed"), "{:?}", term.seen);
    // A month later a new measure runs in the background and keeps its
    // result, without the session waiting for it.
    let old = now - 31 * day;
    std::fs::write(
        &memory,
        format!("started={old}\nscanned={old}\nbytes=0\nshown={old}\n"),
    )
    .unwrap();
    term.send(&format!("{binary}\r"));
    term.wait_for("❯");
    let end = Instant::now() + Duration::from_secs(60);
    let scanned = loop {
        let text = std::fs::read_to_string(&memory).unwrap_or_default();
        let scanned: u64 = text
            .lines()
            .find_map(|line| line.strip_prefix("scanned="))
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        if scanned >= now || Instant::now() > end {
            break scanned;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(scanned >= now, "the measure in the background never ended");
    term.send("exit\r");
    term.settle();
}

#[test]
fn alt_e_edits_the_line_under_a_tmpdir_with_spaces() {
    use std::os::unix::fs::PermissionsExt;
    let home = Term::home_for("altedit");
    let tmp = home.join("my tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let editor = home.join("editor.sh");
    std::fs::write(&editor, "#!/bin/sh\nsed -i s/before/after/ \"$1\"\n").unwrap();
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut term = Term::start_with(
        "altedit",
        &[
            ("TMPDIR", &tmp.to_string_lossy()),
            ("EDITOR", &editor.to_string_lossy()),
        ],
    );
    term.wait_for("❯");
    term.settle();
    term.send("echo before$((1+1))");
    term.settle();
    term.send("\x1be");
    term.settle();
    term.send("\r");
    term.wait_for("after2");
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
}

#[test]
fn a_resize_at_the_prompt_refills_the_first_line() {
    let mut term = Term::start_sized("refill", &[], sized(100, 30));
    std::fs::write(
        term.home.join(".config/hzksh/config.toml"),
        "[update]\ncheck = false\n[prompt]\nadd_newline = false\ntransient = false\nstyle = \"frame\"\n",
    )
    .unwrap();
    term.wait_for("❯");
    term.settle();
    term.run("cd; echo ok$((1+1))", "ok2");
    term.wait_for(&"─".repeat(60));
    term.settle();
    term.seen.clear();
    term.resize(40);
    term.read(Duration::from_millis(800));
    assert!(term.seen.contains('─'), "no repaint: {:?}", term.seen);
    assert!(!term.seen.contains(&"─".repeat(40)), "{:?}", term.seen);
}

/// An editor that only sleeps, for `fc`.
fn sleeping_editor(term: &Term) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let editor = term.home.join("editor");
    std::fs::write(&editor, "#!/bin/sh\nsleep 30\n").unwrap();
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
    editor
}

#[test]
fn ctrl_z_in_the_fc_editor_returns_to_the_prompt() {
    let mut term = Term::start("fcstop");
    let editor = sleeping_editor(&term);
    term.run("echo one$((1+1))", "one2");
    term.settle();
    term.send(&format!("fc -e {}\r", editor.display()));
    term.read(Duration::from_millis(800));
    term.send("\x1a");
    term.wait_for("suspended");
    term.settle();
    term.send("jobs; echo back$((1+1))\r");
    term.wait_for("back2");
    term.send("kill %1\r");
    term.settle();
}

#[test]
fn fc_does_not_write_through_a_planted_link() {
    let tmp = Term::home_for("fclink").display().to_string();
    let mut term = Term::start_with("fclink", &[("TMPDIR", &tmp)]);
    term.wait_for("❯");
    term.settle();
    let home = term.home.display().to_string();
    std::fs::write(term.home.join("victim"), "kept").unwrap();
    term.run("echo one$((1+1))", "one2");
    term.settle();
    term.run(
        &format!("ln -s {home}/victim {home}/hzksh-fc-$$.sh; echo linked$((1+1))"),
        "linked2",
    );
    term.settle();
    term.run("fc -e true echo; echo done$((1+1))", "done2");
    let victim = std::fs::read_to_string(term.home.join("victim")).unwrap();
    assert_eq!(victim, "kept");
}

#[test]
fn an_ignored_signal_stays_ignored_in_commands() {
    let mut term = Term::start("trapint");
    term.run("trap '' INT; echo set$((1+1))", "set2");
    term.settle();
    term.run("sh -c 'kill -INT $$; echo alive$((2+2))'", "alive4");
}

#[test]
fn onchange_commands_can_read_from_the_terminal() {
    let mut term = Term::start("onchangetty");
    let project = term.home.join("watched");
    std::fs::create_dir_all(&project).unwrap();
    term.send(&format!("cd {}\r", project.display()));
    term.settle();
    term.send("onchange --no-clear -- 'read x; echo got-$x-$((1+1))'\r");
    term.read(Duration::from_millis(800));
    term.send("hello\r");
    term.wait_for("got-hello-2");
    term.wait_for("waiting for changes");
    term.send("\x03");
    term.settle();
    term.send("echo stopped$((1+1))\r");
    term.wait_for("stopped2");
}

#[test]
fn tab_runs_the_function_of_complete() {
    let mut term = Term::start("compfunc");
    term.run(
        "_foo(){ COMPREPLY=(alpha beta); }; complete -F _foo foo; foo(){ echo \"got <$1>\"; }; echo re$((1))ady",
        "re1ady",
    );
    term.settle();
    term.send("foo a\t");
    term.wait_for("alpha");
    term.send("\r");
    term.wait_for("got <alpha>");
}

/// `profile use` and `profile off` put every variable back; a profile with
/// `dirs` turns on inside them and off outside; `git commit` asks when its
/// email is not the one expected there (git is a fake here).
#[test]
fn profiles_follow_folders_and_check_the_commit_email() {
    let name = "profiles";
    let xdg = Term::home_for(name).join("xdg");
    std::fs::create_dir_all(xdg.join("hzksh")).unwrap();
    std::fs::write(
        xdg.join("hzksh/config.toml"),
        "[update]\ncheck = false\n[prompt]\nadd_newline = false\ntransient = false\n\
         right = [\"profile\"]\n\
         [git]\nidentity = [{ dir = \"~/client/**\", email = \"me@client.example\" }]\n\
         [profiles.work]\ndirs = [\"~/work/**\"]\nAWS_PROFILE = \"work\"\n\
         GIT_AUTHOR_EMAIL = \"me@company.example\"\n\
         [profiles.oss]\nAWS_PROFILE = \"oss\"\n",
    )
    .unwrap();
    let mut term = Term::start_with(name, &[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]);
    term.wait_for("❯");
    term.settle();
    let bin = term.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("git"),
        "#!/bin/sh\nif [ \"$1 $2\" = \"var GIT_AUTHOR_IDENT\" ]; then\n\
         echo \"Me <${GIT_AUTHOR_EMAIL:-me@home.example}> 0 +0000\"; exit 0; fi\n\
         echo fake-git \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(
        bin.join("git"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    term.run(
        &format!(
            "export PATH={}:$PATH AWS_PROFILE=mine; mkdir -p ~/work/app ~/client; cd ~/work/app; echo ready$((1+1))",
            bin.display()
        ),
        "ready2",
    );
    term.run("echo a=$AWS_PROFILE", "a=work");
    term.run("git commit -m x", "fake-git commit -m x");
    term.run("cd ~/client", "❯");
    term.run("echo b=$AWS_PROFILE", "b=mine");
    term.send("git commit -m y\r");
    term.wait_for("expects me@client.example");
    term.send("n\r");
    term.run("echo c=$AWS_PROFILE", "c=mine");
    assert!(
        !term.seen.contains("fake-git commit -m y"),
        "{:?}",
        term.seen
    );
    term.run("profile use oss; profile", "* oss");
    term.run("echo d=$AWS_PROFILE", "d=oss");
    term.run("profile off; echo e=$AWS_PROFILE", "e=mine");
}

/// `present` hides the start of the path and the user, masks secrets in
/// `env` and `export -p`, and keeps its lines out of the history file;
/// `present off` brings it all back.
#[test]
fn present_mode_hides_paths_and_secrets_and_keeps_no_history() {
    let mut term = Term::start("present");
    term.run(
        "mkdir -p ~/acme/app; cd ~/acme/app; export DEMO_TOKEN=s3cr3tvalue; echo ready$((1+1))",
        "ready2",
    );
    term.run("hzksh present", "presentation mode on");
    term.run("echo one$((1+1))", "one2");
    term.wait_for("present");
    term.wait_for("…/app");
    term.run("env | grep DEMO_ | cat", "DEMO_TOKEN=••••••");
    term.run(
        "env | grep -q s3cr3t || export -p | grep DEMO_ | grep -q s3cr3t || echo masked$((1+1))",
        "masked2",
    );
    term.run("echo hiddenline$((40+2))", "hiddenline42");
    term.run("present off", "presentation mode off");
    term.run("echo shown$((1+1))", "shown2");
    term.run("env | grep DEMO_ | cat", "DEMO_TOKEN=s3cr3tvalue");
    let data = term.home.join(".local/share/hzksh");
    let kept: String = ["history.db", "history.db-wal"]
        .iter()
        .filter_map(|file| std::fs::read(data.join(file)).ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect();
    assert!(
        kept.contains("echo shown"),
        "the history is written after off"
    );
    assert!(
        !kept.contains("hiddenline"),
        "a line run while presenting was kept"
    );
}

/// `timer` rings, says so and notifies the desktop when it ends (through a
/// fake notify-send); `timer list` and `timer cancel` manage the rest.
#[test]
fn timers_ring_and_notify_and_can_be_cancelled() {
    let name = "timer";
    let bin = Term::home_for(name).join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let sent = Term::home_for(name).join("notified");
    std::fs::write(
        bin.join("notify-send"),
        format!("#!/bin/sh\necho \"$@\" >> {}\n", sent.display()),
    )
    .unwrap();
    std::fs::set_permissions(
        bin.join("notify-send"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let mut term = Term::start_with(name, &[("PATH", path.as_str())]);
    term.wait_for("❯");
    term.settle();
    term.run("timer 1s tea is ready", "timer 1 ends at");
    term.run(
        "timer 10m long one; timer 20m longer; timer list",
        "timer: longer",
    );
    term.wait_for("timer: tea is ready");
    term.run("timer cancel; timer list; echo listed$((1+1))", "listed2");
    term.run("echo n=$(timer list | grep -c long)", "n=1");
    term.run("timer cancel 9", "no timer 9");
    let notified = std::fs::read_to_string(&sent).unwrap_or_default();
    assert!(notified.contains("tea is ready"), "{notified:?}");
    // The 10-minute timer still waits; nothing of the session outlives it.
    let session = term.child.id();
    assert!(session_members(session).len() > 1);
    drop(term);
    assert_eq!(session_members(session), Vec::<i32>::new());
}

/// `pomodoro` changes phase in the background, rings and notifies the
/// desktop (a fake notify-send) at each change, keeps the finished focus
/// for `pomodoro stats`, and `pomodoro stop` leaves no process behind.
#[test]
fn a_pomodoro_takes_turns_and_stops_without_leftovers() {
    let name = "pomodoro";
    let bin = Term::home_for(name).join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let sent = Term::home_for(name).join("notified");
    std::fs::write(
        bin.join("notify-send"),
        format!("#!/bin/sh\necho \"$@\" >> {}\n", sent.display()),
    )
    .unwrap();
    std::fs::set_permissions(
        bin.join("notify-send"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let mut term = Term::start_with(name, &[("PATH", path.as_str())]);
    term.wait_for("❯");
    term.settle();
    term.run("pomodoro 1s/2s", "after every 4");
    term.run("pomodoro 1s/2s", "already running");
    term.wait_for("pomodoro: break for 2s");
    term.wait_for("pomodoro: focus 2 of 4 for 1s");
    term.run(
        "later list | grep -c pomodoro; echo listed$((1+1))",
        "listed2",
    );
    term.run("pomodoro stats", "this week");
    term.run("echo n=$(pomodoro stats | grep -c ' 0 cycles')", "n=0");
    term.run("pomodoro stop; echo stopped$((1+1))", "stopped2");
    term.run("pomodoro stop", "none is running");
    let notified = std::fs::read_to_string(&sent).unwrap_or_default();
    assert!(notified.contains("break for 2s"), "{notified:?}");
    // Only the shell is left in its session once the pomodoro stopped.
    let session = term.child.id();
    let shell = i32::try_from(session).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while session_members(session) != vec![shell] && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(session_members(session), vec![shell]);
    drop(term);
    assert_eq!(session_members(session), Vec::<i32>::new());
}

/// `notifs` lists the notices kept and Enter runs again the command that
/// made the one chosen.
#[test]
fn notifs_runs_again_the_command_of_a_notice() {
    let name = "notifs";
    let state = Term::home_for(name).join(".local/state/hzksh");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("notifs"),
        "1700000000\twaitfor\t0\techo again$((1+1))\tport 5432: ready after 40s\n",
    )
    .unwrap();
    let mut term = Term::start(name);
    term.send("notifs\r");
    term.wait_for("waitfor     0  port 5432");
    term.send("\r");
    term.wait_for("again2");
}

/// `stopwatch` notes a lap on Space and stops on Enter.
#[test]
fn the_stopwatch_notes_laps_until_enter() {
    let mut term = Term::start("stopwatch");
    term.send("stopwatch\r");
    term.wait_for("Enter: stop");
    term.read(Duration::from_millis(300));
    term.send(" ");
    term.wait_for("lap 1");
    term.send("\r");
    term.wait_for("total");
    term.run("echo after$((1+1))", "after2");
}

/// `http` with a secret header runs, and its line stays out of history.
#[test]
fn http_shows_the_answer_and_keeps_secret_headers_out_of_history() {
    use std::os::unix::fs::PermissionsExt;
    let home = Term::home_for("http");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let curl = bin.join("curl");
    std::fs::write(
        &curl,
        "#!/bin/sh\n/bin/cat >\"$HOME/curl-in\"\n\
         printf 'HTTP/1.1 200 OK\\r\\nContent-Type: application/json\\r\\nX-Served: fake\\r\\n\\r\\n{\"ok\":true}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let mut term = Term::start_with("http", &[("PATH", &path)]);
    term.wait_for("❯");
    term.settle();
    term.send("http :3000/x X-Api-Key:sekrit123\r");
    let shown = term.wait_for("X-Served");
    assert!(shown.contains("HTTP/1.1 200 OK"), "{shown:?}");
    term.wait_for("true");
    term.settle();
    term.send("echo shown$((2+2))\r");
    term.wait_for("shown4");
    term.settle();
    term.send("history; echo end$((3+3))\r");
    let listed = term.wait_for("end6");
    assert!(listed.contains("echo shown"), "{listed:?}");
    assert!(!listed.contains("sekrit123"), "{listed:?}");
    let sent = std::fs::read_to_string(home.join("curl-in")).unwrap();
    assert!(
        sent.contains("url = \"http://localhost:3000/x\"\n")
            && sent.contains("header = \"X-Api-Key: sekrit123\"\n"),
        "{sent}"
    );
}

/// `sql FILE` without a query opens a prompt where Tab knows the tables
/// and columns.
#[test]
fn sql_prompt_completes_tables_and_columns() {
    let mut term = Term::start("sqlprompt");
    std::fs::write(
        term.home.join("fruits.csv"),
        "name,price\napple,1000\npear,234\n",
    )
    .unwrap();
    term.send("cd ~ && sql fruits.csv\r");
    term.wait_for(".quit");
    // One match: Tab completes it in place.
    term.send("select sum(pri\t");
    term.settle();
    term.send("\x08) as total from fru\t");
    term.settle();
    term.send("\r");
    term.wait_for("1234");
    term.send(".quit\r");
    term.settle();
    term.send("echo back$((1+1))\r");
    term.wait_for("back2");
}

/// `cheat` puts the example picked in the next line, to edit.
#[test]
fn cheat_puts_the_picked_example_in_the_next_line() {
    let mut term = Term::start("cheat");
    term.send("cheat tar\r");
    term.wait_for("make a .tar.gz of a folder");
    term.send("tf archive\r");
    term.settle();
    // Not run: it waits in the line. Home, then a prefix that shows it.
    term.send("\x01echo $((6*7))\r");
    term.wait_for("42tar -tf archive.tar");
}

/// A line proposed through `hzksh mcp` waits at the next prompt.
#[test]
fn a_line_proposed_by_an_ai_tool_waits_at_the_next_prompt() {
    let name = "mcp-proposal";
    let xdg = Term::home_for(name).join("xdg");
    std::fs::create_dir_all(xdg.join("hzksh")).unwrap();
    std::fs::write(
        xdg.join("hzksh/config.toml"),
        "[update]\ncheck = false\n[prompt]\nadd_newline = false\ntransient = false\n\
         [ai]\nmcp = true\n",
    )
    .unwrap();
    let mut term = Term::start_with(name, &[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]);
    term.wait_for("❯");
    term.settle();
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"propose_command","arguments":{"command":"echo $((6007*7))"}}}"#;
    let mut server = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .arg("mcp")
        .env_clear()
        .env("HOME", &term.home)
        .env("XDG_CONFIG_HOME", &xdg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(server.stdin.take().unwrap(), "{request}").unwrap();
    let answer = server.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&answer.stdout);
    assert!(said.contains(r#""isError":false"#), "{said} {answer:?}");
    term.send("\r");
    term.wait_for("an AI tool proposed this line");
    term.settle();
    // It waits for Enter. The prompt shows the folder, whose name may hold
    // short numbers: the result is one no folder name is likely to hold.
    assert!(!term.seen.contains("42049"), "{}", term.seen);
    term.send("\r");
    term.wait_for("42049");
}

/// `ai fix` sends the failed command and its kept output to the tool and
/// puts the correction in the next line; Alt+I turns the words typed into a
/// command. Nothing suggested runs without Enter. A fake `claude` stands in.
#[test]
fn ai_suggests_commands_that_wait_in_the_line() {
    let name = "ai";
    let home = Term::home_for(name);
    let xdg = home.join("xdg");
    std::fs::create_dir_all(xdg.join("hzksh")).unwrap();
    std::fs::write(
        xdg.join("hzksh/config.toml"),
        "[update]\ncheck = false\n[prompt]\nadd_newline = false\ntransient = false\n\
         [terminal]\nkeep_output = true\n",
    )
    .unwrap();
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("claude"),
        "#!/bin/sh\ncat >> \"$HOME/asked\"\nprintf 'Because.\\n```sh\\necho fixed-$((3*3))\\n```\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(
        bin.join("claude"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let mut term = Term::start_with(name, &[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]);
    term.wait_for("❯");
    term.settle();
    term.run(
        &format!(
            "export PATH={}:/usr/bin:/bin; echo ready$((1+1))",
            bin.display()
        ),
        "ready2",
    );
    term.run("sh -c 'echo boom$((2+2)); exit 3'", "boom4");
    term.settle();
    term.run("ai fix", "Because.");
    term.settle();
    let asked = std::fs::read_to_string(term.home.join("asked")).unwrap();
    assert!(asked.contains("Its exit status: 3"), "{asked}");
    assert!(asked.contains("What it wrote:\nboom4"), "{asked}");
    term.send("\r");
    term.wait_for("fixed-9");
    term.settle();
    term.send("say nine");
    term.settle();
    term.send("\x1bi");
    term.wait_for("echo");
    term.settle();
    term.seen.clear();
    term.send("\r");
    term.wait_for("fixed-9");
}

#[test]
fn an_arithmetic_error_keeps_an_interactive_shell() {
    let mut term = Term::start("arith");
    for line in [
        "echo $((1/0))\r",
        "x=$((1 +))\r",
        "declare -i n; n=1/0\r",
        "echo still$((40+2))\r",
    ] {
        term.send(line);
        term.settle();
    }
    term.wait_for("still42");
}
