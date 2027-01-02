//! `complete -F func`: Tab runs a shell function for its candidates. The
//! completer runs inside the line editor, so the shell is lent to it while
//! a line is read, and the function runs in a forked copy of the shell:
//! it cannot change the session or draw over the line, and it is killed
//! when it takes too long.

use std::cell::Cell;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{Signal, kill, killpg};
use nix::sys::wait::waitpid;
use nix::unistd::{ForkResult, Pid, setpgid};

use crate::exec::compound::call_function;
use crate::exec::jobs;
use crate::exec::redirect::Streams;
use crate::shell::Shell;

/// How long Tab waits for the function.
const DEADLINE: Duration = Duration::from_millis(300);
/// What is read of its answer; more candidates than anyone scrolls.
const MAX_REPLY: usize = 1 << 20;

thread_local! {
    static SHELL: Cell<*mut Shell> = const { Cell::new(null_mut()) };
}

/// Runs `read` (the editor reading a line) with `shell` at hand for
/// [`candidates`] on this thread.
pub fn lend<T>(shell: &mut Shell, read: impl FnOnce() -> T) -> T {
    struct Back(*mut Shell);
    impl Drop for Back {
        fn drop(&mut self) {
            SHELL.set(self.0);
        }
    }
    let _back = Back(SHELL.replace(shell));
    read()
}

/// What `function` puts in `COMPREPLY` for `words`, the command being typed
/// up to the word under the cursor. `None` when no shell is lent, the
/// function is not defined, or it could not be run in time.
pub fn candidates(function: &str, words: &[String], line: &str) -> Option<Vec<String>> {
    let lent = SHELL.replace(null_mut());
    // SAFETY: a pointer here comes from `lend`, which holds the only
    // reference to the shell while `read` runs and does not use it. It is
    // taken out for this call, so there is never a second reference.
    let found = unsafe { lent.as_mut() }.and_then(|shell| run(shell, function, words, line));
    SHELL.set(lent);
    found
}

fn run(shell: &mut Shell, function: &str, words: &[String], line: &str) -> Option<Vec<String>> {
    let body = shell.functions.get(function)?.clone();
    let (reader, writer) = std::io::pipe().ok()?;
    // SAFETY: the child only runs shell code and exits without returning
    // into the caller's frames.
    match unsafe { nix::unistd::fork() }.ok()? {
        ForkResult::Child => {
            drop(reader);
            // A panic must end here: unwinding into the editor would run
            // the shell's recovery, in a copy of it, on the user's terminal.
            let done = crate::crash::quietly(|| {
                catch_unwind(AssertUnwindSafe(|| {
                    if prepare(shell) {
                        reply(shell, function, &body, words, line, writer);
                    }
                }))
            });
            // SAFETY: ends the child at once: no destructor or exit handler
            // of the shell's runs on the state it inherited.
            unsafe { nix::libc::_exit(i32::from(done.is_err())) }
        }
        ForkResult::Parent { child } => {
            drop(writer);
            let _ = setpgid(child, child);
            let hang_up = jobs::also_hang_up(child);
            let found = read_reply(reader);
            // What it started goes with it; the child itself in case it
            // left its group.
            let _ = killpg(child, Signal::SIGKILL);
            let _ = kill(child, Signal::SIGKILL);
            drop(hang_up);
            let _ = waitpid(child, None);
            found
        }
    }
}

/// In the child: a process group of its own that everything it starts stays
/// in, and nothing it reads or prints touches the line being edited.
fn prepare(shell: &mut Shell) -> bool {
    shell.subshell += 1;
    let _ = setpgid(Pid::from_raw(0), Pid::from_raw(0));
    jobs::reset_signals();
    // A Ctrl+C of an earlier command is not for this one.
    jobs::clear_interrupt();
    shell.job_control = None;
    shell.keep_group = true;
    let Ok(null) = std::fs::File::options()
        .read(true)
        .write(true)
        .open("/dev/null")
    else {
        return false;
    };
    nix::unistd::dup2_stdin(&null).is_ok()
        && nix::unistd::dup2_stdout(&null).is_ok()
        && nix::unistd::dup2_stderr(&null).is_ok()
}

/// In the child: sets the `COMP_*` variables, calls the function and writes
/// `COMPREPLY`, each word ended by NUL and one more NUL after the last.
fn reply(
    shell: &mut Shell,
    function: &str,
    body: &crate::parse::ast::Command,
    words: &[String],
    line: &str,
    mut out: impl Write,
) {
    let current = words.len().saturating_sub(1);
    let word = |at: Option<usize>| at.and_then(|at| words.get(at)).cloned().unwrap_or_default();
    let list = words.iter().map(|word| (None, word.clone())).collect();
    shell.vars.set_list("COMP_WORDS", list, false);
    shell.vars.set("COMP_CWORD", &current.to_string());
    shell.vars.set("COMP_LINE", line);
    shell
        .vars
        .set("COMP_POINT", &line.chars().count().to_string());
    shell.vars.unset("COMPREPLY");
    let args = [
        function.to_owned(),
        word(Some(0)),
        word(Some(current)),
        word(current.checked_sub(1)),
    ];
    call_function(shell, body, &args, &Streams::inherit());
    let found = match shell.vars.array("COMPREPLY") {
        Some(array) => array.values(),
        None => shell
            .vars
            .get("COMPREPLY")
            .map(str::to_owned)
            .into_iter()
            .collect(),
    };
    let mut bytes = Vec::new();
    for word in found.iter().filter(|word| !word.is_empty()) {
        bytes.extend_from_slice(&crate::bytes::os(word).into_encoded_bytes());
        bytes.push(0);
    }
    bytes.push(0);
    let _ = out.write_all(&bytes);
}

