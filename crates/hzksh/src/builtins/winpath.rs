//! `winpath [PATH...]` and `linpath WINDOWS_PATH...` under WSL: a path
//! in the other system's form (`winpath .` for the current folder).

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const NOT_WSL: &str = "NOT_WSL";
const NOT_A_WINDOWS_PATH: &str = "NOT_A_WINDOWS_PATH";

fn distro(shell: &Shell, name: &str) -> Result<String, ShellError> {
    crate::wsl::distro(&|var| shell.var(var))
        .ok_or_else(|| ShellError::new(NOT_WSL, format!("{name}: only under WSL")))
}

pub fn winpath(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let distro = distro(shell, "winpath")?;
    let here = [".".to_owned()];
    let paths = match args.len() {
        1 => &here[..],
        _ => &args[1..],
    };
    for path in paths {
        let absolute = super::trash::absolute(&shell.cwd, path);
        let text = absolute.to_string_lossy();
        let windows =
            hzksh_api::paths::to_windows(&text, &distro).unwrap_or_else(|| text.into_owned());
        writeln!(io.stdout, "{windows}").map_err(io_error)?;
    }
    Ok(0)
}

pub fn linpath(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let distro = distro(shell, "linpath")?;
    if args.len() < 2 {
        return Err(ShellError::new(
            "LINPATH_USAGE",
            "usage: linpath WINDOWS_PATH...",
        ));
    }
    for path in &args[1..] {
        let linux = crate::wsl::to_linux(path, &distro).ok_or_else(|| {
            ShellError::new(NOT_A_WINDOWS_PATH, format!("linpath: `{path}` is not a Windows path of this machine (C:\\... or \\\\wsl.localhost\\{distro}\\...)"))
        })?;
        writeln!(io.stdout, "{linux}").map_err(io_error)?;
    }
    Ok(0)
}

/// `wtsplit [-H|-V]` and `wttab`: a Windows Terminal pane or tab running
/// hzksh in this distribution, in the current folder.
fn open_in_terminal(shell: &Shell, name: &str, action: &[&str]) -> Result<i32, ShellError> {
    let distro = distro(shell, name)?;
    let path = shell.var("PATH").unwrap_or_default();
    let wt = hzksh_api::find_program(&path, "wt.exe").ok_or_else(|| {
        ShellError::new(
            "WT_NOT_FOUND",
            format!("{name}: wt.exe not found; Windows Terminal is not installed, or Windows folders are not in PATH"),
        )
    })?;
    let exe = std::env::current_exe().map_err(io_error)?;
    // `;` separates Windows Terminal's own commands.
    let here = shell.cwd.to_string_lossy().replace(';', "\\;");
    let mut command = std::process::Command::new(wt);
    command
        .args(["-w", "0"])
        .args(action)
        .args(["wsl.exe", "-d", &distro, "--cd", &here, "-e"])
        .arg(exe)
        .arg("-l")
        .stdin(std::process::Stdio::null());
    if std::path::Path::new("/mnt/c").is_dir() {
        command.current_dir("/mnt/c");
    }
    let status = command.status().map_err(io_error)?;
    Ok(status.code().unwrap_or(1))
}

pub fn wtsplit(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let action: &[&str] = match args.get(1).map(String::as_str) {
        None => &["split-pane"],
        Some("-H") => &["split-pane", "-H"],
        Some("-V") => &["split-pane", "-V"],
        Some(_) => return Err(ShellError::new("WTSPLIT_USAGE", "usage: wtsplit [-H | -V]")),
    };
    open_in_terminal(shell, "wtsplit", action)
}

pub fn wttab(shell: &mut Shell, _: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    open_in_terminal(shell, "wttab", &["new-tab"])
}

