//! How the segments of a prompt line are laid out: the design. Colors come
//! from the theme; the design only decides the shapes, so any design works
//! with any theme.
//!
//! `[prompt] design` (or the older `style`) picks a preset; every other key
//! below overrides one part of it:
//!
//! - `blocks`: `text` (colored text), `solid` (one background for the line),
//!   `rainbow` (each segment on its own color) or `pills` (each segment in
//!   its own capsule).
//! - `separator`, `head`, `tail`: `arrow`, `round`, `slant`, `flame`,
//!   `pixel` or `none`. The separator goes between segments; the head at
//!   the outer ends of the line, the tail at the inner ends.
//! - `lines`: 2 (segments above, the prompt char below) or 1.
//! - `line1_prefix`, `line2_prefix`: text before each line (`"╭─ "`).
//! - `fill`: repeated between the left and right sides (`"─"`, `"·"`).
//! - `brackets`: `["[", "]"]` around each segment of `text` blocks.
//! - `joiner`: between segments of `text` blocks.
//! - `right_side`: draw the right side.

use crate::theme::{IconMode, Paint};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Blocks {
    #[default]
    Text,
    Solid,
    Rainbow,
    Pills,
}

impl Blocks {
    fn parse(name: &str) -> Option<Blocks> {
        Some(match name {
            "text" => Blocks::Text,
            "solid" => Blocks::Solid,
            "rainbow" => Blocks::Rainbow,
            "pills" => Blocks::Pills,
            _ => return None,
        })
    }
}

/// The shape of a block's edge, drawn with Powerline glyphs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shape {
    #[default]
    None,
    Arrow,
    Round,
    Slant,
    Flame,
    Pixel,
}

pub const SHAPES: [&str; 6] = ["arrow", "round", "slant", "flame", "pixel", "none"];

impl Shape {
    pub fn parse(name: &str) -> Option<Shape> {
        Some(match name {
            "none" => Shape::None,
            "arrow" => Shape::Arrow,
            "round" => Shape::Round,
            "slant" => Shape::Slant,
            "flame" => Shape::Flame,
            "pixel" => Shape::Pixel,
            _ => return None,
        })
    }

    /// `(closes a block, opens a block, thin closing, thin opening)`.
    /// Without a Nerd Font the edges go away and thin ones become a bar.
    fn glyphs(self, icons: IconMode) -> [&'static str; 4] {
        if icons != IconMode::Nerd {
            let bar = if icons == IconMode::Ascii { "|" } else { "│" };
            return ["", "", bar, bar];
        }
        match self {
            Shape::None => ["", "", "│", "│"],
            Shape::Arrow => ["\u{e0b0}", "\u{e0b2}", "\u{e0b1}", "\u{e0b3}"],
            Shape::Round => ["\u{e0b4}", "\u{e0b6}", "\u{e0b5}", "\u{e0b7}"],
            Shape::Slant => ["\u{e0bc}", "\u{e0ba}", "\u{e0bd}", "\u{e0bb}"],
            Shape::Flame => ["\u{e0c0}", "\u{e0c2}", "\u{e0c1}", "\u{e0c3}"],
            Shape::Pixel => ["\u{e0c4}", "\u{e0c6}", "\u{e0c5}", "\u{e0c7}"],
        }
    }
}

/// Every part of how the prompt is laid out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Design {
    pub blocks: Blocks,
    pub separator: Shape,
    pub head: Shape,
    pub tail: Shape,
    pub lines: u8,
    pub line1_prefix: String,
    pub line2_prefix: String,
    pub fill: String,
    pub brackets: (String, String),
    pub joiner: String,
    pub right_side: bool,
}

impl Default for Design {
    fn default() -> Self {
        Design {
            blocks: Blocks::Text,
            separator: Shape::Arrow,
            head: Shape::None,
            tail: Shape::Arrow,
            lines: 2,
            line1_prefix: String::new(),
            line2_prefix: String::new(),
            fill: String::new(),
            brackets: (String::new(), String::new()),
            joiner: " ".into(),
            right_side: true,
        }
    }
}

/// Preset names, in the order `hzksh design list` shows them.
pub const DESIGNS: [&str; 11] = [
    "lean",
    "classic",
    "rainbow",
    "minimal",
    "powerline",
    "pills",
    "slanted",
    "flames",
    "frame",
    "brackets",
    "arrows",
];

