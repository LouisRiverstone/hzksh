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
