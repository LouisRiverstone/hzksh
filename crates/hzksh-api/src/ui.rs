//! Small pieces of feedback shared by the shell and its plugins, so every
//! confirmation looks and moves the same way.

use std::io::{self, Write};
use std::time::Duration;

use crate::Shell;

/// Shell variable the shell sets from `[ui] motion` in config.toml: `0`
/// turns animations off.
pub const MOTION_VAR: &str = "HZKSH_MOTION";

static TRANSLATOR: std::sync::OnceLock<fn(&str) -> String> = std::sync::OnceLock::new();

/// Set once by the shell: how [`tr`] puts text in the user's language.
pub fn set_translator(translate: fn(&str) -> String) {
    let _ = TRANSLATOR.set(translate);
}

/// `text` in the user's language when the shell has a translation for it,
/// else as written. Write it in English; keep command names and options
/// out of what changes.
pub fn tr(text: &str) -> String {
    match TRANSLATOR.get() {
        Some(translate) => translate(text),
        None => text.to_owned(),
    }
}

/// A color role of the user's theme. The shell publishes each one in a
/// shell variable ([`Role::var`]) so plugins draw with the same colors as
/// the prompt and the highlighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Success: the prompt char after a command that worked, `✓`.
    Ok,
    /// Failure: error lines, the prompt char after a command that failed.
    Error,
    /// Secondary text: hints, numbers, descriptions.
    Muted,
    /// The one highlight: a selected item, the name that matters.
    Accent,
    /// A command name.
    Command,
    /// A reserved word (`if`, `for`).
    Keyword,
    /// An option (`-v`, `--all`).
    Option,
    /// A quoted string.
    String,
    /// A variable (`$HOME`).
    Variable,
    /// A background: the selected completion, the classic prompt.
    Selection,
}

impl Role {
    /// Every role, in the order [`Colors`] stores them.
    pub const ALL: [Role; 10] = [
        Role::Ok,
        Role::Error,
        Role::Muted,
        Role::Accent,
        Role::Command,
        Role::Keyword,
        Role::Option,
        Role::String,
        Role::Variable,
        Role::Selection,
    ];

    /// The shell variable holding the role's SGR parameters, e.g.
    /// `HZKSH_COLOR_OK=38;5;76`.
    pub fn var(self) -> &'static str {
        match self {
            Role::Ok => "HZKSH_COLOR_OK",
            Role::Error => "HZKSH_COLOR_ERROR",
            Role::Muted => "HZKSH_COLOR_MUTED",
            Role::Accent => "HZKSH_COLOR_ACCENT",
            Role::Command => "HZKSH_COLOR_COMMAND",
            Role::Keyword => "HZKSH_COLOR_KEYWORD",
            Role::Option => "HZKSH_COLOR_OPTION",
            Role::String => "HZKSH_COLOR_STRING",
            Role::Variable => "HZKSH_COLOR_VARIABLE",
            Role::Selection => "HZKSH_COLOR_SELECTION",
        }
    }

    /// The dark theme's color, when the shell set none (a plugin run
    /// outside the shell, in tests).
    fn fallback(self) -> &'static str {
        match self {
            Role::Ok => "38;5;76",
            Role::Error => "38;5;196",
            Role::Muted => "38;5;244",
            Role::Accent | Role::Command => "38;5;39",
            Role::Keyword => "38;5;170",
            Role::Option => "38;5;110",
            Role::String => "38;5;178",
            Role::Variable => "38;5;81",
            Role::Selection => "48;5;236",
        }
    }
}

/// Paints text with the theme's roles, or leaves it plain when output
/// may not use color.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Colors(Option<Vec<String>>);

impl Colors {
    /// The theme's colors when `color` (output is a terminal, `NO_COLOR`
    /// unset), else plain text.
    pub fn new(shell: &dyn Shell, color: bool) -> Colors {
        if !color {
            return Colors(None);
        }
        let sgr = Role::ALL
            .iter()
            .map(|role| {
                shell
                    .var(role.var())
                    .filter(|value| is_sgr(value))
                    .unwrap_or_else(|| role.fallback().to_owned())
            })
            .collect();
        Colors(Some(sgr))
    }