impl Design {
    /// The preset `name`; `None` when there is no such preset.
    pub fn preset(name: &str) -> Option<Design> {
        let base = Design::default();
        Some(match name {
            "lean" => base,
            "classic" => Design {
                blocks: Blocks::Solid,
                ..base
            },
            "rainbow" => Design {
                blocks: Blocks::Rainbow,
                ..base
            },
            "minimal" => Design {
                lines: 1,
                right_side: false,
                ..base
            },
            "powerline" => Design {
                blocks: Blocks::Rainbow,
                head: Shape::Round,
                tail: Shape::Arrow,
                separator: Shape::Arrow,
                ..base
            },
            "pills" => Design {
                blocks: Blocks::Pills,
                head: Shape::Round,
                tail: Shape::Round,
                ..base
            },
            "slanted" => Design {
                blocks: Blocks::Rainbow,
                separator: Shape::Slant,
                head: Shape::Slant,
                tail: Shape::Slant,
                ..base
            },
            "flames" => Design {
                blocks: Blocks::Rainbow,
                separator: Shape::Flame,
                head: Shape::None,
                tail: Shape::Flame,
                ..base
            },
            "frame" => Design {
                line1_prefix: "╭─ ".into(),
                line2_prefix: "╰─".into(),
                fill: "─".into(),
                ..base
            },
            "brackets" => Design {
                brackets: ("[".into(), "]".into()),
                ..base
            },
            "arrows" => Design {
                line1_prefix: "❮ ".into(),
                joiner: "  ".into(),
                ..base
            },
            _ => return None,
        })
    }

    /// `[prompt]`: the preset in `design` (or `style`), then each key that
    /// overrides a part of it. Unknown values keep the preset's.
    pub fn from_table(table: Option<&toml::Table>) -> Design {
        let text = |key: &str| table.and_then(|t| t.get(key)).and_then(toml::Value::as_str);
        let mut design = text("design")
            .or_else(|| text("style"))
            .and_then(Design::preset)
            .unwrap_or_default();
        if let Some(blocks) = text("blocks").and_then(Blocks::parse) {
            design.blocks = blocks;
        }
        let shape = |key: &str| text(key).and_then(Shape::parse);
        design.separator = shape("separator").unwrap_or(design.separator);
        design.head = shape("head").unwrap_or(design.head);
        design.tail = shape("tail").unwrap_or(design.tail);
        if let Some(lines) = table
            .and_then(|t| t.get("lines"))
            .and_then(toml::Value::as_integer)
        {
            design.lines = if lines == 1 { 1 } else { 2 };
        }
        for (key, field) in [
            ("line1_prefix", &mut design.line1_prefix),
            ("line2_prefix", &mut design.line2_prefix),
            ("fill", &mut design.fill),
            ("joiner", &mut design.joiner),
        ] {
            if let Some(value) = text(key) {
                value.clone_into(field);
            }
        }
        if let Some([open, close]) = table
            .and_then(|t| t.get("brackets"))
            .and_then(toml::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .collect::<Vec<_>>()
            })
            .and_then(|items| <[&str; 2]>::try_from(items).ok())
        {
            design.brackets = (open.to_owned(), close.to_owned());
        }
        if let Some(right) = table
            .and_then(|t| t.get("right_side"))
            .and_then(toml::Value::as_bool)
        {
            design.right_side = right;
        }
        design
    }
}

/// One segment ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The text in its own colors, for `text` blocks.
    pub styled: String,
    /// The text without colors, for blocks with a background.
    pub plain: String,
    pub color: Paint,
    pub bold: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

const RESET: &str = "\x1b[0m";

/// Draws `parts` as `design` says. `background` is the `solid` blocks',
/// `muted` the color of thin separators and brackets.
pub fn draw(
    design: &Design,
    parts: &[Part],
    side: Side,
    icons: IconMode,
    background: Paint,
    muted: Paint,
) -> String {
    if parts.is_empty() {
        return String::new();
    }
    match design.blocks {
        Blocks::Text => text(design, parts, muted),
        Blocks::Solid => solid(design, parts, side, icons, background, muted),
        Blocks::Rainbow => rainbow(design, parts, side, icons),
        Blocks::Pills => pills(design, parts, icons),
    }
}

fn text(design: &Design, parts: &[Part], muted: Paint) -> String {
    let (open, close) = &design.brackets;
    let bracket = |glyph: &str| match glyph.is_empty() {
        true => String::new(),
        false => muted.wrap(glyph),
    };
    parts
        .iter()
        .map(|part| format!("{}{}{}", bracket(open), part.styled, bracket(close)))
        .collect::<Vec<_>>()
        .join(&design.joiner)
}

/// `text` keeps `background` across the resets inside it.
fn on(background: Paint, text: &str) -> String {
    let bg = format!("\x1b[{}m", background.bg_sgr());
    format!("{bg}{}", text.replace(RESET, &format!("{RESET}{bg}")))
}

