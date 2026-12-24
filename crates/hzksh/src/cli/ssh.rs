//! `hzksh ssh [--clean] [--rc] [SSH OPTIONS] HOST`: the same shell on
//! another Linux machine. The binary (this one when the host shares its
//! architecture, else the static musl build of this version), the config
//! folder and, with `--rc`, `~/.hzkshrc` go to `~/.cache/hzksh-remote` on
//! the host; history and data stay there too. Nothing is written outside
//! that folder, and `--clean` removes it. When a step fails, the host's own
//! shell opens instead.

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ShellError;
use crate::i18n::tr;

const SSH_USAGE: &str = "SSH_USAGE";
const SSH_FAILED: &str = "SSH_FAILED";
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The folder on the host, as its `sh` reads it.
const REMOTE: &str = "D=\"$HOME/.cache/hzksh-remote\"";

fn usage() -> ShellError {
    ShellError::new(
        SSH_USAGE,
        "usage: hzksh ssh [--clean] [--rc] [SSH OPTIONS] HOST",
    )
}

/// `script` run by the host's `sh`, whatever its login shell is. The
/// script holds no single quote.
fn remote(script: &str) -> String {
    debug_assert!(!script.contains('\''));
    format!("sh -c '{REMOTE}; {script}'")
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// One connection for every step: ssh asks for a password once.
fn shared_connection() -> Vec<String> {
    let Some(dir) = var("HOME").map(|home| PathBuf::from(home).join(".cache/hzksh")) else {
        return Vec::new();
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return Vec::new();
    }
    let socket = dir.join("ssh-%C").display().to_string();
    ["-o", "ControlMaster=auto", "-o"]
        .into_iter()
        .map(str::to_owned)
        .chain([
            format!("ControlPath={socket}"),
            "-o".to_owned(),
            "ControlPersist=60".to_owned(),
        ])
        .collect()
}

/// Runs `script` on the host with `input` on its standard input; its
/// output when it worked.
fn on_host(ssh: &[String], script: &str, input: Option<Stdio>) -> Option<String> {
    let mut command = Command::new("ssh");
    command
        .args(ssh)
        .arg(remote(script))
        .stdin(input.unwrap_or_else(Stdio::null))
        .stderr(Stdio::inherit());
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `x86_64` or `aarch64` from what `uname -m` says.
fn architecture(machine: &str) -> Option<&'static str> {
    match machine.trim() {
        "x86_64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("aarch64"),
        _ => None,
    }
}

/// The static build of this version for `arch`: from the local cache, else
/// downloaded from the release and checked against its signature.
fn musl_binary(arch: &str) -> Result<PathBuf, String> {
    let cache = var("HOME")
        .map(|home| PathBuf::from(home).join(format!(".cache/hzksh/remote/{VERSION}/{arch}")))
        .ok_or("HOME is not set")?;
    let binary = cache.join("hzksh");
    if binary.is_file() {
        return Ok(binary);
    }
    std::fs::create_dir_all(&cache).map_err(|error| format!("{}: {error}", cache.display()))?;
    let name = format!("hzksh-{VERSION}-{arch}-unknown-linux-musl");
    let archive = format!("{name}.tar.gz");
    let tag = format!("v{VERSION}");
    for asset in [archive.as_str(), "SHA256SUMS", "SHA256SUMS.minisig"] {
        if !crate::update::download(&tag, asset, &cache) {
            return Err(format!("could not download {asset} of {tag}"));
        }
    }
    let read = |file: &str| std::fs::read(cache.join(file)).unwrap_or_default();
    let signature = String::from_utf8_lossy(&read("SHA256SUMS.minisig")).into_owned();
    crate::update::check_signed(
        &read("SHA256SUMS"),
        &signature,
        crate::update::RELEASE_KEY,
        &archive,
        &read(&archive),
    )?;
    let unpacked = Command::new("tar")
        .args([
            "-xzf",
            &archive,
            "--strip-components=1",
            &format!("{name}/hzksh"),
        ])
        .current_dir(&cache)
        .status()
        .is_ok_and(|status| status.success());
    for file in [archive.as_str(), "SHA256SUMS", "SHA256SUMS.minisig"] {
        let _ = std::fs::remove_file(cache.join(file));
    }
    match unpacked && binary.is_file() {
        true => Ok(binary),
        false => Err(format!("could not unpack {archive}")),
    }
}

/// Sends `binary` and checks the host runs it; older versions sent before
/// are removed.
fn send_binary(ssh: &[String], binary: &Path) -> bool {
    let Ok(file) = std::fs::File::open(binary) else {
        return false;
    };
    let script = format!(
        "B=\"$D/bin/{VERSION}\"; mkdir -p \"$B\" && cat > \"$B/hzksh.part\" && chmod 755 \"$B/hzksh.part\" \
         && \"$B/hzksh.part\" --version && mv -f \"$B/hzksh.part\" \"$B/hzksh\" \
         && for old in \"$D\"/bin/*; do [ \"$old\" = \"$B\" ] || rm -rf \"$old\"; done"
    );
    on_host(ssh, &script, Some(Stdio::from(file))).is_some_and(|out| out.contains("hzksh"))
}

/// Sends the config folder, replacing the copy there.
fn send_config(ssh: &[String]) -> Result<(), String> {
    let Some(dir) = crate::config::config_dir(&var).filter(|dir| dir.is_dir()) else {
        return Ok(());
    };
    let mut tar = Command::new("tar")
        .args(["--exclude=target", "--exclude=*.bak", "-C"])
        .arg(&dir)
        .args(["-cf", "-", "."])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("tar: {error}"))?;
    let stdout = tar.stdout.take().map(Stdio::from);
    let script = "C=\"$D/config/hzksh\"; rm -rf \"$C\" && mkdir -p \"$C\" && tar -C \"$C\" -xf -";
    let sent = on_host(ssh, script, stdout).is_some();
    let packed = tar.wait().is_ok_and(|status| status.success());
    match sent && packed {
        true => Ok(()),
        false => Err(format!("could not copy {}", dir.display())),
    }
}

