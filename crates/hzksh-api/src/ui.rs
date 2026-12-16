//! Small pieces of feedback shared by the shell and its plugins, so every
//! confirmation looks and moves the same way.

use std::io::{self, Write};
use std::time::Duration;

use crate::Shell;

/// Shell variable the shell sets from `[ui] motion` in config.toml: `0`
/// turns animations off.
pub const MOTION_VAR: &str = "HZKSH_MOTION";

/// How long a confirmation stays emphasized before it settles.
const PULSE: Duration = Duration::from_millis(160);

/// Whether output may move: it goes to a terminal (`color` is only true
/// there), and `[ui] motion` was not turned off. `NO_COLOR` already clears
/// `color`.
pub fn motion(shell: &dyn Shell, color: bool) -> bool {
    color && shell.var(MOTION_VAR).is_none_or(|value| value != "0")
}

/// One line confirming an action landed: `✓ copied ~/x`. With `motion` it
/// shows bold for a moment, then settles to regular, once. Without
/// `color` it is plain text.
pub fn confirm(out: &mut dyn Write, text: &str, color: bool, motion: bool) -> io::Result<()> {
    if !color {
        return writeln!(out, "{text}");
    }
    if motion {
        write!(out, "\r\x1b[1;32m✓\x1b[0m \x1b[1m{text}\x1b[0m")?;
        out.flush()?;
        std::thread::sleep(PULSE);
        write!(out, "\r\x1b[2K")?;
    }
    writeln!(out, "\x1b[32m✓\x1b[0m {text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_settles_once() {
        let mut out = Vec::new();
        confirm(&mut out, "copied x", false, true).unwrap();
        assert_eq!(out, b"copied x\n");
        let mut out = Vec::new();
        confirm(&mut out, "copied x", true, false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\x1b[32m✓\x1b[0m copied x\n"
        );
        let mut out = Vec::new();
        confirm(&mut out, "copied x", true, true).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("\r\x1b[1;32m✓\x1b[0m \x1b[1mcopied x"));
        assert!(text.ends_with("\r\x1b[2K\x1b[32m✓\x1b[0m copied x\n"));
    }
}
