//! `ssh-agent`: makes sure an agent is running when the shell starts. An
//! agent already in `SSH_AUTH_SOCK` is used as is; otherwise the one this
//! plugin started before (saved in `~/.local/share/hzksh/ssh-agent`) is
//! reused, and only when it is gone a new one starts (if `~/.ssh` has a
//! key or `identities` lists one). Keys listed in `identities` are added to
//! a new agent.
//!
//! ```toml
//! [plugins.ssh-agent]
//! identities = ["id_ed25519"]     # under ~/.ssh, or full paths
//! lifetime = ""                   # e.g. "4h": keys expire from the agent
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::{Path, PathBuf};
use std::process::Stdio;

use hzksh_api::{Hook, HookEvent, Plugin, PluginConfig, PluginError, Registry, Shell};

pub struct SshAgent;

impl Plugin for SshAgent {
    fn name(&self) -> &'static str {
        "ssh-agent"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let identities = config
            .raw()
            .get("identities")
            .and_then(|value| value.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        registry.hook(Start {
            identities,
            lifetime: config.str("lifetime", "").to_owned(),
        });
        Ok(())
    }
}

/// `SSH_AUTH_SOCK` and `SSH_AGENT_PID` from `ssh-agent -s` output (or the
/// saved copy of it).
pub fn parse_agent(text: &str) -> Option<(String, String)> {
    let value = |name: &str| {
        text.split([';', '\n'])
            .find_map(|part| part.trim().strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
    };
    Some((value("SSH_AUTH_SOCK")?, value("SSH_AGENT_PID")?))
}

fn pid_alive(pid: &str) -> bool {
    pid.parse::<u32>()
        .is_ok_and(|pid| Path::new(&format!("/proc/{pid}")).exists())
}

/// The agent described by `text` still runs: its pid lives and its socket
/// exists.
fn usable(text: &str) -> Option<(String, String)> {
    let (sock, pid) = parse_agent(text)?;
    (Path::new(&sock).exists() && pid_alive(&pid)).then_some((sock, pid))
}

/// `~/.ssh` holds a private key (`id_*` without `.pub`).
fn has_keys(home: &Path) -> bool {
    std::fs::read_dir(home.join(".ssh")).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("id_") && !name.ends_with(".pub")
        })
    })
}

/// `name` under `~/.ssh` unless it is a path already.
pub fn identity_path(home: &Path, name: &str) -> PathBuf {
    match name.contains('/') {
        true => PathBuf::from(name.replacen('~', &home.to_string_lossy(), 1)),
        false => home.join(".ssh").join(name),
    }
}

struct Start {
    identities: Vec<String>,
    lifetime: String,
}

impl Start {
    fn state_file(shell: &dyn Shell) -> Option<PathBuf> {
        let data = shell
            .var("XDG_DATA_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                shell
                    .var("HOME")
                    .map(|h| PathBuf::from(h).join(".local/share"))
            })?;
        Some(data.join("hzksh/ssh-agent"))
    }

    fn start(&self, shell: &dyn Shell, state: Option<&Path>) -> Option<(String, String)> {
        let mut command = hzksh_api::process(shell, "ssh-agent")?;
        command.arg("-s");
        if !self.lifetime.is_empty() {
            command.args(["-t", &self.lifetime]);
        }
        let output = command
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let agent = parse_agent(&text)?;
        if let Some(state) = state {
            if let Some(parent) = state.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(state, &text);
        }
        Some(agent)
    }

    fn add_keys(&self, shell: &dyn Shell) {
        let Some(home) = shell.var("HOME").map(PathBuf::from) else {
            return;
        };
        let keys: Vec<PathBuf> = self
            .identities
            .iter()
            .map(|name| identity_path(&home, name))
            .filter(|path| path.is_file())
            .collect();
        if keys.is_empty() {
            return;
        }
        let Some(mut command) = hzksh_api::process(shell, "ssh-add") else {
            return;
        };
        if !self.lifetime.is_empty() {
            command.args(["-t", &self.lifetime]);
        }
        // ssh-add asks for passphrases on the terminal.
        let _ = command.args(&keys).status();
    }
}

impl Hook for Start {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        if !matches!(event, HookEvent::Ready) {
            return Ok(());
        }
        let current = shell
            .var("SSH_AUTH_SOCK")
            .filter(|sock| Path::new(sock).exists());
        if current.is_some() {
            return Ok(());
        }
        let state = Self::state_file(shell);
        let saved = state
            .as_ref()
            .and_then(|state| std::fs::read_to_string(state).ok())
            .and_then(|text| usable(&text));
        let fresh = saved.is_none();
        let home = shell.var("HOME").map(PathBuf::from);
        let wanted = !self.identities.is_empty() || home.as_deref().is_some_and(has_keys);
        if fresh && !wanted {
            return Ok(());
        }
        let Some((sock, pid)) = saved.or_else(|| self.start(shell, state.as_deref())) else {
            return Ok(());
        };
        shell.set_var("SSH_AUTH_SOCK", &sock, true);
        shell.set_var("SSH_AGENT_PID", &pid, true);
        if fresh {
            self.add_keys(shell);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_agent_output() {
        let text = "SSH_AUTH_SOCK=/tmp/ssh-abc/agent.12; export SSH_AUTH_SOCK;\n\
                    SSH_AGENT_PID=13; export SSH_AGENT_PID;\n\
                    echo Agent pid 13;\n";
        assert_eq!(
            parse_agent(text),
            Some(("/tmp/ssh-abc/agent.12".to_owned(), "13".to_owned()))
        );
        assert_eq!(parse_agent("nothing"), None);
    }

    #[test]
    fn a_dead_agent_is_not_reused() {
        let text = "SSH_AUTH_SOCK=/nonexistent/sock; SSH_AGENT_PID=999999999;";
        assert!(usable(text).is_none());
    }

    #[test]
    fn identities_live_under_dot_ssh() {
        let home = Path::new("/home/u");
        assert_eq!(
            identity_path(home, "id_ed25519"),
            Path::new("/home/u/.ssh/id_ed25519")
        );
        assert_eq!(
            identity_path(home, "~/keys/work"),
            Path::new("/home/u/keys/work")
        );
    }
}
