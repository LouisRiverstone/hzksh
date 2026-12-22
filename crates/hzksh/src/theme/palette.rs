//! A theme's named colors, and how any of the 256 terminal colors is drawn
//! with the closest of them.

use super::Paint;

/// The named colors of a theme file's `[palette]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    /// `(name, color)` of the chromatic entries: red, orange, yellow,
    /// green, cyan, blue, purple, pink (any subset).
    pub chromatic: Vec<(&'static str, Paint)>,
    pub foreground: Paint,
    pub muted: Paint,
    /// The terminal background the palette is made for, when it says.
    pub background: Option<Paint>,
}

/// Chromatic names a palette may define, in hue order.
pub const NAMES: [&str; 8] = [
    "red", "orange", "yellow", "green", "cyan", "blue", "purple", "pink",
];

/// Where each name sits on the hue circle, in degrees. A terminal color
/// goes to the name of nearest anchor: palettes tint their entries (a
/// bluish green, a greenish yellow), so comparing with the palette's own
/// hues would send a plain green to yellow.
const ANCHORS: [f32; 8] = [0.0, 30.0, 60.0, 110.0, 180.0, 220.0, 275.0, 325.0];

/// RGB of one of the 256 terminal colors (xterm defaults).
pub fn xterm_rgb(n: u8) -> (u8, u8, u8) {
    const BASIC: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match n {
        0..=15 => BASIC[usize::from(n)],
        16..=231 => {
            let i = n - 16;
            let level = |x: u8| LEVELS[usize::from(x)];
            (level(i / 36), level(i / 6 % 6), level(i % 6))
        }
        _ => {
            let gray = 8 + 10 * (n - 232);
            (gray, gray, gray)
        }
    }
}

/// `(hue in degrees, saturation, value)`, each of saturation and value 0..=1.
fn hsv((r, g, b): (u8, u8, u8)) -> (f32, f32, f32) {
    let (r, g, b) = (
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let saturation = if max > 0.0 { delta / max } else { 0.0 };
    if delta == 0.0 {
        return (0.0, saturation, max);
    }
    let hue = match max {
        m if m == r => 60.0 * ((g - b) / delta).rem_euclid(6.0),
        m if m == g => 60.0 * ((b - r) / delta + 2.0),
        _ => 60.0 * ((r - g) / delta + 4.0),
    };
    (hue, saturation, max)
}

fn hue_distance(a: f32, b: f32) -> f32 {
    let d = (a - b).abs();
    d.min(360.0 - d)
}

/// Below this saturation a color counts as a gray.
const GRAY: f32 = 0.25;

impl Palette {
    /// The palette color drawn in place of terminal color `n`: grays become
    /// the foreground or the muted color, other colors the entry of
    /// nearest hue.
    pub fn closest(&self, n: u8) -> Paint {
        let (hue, saturation, value) = hsv(xterm_rgb(n));
        if saturation < GRAY || self.chromatic.is_empty() {
            return match value >= 0.7 {
                true => self.foreground,
                false => self.muted,
            };
        }
        self.chromatic
            .iter()
            .filter_map(|(name, paint)| {
                let at = NAMES.iter().position(|n| n == name)?;
                Some((*paint, hue_distance(hue, ANCHORS[at])))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(self.foreground, |(paint, _)| paint)
    }

    /// `closest` for all 256 colors.
    pub fn table(&self) -> [Paint; 256] {
        let mut table = [Paint::Fixed(0); 256];
        for (n, slot) in (0..=255u8).zip(table.iter_mut()) {
            *slot = self.closest(n);
        }
        table
    }

    /// The entry called `name`, else the first of `fallbacks` defined.
    pub fn named(&self, name: &str, fallbacks: &[&str]) -> Paint {
        std::iter::once(name)
            .chain(fallbacks.iter().copied())
            .find_map(|wanted| {
                self.chromatic
                    .iter()
                    .find(|(have, _)| *have == wanted)
                    .map(|(_, paint)| *paint)
            })
            .unwrap_or(self.foreground)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette() -> Palette {
        Palette {
            chromatic: vec![
                ("red", Paint::Rgb(0xff, 0x55, 0x55)),
                ("yellow", Paint::Rgb(0xf1, 0xfa, 0x8c)),
                ("green", Paint::Rgb(0x50, 0xfa, 0x7b)),
                ("blue", Paint::Rgb(0xbd, 0x93, 0xf9)),
            ],
            foreground: Paint::Rgb(0xf8, 0xf8, 0xf2),
            muted: Paint::Rgb(0x62, 0x72, 0xa4),
            background: None,
        }
    }

    #[test]
    fn xterm_colors() {
        assert_eq!(xterm_rgb(76), (95, 215, 0));
        assert_eq!(xterm_rgb(196), (255, 0, 0));
        assert_eq!(xterm_rgb(244), (128, 128, 128));
        assert_eq!(xterm_rgb(9), (255, 0, 0));
    }

    #[test]
    fn terminal_colors_map_to_the_nearest_entry() {
        let palette = palette();
        assert_eq!(palette.closest(76), Paint::Rgb(0x50, 0xfa, 0x7b), "green");
        assert_eq!(palette.closest(196), Paint::Rgb(0xff, 0x55, 0x55), "red");
        assert_eq!(
            palette.closest(178),
            Paint::Rgb(0xf1, 0xfa, 0x8c),
            "gold → yellow"
        );
        assert_eq!(
            palette.closest(70),
            Paint::Rgb(0x50, 0xfa, 0x7b),
            "node green"
        );
        assert_eq!(
            palette.closest(39),
            Paint::Rgb(0xbd, 0x93, 0xf9),
            "no cyan: blue"
        );
        assert_eq!(palette.closest(244), palette.muted, "mid gray");
        assert_eq!(palette.closest(255), palette.foreground, "light gray");
        assert_eq!(palette.table()[31], palette.closest(31));
        assert_eq!(
            palette.named("cyan", &["blue"]),
            Paint::Rgb(0xbd, 0x93, 0xf9)
        );
    }
}
