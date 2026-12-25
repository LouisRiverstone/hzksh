//! Search keys: Ctrl+R picks a command from history, Ctrl+T inserts files,
//! Alt+C enters a directory. With `fzf` installed they use it and honor
//! `FZF_CTRL_T_COMMAND`, `FZF_ALT_C_COMMAND` and the `FZF_*_OPTS`
//! variables; without it (or with `native = true`) the shell's own picker
//! shows them, with filters and a preview.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io::Write;
use std::process::Stdio;

use hzksh_api::{
    HistoryEntry, KeyAction, KeyOutcome, LineBuffer, Pick, PickFilter, PickItem, Plugin,
    PluginConfig, PluginError, Registry, Shell, process,
};

const HISTORY_LIMIT: usize = 100_000;
const BASE_OPTS: &str = "--height=40% --layout=reverse --border=top --min-height=20+";

pub struct Fzf;

impl Plugin for Fzf {
    fn name(&self) -> &'static str {
        "fzf"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let key = |name: &str, default: &str| {
            config
                .str(name, default)
                .parse()
                .map_err(|_| PluginError::new("BIND_INVALID_KEY", format!("bad key: {name}")))
        };
        let native = config.bool("native", false);
        registry.bind(key("history_key", "ctrl-r")?, HistoryPick { native });
        registry.bind(key("file_key", "ctrl-t")?, FilePick { native });
        registry.bind(key("cd_key", "alt-c")?, DirPick { native });
        Ok(())
    }
}

/// How many files and directories the picker lists at most.
const WALK_LIMIT: usize = 50_000;
/// Directories never walked into.
const SKIPPED: [&str; 3] = [".git", "node_modules", "target"];

/// Whether the search keys use the shell's picker: asked for, or no `fzf`.
fn use_native(shell: &dyn Shell, native: bool) -> bool {
    native
        || shell
            .var("PATH")
            .and_then(|path| hzksh_api::find_program(&path, "fzf"))
            .is_none()
}

