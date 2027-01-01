//! `gbisect GOOD BAD -- COMMAND`: finds the commit that broke something.
//! It does what `git bisect run` does, a step at a time: COMMAND runs on
//! each commit git checks out (status 0: good, 125: skip, anything else:
//! bad), with the steps left shown. It ends on the first bad commit with
//! its diff. Without `-- COMMAND` it asks at each step whether the commit
//! is good. Whatever happens (Ctrl+C included) it ends with `git bisect
//! reset`, back on the branch it started from.

use std::path::{Path, PathBuf};

use hzksh_api::{Command, Io, PluginError, Shell};

use crate::quote;
use crate::staging::io_error;

/// What a commit was found to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Good,
    Bad,
    Skip,
    /// Ctrl+C, or a command killed by a signal: stop.
    Stop,
}

/// The verdict of `git bisect run` for a command's exit status.
pub fn verdict(status: i32) -> Verdict {
    match status {
        0 => Verdict::Good,
        125 => Verdict::Skip,
        128.. => Verdict::Stop,
        _ => Verdict::Bad,
    }
}

/// Where a bisection stands after git answers a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// A commit to test, checked out, with about how many steps are left.
    Testing {
        commit: String,
        steps: Option<usize>,
    },
    /// The first bad commit.
    Found(String),
    /// Only skipped commits are left: the first bad one is one of them.
    OnlySkipped,
}

/// What `git bisect start/good/bad/skip` printed, read.
pub fn state(output: &str) -> Option<State> {
    if output.contains("only 'skip'ped commits left") {
        return Some(State::OnlySkipped);
    }
    // Newer git quotes the term: `<hash> is the first 'bad' commit`.
    if let Some(line) = output.lines().find(|line| {
        line.ends_with(" is the first bad commit") || line.ends_with(" is the first 'bad' commit")
    }) {
        let hash = line.split(' ').next().unwrap_or_default();
        return Some(State::Found(hash.to_owned()));
    }
    let mut lines = output.lines();
    let bisecting = lines.find(|line| line.starts_with("Bisecting: "))?;
    // `Bisecting: 3 revisions left to test after this (roughly 2 steps)`
    let steps = bisecting
        .split("(roughly ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|count| count.parse().ok());
    // `[full hash] subject` on the next line.
    let commit = lines
        .next()
        .map(|line| line.trim_start_matches('['))
        .and_then(|line| line.split_once(']'))
        .map(|(hash, subject)| format!("{} {}", hash.get(..7).unwrap_or(hash), subject.trim()))
        .unwrap_or_default();
    Some(State::Testing { commit, steps })
}

/// How the bisection ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Found(String),
    OnlySkipped,
    Stopped,
    /// git refused a step; its message.
    Failed(String),
}

/// `git args` in `top`: its output and error together, and whether it worked.
fn git(top: &Path, args: &[&str]) -> (bool, String) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(top)
        .stdin(std::process::Stdio::null())
        .output();
    let Ok(output) = output else {
        return (false, String::new());
    };
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.success(), text)
}

/// Runs `git bisect reset` when dropped: on success, on a failure, on
/// Ctrl+C, on an error returned early.
struct Reset {
    top: PathBuf,
}

impl Drop for Reset {
    fn drop(&mut self) {
        let _ = git(&self.top, &["bisect", "reset"]);
    }
}

/// Bisects between `good` and `bad`, asking `test` about each commit
/// (`steps` left, `commit` as `abc1234 subject`). Always resets.
pub fn bisect(
    top: &Path,
    good: &str,
    bad: &str,
    test: &mut dyn FnMut(&str, Option<usize>) -> Verdict,
) -> Outcome {
    let _reset = Reset {
        top: top.to_owned(),
    };
    let (ok, mut output) = git(top, &["bisect", "start", bad, good, "--"]);
    if !ok {
        return Outcome::Failed(output);
    }
    loop {
        let Some(found) = state(&output) else {
            return Outcome::Failed(output);
        };
        let (commit, steps) = match found {
            State::Found(hash) => return Outcome::Found(hash),
            State::OnlySkipped => return Outcome::OnlySkipped,
            State::Testing { commit, steps } => (commit, steps),
        };
        let word = match test(&commit, steps) {
            Verdict::Stop => return Outcome::Stopped,
            Verdict::Good => "good",
            Verdict::Bad => "bad",
            Verdict::Skip => "skip",
        };
        let (ok, next) = git(top, &["bisect", word]);
        if !ok {
            return Outcome::Failed(next);
        }
        output = next;
    }
}

