//! `imgcat FILE... [--width N]`: pictures drawn in the terminal, or one line
//! each that says what they are where the terminal cannot draw them.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::images::{self, Protocol};
use crate::shell::Shell;

const USAGE: &str = "usage: imgcat FILE... [--width N]";

pub fn imgcat(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut files = Vec::new();
    let mut width = None;
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        let value = match arg.as_str() {
            "-w" | "--width" => rest.next().map(String::as_str),
            other => other.strip_prefix("--width="),
        };
        match value {
            Some(text) => {
                width = Some(
                    text.parse::<usize>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| ShellError::new("IMGCAT_USAGE", USAGE))?,
                )
            }
            None if arg.starts_with('-') && arg != "-" => {
                return Err(ShellError::new("IMGCAT_USAGE", USAGE));
            }
            None => files.push(arg.clone()),
        }
    }
    if files.is_empty() {
        return Err(ShellError::new("IMGCAT_USAGE", USAGE));
    }
    // Only drawn at a terminal: piped, the sequences would be noise.
    let protocol = match io.tty() {
        true => images::protocol(&|name| shell.var(name), true),
        false => Protocol::None,
    };
    let (columns, rows) = crossterm::terminal::size()
        .map(|(c, r)| (usize::from(c), usize::from(r)))
        .unwrap_or((80, 24));
    let columns = width.unwrap_or(columns).min(columns.max(1));
    let rows = rows.saturating_sub(2).max(4);
    let mut status = 0;
    for file in &files {
        let path = shell.cwd.join(file);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = writeln!(
                    io.stderr,
                    "imgcat: {file}: {}",
                    crate::error::tidy(&error.to_string())
                );
                status = 1;
                continue;
            }
        };
        let Some(info) = images::info(&bytes) else {
            let _ = writeln!(
                io.stderr,
                "imgcat: {file}: {}",
                crate::i18n::tr("not a picture")
            );
            status = 1;
            continue;
        };
        match images::draw(protocol, &bytes, columns, rows) {
            Some(sequence) => {
                io.stdout.write_all(sequence.as_bytes()).map_err(io_error)?;
                writeln!(io.stdout).map_err(io_error)?;
            }
            None => {
                let line = images::describe(&info, bytes.len() as u64);
                writeln!(io.stdout, "{file}  {line}").map_err(io_error)?;
            }
        }
    }
    Ok(status)
}
