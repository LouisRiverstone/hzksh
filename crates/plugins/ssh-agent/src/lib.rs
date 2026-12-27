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
//! agent = "windows"               # under WSL: use the Windows agent
//! windows_pipe = "//./pipe/openssh-ssh-agent"
//! ```
//!
//! `agent = "windows"` bridges a socket to the agent of Windows (its
//! OpenSSH service, or a password manager serving the same pipe) with
//! `socat` and `npiperelay.exe`. The bridge is started once and shared by
//! every session, like an agent this plugin starts.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::fs::File;
use std::io::Write;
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
            windows: config.str("agent", "linux") == "windows",
            pipe: config
                .str("windows_pipe", "//./pipe/openssh-ssh-agent")
                .to_owned(),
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

/// Held while one shell checks for an agent and starts it, so two shells
/// opening together share one. Dropping the file lets go.
fn lock(path: &Path) -> Option<File> {
    let file = hzksh_api::paths::open_private(path, true).ok()?;
    file.lock().ok()?;
    Some(file)
}

/// The agent saved in `state` while it runs, else the one `start` starts
/// when `wanted`; true says it is new.
fn reuse_or_start(
    state: Option<&Path>,
    wanted: bool,
    start: impl FnOnce() -> Option<(String, String)>,
) -> Option<((String, String), bool)> {
    let _lock = state.and_then(|state| lock(&state.with_extension("lock")));
    let saved = state
        .and_then(|state| std::fs::read_to_string(state).ok())
        .and_then(|text| usable(&text));
    match saved {
        Some(agent) => Some((agent, false)),
        None if wanted => start().map(|agent| (agent, true)),
        None => None,
    }
}

/// `name` under `~/.ssh` unless it is a path already.
pub fn identity_path(home: &Path, name: &str) -> PathBuf {
    match name.contains('/') {
        true => name
            .strip_prefix("~/")
            .map_or_else(|| PathBuf::from(name), |rest| home.join(rest)),
        false => home.join(".ssh").join(name),
    }
}

struct Start {
    identities: Vec<String>,
    lifetime: String,
    windows: bool,
    pipe: String,
}

fn write_state(state: &Path, text: &str) -> std::io::Result<()> {
    hzksh_api::paths::open_private(state, false)?.write_all(text.as_bytes())
}

/// `socket` and `pid` of a running bridge, from its state file.
fn bridge_alive(text: &str) -> Option<String> {
    let (socket, pid) = text.trim().split_once('\n')?;
    (Path::new(socket).exists() && pid_alive(pid.trim())).then(|| socket.to_owned())
}

impl Start {
    /// The socket of the bridge to the Windows agent, started when none
    /// runs. None, after saying what is missing, when it cannot start.
    fn windows_bridge(&self, shell: &dyn Shell) -> Option<String> {
        let data = hzksh_api::paths::data_home(&|name| shell.var(name))?.join("hzksh");
        let state = data.join("ssh-agent-windows");
        let _lock = lock(&data.join("ssh-agent-windows.lock"));
        if let Some(socket) = std::fs::read_to_string(&state)
            .ok()
            .as_deref()
            .and_then(bridge_alive)
        {
            return Some(socket);
        }
        let path = shell.var("PATH").unwrap_or_default();
        let missing: Vec<&str> = ["socat", "npiperelay.exe"]
            .into_iter()
            .filter(|program| hzksh_api::find_program(&path, program).is_none())
            .collect();
        if !missing.is_empty() {
            eprintln!(
                "{}",
                hzksh_api::ui::tr(&format!(
                    "ssh-agent: agent = \"windows\" needs {}: `sudo apt install socat`, and npiperelay.exe in a Windows folder of PATH",
                    missing.join(" and ")
                ))
            );
            return None;
        }
        let socket = data.join("windows-agent.sock");
        let _ = hzksh_api::paths::create_private_dir(&data);
        let _ = std::fs::remove_file(&socket);
        let mut command = hzksh_api::process(shell, "socat")?;
        let child = {
            use std::os::unix::process::CommandExt;
            command
                .arg(format!("UNIX-LISTEN:{},fork,umask=077", socket.display()))
                .arg(format!("EXEC:npiperelay.exe -ei -s {},nofork", self.pipe))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                // Its own group: Ctrl+C and the end of this session leave
                // it for the others.
                .process_group(0)
                .spawn()
                .ok()?
        };
        for _ in 0..50 {
            if socket.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let socket = socket.to_string_lossy().into_owned();
        let _ = write_state(&state, &format!("{socket}\n{}\n", child.id()));
        Some(socket)
    }
}

impl Start {
    fn state_file(shell: &dyn Shell) -> Option<PathBuf> {
        let data = hzksh_api::paths::data_home(&|name| shell.var(name))?;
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
            let _ = write_state(state, &text);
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
        if self.windows
            && shell
                .var("WSL_DISTRO_NAME")
                .is_some_and(|name| !name.is_empty())
        {
            if let Some(socket) = self.windows_bridge(shell) {
                shell.set_var("SSH_AUTH_SOCK", &socket, true);
            }
            return Ok(());
        }
        let state = Self::state_file(shell);
        let home = shell.var("HOME").map(PathBuf::from);
        let wanted = !self.identities.is_empty() || home.as_deref().is_some_and(has_keys);
        let Some(((sock, pid), fresh)) = reuse_or_start(state.as_deref(), wanted, || {
            self.start(shell, state.as_deref())
        }) else {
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
    fn shells_starting_together_share_one_agent() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-agent-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("ssh-agent");
        let started = AtomicUsize::new(0);
        // A "running agent": a socket path that exists and this process.
        let text = format!(
            "SSH_AUTH_SOCK={}; SSH_AGENT_PID={};",
            dir.display(),
            std::process::id()
        );
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    reuse_or_start(Some(&state), true, || {
                        started.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        write_state(&state, &text).unwrap();
                        parse_agent(&text)
                    })
                });
            }
        });
        assert_eq!(started.load(Ordering::SeqCst), 1);
        std::fs::remove_dir_all(dir).unwrap();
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
        assert_eq!(identity_path(home, "/keys/a~b"), Path::new("/keys/a~b"));
    }
}