/// `3m`, `2h`, `5d`: how long ago `millis` was.
fn ago(millis: i64, now: i64) -> String {
    let seconds = (now - millis).max(0) / 1000;
    match seconds {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// `850ms`, `1.2s`, `3m`: how long a command ran.
fn took(millis: u64) -> String {
    match millis {
        m if m < 1000 => format!("{m}ms"),
        m if m < 60_000 => format!("{:.1}s", m as f64 / 1000.0),
        m => format!("{}m", m / 60_000),
    }
}

/// A run shorter than this shows no duration.
const LONG_RUN_MS: u64 = 1000;

const IN_DIR: u8 = 1;
const IN_SESSION: u8 = 2;
const WORKED: u8 = 4;

/// History as picker items, newest first, each command once: tagged with
/// where it ran, in which session and whether it worked.
fn history_items(
    entries: Vec<HistoryEntry>,
    cwd: &str,
    session: Option<i64>,
    now: i64,
) -> Vec<PickItem> {
    let mut items: Vec<PickItem> = Vec::new();
    let mut index = std::collections::HashMap::new();
    for entry in entries {
        let mut tags = 0;
        if entry.cwd.as_deref() == Some(cwd) {
            tags |= IN_DIR;
        }
        if session.is_some() && entry.session == session {
            tags |= IN_SESSION;
        }
        if entry.status.is_none_or(|status| status == 0) {
            tags |= WORKED;
        }
        if let Some(&at) = index.get(&entry.command) {
            let item: &mut PickItem = &mut items[at];
            item.tags |= tags & (IN_DIR | IN_SESSION);
            continue;
        }
        let mut detail = Vec::new();
        if let Some(status) = entry.status.filter(|status| *status != 0) {
            detail.push(format!("✗ {status}"));
        }
        // Only runs long enough to remember.
        if let Some(duration) = entry.duration.filter(|ms| *ms >= LONG_RUN_MS) {
            detail.push(took(duration));
        }
        if let Some(started) = entry.started {
            detail.push(ago(started, now));
        }
        index.insert(entry.command.clone(), items.len());
        items.push(PickItem {
            value: entry.command,
            detail: detail.join("  "),
            tags,
        });
    }
    items
}

/// Files (or only directories) under `cwd`, relative to it: in a git
/// repository the ones git does not ignore, else every one but the
/// skipped directories.
fn walk(shell: &dyn Shell, dirs_only: bool) -> Vec<String> {
    if let Some(found) = git_files(shell, dirs_only) {
        return found;
    }
    let root = shell.cwd().to_path_buf();
    let mut found = Vec::new();
    let mut pending = vec![root.clone()];
    while let Some(dir) = pending.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<_> = read.flatten().collect();
        children.sort_by_key(|entry| entry.file_name());
        for entry in children.into_iter().rev() {
            let path = entry.path();
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            let name = entry.file_name();
            if is_dir && SKIPPED.iter().any(|skip| name == *skip) {
                continue;
            }
            if is_dir {
                pending.push(path.clone());
            }
            if (is_dir || !dirs_only)
                && let Ok(relative) = path.strip_prefix(&root)
            {
                found.push(relative.to_string_lossy().into_owned());
            }
            if found.len() >= WALK_LIMIT {
                return found;
            }
        }
    }
    found.sort_by_key(|path| (path.matches('/').count(), path.clone()));
    found
}

/// The files git tracks or would track under the current directory;
/// `None` outside a repository.
fn git_files(shell: &dyn Shell, dirs_only: bool) -> Option<Vec<String>> {
    let mut command = process(shell, "git")?;
    let output = command
        .args(["ls-files", "-co", "--exclude-standard"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let files: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .take(WALK_LIMIT)
        .map(str::to_owned)
        .collect();
    if !dirs_only {
        let mut files = files;
        files.sort_by_key(|path| (path.matches('/').count(), path.clone()));
        return Some(files);
    }
    let mut dirs: Vec<String> = files
        .iter()
        .flat_map(|file| {
            let parts: Vec<&str> = file.split('/').collect();
            (1..parts.len()).map(move |n| parts[..n].join("/"))
        })
        .collect();
    dirs.sort_by_key(|path| (path.matches('/').count(), path.clone()));
    dirs.dedup();
    Some(dirs)
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Puts `words` at the cursor, space-separated and quoted.
fn insert_words(buffer: &mut LineBuffer, chosen: &[String]) {
    let words: Vec<String> = chosen.iter().map(|word| quote(word)).collect();
    let mut insert = words.join(" ");
    let at = buffer.cursor.min(buffer.text.len());
    if at > 0 && !buffer.text[..at].ends_with(' ') {
        insert.insert(0, ' ');
    }
    insert.push(' ');
    buffer.text.insert_str(at, &insert);
    buffer.cursor = at + insert.len();
}

/// Runs `script` (which calls fzf) in `sh` with the shell's environment.
/// `input` is fed to stdin; `None` leaves the terminal on stdin so fzf's
/// own file walker runs. Returns the selection, `None` when cancelled.
fn pick(
    shell: &dyn Shell,
    script: &str,
    input: Option<&[u8]>,
) -> Result<Option<String>, PluginError> {
    let Some(mut command) = process(shell, "sh") else {
        return Ok(None);
    };
    if shell
        .var("PATH")
        .and_then(|p| hzksh_api::find_program(&p, "fzf"))
        .is_none()
    {
        return Err(PluginError::new(
            "SERVICE_UNAVAILABLE",
            "fzf is not installed",
        ));
    }
    command
        .arg("-c")
        .arg(script)
        .stdout(Stdio::piped())
        .stdin(match input {
            Some(_) => Stdio::piped(),
            None => Stdio::inherit(),
        });
    let mut child = command.spawn().map_err(PluginError::from)?;
    if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
        // fzf may exit before reading everything: a broken pipe is fine.
        let _ = stdin.write_all(bytes);
    }
    let output = child.wait_with_output().map_err(PluginError::from)?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim_end_matches(['\n', '\0']).to_owned();
    Ok((!text.is_empty()).then_some(text))
}

/// Single-quotes `text` for the command line when it needs it.
pub fn quote(text: &str) -> String {
    let plain = text
        .chars()
        .all(|c| c.is_alphanumeric() || "-_./+=:,@%".contains(c));
    match plain && !text.is_empty() {
        true => text.to_owned(),
        false => format!("'{}'", text.replace('\'', r"'\''")),
    }
}

fn fzf_command(walker: &str, user_command: Option<String>, opts_var: &str, extra: &str) -> String {
    let fzf = format!("fzf {BASE_OPTS} {extra} ${opts_var}");
    match user_command.filter(|c| !c.trim().is_empty()) {
        Some(source) => format!("{source} | {fzf}"),
        None => format!(
            "fzf --walker={walker} --walker-skip=.git,node_modules,target {BASE_OPTS} {extra} ${opts_var}"
        ),
    }
}

struct HistoryPick {
    native: bool,
}

impl KeyAction for HistoryPick {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
        if use_native(shell, self.native) {
            let cwd = shell.cwd().to_string_lossy().into_owned();
            let entries = shell.history_entries(HISTORY_LIMIT);
            let items = history_items(entries, &cwd, shell.session(), now_millis());
            let filter = |key: char, label: &str| PickFilter {
                key,
                label: label.to_owned(),
            };
            let pick = Pick {
                title: "history".to_owned(),
                query: buffer.text.clone(),
                items,
                multi: false,
                preview: false,
                filters: vec![
                    filter('d', "here"),
                    filter('s', "session"),
                    filter('o', "worked"),
                ],
                removable: true,
            };
            let (chosen, removed) = shell.pick_removing(pick);
            // Shift+Del forgets every run of that command.
            if !removed.is_empty() {
                for entry in shell.history_entries(HISTORY_LIMIT) {
                    if let Some(number) = entry.number.filter(|_| removed.contains(&entry.command))
                    {
                        shell.delete_history(number)?;
                    }
                }
            }
            if let Some(chosen) = chosen.and_then(|chosen| chosen.into_iter().next()) {
                buffer.cursor = chosen.len();
                buffer.text = chosen;
            }
            return Ok(KeyOutcome::Redraw);
        }
        let mut seen = std::collections::HashSet::new();
        let mut input = Vec::new();
        for entry in hzksh_api::scoped_history(shell, HISTORY_LIMIT) {
            if seen.insert(entry.clone()) {
                input.extend_from_slice(entry.as_bytes());
                input.push(0);
            }
        }
        let script = format!(
            "fzf {BASE_OPTS} --scheme=history --read0 --highlight-line --query={} $FZF_CTRL_R_OPTS",
            quote(&buffer.text)
        );
        if let Some(chosen) = pick(shell, &script, Some(&input))? {
            buffer.cursor = chosen.len();
            buffer.text = chosen;
        }
        Ok(KeyOutcome::Redraw)
    }
}

struct FilePick {
    native: bool,
}

impl KeyAction for FilePick {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
        if use_native(shell, self.native) {
            let items = walk(shell, false).into_iter().map(PickItem::new).collect();
            let pick = Pick {
                title: "files".to_owned(),
                items,
                multi: true,
                preview: true,
                ..Pick::default()
            };
            if let Some(chosen) = shell.pick(pick) {
                insert_words(buffer, &chosen);
            }
            return Ok(KeyOutcome::Redraw);
        }
        let script = fzf_command(
            "file,dir,follow,hidden",
            shell.var("FZF_CTRL_T_COMMAND"),
            "FZF_CTRL_T_OPTS",
            "-m --scheme=path",
        );
        let Some(chosen) = pick(shell, &script, None)? else {
            return Ok(KeyOutcome::Redraw);
        };
        let chosen: Vec<String> = chosen.lines().map(str::to_owned).collect();
        insert_words(buffer, &chosen);
        Ok(KeyOutcome::Redraw)
    }
}

struct DirPick {
    native: bool,
}

impl KeyAction for DirPick {
    fn act(&self, _: &mut LineBuffer, shell: &mut dyn Shell) -> Result<KeyOutcome, PluginError> {
        if use_native(shell, self.native) {
            // The directories `z` ranks first, then the ones under here.
            let cwd = shell.cwd().to_path_buf();
            let home = shell.var("HOME").unwrap_or_default();
            let mut values: Vec<String> = hzksh_plugin_z::ranked_dirs(shell)
                .into_iter()
                .filter(|dir| *dir != cwd)
                .map(|dir| {
                    let text = dir.to_string_lossy().into_owned();
                    match text.strip_prefix(&home) {
                        Some(rest) if !home.is_empty() && rest.starts_with('/') => {
                            format!("~{rest}")
                        }
                        _ => text,
                    }
                })
                .collect();
            values.extend(walk(shell, true));
            let mut seen = std::collections::HashSet::new();
            values.retain(|value| seen.insert(value.clone()));
            let pick = Pick {
                title: "cd".to_owned(),
                items: values.into_iter().map(PickItem::new).collect(),
                preview: true,
                ..Pick::default()
            };
            let Some(chosen) = shell
                .pick(pick)
                .and_then(|chosen| chosen.into_iter().next())
            else {
                return Ok(KeyOutcome::Redraw);
            };
            let target = match chosen.strip_prefix('~') {
                Some(rest) => std::path::PathBuf::from(format!("{home}{rest}")),
                None => cwd.join(chosen),
            };
            shell.chdir(&target)?;
            return Ok(KeyOutcome::Redraw);
        }
        let script = fzf_command(
            "dir,follow,hidden",
            shell.var("FZF_ALT_C_COMMAND"),
            "FZF_ALT_C_OPTS",
            "--scheme=path",
        );
        let Some(chosen) = pick(shell, &script, None)? else {
            return Ok(KeyOutcome::Redraw);
        };
        let target = shell.cwd().join(chosen);
        shell.chdir(&target)?;
        Ok(KeyOutcome::Redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_only_when_needed() {
        assert_eq!(quote("src/main.rs"), "src/main.rs");
        assert_eq!(quote("my file.txt"), "'my file.txt'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote("$HOME"), "'$HOME'");
        // A file named `~` must not become the home folder.
        assert_eq!(quote("~"), "'~'");
        assert_eq!(quote("~/x"), "'~/x'");
    }

    #[test]
    fn history_keeps_each_command_once_with_its_tags() {
        let entry = |command: &str, cwd: &str, status: i64, session: i64| HistoryEntry {
            number: None,
            command: command.into(),
            cwd: Some(cwd.into()),
            started: Some(1_000_000 - 120_000),
            duration: Some(2500),
            status: Some(status),
            session: Some(session),
        };
        let items = history_items(
            vec![
                entry("make", "/a", 2, 9),
                entry("ls", "/b", 0, 1),
                entry("make", "/b", 0, 1),
            ],
            "/b",
            Some(1),
            1_000_000,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].value, "make");
        assert_eq!(items[0].detail, "✗ 2  2.5s  2m");
        assert_eq!(items[0].tags, IN_DIR | IN_SESSION, "the newest run failed");
        assert_eq!(items[1].tags, IN_DIR | IN_SESSION | WORKED);
        assert_eq!(took(850), "850ms");
        assert_eq!(ago(0, 3 * 86_400_000), "3d");
    }

    #[test]
    fn user_source_command_feeds_fzf() {
        let script = fzf_command("dir", Some("fd -t d".into()), "FZF_ALT_C_OPTS", "");
        assert!(script.starts_with("fd -t d | fzf "));
        let walker = fzf_command("dir", None, "FZF_ALT_C_OPTS", "");
        assert!(walker.starts_with("fzf --walker=dir "));
        assert!(walker.ends_with("$FZF_ALT_C_OPTS"));
    }
}