fn say(io: &mut Io<'_>, text: &str) -> Result<(), PluginError> {
    writeln!(io.stdout, "{}", hzksh_api::ui::tr(text)).map_err(io_error)
}

fn complain(io: &mut Io<'_>, text: &str, status: i32) -> Result<i32, PluginError> {
    writeln!(io.stderr, "{}", hzksh_api::ui::tr(text)).map_err(io_error)?;
    Ok(status)
}

/// `steps left: about 3 · abc1234 subject`.
fn progress(steps: Option<usize>, commit: &str) -> String {
    match steps {
        Some(steps) => format!("gbisect: about {steps} steps left · {commit}"),
        None => format!("gbisect: {commit}"),
    }
}

pub struct Bisect;

impl Command for Bisect {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let (revs, command) = match args.iter().position(|arg| arg == "--") {
            Some(at) => (&args[1..at], Some(&args[at + 1..])),
            None => (&args[1..], None),
        };
        if revs.len() != 2 || command.is_some_and(<[String]>::is_empty) {
            return complain(io, "usage: gbisect GOOD BAD [-- COMMAND...]", 2);
        }
        let (good, bad) = (&revs[0], &revs[1]);
        let cwd = shell.cwd().to_owned();
        let (ok, top) = git(&cwd, &["rev-parse", "--show-toplevel"]);
        if !ok {
            return complain(io, "gbisect: not in a git repository", 1);
        }
        let top = PathBuf::from(top.trim_end_matches('\n'));
        let (_, git_dir) = git(&top, &["rev-parse", "--absolute-git-dir"]);
        if Path::new(git_dir.trim_end_matches('\n'))
            .join("BISECT_LOG")
            .exists()
        {
            return complain(
                io,
                "gbisect: a bisection is already under way; git bisect reset ends it",
                1,
            );
        }
        let (_, changed) = git(&top, &["status", "--porcelain", "--untracked-files=no"]);
        if !changed.trim().is_empty() {
            return complain(
                io,
                "gbisect: there are changes not committed; commit or stash them first",
                1,
            );
        }
        let (_, branch) = git(&top, &["rev-parse", "--abbrev-ref", "HEAD"]);
        let branch = branch.trim().to_owned();
        let line = command.map(|words| {
            words
                .iter()
                .map(|word| quote(word))
                .collect::<Vec<_>>()
                .join(" ")
        });
        let outcome = {
            let mut test = |commit: &str, steps: Option<usize>| -> Verdict {
                let text = hzksh_api::ui::tr(&progress(steps, commit));
                let _ = writeln!(io.stdout, "{text}");
                let _ = io.stdout.flush();
                match &line {
                    Some(line) => verdict(shell.run(line)),
                    None => {
                        let question = hzksh_api::ui::tr("is this commit good?");
                        match shell.run(&format!("confirm {}", quote(&question))) {
                            0 => Verdict::Good,
                            1 => Verdict::Bad,
                            _ => Verdict::Stop,
                        }
                    }
                }
            };
            bisect(&top, good, bad, &mut test)
        };
        let status = match outcome {
            Outcome::Found(hash) => {
                say(io, &format!("gbisect: the first bad commit is {hash}"))?;
                shell.run(&format!("git show --stat --patch {}", quote(&hash)));
                0
            }
            Outcome::OnlySkipped => {
                say(
                    io,
                    "gbisect: only skipped commits are left; the first bad one is among them",
                )?;
                1
            }
            Outcome::Stopped => {
                say(io, "gbisect: stopped")?;
                130
            }
            Outcome::Failed(message) => {
                io.stderr.write_all(message.as_bytes()).map_err(io_error)?;
                1
            }
        };
        say(io, &format!("gbisect: back on {branch}"))?;
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_statuses_are_read_as_git_bisect_run_reads_them() {
        assert_eq!(verdict(0), Verdict::Good);
        assert_eq!(verdict(1), Verdict::Bad);
        assert_eq!(verdict(127), Verdict::Bad);
        assert_eq!(verdict(125), Verdict::Skip);
        assert_eq!(verdict(130), Verdict::Stop);
    }

