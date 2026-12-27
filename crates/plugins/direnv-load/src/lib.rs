//! `direnv-load`: applies what `direnv export json` says when the directory
//! changes, at startup, and after a command that runs `direnv` (such as
//! `direnv allow`). Does nothing when `direnv` is not installed.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hzksh_api::{Hook, HookEvent, Plugin, PluginConfig, PluginError, Registry, Shell};
use hzksh_seg_common::output_within;

/// How long `direnv export` may hold the prompt.
const LIMIT: Duration = Duration::from_secs(5);

pub struct DirenvLoad;

impl Plugin for DirenvLoad {
    fn name(&self) -> &'static str {
        "direnv-load"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.hook(Apply::default());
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

#[derive(Default)]
struct Apply {
    /// The timeout was already said.
    told: AtomicBool,
}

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
        let Some(output) = output_within(command.args(["export", "json"]), LIMIT) else {
            if !self.told.swap(true, Ordering::Relaxed) {
                let line = hzksh_api::ui::tr(
                    "direnv took too long and was stopped; `direnv export json` shows why",
                );
                eprintln!("{line}");
            }
            return Ok(());
        };
        // direnv prints "direnv: loading ..." on stderr: pass it on.
        let _ = std::io::stderr().write_all(&output.stderr);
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

    #[test]
    fn a_hung_direnv_is_given_up_on() {
        use std::os::unix::fs::PermissionsExt;
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-direnv-hung-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("direnv");
        std::fs::write(&fake, "#!/bin/sh\n/bin/sleep 8\necho '{\"A\":\"1\"}'\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut shell =
            hzksh_api::testing::FakeShell::new(&dir, &[("PATH", dir.to_str().unwrap())]);
        let started = std::time::Instant::now();
        Apply::default()
            .call(&HookEvent::Ready, &mut shell)
            .unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(7));
        assert_eq!(shell.var("A"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