/// The words the child wrote, waiting no longer than [`DEADLINE`].
fn read_reply(mut reader: std::io::PipeReader) -> Option<Vec<String>> {
    let until = Instant::now() + DEADLINE;
    let mut bytes = Vec::new();
    // Not until end of file: a job the function left behind holds the pipe.
    while !(bytes == [0] || bytes.ends_with(&[0, 0])) {
        if bytes.len() >= MAX_REPLY {
            // Only whole words.
            let end = bytes.iter().rposition(|byte| *byte == 0).unwrap_or(0);
            bytes.truncate(end);
            break;
        }
        let left = until.checked_duration_since(Instant::now())?;
        let mut ready = [PollFd::new(reader.as_fd(), PollFlags::POLLIN)];
        match poll(&mut ready, PollTimeout::try_from(left).ok()?) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return None,
        }
        let mut chunk = [0; 4096];
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
        }
    }
    Some(
        bytes
            .split(|byte| *byte == 0)
            .filter(|word| !word.is_empty())
            .map(|word| crate::bytes::decode_vec(word.to_vec()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_function_fills_the_candidates_without_touching_the_shell() {
        let mut shell = Shell::new(crate::shell::Vars::from_env(), std::env::temp_dir());
        crate::builtins::install(&mut shell);
        crate::exec::run_line(
            &mut shell,
            r#"_foo(){ changed=1; echo noise; COMPREPLY=("$1 $2 $3" "$COMP_CWORD ${COMP_WORDS[1]} $COMP_POINT:$COMP_LINE"); }
               _slow(){ while :; do :; done; }
               _none(){ :; }"#,
        );
        let words = ["foo", "a"].map(str::to_owned);
        assert_eq!(candidates("_foo", &words, "foo a"), None, "no shell lent");
        lend(&mut shell, || {
            assert_eq!(
                candidates("_foo", &words, "foo a").unwrap(),
                ["foo a foo", "1 a 5:foo a"]
            );
            assert_eq!(candidates("_none", &words, "foo a"), Some(Vec::new()));
            assert_eq!(candidates("_gone", &words, "foo a"), None);
            let start = Instant::now();
            assert_eq!(candidates("_slow", &words, "foo a"), None);
            assert!(start.elapsed() < Duration::from_secs(3));
        });
        assert_eq!(shell.vars.get("changed"), None);
    }

    fn shell() -> Shell {
        let mut shell = Shell::new(crate::shell::Vars::from_env(), std::env::temp_dir());
        crate::builtins::install(&mut shell);
        shell
    }

    /// Whether a process is running `sleep <time>`.
    fn sleeping(time: &str) -> bool {
        let wanted = format!("sleep\0{time}\0");
        std::fs::read_dir("/proc").unwrap().flatten().any(|entry| {
            std::fs::read(entry.path().join("cmdline"))
                .is_ok_and(|line| line.ends_with(wanted.as_bytes()))
        })
    }

    #[test]
    fn nothing_a_function_started_outlives_tab() {
        let mut shell = shell();
        let words = ["foo", ""].map(str::to_owned);
        for (kind, body) in [
            ("subshell", "(sleep TIME)"),
            ("job", "sleep TIME & wait"),
            ("pipeline", "sleep TIME | cat"),
            ("left behind", "sleep TIME & COMPREPLY=(x)"),
        ] {
            let time = format!("31.{}{}", std::process::id(), kind.len());
            let body = body.replace("TIME", &time);
            crate::exec::run_line(&mut shell, &format!("_f(){{ {body}; }}"));
            lend(&mut shell, || candidates("_f", &words, "foo "));
            let until = Instant::now() + Duration::from_secs(2);
            while sleeping(&time) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!sleeping(&time), "{kind}: still running");
        }
    }

    #[test]
    fn a_panic_ends_in_the_child_and_a_huge_reply_is_cut() {
        let mut shell = shell();
        shell
            .builtins
            .insert("boom", |_, _, _| panic!("boom in a completion"));
        crate::exec::run_line(
            &mut shell,
            // One printf makes the 1.1 MB word at once: building it in a loop
            // took longer than the deadline on a slow machine.
            "_p(){ boom; COMPREPLY=(x); }; \
             _big(){ local x; printf -v x '%01100000d' 0; COMPREPLY=(a $x b); }",
        );
        let words = ["foo", ""].map(str::to_owned);
        lend(&mut shell, || {
            assert_eq!(candidates("_p", &words, "foo "), None);
            assert_eq!(
                candidates("_big", &words, "foo "),
                Some(vec!["a".to_owned()])
            );
            // Lending again gives the outer shell back.
            let mut other = self::shell();
            lend(&mut other, || {});
            assert_eq!(candidates("_p", &words, "foo "), None);
            assert!(!SHELL.get().is_null());
        });
        assert!(SHELL.get().is_null());
    }
}
