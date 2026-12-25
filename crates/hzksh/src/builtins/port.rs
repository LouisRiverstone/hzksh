//! `port N [--kill] [--udp]`: who listens on a port, and an offer to stop
//! it. A Windows program that holds it over UDP only is stopped with
//! `--udp` alone: that is rarely what blocks a server.

use std::io::{IsTerminal, Write};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const PORT_USAGE: &str = "PORT_USAGE";

pub fn port(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new(PORT_USAGE, "usage: port NUMBER [--kill] [--udp]");
    let kill = args.iter().any(|arg| arg == "--kill" || arg == "-k");
    let udp_too = args.iter().any(|arg| arg == "--udp");
    let numbers: Vec<&String> = args[1..]
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    let [number] = numbers.as_slice() else {
        return Err(usage());
    };
    let port: u16 = number.parse().map_err(|_| usage())?;
    let (owners, hidden) = crate::procs::on_port(port);
    // Under WSL a Windows program on the port blocks `localhost` too.
    let windows = match crate::wsl::distro(&|name| shell.var(name)) {
        Some(_) => crate::wsl::windows_listeners(port),
        None => Vec::new(),
    };
    if owners.is_empty() && windows.is_empty() {
        let message = match hidden {
            true => format!(
                "port {port} is held by a process of another user; `sudo ss -ltnp 'sport = :{port}'` names it"
            ),
            false => format!("nothing listens on port {port}"),
        };
        writeln!(io.stderr, "{}", tr(&message)).map_err(io_error)?;
        return Ok(1);
    }
    let home = shell.var("HOME").map(std::path::PathBuf::from);
    for process in &owners {
        let cwd = process
            .cwd
            .as_deref()
            .map(|dir| crate::config_check::tilde(dir, home.as_deref()))
            .unwrap_or_default();
        writeln!(
            io.stdout,
            ":{port}  {}  pid {}  {cwd}",
            process.command, process.pid
        )
        .map_err(io_error)?;
    }
    for (pid, name, udp) in &windows {
        let udp = if *udp { "  UDP" } else { "" };
        writeln!(
            io.stdout,
            ":{port}  {name}  {}{udp}",
            tr(&format!("Windows pid {pid}"))
        )
        .map_err(io_error)?;
    }
    let (windows, spared): (Vec<_>, Vec<_>) =
        windows.into_iter().partition(|(_, _, udp)| udp_too || !udp);
    for (pid, name, _) in &spared {
        let message =
            format!("port: {name} ({pid}) holds it over UDP; `port {port} --kill --udp` stops it");
        writeln!(io.stderr, "{}", tr(&message)).map_err(io_error)?;
    }
    if owners.is_empty() && windows.is_empty() {
        return Ok(i32::from(kill));
    }
    let asks = !kill && shell.job_control.is_some() && std::io::stdin().is_terminal();
    if !kill && !asks {
        return Ok(0);
    }
    if asks {
        eprint!("{}", tr("stop it? [y/N] "));
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "s" | "S" | "sim") {
            return Ok(0);
        }
    }
    let mut status = 0;
    for process in &owners {
        let pid = nix::unistd::Pid::from_raw(i32::try_from(process.pid).unwrap_or(0));
        if let Err(errno) = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM) {
            writeln!(io.stderr, "port: {}: {}", process.pid, errno.desc()).map_err(io_error)?;
            status = 1;
        }
    }
    for (pid, name, _) in &windows {
        if !crate::wsl::stop_windows(*pid) {
            writeln!(
                io.stderr,
                "port: {name} ({pid}): {}",
                tr("Windows did not stop it")
            )
            .map_err(io_error)?;
            status = 1;
        }
    }
    Ok(status)
}
