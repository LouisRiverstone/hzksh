//! What is sent: the folder, the system, that the shell is hzksh, the last
//! command and its status, and the request. Never environment variables;
//! text the shell takes for a secret is masked.

use hzksh_api::ui::tr;
use hzksh_api::{HistoryEntry, Shell};

/// How much of a failed command's output is sent: its end.
const OUTPUT_BYTES: usize = 8 * 1024;
const MASKED: &str = "[masked]";

const ONLY_COMMAND: &str = "Reply with only the command, on one line, with no explanation and no \
     code fences. Do not run anything.";

/// `text` with every line that looks like a secret replaced.
pub fn masked(text: &str, shell: &dyn Shell) -> String {
    let lines = text
        .lines()
        .map(|line| match shell.looks_secret(line) {
            true => MASKED,
            false => line,
        })
        .collect::<Vec<_>>()
        .join("\n");
    match shell.looks_secret(&lines) {
        true => MASKED.to_owned(),
        false => lines,
    }
}

fn system() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))
        .map(|name| name.trim_matches('"'))
        .unwrap_or(std::env::consts::OS);
    format!("{name} ({})", std::env::consts::ARCH)
}

/// The commands of this session, newest first, without the `ai` lines and
/// the one running now (it has no status yet).
fn commands(shell: &dyn Shell) -> impl Iterator<Item = HistoryEntry> {
    let session = shell.session();
    shell
        .history_entries(50)
        .into_iter()
        .filter(move |entry| session.is_none() || entry.session == session)
        .filter(|entry| entry.status.is_some())
        .filter(|entry| entry.command.split_whitespace().next() != Some("ai"))
}

fn context(shell: &dyn Shell, last: Option<&HistoryEntry>) -> String {
    let mut out = format!(
        "You are helping at an interactive shell.\nFolder: {}\nSystem: {}\nShell: hzksh (bash-compatible syntax)\n",
        masked(&shell.cwd().display().to_string(), shell),
        system(),
    );
    if let Some(entry) = last {
        out.push_str(&format!(
            "Last command: {}\nIts exit status: {}\n",
            masked(&entry.command, shell),
            entry.status.unwrap_or_default(),
        ));
    }
    out
}

/// The prompt of `ai "question"`.
pub fn question(question: &str, shell: &dyn Shell) -> String {
    let last = commands(shell).next();
    format!(
        "{}\nAnswer briefly, in plain text for a terminal. Do not change any file or run commands that change anything. {}\n\nQuestion: {}",
        context(shell, last.as_ref()),
        tr("Answer in English."),
        masked(question, shell),
    )
}

/// The prompt of `ai cmd` and Alt+I.
pub fn command(description: &str, shell: &dyn Shell) -> String {
    let last = commands(shell).next();
    format!(
        "{}\nWrite the shell command that does this: {}\n{ONLY_COMMAND}",
        context(shell, last.as_ref()),
        masked(description, shell),
    )
}

/// The prompt of `ai fix`; `None` when no command of this session failed.
/// The output kept by `keep_output` goes along when the failed command is
/// the one just before.
pub fn fix(shell: &dyn Shell) -> Option<String> {
    let (back, failed) = commands(shell)
        .enumerate()
        .find(|(_, entry)| entry.status != Some(0))?;
    let mut out = context(shell, Some(&failed));
    if back == 0
        && let Some(output) = shell.last_output()
    {
        let mut from = output.len().saturating_sub(OUTPUT_BYTES);
        while !output.is_char_boundary(from) {
            from += 1;
        }
        out.push_str(&format!(
            "What it wrote:\n{}\n",
            masked(&output[from..], shell)
        ));
    }
    out.push_str(&format!(
        "\nThat command failed. Explain why in one or two short sentences, then give the corrected command alone in a ``` code block. Do not run anything. {}",
        tr("Answer in English."),
    ));
    Some(out)
}
