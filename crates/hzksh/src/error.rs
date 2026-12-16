use std::fmt;

use hzksh_api::PluginError;

/// Error of the shell core. `code` is stable and shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellError {
    pub code: &'static str,
    pub message: String,
}

impl ShellError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ShellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "hzksh: {} ({})", self.message, self.code)
    }
}

impl std::error::Error for ShellError {}

/// Red `hzksh:` prefix in colored error lines.
const PREFIX_COLOR: &str = "\x1b[1;31m";
/// The error code, set apart from the message.
const CODE_COLOR: &str = "\x1b[38;5;244m";

pub fn no_color_unset() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
}

/// stderr is a terminal and `NO_COLOR` is not set.
pub fn stderr_color() -> bool {
    use std::io::IsTerminal;
    std::io::stderr().is_terminal() && no_color_unset()
}

/// `hzksh: message`, with a newline.
pub fn line(message: &str, color: bool) -> String {
    match color {
        true => format!("{PREFIX_COLOR}hzksh:\x1b[0m {message}\n"),
        false => format!("hzksh: {message}\n"),
    }
}

impl ShellError {
    /// The error as shown to the user: `hzksh: message (CODE)`, the prefix
    /// in red and the code dimmed when `color`.
    pub fn render(&self, color: bool) -> String {
        match color {
            true => format!(
                "{PREFIX_COLOR}hzksh:\x1b[0m {} {CODE_COLOR}({})\x1b[0m",
                self.message, self.code
            ),
            false => self.to_string(),
        }
    }

    /// Prints the error on stderr, colored on a terminal. Writes fd 2
    /// directly: this can run in a forked subshell (see `ShellFd`).
    pub fn print(&self) {
        use std::io::Write;
        let line = format!("{}\n", self.render(stderr_color()));
        let _ = crate::exec::redirect::ShellFd(2).write_all(line.as_bytes());
    }
}

impl From<PluginError> for ShellError {
    fn from(error: PluginError) -> Self {
        Self::new(error.code, error.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_with_and_without_color() {
        let error = ShellError::new("CD_NO_SUCH_DIR", "cd: nope: no such directory");
        assert_eq!(
            error.render(false),
            "hzksh: cd: nope: no such directory (CD_NO_SUCH_DIR)"
        );
        assert_eq!(
            error.render(true),
            "\x1b[1;31mhzksh:\x1b[0m cd: nope: no such directory \x1b[38;5;244m(CD_NO_SUCH_DIR)\x1b[0m"
        );
        assert_eq!(line("x", false), "hzksh: x\n");
    }
}
