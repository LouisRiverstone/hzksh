//! Which tool answers, how it is called, and waiting for it: with a time
//! limit, and Ctrl+C stopping it and everything it started.

use std::io::{Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use hzksh_api::ui::tr;
use hzksh_api::{Shell, find_program, process};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

/// What `[ai] harness` accepts.
pub const HARNESSES: &[&str] = &["auto", "claude", "codex", "opencode", "kiro"];

/// Where the prompt goes in the arguments.
const PROMPT: &str = "{prompt}";

/// `(harness, program, arguments)` in the order `auto` tries them. Each is
/// the tool's non-interactive mode, without tools that write or run; without
/// `{prompt}` the prompt goes to its input.
const KNOWN: [(&str, &str, &[&str]); 4] = [
    (
        "claude",
        "claude",
        &[
            "-p",
            "--safe-mode",
            "--no-session-persistence",
            "--tools",
            "",
        ],
    ),
    (
        "codex",
        "codex",
        &[
            "exec",
            "--sandbox",
            "read-only",
            "--skip-git-repo-check",
            "--ephemeral",
            "--color",
            "never",
            "-",
        ],
    ),
    ("opencode", "opencode", &["run", "--agent", "plan", PROMPT]),
    ("kiro", "kiro-cli", &["chat", "--no-interactive", PROMPT]),
];

/// Why nothing was answered, and the status `ai` ends with.
#[derive(Debug)]
pub struct Failure {
    pub status: i32,
    pub message: String,
}

impl Failure {
    fn new(status: i32, message: String) -> Self {
        Self { status, message }
    }

    pub fn io(error: std::io::Error) -> Self {
        Self::new(1, error.to_string())
    }

    pub fn no_command() -> Self {
        Self::new(1, tr("the answer holds no command"))
    }
}

/// A tool to call.
#[derive(Debug, PartialEq, Eq)]
pub struct Tool {
    pub program: String,
    pub args: Vec<String>,
}

impl Tool {
    /// `[ai] command` when set, else the harness named, else (`auto`) the
    /// first one installed.
    pub fn find(harness: &str, command: &str, shell: &dyn Shell) -> Result<Tool, Failure> {
        if !command.trim().is_empty() {
            let mut words = split(command).into_iter();
            let program = words.next().unwrap_or_default();
            return Ok(Tool {
                program,
                args: words.collect(),
            });
        }
        let path = shell.var("PATH").unwrap_or_default();
        let found = KNOWN.iter().find(|(name, program, _)| match harness {
            "auto" => find_program(&path, program).is_some(),
            _ => *name == harness,
        });
        let Some((_, program, args)) = found else {
            let message = match harness {
                "auto" => tr(
                    "no AI tool found: install claude, codex, opencode or kiro-cli, or set [ai] command",
                ),
                _ => format!(
                    "{} {harness}",
                    tr("[ai] harness is auto, claude, codex, opencode or kiro, not")
                ),
            };
            return Err(Failure::new(127, message));
        };
        Ok(Tool {
            program: (*program).to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        })
    }

    pub fn name(&self) -> &str {
        self.program.rsplit('/').next().unwrap_or(&self.program)
    }

    /// Runs the tool with `prompt` and gives what it printed.
    pub fn ask(
        &self,
        prompt: &str,
        limit: Duration,
        shell: &mut dyn Shell,
    ) -> Result<String, Failure> {
        let mut command = process(shell, &self.program).ok_or_else(|| {
            let message = format!("{}: {}", self.program, tr("not installed"));
            Failure::new(127, message)
        })?;
        let in_arguments = self.args.iter().any(|arg| arg.contains(PROMPT));
        command
            .args(self.args.iter().map(|arg| arg.replace(PROMPT, prompt)))
            .stdin(match in_arguments {
                true => Stdio::null(),
                false => Stdio::piped(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Out of the terminal's group: Ctrl+C reaches the shell, which
            // then ends the whole group.
            .process_group(0);
        let input = prompt.to_owned();
        let mut answer = Err(Failure::new(130, tr("stopped")));
        shell.interruptible(&mut |interrupted| {
            answer = wait(&mut command, &input, limit, interrupted);
        });
        answer
    }
}

fn wait(
    command: &mut std::process::Command,
    prompt: &str,
    limit: Duration,
    interrupted: &dyn Fn() -> bool,
) -> Result<String, Failure> {
    let mut child = command.spawn().map_err(Failure::io)?;
    let group = Pid::from_raw(i32::try_from(child.id()).unwrap_or(i32::MAX));
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = prompt.to_owned();
        std::thread::spawn(move || {
            let _ = stdin.write_all(prompt.as_bytes());
        });
    }
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let deadline = Instant::now() + limit;
    let stop = |child: &mut std::process::Child| {
        let _ = killpg(group, Signal::SIGKILL);
        let _ = child.wait();
    };
    let status = loop {
        if interrupted() {
            stop(&mut child);
            return Err(Failure::new(130, tr("stopped")));
        }
        if let Some(status) = child.try_wait().map_err(Failure::io)? {
            break status;
        }
        if Instant::now() >= deadline {
            stop(&mut child);
            let message = tr("no answer within [ai] timeout; the tool was stopped");
            return Err(Failure::new(124, message));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // Something the tool left behind may still hold a pipe.
    let read = |pipe: Option<mpsc::Receiver<Vec<u8>>>| {
        let pipe = pipe?;
        let bytes = pipe.recv_timeout(Duration::from_millis(500)).or_else(|_| {
            let _ = killpg(group, Signal::SIGKILL);
            pipe.recv_timeout(Duration::from_millis(100))
        });
        Some(String::from_utf8_lossy(&bytes.ok()?).into_owned())
    };
    let output = read(stdout).unwrap_or_default();
    let errors = read(stderr).unwrap_or_default();
    if status.signal() == Some(Signal::SIGINT as i32) {
        return Err(Failure::new(130, tr("stopped")));
    }
    if status.success() && !output.trim().is_empty() {
        return Ok(output);
    }
    let said = crate::reply::clean(match errors.trim().is_empty() {
        true => &output,
        false => &errors,
    });
    let mut lines: Vec<&str> = said.lines().rev().take(5).collect();
    lines.reverse();
    let message = format!("{}\n{}", tr("the AI tool gave no answer"), lines.join("\n"));
    Err(Failure::new(1, message.trim_end().to_owned()))
}

fn drain(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    receiver
}

/// The words of `[ai] command`: split at spaces, quotes keeping theirs.
pub fn split(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    for c in command.chars() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}