/// `winhost [PORT...]`: the address of Windows as seen from WSL and, for
/// each port, whether something on Windows answers there.
pub fn winhost(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    distro(shell, "winhost")?;
    let data = hzksh_api::paths::data_home(&|name| shell.var(name));
    let host = crate::wsl::windows_host(data.as_deref())
        .ok_or_else(|| ShellError::new("WINHOST_UNKNOWN", "winhost: no route to Windows"))?;
    if args.len() < 2 {
        writeln!(io.stdout, "{host}").map_err(io_error)?;
        return Ok(0);
    }
    let mut status = 0;
    for port in &args[1..] {
        let number: u16 = port
            .parse()
            .map_err(|_| ShellError::new("WINHOST_USAGE", "usage: winhost [PORT...]"))?;
        let address: std::net::SocketAddr = format!("{host}:{number}").parse().map_err(|_| {
            ShellError::new("WINHOST_UNKNOWN", format!("winhost: bad address {host}"))
        })?;
        let line = match std::net::TcpStream::connect_timeout(
            &address,
            std::time::Duration::from_secs(2),
        ) {
            Ok(_) => crate::i18n::tr(&format!("{host}:{number} answers")).into_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                status = 1;
                crate::i18n::tr(&format!("{host}:{number}: nothing listens there on Windows, or it listens only on its own localhost (bind it to 0.0.0.0, or use networkingMode=mirrored)")).into_owned()
            }
            Err(_) => {
                status = 1;
                crate::i18n::tr(&format!("{host}:{number}: no answer; the Windows firewall may block WSL (an inbound rule for the \"vEthernet (WSL)\" interface lets it in)")).into_owned()
            }
        };
        writeln!(io.stdout, "{line}").map_err(io_error)?;
    }
    Ok(status)
}

/// `wslenv [list | add NAME[/FLAGS]... | rm NAME...]`: which variables
/// cross between Linux and Windows programs, in this session.
pub fn wslenv(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    distro(shell, "wslenv")?;
    let usage = || {
        ShellError::new(
            "WSLENV_USAGE",
            "usage: wslenv [list | add NAME[/FLAGS]... | rm NAME...]",
        )
    };
    let mut entries = crate::wsl::wslenv_entries(&shell.var("WSLENV").unwrap_or_default());
    let action = args.get(1).map(String::as_str).unwrap_or("list");
    let names = args.get(2..).unwrap_or_default();
    match action {
        "list" => {
            for (name, flags) in &entries {
                let meaning: Vec<String> = flags
                    .chars()
                    .filter_map(|flag| match flag {
                        'p' => Some("path, converted"),
                        'l' => Some("list of paths, converted"),
                        'u' => Some("only from Linux to Windows"),
                        'w' => Some("only from Windows to Linux"),
                        _ => None,
                    })
                    .map(|text| crate::i18n::tr(text).into_owned())
                    .collect();
                let set = shell.var(name).is_some();
                let mark = match set {
                    true => String::new(),
                    false => format!(" {}", crate::i18n::tr("(unset)")),
                };
                writeln!(
                    io.stdout,
                    "{name}{mark}{}{}",
                    if meaning.is_empty() { "" } else { "  " },
                    meaning.join(", ")
                )
                .map_err(io_error)?;
            }
            return Ok(0);
        }
        "add" if !names.is_empty() => {
            for name in names {
                let (bare, flags) = name.split_once('/').unwrap_or((name, ""));
                if bare.is_empty() || !flags.chars().all(|flag| "pluw".contains(flag)) {
                    return Err(usage());
                }
                entries.retain(|(existing, _)| existing != bare);
                entries.push((bare.to_owned(), flags.to_owned()));
            }
        }
        "rm" if !names.is_empty() => entries.retain(|(name, _)| !names.contains(name)),
        _ => return Err(usage()),
    }
    let value: Vec<String> = entries
        .iter()
        .map(|(name, flags)| match flags.is_empty() {
            true => name.clone(),
            false => format!("{name}/{flags}"),
        })
        .collect();
    shell.vars.export("WSLENV", Some(&value.join(":")));
    Ok(0)
}
