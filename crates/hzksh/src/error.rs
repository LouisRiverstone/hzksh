use std::fmt;

use hzksh_api::PluginError;

/// Error of the shell core. `code` is stable, for tests and callers; the
/// user sees only `message`.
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
        write!(f, "hzksh: {}", tidy(&self.message))
    }
}

impl std::error::Error for ShellError {}

/// `message` without the ` (os error 2)` the system adds to IO errors.
pub fn tidy(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(at) = rest.find(" (os error ") {
        out.push_str(&rest[..at]);
        let after = &rest[at + " (os error ".len()..];
        let digits = after.chars().take_while(char::is_ascii_digit).count();
        match after[digits..].strip_prefix(')') {
            Some(tail) if digits > 0 => rest = tail,
            _ => {
                out.push_str(" (os error ");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn no_color_unset() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
}

/// stderr is a terminal and `NO_COLOR` is not set.
pub fn stderr_color() -> bool {
    use std::io::IsTerminal;
    std::io::stderr().is_terminal() && no_color_unset()
}

/// Where in a script the running command is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub file: String,
    /// The line the parsed text starts on: a command's own line is this
    /// plus how far into the text it is.
    pub base: usize,
    pub line: usize,
}

impl Place {
    /// The start of a text parsed from `line` of `file`.
    pub fn new(file: &str, line: usize) -> Place {
        Place {
            file: file.to_owned(),
            base: line,
            line,
        }
    }
}

thread_local! {
    /// The script file and line of the command running, while one runs.
    static LOCATION: std::cell::RefCell<Option<Place>> =
        const { std::cell::RefCell::new(None) };
}

/// Sets where the running command is, or `None` outside scripts; returns
/// the previous place, to restore it.
pub fn set_location(location: Option<Place>) -> Option<Place> {
    LOCATION.with(|cell| cell.replace(location))
}

/// The place now, if a script is running.
pub fn location() -> Option<Place> {
    LOCATION.with(|cell| cell.borrow().clone())
}

/// A command `offset` lines into the parsed text starts: returns its line
/// in the script, if a script is running.
pub fn at_offset(offset: usize) -> Option<usize> {
    LOCATION.with(|cell| {
        let mut place = cell.borrow_mut();
        let place = place.as_mut()?;
        place.line = place.base + offset;
        Some(place.line)
    })
}

/// Runs `run` on a text parsed apart (`eval`, a trap): its lines count
/// from the line running now.
pub fn from_here<T>(run: impl FnOnce() -> T) -> T {
    let outer = location();
    if let Some(place) = &outer {
        set_location(Some(Place::new(&place.file, place.line)));
    }
    let result = run();
    if outer.is_some() {
        set_location(outer);
    }
    result
}

/// A script is running: its errors name the file and line.
pub fn in_script() -> bool {
    LOCATION.with(|cell| cell.borrow().is_some())
}

/// `hzksh: message`, with a newline; inside a script, `hzksh: file:line:
/// message`.
pub fn line(message: &str, color: bool) -> String {
    let message = crate::i18n::tr(&tidy(message)).into_owned();
    let message = LOCATION.with(|cell| match &*cell.borrow() {
        Some(place) => format!("{}:{}: {message}", place.file, place.line),
        None => message,
    });
    match color {
        true => {
            let icon = crate::theme::icon_prefix(hzksh_api::icons::MSG_ERROR);
            let colors = crate::theme::current_theme().colors(true);
            let prefix = colors.strong(Some(hzksh_api::ui::Role::Error), &format!("{icon}hzksh:"));
            format!("{prefix} {message}\n")
        }
        false => format!("hzksh: {message}\n"),
    }
}

impl ShellError {
    /// The error as shown to the user: `hzksh: message`, the prefix in red
    /// when `color`.
    pub fn render(&self, color: bool) -> String {
        line(&self.message, color).trim_end_matches('\n').to_owned()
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
        assert_eq!(error.render(false), "hzksh: cd: nope: no such directory");
        assert_eq!(error.to_string(), error.render(false));
        let icon = crate::theme::icon_prefix(hzksh_api::icons::MSG_ERROR);
        assert_eq!(
            error.render(true),
            format!("\x1b[1;38;5;196m{icon}hzksh:\x1b[0m cd: nope: no such directory")
        );
        assert_eq!(line("x", false), "hzksh: x\n");
    }

    #[test]
    fn system_error_numbers_are_dropped() {
        assert_eq!(
            tidy("cd: /nope: No such file or directory (os error 2)"),
            "cd: /nope: No such file or directory"
        );
        assert_eq!(tidy("a (os error 13) b (os error 2)"), "a b");
        assert_eq!(tidy("keeps (os error x) as is"), "keeps (os error x) as is");
    }
}
