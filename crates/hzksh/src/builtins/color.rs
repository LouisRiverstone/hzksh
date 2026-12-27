//! `color COLOR`, `color test` and `color theme`.
//!
//! - `color '#ff8800'` (also `f80`, `rgb(255, 136, 0)` or a number 0-255)
//!   shows a swatch and the same color as hex, rgb, hsl, oklch and the
//!   nearest of the 256 terminal colors.
//! - `color test` shows what the terminal draws: the 16 colors, the 256,
//!   a truecolor ramp and the underline styles, with what it says it can.
//! - `color theme` shows each color of the current theme by its
//!   `[colors]` key.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;
use crate::theme::{Paint, xterm_rgb};

const USAGE: &str = "usage: color '#rrggbb' | 'rgb(R, G, B)' | 0-255 | test | theme";

type Rgb = (u8, u8, u8);

/// `#ff8800`, `ff8800`, `#f80`, `rgb(255, 136, 0)` or `208`.
pub fn parse(text: &str) -> Option<Rgb> {
    let text = text.trim();
    if let Some(inner) = text
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<u8> = inner
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .map(|part| part.parse().ok())
            .collect::<Option<_>>()?;
        let [r, g, b] = parts.as_slice() else {
            return None;
        };
        return Some((*r, *g, *b));
    }
    // Up to three bare digits are an index of the 256, never hex: `256`
    // to `999` are out of range, not `#225566`.
    if (1..=3).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit()) {
        return text.parse::<u8>().ok().map(xterm_rgb);
    }
    let hex = text.strip_prefix('#').unwrap_or(text);
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |at: usize, wide: usize| u8::from_str_radix(&hex[at..at + wide], 16).ok();
    match hex.len() {
        6 => Some((digit(0, 2)?, digit(2, 2)?, digit(4, 2)?)),
        3 => Some((digit(0, 1)? * 17, digit(1, 1)? * 17, digit(2, 1)? * 17)),
        _ => None,
    }
}

/// Hue in degrees, saturation and lightness in percent.
pub fn hsl((r, g, b): Rgb) -> (f64, f64, f64) {
    let [r, g, b] = [r, g, b].map(|c| f64::from(c) / 255.0);
    let high = r.max(g).max(b);
    let low = r.min(g).min(b);
    let lightness = (high + low) / 2.0;
    let chroma = high - low;
    if chroma == 0.0 {
        return (0.0, 0.0, lightness * 100.0);
    }
    let saturation = chroma / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue = match () {
        () if high == r => ((g - b) / chroma).rem_euclid(6.0),
        () if high == g => (b - r) / chroma + 2.0,
        () => (r - g) / chroma + 4.0,
    } * 60.0;
    (hue, saturation * 100.0, lightness * 100.0)
}

/// OKLab: perceptual lightness and two opponent axes.
fn oklab((r, g, b): Rgb) -> (f64, f64, f64) {
    let linear = |c: u8| {
        let c = f64::from(c) / 255.0;
        match c <= 0.04045 {
            true => c / 12.92,
            false => ((c + 0.055) / 1.055).powf(2.4),
        }
    };
    let (r, g, b) = (linear(r), linear(g), linear(b));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    (
        0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
    )
}

/// Lightness (0-1), chroma and hue in degrees.
pub fn oklch(rgb: Rgb) -> (f64, f64, f64) {
    let (lightness, a, b) = oklab(rgb);
    let chroma = a.hypot(b);
    let hue = match chroma < 1e-4 {
        true => 0.0,
        false => b.atan2(a).to_degrees().rem_euclid(360.0),
    };
    (lightness, chroma, hue)
}

/// The nearest of the 256 terminal colors, by how far apart they look.
/// The first 16 are left out: each terminal draws them its own way.
pub fn nearest(rgb: Rgb) -> u8 {
    let want = oklab(rgb);
    let distance = |n: u8| {
        let got = oklab(xterm_rgb(n));
        (want.0 - got.0).powi(2) + (want.1 - got.1).powi(2) + (want.2 - got.2).powi(2)
    };
    (16..=255u8)
        .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
        .unwrap_or(16)
}

fn hex((r, g, b): Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// What the terminal says it can draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    True,
    Colors256,
    Colors16,
}

pub fn depth(colorterm: &str, term: &str) -> Depth {
    match () {
        () if matches!(colorterm, "truecolor" | "24bit") => Depth::True,
        () if term.contains("256color") || term.contains("direct") => Depth::Colors256,
        () => Depth::Colors16,
    }
}

/// A background in `rgb`, or the nearest of the 256 when the terminal has
/// no truecolor.
fn background(rgb: Rgb, depth: Depth) -> String {
    match depth {
        Depth::True => format!("48;2;{};{};{}", rgb.0, rgb.1, rgb.2),
        _ => format!("48;5;{}", nearest(rgb)),
    }
}