/// A glyph in `fg` over `bg`, or over the terminal's background.
fn edge(glyph: &str, fg: Paint, bg: Option<Paint>) -> String {
    if glyph.is_empty() {
        return String::new();
    }
    let bg = bg.map(|bg| format!(";{}", bg.bg_sgr())).unwrap_or_default();
    format!("\x1b[{}{bg}m{glyph}{RESET}", fg.sgr())
}

/// The caps at the outer and inner end of a line: `(before, after)` the
/// blocks, in `fg` on the terminal's background.
fn caps(
    design: &Design,
    side: Side,
    icons: IconMode,
    first: Paint,
    last: Paint,
) -> (String, String) {
    let [_, head_open, ..] = design.head.glyphs(icons);
    let [head_close, ..] = design.head.glyphs(icons);
    let [tail_close, tail_open, ..] = design.tail.glyphs(icons);
    match side {
        Side::Left => (edge(head_open, first, None), edge(tail_close, last, None)),
        Side::Right => (edge(tail_open, first, None), edge(head_close, last, None)),
    }
}

fn solid(
    design: &Design,
    parts: &[Part],
    side: Side,
    icons: IconMode,
    background: Paint,
    muted: Paint,
) -> String {
    let [.., thin_close, thin_open] = design.separator.glyphs(icons);
    let thin = match side {
        Side::Left => thin_close,
        Side::Right => thin_open,
    };
    let divider = format!(" {} ", muted.wrap(thin));
    let body: Vec<String> = parts.iter().map(|part| part.styled.clone()).collect();
    let block = on(background, &format!(" {} ", body.join(&divider)));
    let (before, after) = caps(design, side, icons, background, background);
    format!("{before}{block}{RESET}{after}")
}

/// Dark text on light colors, light text on dark ones.
fn text_on(color: Paint) -> Paint {
    match color.is_light() {
        true => Paint::Fixed(234),
        false => Paint::Fixed(255),
    }
}

fn block(part: &Part) -> String {
    let weight = if part.bold { "1;" } else { "" };
    format!(
        "\x1b[{weight}{};{}m {} {RESET}",
        text_on(part.color).sgr(),
        part.color.bg_sgr(),
        part.plain
    )
}

fn rainbow(design: &Design, parts: &[Part], side: Side, icons: IconMode) -> String {
    let [close, open, ..] = design.separator.glyphs(icons);
    let mut out = String::new();
    for (index, part) in parts.iter().enumerate() {
        if let Some(previous) = index.checked_sub(1).and_then(|i| parts.get(i)) {
            out.push_str(&match side {
                Side::Left => edge(close, previous.color, Some(part.color)),
                Side::Right => edge(open, part.color, Some(previous.color)),
            });
        }
        out.push_str(&block(part));
    }
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return out;
    };
    let (before, after) = caps(design, side, icons, first.color, last.color);
    format!("{before}{out}{after}")
}