fn send_rc(ssh: &[String]) -> Result<(), String> {
    let rc = var("HOME")
        .map(|home| PathBuf::from(home).join(".hzkshrc"))
        .filter(|rc| rc.is_file());
    let Some(rc) = rc else {
        return Err("--rc: there is no ~/.hzkshrc".to_owned());
    };
    let file = std::fs::File::open(&rc).map_err(|error| format!("{}: {error}", rc.display()))?;
    on_host(
        ssh,
        "mkdir -p \"$D\" && cat > \"$D/hzkshrc\"",
        Some(Stdio::from(file)),
    )
    .map(|_| ())
    .ok_or_else(|| "could not copy ~/.hzkshrc".to_owned())
}

/// Everything in place on the host; the command that opens the shell there.
fn prepare(ssh: &[String], host: &str, rc: bool) -> Result<String, String> {
    let probe = format!("uname -sm; \"$D/bin/{VERSION}/hzksh\" --version 2>/dev/null || true");
    let answer = on_host(ssh, &probe, None).ok_or_else(|| format!("could not reach {host}"))?;
    let mut lines = answer.lines();
    let (system, machine) = lines
        .next()
        .and_then(|line| line.split_once(' '))
        .unwrap_or(("", ""));
    if system != "Linux" {
        return Err(format!("{host} runs {system}; hzksh ssh takes Linux hosts"));
    }
    let arch = architecture(machine)
        .ok_or_else(|| format!("{host} is {machine}; there is no hzksh build for it"))?;
    let cached = lines.next().is_some_and(|line| line.starts_with("hzksh "));
    if !cached {
        let this = crate::builtins::current_binary()
            .ok()
            .filter(|_| std::env::consts::ARCH == arch);
        let sent = this.is_some_and(|binary| send_binary(ssh, &binary));
        if !sent {
            let binary = musl_binary(arch)?;
            if !send_binary(ssh, &binary) {
                return Err(format!("{host} could not run the hzksh sent to it"));
            }
        }
    }
    send_config(ssh)?;
    let rcfile = match rc {
        true => {
            send_rc(ssh)?;
            " --rcfile \"$D/hzkshrc\""
        }
        false => "",
    };
    Ok(remote(&format!(
        "HZKSH_CONFIG_HOME=\"$D/config\" HZKSH_DATA_HOME=\"$D/data\" exec \"$D/bin/{VERSION}/hzksh\" -l{rcfile}"
    )))
}

pub fn run(args: &[String]) -> Result<(), ShellError> {
    let mut clean = false;
    let mut rc = false;
    let mut options = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--clean" => clean = true,
            "--rc" => rc = true,
            _ => options.push(arg.clone()),
        }
    }
    let host = options
        .last()
        .filter(|host| !host.starts_with('-'))
        .cloned()
        .ok_or_else(usage)?;
    let ssh: Vec<String> = shared_connection()
        .into_iter()
        .chain(options.iter().cloned())
        .collect();
    if clean {
        return match on_host(&ssh, "rm -rf \"$D\"", None) {
            Some(_) => {
                println!(
                    "{}",
                    tr(&format!("removed ~/.cache/hzksh-remote on {host}"))
                );
                Ok(())
            }
            None => Err(ShellError::new(
                SSH_FAILED,
                format!("could not reach {host}"),
            )),
        };
    }
    let error = match prepare(&ssh, &host, rc) {
        Ok(command) => Command::new("ssh").arg("-t").args(&ssh).arg(command).exec(),
        Err(reason) => {
            let line = tr(&format!(
                "hzksh ssh: {reason}; opening the host's own shell"
            ))
            .into_owned();
            let _ = writeln!(std::io::stderr(), "{line}");
            Command::new("ssh").args(&options).exec()
        }
    };
    Err(ShellError::new(SSH_FAILED, format!("ssh: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machines_map_to_builds() {
        assert_eq!(architecture("x86_64\n"), Some("x86_64"));
        assert_eq!(architecture("arm64"), Some("aarch64"));
        assert_eq!(architecture("riscv64"), None);
    }

    #[test]
    fn scripts_run_under_the_hosts_sh() {
        assert_eq!(
            remote("echo hi"),
            "sh -c 'D=\"$HOME/.cache/hzksh-remote\"; echo hi'"
        );
    }
}