fn block(sgr: &str, width: usize, painted: bool) -> String {
    match painted {
        true => format!("\x1b[{sgr}m{}\x1b[0m", " ".repeat(width)),
        false => String::new(),
    }
}

/// The lines `color COLOR` prints.
pub fn describe(rgb: Rgb, depth: Depth, painted: bool) -> String {
    let (h, s, l) = hsl(rgb);
    let (ok_l, ok_c, ok_h) = oklch(rgb);
    let index = nearest(rgb);
    let swatch = block(&background(rgb, depth), 8, painted);
    let near = block(&format!("48;5;{index}"), 2, painted);
    let lines = [
        hex(rgb),
        format!("rgb({}, {}, {})", rgb.0, rgb.1, rgb.2),
        format!("hsl({h:.0}, {s:.0}%, {l:.0}%)"),
        format!("oklch({ok_l:.3} {ok_c:.3} {ok_h:.1})"),
        format!("256: {index} ({}) {near}", hex(xterm_rgb(index))),
    ];
    let mut out = String::new();
    for line in lines {
        match painted {
            true => out.push_str(&format!("{swatch}  {}\n", line.trim_end())),
            false => out.push_str(&format!("{}\n", line.trim_end())),
        }
    }
    out
}

/// The 16 colors, the 256, a truecolor ramp and the text styles.
pub fn test_card(depth: Depth, term: &str) -> String {
    let mut out = String::new();
    let said = match depth {
        Depth::True => tr("the terminal shows 24-bit color").into_owned(),
        Depth::Colors256 => tr(&format!("the terminal shows 256 colors ({term})")).into_owned(),
        Depth::Colors16 => tr(&format!(
            "the terminal may show only 8 colors (TERM={term})"
        ))
        .into_owned(),
    };
    out.push_str(&format!("{said}\n\n"));
    for row in [0u8, 8] {
        for n in row..row + 8 {
            out.push_str(&format!("\x1b[48;5;{n}m{:^5}\x1b[0m", n));
        }
        out.push('\n');
    }
    out.push('\n');
    for row in 0..6u8 {
        for n in 0..36u8 {
            out.push_str(&format!("\x1b[48;5;{}m  \x1b[0m", 16 + row * 36 + n));
        }
        out.push('\n');
    }
    for n in 232..=255u8 {
        out.push_str(&format!("\x1b[48;5;{n}m   \x1b[0m"));
    }
    out.push_str("\n\n");
    // A hue ramp: smooth in truecolor, in steps otherwise.
    for step in 0..72u32 {
        let (r, g, b) = from_hue(f64::from(step) * 5.0);
        out.push_str(&format!("\x1b[48;2;{r};{g};{b}m \x1b[0m"));
    }
    out.push_str("  truecolor\n\n");
    let styles = [
        ("1", "bold"),
        ("2", "dim"),
        ("3", "italic"),
        ("4", "underline"),
        ("4:3", "curly underline"),
        ("4;58;2;255;64;64", "colored underline"),
        ("9", "strikethrough"),
        ("7", "reverse"),
    ];
    let line: Vec<String> = styles
        .iter()
        .map(|(sgr, name)| format!("\x1b[{sgr}m{}\x1b[0m", tr(name)))
        .collect();
    out.push_str(&line.join("  "));
    out.push('\n');
    out
}

/// A fully saturated color of `hue` degrees.
fn from_hue(hue: f64) -> Rgb {
    let x = 1.0 - ((hue / 60.0).rem_euclid(2.0) - 1.0).abs();
    let (r, g, b) = match (hue / 60.0) as u32 % 6 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    let channel = |c: f64| (c * 255.0).round() as u8;
    (channel(r), channel(g), channel(b))
}

/// The theme's colors by their `[colors]` key.
pub fn theme_rows(theme: &crate::theme::Theme) -> Vec<(&'static str, Paint)> {
    vec![
        ("ok", theme.ok),
        ("error", theme.error),
        ("muted", theme.muted),
        ("accent", theme.accent),
        ("dir", theme.dir),
        ("dir_anchor", theme.dir_anchor),
        ("dir_short", theme.dir_short),
        ("command", theme.command),
        ("unknown_command", theme.unknown_command),
        ("keyword", theme.keyword),
        ("option", theme.option),
        ("string", theme.string),
        ("variable", theme.variable),
        ("operator", theme.operator),
        ("comment", theme.comment),
        ("suggestion", theme.suggestion),
        ("prompt_bg", theme.prompt_bg),
        ("selection", theme.selection),
    ]
}

fn paint_text(paint: Paint) -> String {
    match paint {
        Paint::Fixed(n) => format!("{n} ({})", hex(xterm_rgb(n))),
        Paint::Rgb(r, g, b) => hex((r, g, b)),
    }
}