    #[test]
    fn git_answers_become_states() {
        let testing = "Bisecting: 3 revisions left to test after this (roughly 2 steps)\n[0123456789abcdef] feat: x\n";
        assert_eq!(
            state(testing),
            Some(State::Testing {
                commit: "0123456 feat: x".to_owned(),
                steps: Some(2)
            })
        );
        let found = "abcdef0123 is the first bad commit\ncommit abcdef0123\n";
        assert_eq!(state(found), Some(State::Found("abcdef0123".to_owned())));
        let quoted = "abcdef0123 is the first 'bad' commit\ncommit abcdef0123\n";
        assert_eq!(state(quoted), Some(State::Found("abcdef0123".to_owned())));
        let skipped = "There are only 'skip'ped commits left to test.\nThe first bad commit could be any of:\n";
        assert_eq!(state(skipped), Some(State::OnlySkipped));
        assert_eq!(state("fatal: bad revision"), None);
    }

    fn repo(name: &str) -> (hzksh_testdir::TempDir, impl Fn(&[&str]) -> String) {
        let top = hzksh_testdir::TempDir::new(format!("gbisect-{name}"));
        let dir = top.to_path_buf();
        let run = move |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        run(&["init", "-q", "-b", "main"]);
        // Ten commits; the seventh breaks `value`.
        for at in 1..=10 {
            let value = if at >= 7 { "broken" } else { "fine" };
            std::fs::write(top.join("value"), value).unwrap();
            std::fs::write(top.join("n"), at.to_string()).unwrap();
            run(&["add", "."]);
            run(&["commit", "-qm", &format!("commit {at}")]);
        }
        (top, run)
    }

    #[test]
    fn the_first_bad_commit_is_found_and_the_branch_is_back() {
        let (top, run) = repo("found");
        run(&["checkout", "-qb", "work"]);
        let first = run(&["rev-list", "--max-parents=0", "HEAD"]);
        let seventh = run(&["rev-list", "-n", "1", "--grep=commit 7$", "HEAD"]);
        let mut asked = 0;
        let mut test = |_: &str, _: Option<usize>| {
            asked += 1;
            match std::fs::read_to_string(top.join("value")).unwrap().as_str() {
                "fine" => Verdict::Good,
                _ => Verdict::Bad,
            }
        };
        let outcome = bisect(&top, &first, "HEAD", &mut test);
        assert_eq!(outcome, Outcome::Found(seventh));
        assert!((2..=4).contains(&asked), "{asked}");
        assert_eq!(run(&["rev-parse", "--abbrev-ref", "HEAD"]), "work");
        assert!(!top.join(".git/BISECT_LOG").exists());
    }

    #[test]
    fn stopping_halfway_goes_back_to_the_branch() {
        let (top, run) = repo("stop");
        let head = run(&["rev-parse", "HEAD"]);
        let first = run(&["rev-list", "--max-parents=0", "HEAD"]);
        let mut test = |_: &str, _: Option<usize>| Verdict::Stop;
        assert_eq!(bisect(&top, &first, "HEAD", &mut test), Outcome::Stopped);
        assert_eq!(run(&["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert_eq!(run(&["rev-parse", "HEAD"]), head);
        assert!(!top.join(".git/BISECT_LOG").exists());
        // A revision git does not know: it fails, and nothing is left behind.
        let mut never = |_: &str, _: Option<usize>| Verdict::Good;
        assert!(matches!(
            bisect(&top, "no-such-rev", "HEAD", &mut never),
            Outcome::Failed(_)
        ));
        assert_eq!(run(&["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    }
}
