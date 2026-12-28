//! The shell and the AI tools. `hzksh mcp` finds the interactive shells
//! here: each one leaves a file with its pid and folder in
//! `<data>/hzksh/sessions/`, and picks up there, at its next prompt, the
//! command line proposed to it. [`inside_tool`] tells when the shell itself
//! runs inside such a tool.

use std::path::{Path, PathBuf};

use reedline::{History, SearchDirection, SearchQuery, SqliteBackedHistory};

/// The longest command line that can be proposed.
const MAX_PROPOSAL: usize = 4096;

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn dir(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    Some(hzksh_api::paths::data_home(var)?.join("hzksh/sessions"))
}

fn alive(pid: i32) -> bool {
    pid > 0 && nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

fn write(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        hzksh_api::paths::create_private_dir(dir)?;
    }
    crate::fsx::write_atomic(file, text.as_bytes())
}

/// What Claude Code (`CLAUDECODE`), Codex (`CODEX_THREAD_ID`,
/// `CODEX_SANDBOX`) and opencode (`OPENCODE`) set in the commands they run.
const TOOL_VARS: [&str; 4] = ["CLAUDECODE", "CODEX_THREAD_ID", "CODEX_SANDBOX", "OPENCODE"];

fn started_by_tool(var: &dyn Fn(&str) -> Option<String>) -> bool {
    TOOL_VARS
        .iter()
        .any(|name| var(name).is_some_and(|value| !value.is_empty()))
}

/// Whether an AI tool runs this shell: then no tips, hints, update question
/// or motion, which only get in its way.
pub fn inside_tool() -> bool {
    // The tests may be run by one of these tools.
    !cfg!(test) && started_by_tool(&var)
}

/// `[ai] mcp = true`: the person turned the MCP server on (`hzksh ai setup`
/// does). Off, no shell writes or reads anything for it.
pub fn mcp_enabled(config: &crate::config::Config) -> bool {
    config
        .section("ai")
        .and_then(|ai| ai.get("mcp"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
}

/// A shell's own entry; removed when dropped.
pub struct Presence {
    file: PathBuf,
    proposal: PathBuf,
    cwd: Option<PathBuf>,
}

impl Presence {
    pub fn new(var: &dyn Fn(&str) -> Option<String>, session: i64) -> Option<Presence> {
        let dir = dir(var)?;
        Some(Presence {
            file: dir.join(session.to_string()),
            proposal: dir.join(format!("{session}.proposal")),
            cwd: None,
        })
    }

    /// Writes the entry again when the folder changed.
    pub fn at(&mut self, cwd: &Path) {
        if self.cwd.as_deref() == Some(cwd) {
            return;
        }
        let entry = format!("{}\n{}", std::process::id(), cwd.display());
        if write(&self.file, &entry).is_ok() {
            self.cwd = Some(cwd.to_owned());
        }
    }

    /// The line proposed to this shell, once.
    pub fn take(&self) -> Option<String> {
        let line = std::fs::read_to_string(&self.proposal).ok()?;
        std::fs::remove_file(&self.proposal).ok()?;
        check(&line).is_ok().then_some(line)
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
        let _ = std::fs::remove_file(&self.proposal);
    }
}

/// Whether `line` may be put at a prompt: one line, nothing that does not
/// show.
pub fn check(line: &str) -> Result<(), &'static str> {
    if line.trim().is_empty() {
        return Err("the command is empty");
    }
    if line.len() > MAX_PROPOSAL {
        return Err("the command is longer than 4096 bytes");
    }
    if line.chars().any(char::is_control) || !crate::guard::hidden_characters(line).is_empty() {
        return Err(
            "the command has a line break, a control character or a character that \
                    does not show or looks like another",
        );
    }
    Ok(())
}

/// An open interactive shell.
pub struct Open {
    pub session: i64,
    pub cwd: PathBuf,
}

/// The open shells, the one used last first. Entries of shells that are
/// gone are removed.
pub fn open_sessions(
    var: &dyn Fn(&str) -> Option<String>,
    history: &[reedline::HistoryItem],
) -> Vec<Open> {
    let Some(dir) = dir(var) else {
        return Vec::new();
    };
    let mut found: Vec<(i64, Open)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let session: i64 = path.file_name()?.to_str()?.parse().ok()?;
            let text = std::fs::read_to_string(&path).ok()?;
            let (pid, cwd) = text.split_once('\n')?;
            if !alive(pid.parse().ok()?) {
                let _ = std::fs::remove_file(&path);
                let _ = std::fs::remove_file(path.with_extension("proposal"));
                return None;
            }
            // The last line run, else when the shell started (the session
            // id is the time in nanoseconds).
            let used = history
                .iter()
                .filter(|item| item.session_id.map(i64::from) == Some(session))
                .filter_map(|item| item.start_timestamp.map(|at| at.to_millis()))
                .max()
                .unwrap_or(0)
                .max(session / 1_000_000);
            let cwd = PathBuf::from(cwd);
            Some((used, Open { session, cwd }))
        })
        .collect();
    found.sort_by_key(|(used, _)| std::cmp::Reverse(*used));
    found.into_iter().map(|(_, open)| open).collect()
}

/// Leaves `line` for the shell of `session`.
pub fn propose(
    var: &dyn Fn(&str) -> Option<String>,
    session: i64,
    line: &str,
) -> Result<(), String> {
    check(line)?;
    let dir = dir(var).ok_or("HOME is not set")?;
    write(&dir.join(format!("{session}.proposal")), line).map_err(|error| error.to_string())
}

/// The newest `limit` history entries, newest first.
pub fn recent(limit: i64) -> Vec<reedline::HistoryItem> {
    let Some(file) = crate::editor::history_path(var("HOME").as_deref()).filter(|f| f.exists())
    else {
        return Vec::new();
    };
    let mut query = SearchQuery::everything(SearchDirection::Backward, None);
    query.limit = Some(limit);
    SqliteBackedHistory::with_file(file, None, None)
        .and_then(|history| history.search(query))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tool_is_told_by_the_variables_it_sets() {
        for name in super::TOOL_VARS {
            assert!(super::started_by_tool(&|asked| {
                (asked == name).then(|| "1".to_owned())
            }));
        }
        assert!(!super::started_by_tool(&|_| None));
        assert!(!super::started_by_tool(&|_| Some(String::new())));
    }
}
