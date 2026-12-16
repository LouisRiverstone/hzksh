//! How the segments of a prompt line are laid out: `[prompt] style`.
//!
//! - `lean`: colored text, no background, two lines.
//! - `classic`: one background for the whole line, thin separators.
//! - `rainbow`: each segment on a background of its own color.
//! - `minimal`: the left side only, on the line you type on.

use crate::theme::{IconMode, Paint};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Lean,
    Classic,
    Rainbow,
    Minimal,
}

impl Style {
    pub fn parse(name: Option<&str>) -> Style {
        match name {
            Some("classic") => Style::Classic,
            Some("rainbow") => Style::Rainbow,
            Some("minimal") => Style::Minimal,
            _ => Style::Lean,
        }
    }
}

/// One segment ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The text in its own colors, for the styles without background.
    pub styled: String,
    /// The text without colors, for `rainbow`.
    pub plain: String,
    pub color: Paint,
    pub bold: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// The glyphs between segments. Without a Nerd Font the arrows go away and
/// blocks simply touch; the thin separator becomes a bar.
struct Separators {
    /// Ends the left line, points right.
    end: &'static str,
    /// Starts the right line, points left.
    start: &'static str,
    left_thin: &'static str,
    right_thin: &'static str,
}

impl Separators {
    fn for_icons(icons: IconMode) -> Separators {
        match icons {
            IconMode::Nerd => Separators {
                end: "\u{e0b0}",
                start: "\u{e0b2}",
                left_thin: "\u{e0b1}",
                right_thin: "\u{e0b3}",
            },
            IconMode::Unicode => Separators {
                end: "",
                start: "",
                left_thin: "│",
                right_thin: "│",
            },
            IconMode::Ascii => Separators {
                end: "",
                start: "",
                left_thin: "|",
                right_thin: "|",
            },
        }
    }
}

const RESET: &str = "\x1b[0m";

/// Draws `parts` in `style`. `background` is the classic style's, `muted`
/// the color of thin separators.
pub fn draw(
    style: Style,
    parts: &[Part],
    side: Side,
    icons: IconMode,
    background: Paint,
    muted: Paint,
) -> String {
    if parts.is_empty() {
        return String::new();
    }
    let separators = Separators::for_icons(icons);
    match style {
        Style::Lean | Style::Minimal => lean(parts),
        Style::Classic => classic(parts, side, &separators, background, muted),
        Style::Rainbow => rainbow(parts, side, &separators),
    }
}

