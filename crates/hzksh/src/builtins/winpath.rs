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
