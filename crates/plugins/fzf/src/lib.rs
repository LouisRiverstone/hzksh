//! `fzf` key bindings, as fzf's own shell integration: Ctrl+R picks a command
//! from history, Ctrl+T inserts files, Alt+C enters a directory. Honors
//! `FZF_CTRL_T_COMMAND`, `FZF_ALT_C_COMMAND` and the `FZF_*_OPTS` variables.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io::Write;
use std::process::Stdio;

use hzksh_api::{
    KeyAction, KeyOutcome, LineBuffer, Plugin, PluginConfig, PluginError, Registry, Shell, process,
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
        registry.bind(key("history_key", "ctrl-r")?, HistoryPick);
        registry.bind(key("file_key", "ctrl-t")?, FilePick);
        registry.bind(key("cd_key", "alt-c")?, DirPick);
        Ok(())
    }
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
        .all(|c| c.is_alphanumeric() || "-_./~+=:,@%".contains(c));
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

struct HistoryPick;

impl KeyAction for HistoryPick {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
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

struct FilePick;

impl KeyAction for FilePick {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
        let script = fzf_command(
            "file,dir,follow,hidden",
            shell.var("FZF_CTRL_T_COMMAND"),
            "FZF_CTRL_T_OPTS",
            "-m --scheme=path",
        );
        let Some(chosen) = pick(shell, &script, None)? else {
            return Ok(KeyOutcome::Redraw);
        };
        let words: Vec<String> = chosen.lines().map(quote).collect();
        let mut insert = words.join(" ");
        let at = buffer.cursor.min(buffer.text.len());
        if at > 0 && !buffer.text[..at].ends_with(' ') {
            insert.insert(0, ' ');
        }
        insert.push(' ');
        buffer.text.insert_str(at, &insert);
        buffer.cursor = at + insert.len();
        Ok(KeyOutcome::Redraw)
    }
}

struct DirPick;

impl KeyAction for DirPick {
    fn act(&self, _: &mut LineBuffer, shell: &mut dyn Shell) -> Result<KeyOutcome, PluginError> {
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