fn lean(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|part| part.styled.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` keeps `background` across the resets inside it.
fn on(background: Paint, text: &str) -> String {
    let bg = format!("\x1b[{}m", background.bg_sgr());
    format!("{bg}{}", text.replace(RESET, &format!("{RESET}{bg}")))
}

fn classic(
    parts: &[Part],
    side: Side,
    sep: &Separators,
    background: Paint,
    muted: Paint,
) -> String {
    let thin = match side {
        Side::Left => sep.left_thin,
        Side::Right => sep.right_thin,
    };
    let divider = format!(" {} ", muted.wrap(thin));
    let body: Vec<String> = parts.iter().map(|part| part.styled.clone()).collect();
    let block = on(background, &format!(" {} ", body.join(&divider)));
    let cap = |glyph: &str| match glyph.is_empty() {
        true => String::new(),
        false => background.wrap(glyph),
    };
    match side {
        Side::Left => format!("{block}{RESET}{}", cap(sep.end)),
        Side::Right => format!("{}{block}{RESET}", cap(sep.start)),
    }
}

/// Dark text on light colors, light text on dark ones.
fn text_on(color: Paint) -> Paint {
    match color.is_light() {
        true => Paint::Fixed(234),
        false => Paint::Fixed(255),
    }
}

fn rainbow_block(part: &Part) -> String {
    let weight = if part.bold { "1;" } else { "" };
    format!(
        "\x1b[{weight}{};{}m {} {RESET}",
        text_on(part.color).sgr(),
        part.color.bg_sgr(),
        part.plain
    )
}

/// An arrow in `fg` over `bg`, or over the terminal's background.
fn arrow(glyph: &str, fg: Paint, bg: Option<Paint>) -> String {
    if glyph.is_empty() {
        return String::new();
    }
    let bg = bg.map(|bg| format!(";{}", bg.bg_sgr())).unwrap_or_default();
    format!("\x1b[{}{bg}m{glyph}{RESET}", fg.sgr())
}

fn rainbow(parts: &[Part], side: Side, sep: &Separators) -> String {
    let mut out = String::new();
    for (index, part) in parts.iter().enumerate() {
        let previous = index.checked_sub(1).and_then(|i| parts.get(i));
        match side {
            Side::Left => {
                if let Some(previous) = previous {
                    out.push_str(&arrow(sep.end, previous.color, Some(part.color)));
                }
            }
            Side::Right => out.push_str(&arrow(sep.start, part.color, previous.map(|p| p.color))),
        }
        out.push_str(&rainbow_block(part));
    }
    if let (Side::Left, Some(last)) = (side, parts.last()) {
        out.push_str(&arrow(sep.end, last.color, None));
    }
    out
}

/// `text` without its color codes.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        // Skips `[` and the parameters up to the final letter.
        for c in chars.by_ref() {
            if c.is_ascii_alphabetic() {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(text: &str, color: u8) -> Part {
        Part {
            styled: Paint::Fixed(color).wrap(text),
            plain: text.to_owned(),
            color: Paint::Fixed(color),
            bold: false,
        }
    }

    fn draw_with(style: Style, side: Side, icons: IconMode) -> String {
        let parts = [part("a", 76), part("b", 31)];
        draw(
            style,
            &parts,
            side,
            icons,
            Paint::Fixed(236),
            Paint::Fixed(244),
        )
    }

    #[test]
    fn lean_and_minimal_join_with_spaces() {
        let text = draw_with(Style::Lean, Side::Left, IconMode::Nerd);
        assert_eq!(strip_ansi(&text), "a b");
        assert_eq!(draw_with(Style::Minimal, Side::Left, IconMode::Nerd), text);
        assert_eq!(
            draw(
                Style::Classic,
                &[],
                Side::Left,
                IconMode::Nerd,
                Paint::Fixed(0),
                Paint::Fixed(0)
            ),
            ""
        );
    }

    #[test]
    fn classic_keeps_one_background_and_caps_the_ends() {
        let left = draw_with(Style::Classic, Side::Left, IconMode::Nerd);
        assert_eq!(strip_ansi(&left), " a \u{e0b1} b \u{e0b0}");
        // The background comes back after the reset of each colored piece.
        assert!(left.contains("\x1b[0m\x1b[48;5;236m"), "{left:?}");
        assert!(left.ends_with("\x1b[38;5;236m\u{e0b0}\x1b[0m"));
        let right = draw_with(Style::Classic, Side::Right, IconMode::Nerd);
        assert_eq!(strip_ansi(&right), "\u{e0b2} a \u{e0b3} b ");
        let ascii = draw_with(Style::Classic, Side::Left, IconMode::Ascii);
        assert_eq!(strip_ansi(&ascii), " a | b ");
        let unicode = draw_with(Style::Classic, Side::Right, IconMode::Unicode);
        assert_eq!(strip_ansi(&unicode), " a │ b ");
    }

    #[test]
    fn rainbow_paints_each_segment_and_chains_the_arrows() {
        let left = draw_with(Style::Rainbow, Side::Left, IconMode::Nerd);
        assert_eq!(strip_ansi(&left), " a \u{e0b0} b \u{e0b0}");
        assert!(left.contains("48;5;76m a "), "block a on green");
        assert!(
            left.contains("\x1b[38;5;76;48;5;31m\u{e0b0}"),
            "green into blue"
        );
        assert!(left.ends_with("\x1b[38;5;31m\u{e0b0}\x1b[0m"));
        let right = draw_with(Style::Rainbow, Side::Right, IconMode::Nerd);
        assert_eq!(strip_ansi(&right), "\u{e0b2} a \u{e0b2} b ");
        assert!(right.starts_with("\x1b[38;5;76m\u{e0b2}"));
        let ascii = draw_with(Style::Rainbow, Side::Left, IconMode::Ascii);
        assert_eq!(strip_ansi(&ascii), " a  b ");
    }

    #[test]
    fn text_contrasts_with_the_block() {
        assert_eq!(
            text_on(Paint::Fixed(226)),
            Paint::Fixed(234),
            "yellow: dark text"
        );
        assert_eq!(
            text_on(Paint::Fixed(18)),
            Paint::Fixed(255),
            "navy: light text"
        );
        assert_eq!(strip_ansi("\x1b[1;38;2;1;2;3mx\x1b[0my"), "xy");
        assert_eq!(Style::parse(Some("rainbow")), Style::Rainbow);
        assert_eq!(Style::parse(Some("nope")), Style::Lean);
    }
}
