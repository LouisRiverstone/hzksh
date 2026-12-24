//! `out [N]`: what the Nth last command line wrote, with `[terminal]
//! keep_output` on (1 = the last), as plain text for a pipe.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

pub fn out(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let n = match args.get(1) {
        None => 1,
        Some(text) => text
            .parse::<usize>()
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| ShellError::new("OUT_USAGE", "usage: out [N]"))?,
    };
    let Some(capture) = shell.capture.as_ref() else {
        return Err(ShellError::new(
            "OUT_NONE",
            "out: nothing kept; turn on [terminal] keep_output",
        ));
    };
    let Some(text) = capture.text(n) else {
        return Err(ShellError::new(
            "OUT_NONE",
            format!("out: only {} outputs kept", capture.kept.len()),
        ));
    };
    io.stdout.write_all(text.as_bytes()).map_err(io_error)?;
    if !text.ends_with('\n') {
        writeln!(io.stdout).map_err(io_error)?;
    }
    Ok(0)
}
