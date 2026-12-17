//! kill: the current user's processes (pid, with the command as
//! description) and `-SIGNAL` names. pkill, killall: process names.

use std::os::unix::fs::MetadataExt;

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

const SIGNALS: [&str; 12] = [
    "HUP", "INT", "QUIT", "KILL", "USR1", "USR2", "TERM", "CONT", "STOP", "TSTP", "WINCH", "ALRM",
];
/// The longest command line shown next to a pid.
const MAX_DESCRIPTION: usize = 60;

pub struct Process {
    pub pid: u32,
    /// `comm`: the program name.
    pub name: String,
    /// The command line, or the name in brackets when there is none.
    pub command: String,
}

/// Processes of the user running the shell, oldest first.
pub fn own_processes() -> Vec<Process> {
    let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
    let me = std::process::id();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut found: Vec<Process> = entries
        .flatten()
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            if pid == me || entry.metadata().ok().map(|m| m.uid()) != uid {
                return None;
            }
            let dir = entry.path();
            let name = std::fs::read_to_string(dir.join("comm"))
                .ok()?
                .trim()
                .to_owned();
            let raw = std::fs::read(dir.join("cmdline")).unwrap_or_default();
            let command = String::from_utf8_lossy(&raw)
                .replace('\0', " ")
                .trim()
                .to_owned();
            let command = match command.is_empty() {
                true => format!("[{name}]"),
                false => command,
            };
            Some(Process { pid, name, command })
        })
        .collect();
    found.sort_by_key(|p| p.pid);
    found
}

fn shorten(text: &str) -> String {
    match text.chars().count() > MAX_DESCRIPTION {
        true => format!(
            "{}…",
            text.chars().take(MAX_DESCRIPTION - 1).collect::<String>()
        ),
        false => text.to_owned(),
    }
}

pub struct Kill;

impl Completer for Kill {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let word = ctx.current_word();
        if word.starts_with('-') {
            return Ok(SIGNALS
                .iter()
                .map(|s| Candidate::new(format!("-{s}")))
                .collect());
        }
        // `%1` is a job: the shell knows those, not /proc.
        if word.starts_with('%') {
            return Ok(Vec::new());
        }
        Ok(own_processes()
            .into_iter()
            .map(|p| {
                Candidate::described(p.pid.to_string(), shorten(&p.command))
                    .icon(hzksh_api::icons::KIND_PROCESS)
            })
            .collect())
    }
}

pub struct ByName;

impl Completer for ByName {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current_word().starts_with('-') {
            return Ok(Vec::new());
        }
        let mut names: Vec<String> = own_processes().into_iter().map(|p| p.name).collect();
        names.sort();
        names.dedup();
        Ok(names
            .into_iter()
            .map(|name| Candidate::new(name).icon(hzksh_api::icons::KIND_PROCESS))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_own_processes_and_signals() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        // Right after the spawn the child may still be in `exec`, with an
        // empty command line: wait until it shows.
        let cmdline = format!("/proc/{}/cmdline", child.id());
        for _ in 0..200 {
            if std::fs::read(&cmdline).is_ok_and(|bytes| bytes.starts_with(b"sleep")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let found = own_processes();
        let ours = found.iter().find(|p| p.pid == child.id());
        let _ = child.kill();
        let _ = child.wait();
        let ours = ours.unwrap();
        assert_eq!(ours.name, "sleep");
        assert_eq!(ours.command, "sleep 30");
        assert!(found.iter().all(|p| p.pid != std::process::id()));

        let words: Vec<String> = ["kill", "-"].map(String::from).to_vec();
        let ctx = CompletionCtx {
            words: &words,
            current: 1,
            cwd: std::path::Path::new("/"),
        };
        assert!(
            Kill.complete(&ctx)
                .unwrap()
                .contains(&Candidate::new("-TERM"))
        );
    }
}
