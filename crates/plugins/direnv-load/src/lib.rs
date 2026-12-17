//! `direnv-load`: applies what `direnv export json` says when the directory
//! changes, at startup, and after a command that runs `direnv` (such as
//! `direnv allow`). Does nothing when `direnv` is not installed.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::process::Stdio;

use hzksh_api::{Hook, HookEvent, Plugin, PluginConfig, PluginError, Registry, Shell};

pub struct DirenvLoad;

impl Plugin for DirenvLoad {
    fn name(&self) -> &'static str {
        "direnv-load"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.hook(Apply);
        Ok(())
    }
}

/// `(name, Some(value))` to export, `(name, None)` to unset, from the JSON
/// object `direnv export json` prints (empty output: nothing changes).
pub fn changes(json: &str) -> Vec<(String, Option<String>)> {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    map.into_iter()
        .map(|(name, value)| match value {
            serde_json::Value::String(text) => (name, Some(text)),
            _ => (name, None),
        })
        .collect()
}

/// The line runs `direnv` (`direnv allow`, `direnv deny`, `direnv reload`).
fn mentions_direnv(line: &str) -> bool {
    line.split(|c: char| c.is_whitespace() || c == ';' || c == '&' || c == '|')
        .any(|word| word == "direnv")
}

struct Apply;

impl Hook for Apply {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        let run = match event {
            HookEvent::Ready | HookEvent::Chpwd { .. } => true,
            HookEvent::Postexec { line, .. } => mentions_direnv(line),
            _ => false,
        };
        if !run {
            return Ok(());
        }
        let Some(mut command) = hzksh_api::process(shell, "direnv") else {
            return Ok(());
        };
        // direnv prints "direnv: loading ..." on stderr: let it through.
        let Ok(output) = command
            .args(["export", "json"])
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
        else {
            return Ok(());
        };
        for (name, value) in changes(&String::from_utf8_lossy(&output.stdout)) {
            match value {
                Some(value) => shell.set_var(&name, &value, true),
                None => shell.unset_var(&name),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_strings_and_unsets_nulls() {
        let mut found = changes(r#"{"A":"1","B":null}"#);
        found.sort();
        assert_eq!(
            found,
            [
                ("A".to_owned(), Some("1".to_owned())),
                ("B".to_owned(), None)
            ]
        );
        assert!(changes("").is_empty());
    }

    #[test]
    fn finds_direnv_commands() {
        assert!(mentions_direnv("direnv allow"));
        assert!(mentions_direnv("cd x && direnv reload"));
        assert!(!mentions_direnv("echo direnvx"));
    }
}