pub fn theme_card(theme: &crate::theme::Theme, painted: bool) -> String {
    let rows = theme_rows(theme);
    let width = rows.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for (name, paint) in rows {
        let value = paint_text(paint);
        match painted {
            true => out.push_str(&format!(
                "\x1b[{}m    \x1b[0m  {name:<width$}  {value:<16}  \x1b[{}m{}\x1b[0m\n",
                paint.bg_sgr(),
                paint.sgr(),
                tr("sample text")
            )),
            false => out.push_str(&format!("{name:<width$}  {value}\n")),
        }
    }
    out
}

pub fn color(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let painted = io.tty() && crate::error::no_color_unset();
    let depth = depth(
        &shell.var("COLORTERM").unwrap_or_default(),
        &shell.var("TERM").unwrap_or_default(),
    );
    let text = match &args[1..] {
        [] => return Err(ShellError::new("BUILTIN_USAGE", USAGE)),
        words => words.join(" "),
    };
    let out = match text.as_str() {
        "test" => test_card(depth, &shell.var("TERM").unwrap_or_default()),
        "theme" => theme_card(&crate::theme::current_theme(), painted),
        _ => {
            let Some(rgb) = parse(&text) else {
                let why = tr(&format!("color: not a color: {text}")).into_owned();
                writeln!(io.stderr, "{why}").map_err(io_error)?;
                return Ok(1);
            };
            describe(rgb, depth, painted)
        }
    };
    io.stdout.write_all(out.as_bytes()).map_err(io_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_read_in_every_spelling() {
        assert_eq!(parse("#ff8800"), Some((255, 136, 0)));
        assert_eq!(parse("FF8800"), Some((255, 136, 0)));
        assert_eq!(parse("#f80"), Some((255, 136, 0)));
        assert_eq!(parse("rgb(255, 136, 0)"), Some((255, 136, 0)));
        assert_eq!(parse("rgb(255 136 0)"), Some((255, 136, 0)));
        assert_eq!(parse("208"), Some((255, 135, 0)));
        assert_eq!(parse("rgb(256, 0, 0)"), None);
        assert_eq!(parse("255"), Some(xterm_rgb(255)));
        assert_eq!(parse("256"), None);
        assert_eq!(parse("999"), None);
        assert_eq!(parse("#999"), Some((153, 153, 153)));
        assert_eq!(parse("abc"), Some((170, 187, 204)));
        assert_eq!(parse("#12345"), None);
        assert_eq!(parse("orange"), None);
    }

    #[test]
    fn conversions_match_the_known_values() {
        let (h, s, l) = hsl((255, 136, 0));
        assert_eq!((h.round(), s.round(), l.round()), (32.0, 100.0, 50.0));
        assert_eq!(hsl((128, 128, 128)).1, 0.0);
        // The CSS reference values of pure red and white.
        let (l, c, h) = oklch((255, 0, 0));
        assert!(
            (l - 0.628).abs() < 0.001 && (c - 0.2577).abs() < 0.001,
            "{l} {c}"
        );
        assert!((h - 29.23).abs() < 0.05, "{h}");
        let (l, c, _) = oklch((255, 255, 255));
        assert!((l - 1.0).abs() < 0.001 && c < 0.001);
        assert_eq!(nearest((255, 136, 0)), 208);
        assert_eq!(nearest((0, 0, 0)), 16);
        assert_eq!(nearest((128, 128, 128)), 244);
    }

    #[test]
    fn piped_the_description_is_plain_text() {
        assert_eq!(
            describe((255, 136, 0), Depth::True, false),
            "#ff8800\nrgb(255, 136, 0)\nhsl(32, 100%, 50%)\noklch(0.744 0.181 56.5)\n256: 208 (#ff8700)\n"
        );
        let painted = describe((255, 136, 0), Depth::True, true);
        assert!(painted.starts_with("\x1b[48;2;255;136;0m        \x1b[0m  #ff8800\n"));
        let only_256 = describe((255, 136, 0), Depth::Colors256, true);
        assert!(only_256.starts_with("\x1b[48;5;208m"));
    }

    #[test]
    fn what_the_terminal_says_it_can() {
        assert_eq!(depth("truecolor", "xterm"), Depth::True);
        assert_eq!(depth("", "xterm-256color"), Depth::Colors256);
        assert_eq!(depth("", "linux"), Depth::Colors16);
        let card = test_card(Depth::True, "xterm");
        assert!(card.contains("\x1b[48;5;231m"));
        assert!(card.contains("\x1b[4:3m"));
    }

    #[test]
    fn the_theme_lists_every_color_key() {
        let card = theme_card(&crate::theme::Theme::DARK, false);
        assert_eq!(card.lines().count(), 18);
        assert!(card.lines().any(|line| line.starts_with("ok ")));
    }
}
