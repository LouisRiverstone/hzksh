//! Key combinations for bindings, parsed from names like `ctrl-r`.

use std::fmt;
use std::str::FromStr;

/// The key pressed, without modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    /// A printable character (`a`, `/`; `space` and `minus` by name).
    Char(char),
    /// `left`
    Left,
    /// `right`
    Right,
    /// `up`
    Up,
    /// `down`
    Down,
    /// `home`
    Home,
    /// `end`
    End,
    /// `enter`
    Enter,
    /// `tab`
    Tab,
    /// `esc`
    Esc,
    /// `backspace`
    Backspace,
    /// `delete`
    Delete,
    /// `f1` to `f12`.
    F(u8),
}

/// A key combination such as `ctrl-r`, `alt-left` or `alt-esc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
///
/// Parse one with `"ctrl-r".parse::<Key>()`: modifiers `ctrl`, `alt` and
/// `shift` joined by `-`, then the key name, case-insensitive.
pub struct Key {
    /// Control held.
    pub ctrl: bool,
    /// Alt (Meta) held.
    pub alt: bool,
    /// Shift held.
    pub shift: bool,
    /// The key itself.
    pub code: KeyCode,
}

/// A key name that does not parse; holds the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyParseError(pub String);

/// The name it parses from: `ctrl-r`, `alt-left`, `f5`.
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let modifiers = [
            (self.ctrl, "ctrl-"),
            (self.alt, "alt-"),
            (self.shift, "shift-"),
        ];
        for (held, name) in modifiers {
            if held {
                f.write_str(name)?;
            }
        }
        match self.code {
            KeyCode::Char(' ') => f.write_str("space"),
            KeyCode::Char('-') => f.write_str("minus"),
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::F(n) => write!(f, "f{n}"),
            KeyCode::Left => f.write_str("left"),
            KeyCode::Right => f.write_str("right"),
            KeyCode::Up => f.write_str("up"),
            KeyCode::Down => f.write_str("down"),
            KeyCode::Home => f.write_str("home"),
            KeyCode::End => f.write_str("end"),
            KeyCode::Enter => f.write_str("enter"),
            KeyCode::Tab => f.write_str("tab"),
            KeyCode::Esc => f.write_str("esc"),
            KeyCode::Backspace => f.write_str("backspace"),
            KeyCode::Delete => f.write_str("delete"),
        }
    }
}

impl fmt::Display for KeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid key: {}", self.0)
    }
}

impl std::error::Error for KeyParseError {}

fn parse_code(name: &str) -> Option<KeyCode> {
    let code = match name {
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "enter" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "esc" => KeyCode::Esc,
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "space" => KeyCode::Char(' '),
        "minus" => KeyCode::Char('-'),
        _ => return parse_char_or_fn(name),
    };
    Some(code)
}

fn parse_char_or_fn(name: &str) -> Option<KeyCode> {
    let mut chars = name.chars();
    let first = chars.next()?;
    if chars.next().is_none() {
        return Some(KeyCode::Char(first));
    }
    let number = name.strip_prefix('f')?.parse::<u8>().ok()?;
    (1..=12).contains(&number).then_some(KeyCode::F(number))
}

impl FromStr for Key {
    type Err = KeyParseError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let lower = input.trim().to_ascii_lowercase();
        let invalid = || KeyParseError(input.to_owned());
        let mut parts: Vec<&str> = lower.split('-').collect();
        let code_name = parts.pop().ok_or_else(invalid)?;
        let mut key = Key {
            ctrl: false,
            alt: false,
            shift: false,
            code: parse_code(code_name).ok_or_else(invalid)?,
        };
        for modifier in parts {
            match modifier {
                "ctrl" | "c" => key.ctrl = true,
                "alt" | "meta" | "m" => key.alt = true,
                "shift" | "s" => key.shift = true,
                _ => return Err(invalid()),
            }
        }
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_round_trips() {
        for name in [
            "ctrl-r",
            "alt-left",
            "ctrl-alt-space",
            "f5",
            "shift-tab",
            "esc",
            "alt-minus",
        ] {
            let key: Key = name.parse().unwrap();
            assert_eq!(key.to_string(), name);
        }
    }

    #[test]
    fn parses_modifiers_and_named_keys() {
        let key: Key = "ctrl-r".parse().unwrap();
        assert!(key.ctrl && !key.alt);
        assert_eq!(key.code, KeyCode::Char('r'));

        let key: Key = "Alt-Left".parse().unwrap();
        assert!(key.alt);
        assert_eq!(key.code, KeyCode::Left);

        let key: Key = "alt-esc".parse().unwrap();
        assert_eq!(key.code, KeyCode::Esc);

        let key: Key = "f5".parse().unwrap();
        assert_eq!(key.code, KeyCode::F(5));
    }

    #[test]
    fn rejects_unknown_parts() {
        assert!("hyper-x".parse::<Key>().is_err());
        assert!("ctrl-".parse::<Key>().is_err());
        assert!("f13".parse::<Key>().is_err());
    }
}
