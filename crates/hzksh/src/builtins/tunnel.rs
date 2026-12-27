//! `tunnel [LOCAL:]PORT@HOST [--keep]`: `ssh -N -L LOCAL:localhost:PORT
//! HOST` in the background, on a free local port when the one asked for is
//! taken. `tunnel list` shows the open ones, `tunnel close [N]` closes one
//! or all. They close with the shell, unless opened with `--keep`.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: tunnel [LOCAL:]PORT[@HOST] [--keep] | tunnel list | tunnel close [N]";
/// How long `tunnel` waits for ssh to listen before leaving it connecting.
const WAIT: Duration = Duration::from_secs(3);
/// Ports after the one asked for tried before any free one.
const NEXT_PORTS: u16 = 20;

/// An ssh forwarding started by `tunnel`.
pub struct Tunnel {
    pub id: usize,
    child: Child,
    pub local: u16,
    pub remote: u16,
    pub host: String,
    started: Instant,
    pub keep: bool,
    /// The shell process that opened it: a subshell never closes it.
    owner: u32,
    /// ssh's messages, read when it ends.
    log: PathBuf,
    _hang_up: Option<crate::exec::jobs::HangUpToo>,
}

/// What `tunnel` was asked to open.
#[derive(Debug, PartialEq, Eq)]
pub struct Spec {
    pub local: u16,
    pub remote: u16,
    pub host: Option<String>,
}

fn usage() -> ShellError {
    ShellError::new("BUILTIN_USAGE", tr(USAGE).into_owned())
}

fn port(text: &str) -> Option<u16> {
    text.parse().ok().filter(|port| *port > 0)
}

/// `5432@db`, `15432:5432@db`, `5432@me@db` or `5432` (host picked).
pub fn parse(text: &str) -> Option<Spec> {
    let (ports, host) = match text.split_once('@') {
        Some((ports, host)) if !host.is_empty() && !host.starts_with('-') => {
            (ports, Some(host.to_owned()))
        }
        Some(_) => return None,
        None => (text, None),
    };
    let (local, remote) = match ports.split_once(':') {
        Some((local, remote)) => (port(local)?, port(remote)?),
        None => (port(ports)?, port(ports)?),
    };
    Some(Spec {
        local,
        remote,
        host,
    })
}

fn taken(port: u16) -> bool {
    matches!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)),
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse
    )
}

/// `wanted` when it is free, else one of the next ports, else any free one.
pub fn free_port(wanted: u16) -> u16 {
    if !taken(wanted) {
        return wanted;
    }
    let mut next = (1..=NEXT_PORTS).filter_map(|step| wanted.checked_add(step));
    if let Some(port) = next.find(|port| !taken(*port)) {
        return port;
    }
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .unwrap_or(wanted)
}

pub fn tunnel(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    reap(shell, io)?;
    let keep = args[1..].iter().any(|arg| arg == "--keep");
    let words: Vec<&str> = args[1..]
        .iter()
        .map(String::as_str)
        .filter(|arg| *arg != "--keep")
        .collect();
    match words.as_slice() {
        [] | ["list"] if !keep => list(shell, io),
        ["close"] if !keep => close(shell, None, io),
        ["close", id] if !keep => {
            let id = id.parse().map_err(|_| usage())?;
            close(shell, Some(id), io)
        }
        [spec] if !spec.starts_with('-') => {
            let spec = parse(spec).ok_or_else(usage)?;
            open(shell, spec, keep, io)
        }
        _ => Err(usage()),
    }
}

/// The host of `spec`, or one picked from `sshp`'s list at a terminal.
fn host_of(shell: &Shell, spec: &Spec, io: &StdIo) -> Result<Option<String>, ShellError> {
    if let Some(host) = &spec.host {
        return Ok(Some(host.clone()));
    }
    if !crate::picker::at_terminal(io) {
        return Err(usage());
    }
    let hosts = super::sshp::known_hosts(shell);
    if hosts.is_empty() {
        return Err(super::sshp::no_host());
    }
    let pick = super::sshp::host_pick("tunnel", String::new(), &hosts);
    Ok(crate::picker::run(pick, &shell.cwd).and_then(|values| values.into_iter().next()))
}

fn open(shell: &mut Shell, spec: Spec, keep: bool, io: &mut StdIo) -> Result<i32, ShellError> {
    let Some(host) = host_of(shell, &spec, io)? else {
        return Ok(1);
    };
    let path = hzksh_api::Shell::var(shell, "PATH").unwrap_or_default();
    let Some(ssh) = hzksh_api::find_program(&path, "ssh") else {
        return Err(ShellError::new(
            "TUNNEL_NO_SSH",
            tr("tunnel: ssh is not installed (openssh-client)").into_owned(),
        ));
    };
    let local = free_port(spec.local);
    if local != spec.local {
        let text = format!("tunnel: port {} is taken, using {local}", spec.local);
        writeln!(io.stderr, "{}", tr(&text)).map_err(io_error)?;
    }
    let id = shell.tunnels.iter().map(|t| t.id).max().unwrap_or(0) + 1;
    let log = std::env::temp_dir().join(format!("hzksh-tunnel-{}-{id}.log", std::process::id()));
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&log)
        .map_err(io_error)?;
    let forward = format!("{local}:localhost:{}", spec.remote);
    let child = Command::new(ssh)
        .args([
            "-N",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "BatchMode=yes",
        ])
        .args(["-L", &forward, "--", &host])
        .current_dir(&shell.cwd)
        .env_clear()
        .envs(shell.vars.exported())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log_file)
        // Its own group: Ctrl+C on a foreground command never reaches it.
        .process_group(0)
        .spawn();
    let child = match child {
        Ok(child) => child,
        Err(error) => {
            let _ = std::fs::remove_file(&log);
            return Err(io_error(error));
        }
    };
    let pid = nix::unistd::Pid::from_raw(child.id() as i32);
    let mut tunnel = Tunnel {
        id,
        child,
        local,
        remote: spec.remote,
        host,
        started: Instant::now(),
        keep,
        owner: std::process::id(),
        log,
        _hang_up: (!keep).then(|| crate::exec::jobs::also_hang_up(pid)),
    };
    let ready = wait_ready(&mut tunnel);
    if let Some(reason) = ready {
        let _ = std::fs::remove_file(&tunnel.log);
        let text = format!("tunnel: ssh to {} ended: {reason}", tunnel.host);
        writeln!(io.stderr, "{}", tr(&text)).map_err(io_error)?;
        return Ok(1);
    }
    writeln!(io.stdout, "{}", describe(&tunnel)).map_err(io_error)?;
    shell.tunnels.push(tunnel);
    Ok(0)
}

