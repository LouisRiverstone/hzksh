//! `ai` asks an AI command line tool that is already installed (Claude
//! Code, Codex, opencode, Kiro, or any other through `[ai] command`), in
//! its non-interactive, read-only mode. hzksh holds no API key.
//!
//! - `ai "question"` answers in the terminal.
//! - `ai cmd "description"` and Alt+I turn words into a command, put in the
//!   next line: it only runs when Enter is pressed.
//! - `ai fix` explains the last command that failed and puts a correction in
//!   the next line.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod prompt;
mod reply;
mod run;
#[cfg(test)]
mod tests;

use std::io::{IsTerminal, Write};
use std::time::Duration;

use hzksh_api::ui::tr;
use hzksh_api::{
    Command, Io, Key, KeyAction, KeyOutcome, LineBuffer, Plugin, PluginConfig, PluginError,
    Registry, Shell,
};

pub use run::HARNESSES;
use run::{Failure, Tool};

/// How long the tool may take, in seconds, without `[ai] timeout`.
const TIMEOUT: i64 = 120;

const USAGE: &str = "usage: ai QUESTION | ai cmd DESCRIPTION | ai fix";

/// The `[ai]` section of config.toml.
#[derive(Debug, Clone)]
struct Settings {
    harness: String,
    command: String,
    timeout: Duration,
}

impl Settings {
    fn from_config(config: &PluginConfig) -> Self {
        let seconds = u64::try_from(config.int("timeout", TIMEOUT)).unwrap_or(0);
        Self {
            harness: config.str("harness", "auto").to_owned(),
            command: config.str("command", "").to_owned(),
            timeout: Duration::from_secs(seconds.max(1)),
        }
    }

    /// Sends `text` to the tool and gives its answer, without terminal
    /// escapes. The note on stderr says which tool is being waited for.
    fn ask(
        &self,
        text: &str,
        shell: &mut dyn Shell,
        stderr: &mut dyn Write,
    ) -> Result<String, Failure> {
        let tool = Tool::find(&self.harness, &self.command, shell)?;
        if std::io::stderr().is_terminal() {
            let note = tr("asking the AI tool (Ctrl+C stops it):");
            let _ = writeln!(stderr, "{note} {}", tool.name());
        }
        let answer = tool.ask(text, self.timeout, shell)?;
        Ok(reply::clean(&answer))
    }
}

/// The plugin's `ai` command.
struct Ai(Settings);

impl Command for Ai {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let words = args.get(1..).unwrap_or_default();
        let asked = match words.first().map(String::as_str) {
            None => return usage(io, 2),
            Some("-h" | "--help") => return usage(io, 0),
            Some("fix") if words.len() == 1 => self.fix(io, shell),
            Some("cmd") if words.len() > 1 => self.command(&words[1..].join(" "), io, shell),
            Some("cmd") => return usage(io, 2),
            Some("--") => self.question(&words[1..].join(" "), io, shell),
            Some(first) if first.starts_with('-') => return usage(io, 2),
            Some(_) => self.question(&words.join(" "), io, shell),
        };
        match asked {
            Ok(status) => Ok(status),
            Err(failure) => {
                writeln!(io.stderr, "ai: {}", failure.message).map_err(io_error)?;
                Ok(failure.status)
            }
        }
    }
}

impl Ai {
    fn question(
        &self,
        question: &str,
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, Failure> {
        let text = prompt::question(question, shell);
        let answer = self.0.ask(&text, shell, io.stderr)?;
        writeln!(io.stdout, "{answer}").map_err(Failure::io)?;
        Ok(0)
    }

    fn command(
        &self,
        description: &str,
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, Failure> {
        let text = prompt::command(description, shell);
        let answer = self.0.ask(&text, shell, io.stderr)?;
        let line = reply::command(&answer).ok_or_else(Failure::no_command)?;
        put(&line, io, shell)
    }

    fn fix(&self, io: &mut Io<'_>, shell: &mut dyn Shell) -> Result<i32, Failure> {
        let Some(text) = prompt::fix(shell) else {
            let message = tr("no command of this session has failed");
            return Err(Failure { status: 1, message });
        };
        let answer = self.0.ask(&text, shell, io.stderr)?;
        let (explanation, line) = reply::fix(&answer);
        if !explanation.is_empty() {
            writeln!(io.stdout, "{explanation}").map_err(Failure::io)?;
        }
        put(&line.ok_or_else(Failure::no_command)?, io, shell)
    }
}

/// At a terminal the command goes to the next line; piped, or in a script,
/// it is printed. Never run.
fn put(line: &str, io: &mut Io<'_>, shell: &mut dyn Shell) -> Result<i32, Failure> {
    let terminal = io.color || (shell.var("NO_COLOR").is_some() && std::io::stdout().is_terminal());
    if terminal && shell.set_next_line(line) {
        return Ok(0);
    }
    writeln!(io.stdout, "{line}").map_err(Failure::io)?;
    Ok(0)
}

fn usage(io: &mut Io<'_>, status: i32) -> Result<i32, PluginError> {
    let out: &mut dyn Write = match status {
        0 => io.stdout,
        _ => io.stderr,
    };
    writeln!(out, "{}", tr(USAGE)).map_err(io_error)?;
    Ok(status)
}

fn io_error(error: std::io::Error) -> PluginError {
    PluginError::new("AI_IO", error.to_string())
}

/// Alt+I: the words in the line become the command for them.
struct Suggest(Settings);

impl KeyAction for Suggest {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
        if buffer.text.trim().is_empty() {
            return Ok(KeyOutcome::Redraw);
        }
        let text = prompt::command(buffer.text.trim(), shell);
        println!();
        let answer = self.0.ask(&text, shell, &mut std::io::stderr());
        match answer.and_then(|a| reply::command(&a).ok_or_else(Failure::no_command)) {
            Ok(line) => {
                buffer.cursor = line.len();
                buffer.text = line;
            }
            Err(failure) => eprintln!("ai: {}", failure.message),
        }
        Ok(KeyOutcome::Redraw)
    }
}

/// The `ai` plugin.
pub struct AiHarness;

impl Plugin for AiHarness {
    fn name(&self) -> &'static str {
        "ai"
    }

    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let settings = Settings::from_config(config);
        registry.command("ai", Ai(settings.clone()));
        registry.bind(
            "alt-i".parse::<Key>().map_err(key_error)?,
            Suggest(settings),
        );
        Ok(())
    }
}

fn key_error(error: hzksh_api::KeyParseError) -> PluginError {
    PluginError::new("AI_KEY", error.to_string())
}