    /// Colors from `sgr`, which gives each role's SGR parameters.
    pub fn from_roles(sgr: impl Fn(Role) -> String) -> Colors {
        Colors(Some(Role::ALL.iter().map(|role| sgr(*role)).collect()))
    }

    /// The dark theme's colors, for code with no shell at hand.
    pub fn fallback() -> Colors {
        Colors(Some(
            Role::ALL
                .iter()
                .map(|role| role.fallback().to_owned())
                .collect(),
        ))
    }

    /// Whether output is colored.
    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }

    /// SGR parameters of `role`, empty without color.
    pub fn sgr(&self, role: Role) -> &str {
        let index = Role::ALL.iter().position(|r| *r == role).unwrap_or(0);
        self.0
            .as_ref()
            .and_then(|sgr| sgr.get(index))
            .map_or("", String::as_str)
    }

    /// `text` in `role`'s color.
    pub fn paint(&self, role: Role, text: &str) -> String {
        match self.enabled() {
            true => format!("\x1b[{}m{text}\x1b[0m", self.sgr(role)),
            false => text.to_owned(),
        }
    }

    /// `text` in bold, in `role`'s color when given.
    pub fn strong(&self, role: Option<Role>, text: &str) -> String {
        match (self.enabled(), role) {
            (false, _) => text.to_owned(),
            (true, None) => format!("\x1b[1m{text}\x1b[0m"),
            (true, Some(role)) => format!("\x1b[1;{}m{text}\x1b[0m", self.sgr(role)),
        }
    }
}

/// Only digits and `;`: a variable can't slip other escapes in.
fn is_sgr(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit() || b == b';')
}

/// How long a confirmation stays emphasized before it settles.
const PULSE: Duration = Duration::from_millis(160);

/// Whether output may move: it goes to a terminal (`color` is only true
/// there), and `[ui] motion` was not turned off. `NO_COLOR` already clears
/// `color`.
pub fn motion(shell: &dyn Shell, color: bool) -> bool {
    color && shell.var(MOTION_VAR).is_none_or(|value| value != "0")
}

/// One line confirming an action landed: `✓ copied ~/x`. With `motion` it
/// shows bold for a moment, then settles to regular, once. Without color
/// it is plain text.
pub fn confirm(out: &mut dyn Write, text: &str, colors: &Colors, motion: bool) -> io::Result<()> {
    if !colors.enabled() {
        return writeln!(out, "{text}");
    }
    if motion {
        write!(
            out,
            "\r{} {}",
            colors.strong(Some(Role::Ok), "✓"),
            colors.strong(None, text)
        )?;
        out.flush()?;
        std::thread::sleep(PULSE);
        write!(out, "\r\x1b[2K")?;
    }
    writeln!(out, "{} {text}", colors.paint(Role::Ok, "✓"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_settles_once() {
        let plain = Colors::default();
        let colors = Colors::fallback();
        let mut out = Vec::new();
        confirm(&mut out, "copied x", &plain, true).unwrap();
        assert_eq!(out, b"copied x\n");
        let mut out = Vec::new();
        confirm(&mut out, "copied x", &colors, false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\x1b[38;5;76m✓\x1b[0m copied x\n"
        );
        let mut out = Vec::new();
        confirm(&mut out, "copied x", &colors, true).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("\r\x1b[1;38;5;76m✓\x1b[0m \x1b[1mcopied x"));
        assert!(text.ends_with("\r\x1b[2K\x1b[38;5;76m✓\x1b[0m copied x\n"));
    }

    #[test]
    fn colors_paint_roles() {
        let colors = Colors::fallback();
        assert_eq!(colors.paint(Role::Muted, "x"), "\x1b[38;5;244mx\x1b[0m");
        assert_eq!(
            colors.strong(Some(Role::Error), "x"),
            "\x1b[1;38;5;196mx\x1b[0m"
        );
        assert_eq!(Colors::default().paint(Role::Muted, "x"), "x");
        assert!(is_sgr("38;2;1;2;3"));
        assert!(!is_sgr("31m\x1b[2J"));
        assert!(!is_sgr(""));
    }
}