/// `None` once ssh listens (or still connects after [`WAIT`]); why it
/// ended when it did.
fn wait_ready(tunnel: &mut Tunnel) -> Option<String> {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = tunnel.child.try_wait() {
            return Some(last_message(tunnel));
        }
        if taken(tunnel.local) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// The last line ssh wrote, or a hint when it wrote none.
fn last_message(tunnel: &Tunnel) -> String {
    let mut text = String::new();
    if let Ok(file) = std::fs::File::open(&tunnel.log) {
        let _ = file.take(16 * 1024).read_to_string(&mut text);
    }
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            tr("no message; tunnel needs a key or ssh-agent for the host (ssh-copy-id HOST)")
                .into_owned()
        })
}

fn describe(tunnel: &Tunnel) -> String {
    let text = format!(
        "tunnel {}: localhost:{} -> {}:{}",
        tunnel.id, tunnel.local, tunnel.host, tunnel.remote
    );
    tr(&text).into_owned()
}

/// Forgets the tunnels whose ssh ended, saying why.
fn reap(shell: &mut Shell, io: &mut StdIo) -> Result<(), ShellError> {
    let mut ended = Vec::new();
    shell
        .tunnels
        .retain_mut(|tunnel| match tunnel.child.try_wait() {
            Ok(None) => true,
            _ => {
                ended.push(format!(
                    "tunnel {}: ssh to {} ended: {}",
                    tunnel.id,
                    tunnel.host,
                    last_message(tunnel)
                ));
                let _ = std::fs::remove_file(&tunnel.log);
                false
            }
        });
    for text in ended {
        writeln!(io.stderr, "{}", tr(&text)).map_err(io_error)?;
    }
    Ok(())
}

fn list(shell: &Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    if shell.tunnels.is_empty() {
        writeln!(io.stdout, "{}", tr("no tunnels open")).map_err(io_error)?;
        return Ok(0);
    }
    for tunnel in &shell.tunnels {
        let age = crate::exec::jobs::elapsed(tunnel.started.elapsed());
        let keep = match tunnel.keep {
            true => format!("  ({})", tr("kept after exit")),
            false => String::new(),
        };
        writeln!(io.stdout, "{}  {age}{keep}", describe(tunnel)).map_err(io_error)?;
    }
    Ok(0)
}

/// Stops ssh and waits for it.
fn stop(mut tunnel: Tunnel) {
    let group = nix::unistd::Pid::from_raw(-(tunnel.child.id() as i32));
    let _ = nix::sys::signal::kill(group, nix::sys::signal::Signal::SIGTERM);
    let _ = tunnel.child.wait();
    let _ = std::fs::remove_file(&tunnel.log);
}

fn close(shell: &mut Shell, id: Option<usize>, io: &mut StdIo) -> Result<i32, ShellError> {
    let closing: Vec<Tunnel> = match id {
        Some(id) => {
            let Some(at) = shell.tunnels.iter().position(|t| t.id == id) else {
                let text = format!("tunnel: no tunnel {id}");
                return Err(ShellError::new("TUNNEL_NONE", tr(&text).into_owned()));
            };
            vec![shell.tunnels.remove(at)]
        }
        None => std::mem::take(&mut shell.tunnels),
    };
    for tunnel in closing {
        let text = format!("tunnel {} closed", tunnel.id);
        stop(tunnel);
        writeln!(io.stdout, "{}", tr(&text)).map_err(io_error)?;
    }
    Ok(0)
}

/// On the way out: closes the tunnels this shell opened without `--keep`.
pub fn close_on_exit(shell: &mut Shell) {
    let me = std::process::id();
    for tunnel in std::mem::take(&mut shell.tunnels) {
        if tunnel.owner != me {
            continue;
        }
        if tunnel.keep {
            let _ = std::fs::remove_file(&tunnel.log);
            continue;
        }
        stop(tunnel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_name_the_ports_and_the_host() {
        let spec = |local, remote, host: Option<&str>| Spec {
            local,
            remote,
            host: host.map(str::to_owned),
        };
        assert_eq!(parse("5432@db"), Some(spec(5432, 5432, Some("db"))));
        assert_eq!(parse("15432:5432@db"), Some(spec(15432, 5432, Some("db"))));
        assert_eq!(parse("80@me@web"), Some(spec(80, 80, Some("me@web"))));
        assert_eq!(parse("3000"), Some(spec(3000, 3000, None)));
        for bad in [
            "",
            "@db",
            "0@db",
            "x@db",
            "5432@",
            "5432@-oProxy",
            "1:@db",
            "70000@db",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_taken_port_gives_way_to_a_free_one() {
        let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        let other = free_port(port);
        assert_ne!(other, port);
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, other)).is_ok());
    }
}