fn pills(design: &Design, parts: &[Part], icons: IconMode) -> String {
    let [_, open, ..] = design.head.glyphs(icons);
    let [close, ..] = design.tail.glyphs(icons);
    parts
        .iter()
        .map(|part| {
            format!(
                "{}{}{}",
                edge(open, part.color, None),
                block(part),
                edge(close, part.color, None)
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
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
        let mut sequence = String::from(c);
        take_escape(&mut chars, &mut sequence);
    }
    out
}

/// Moves the rest of an escape that began with ESC from `chars` to `out`:
/// `[...` up to its final letter, or `]...` (a link, a title) up to BEL or
/// ESC `\`.
pub fn take_escape(chars: &mut std::str::Chars<'_>, out: &mut String) {
    let mut peek = chars.clone();
    match peek.next() {
        Some(']') => {
            let mut escaped = false;
            for c in chars.by_ref() {
                out.push(c);
                if c == '\x07' || (escaped && c == '\\') {
                    return;
                }
                escaped = c == '\x1b';
            }
        }
        Some('[') => {
            for c in chars.by_ref() {
                out.push(c);
                if c.is_ascii_alphabetic() {
                    return;
                }
            }
        }
        _ => {}
    }
}

/// `text` as a link to `url` (OSC 8): the terminal underlines it on hover
/// and opens `url` on click. Ignored by terminals without links.
pub fn link(url: &str, text: &str) -> String {
    let url: String = url.chars().filter(|c| !c.is_control()).collect();
    format!("\x1b]8;;{url}\x1b\\{text}\x1b]8;;\x1b\\")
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

    fn draw_with(design: &str, side: Side, icons: IconMode) -> String {
        let parts = [part("a", 76), part("b", 31)];
        draw(
            &Design::preset(design).unwrap(),
            &parts,
            side,
            icons,
            Paint::Fixed(236),
            Paint::Fixed(244),
        )
    }

    #[test]
    fn lean_and_minimal_join_with_spaces() {
        let text = draw_with("lean", Side::Left, IconMode::Nerd);
        assert_eq!(strip_ansi(&text), "a b");
        assert_eq!(draw_with("minimal", Side::Left, IconMode::Nerd), text);
        assert_eq!(
            draw(
                &Design::preset("classic").unwrap(),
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
        let left = draw_with("classic", Side::Left, IconMode::Nerd);
        assert_eq!(strip_ansi(&left), " a \u{e0b1} b \u{e0b0}");
        // The background comes back after the reset of each colored piece.
        assert!(left.contains("\x1b[0m\x1b[48;5;236m"), "{left:?}");
        assert!(left.ends_with("\x1b[38;5;236m\u{e0b0}\x1b[0m"));
        let right = draw_with("classic", Side::Right, IconMode::Nerd);
        assert_eq!(strip_ansi(&right), "\u{e0b2} a \u{e0b3} b ");
        let ascii = draw_with("classic", Side::Left, IconMode::Ascii);
        assert_eq!(strip_ansi(&ascii), " a | b ");
        let unicode = draw_with("classic", Side::Right, IconMode::Unicode);
        assert_eq!(strip_ansi(&unicode), " a │ b ");
    }

    #[test]
    fn rainbow_paints_each_segment_and_chains_the_arrows() {
        let left = draw_with("rainbow", Side::Left, IconMode::Nerd);
        assert_eq!(strip_ansi(&left), " a \u{e0b0} b \u{e0b0}");
        assert!(left.contains("48;5;76m a "), "block a on green");
        assert!(
            left.contains("\x1b[38;5;76;48;5;31m\u{e0b0}"),
            "green into blue"
        );
        assert!(left.ends_with("\x1b[38;5;31m\u{e0b0}\x1b[0m"));
        let right = draw_with("rainbow", Side::Right, IconMode::Nerd);
        assert_eq!(strip_ansi(&right), "\u{e0b2} a \u{e0b2} b ");
        assert!(right.starts_with("\x1b[38;5;76m\u{e0b2}"));
        let ascii = draw_with("rainbow", Side::Left, IconMode::Ascii);
        assert_eq!(strip_ansi(&ascii), " a  b ");
    }

    #[test]
    fn powerline_rounds_the_outer_ends() {
        let left = draw_with("powerline", Side::Left, IconMode::Nerd);
        assert_eq!(strip_ansi(&left), "\u{e0b6} a \u{e0b0} b \u{e0b0}");
        assert!(
            left.starts_with("\x1b[38;5;76m\u{e0b6}"),
            "cap in the first color"
        );
        let right = draw_with("powerline", Side::Right, IconMode::Nerd);
        assert_eq!(strip_ansi(&right), "\u{e0b2} a \u{e0b2} b \u{e0b4}");
    }

    #[test]
    fn pills_wrap_each_segment() {
        let pills = draw_with("pills", Side::Left, IconMode::Nerd);
        assert_eq!(
            strip_ansi(&pills),
            "\u{e0b6} a \u{e0b4} \u{e0b6} b \u{e0b4}"
        );
        let plain = draw_with("pills", Side::Left, IconMode::Unicode);
        assert_eq!(strip_ansi(&plain), " a   b ");
    }

    #[test]
    fn brackets_and_joiner_go_around_text_blocks() {
        assert_eq!(
            strip_ansi(&draw_with("brackets", Side::Left, IconMode::Nerd)),
            "[a] [b]"
        );
        assert_eq!(
            strip_ansi(&draw_with("arrows", Side::Left, IconMode::Nerd)),
            "a  b"
        );
    }

    #[test]
    fn keys_override_parts_of_the_preset() {
        let table: toml::Table = r#"
            design = "rainbow"
            separator = "round"
            head = "slant"
            lines = 1
            fill = "·"
            brackets = ["(", ")"]
            right_side = false
            blocks = "nope"
        "#
        .parse()
        .unwrap();
        let design = Design::from_table(Some(&table));
        assert_eq!(
            design.blocks,
            Blocks::Rainbow,
            "unknown value keeps the preset's"
        );
        assert_eq!(design.separator, Shape::Round);
        assert_eq!(design.head, Shape::Slant);
        assert_eq!(design.lines, 1);
        assert_eq!(design.fill, "·");
        assert_eq!(design.brackets, ("(".to_owned(), ")".to_owned()));
        assert!(!design.right_side);
        let old: toml::Table = "style = \"minimal\"".parse().unwrap();
        assert_eq!(
            Design::from_table(Some(&old)),
            Design::preset("minimal").unwrap()
        );
        assert_eq!(Design::from_table(None), Design::default());
        for name in DESIGNS {
            assert!(Design::preset(name).is_some(), "{name}");
        }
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
    }
}
