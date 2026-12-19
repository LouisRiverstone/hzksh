//! Prompt effects: short, one-time motion on the drawn prompt. Each one is
//! a list of frames a thread applies to the prompt state, asking the editor
//! to repaint after each; typing goes on meanwhile, and a new prompt ends
//! whatever was still running.

use std::time::Duration;

use unicode_width::UnicodeWidthChar;

use crate::config::Config;
use crate::theme::{Paint, xterm_rgb};

/// Which effects run: `[ui.effects]`, all off with `[ui] motion = false`,
/// without a terminal or with `NO_COLOR`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Effects {
    /// The first prompt of a session appears from left to right.
    pub intro: bool,
    /// After a long command its duration (and exit code) shows bold.
    pub long_command: bool,
    /// The prompt char shakes once when a command fails.
    pub error_shake: bool,
    /// A late segment fades in from muted.
    pub segment_fade: bool,
    /// Commands at least this long count as long: the duration segment's
    /// `threshold_ms`, so the pulse lands on the segment as it appears.
    pub long_after: Duration,
}

/// The duration segment's default threshold.
const LONG_AFTER: Duration = Duration::from_millis(3000);

impl Effects {
    pub fn from_config(config: &Config) -> Self {
        use std::io::IsTerminal;
        let on = std::io::stdout().is_terminal() && crate::error::no_color_unset();
        Effects::from_table(config, on)
    }

    /// The effects `config` turns on, when output may move (`on`).
    pub fn from_table(config: &Config, on: bool) -> Self {
        let long_after = config
            .section("plugins")
            .and_then(|plugins| plugins.get("duration"))
            .and_then(toml::Value::as_table)
            .and_then(|duration| duration.get("threshold_ms"))
            .and_then(toml::Value::as_integer)
            .and_then(|ms| u64::try_from(ms).ok())
            .map_or(LONG_AFTER, Duration::from_millis);
        if !on || !crate::ui::motion_enabled(config) {
            return Effects {
                long_after,
                ..Effects::default()
            };
        }
        let table = config
            .section("ui")
            .and_then(|ui| ui.get("effects"))
            .and_then(toml::Value::as_table);
        let flag = |key: &str| {
            table
                .and_then(|t| t.get(key))
                .and_then(toml::Value::as_bool)
                .unwrap_or(true)
        };
        Effects {
            intro: flag("intro"),
            long_command: flag("long_command"),
            error_shake: flag("error_shake"),
            segment_fade: flag("segment_fade"),
            long_after,
        }
    }
}

/// Statuses that are not a failure to point at: Ctrl+C (130) and a
/// suspended job (148).
pub fn is_failure(status: i32) -> bool {
    !matches!(status, 0 | 130 | 148)
}

/// One step of an effect, applied to the prompt state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Change {
    /// Share of each line shown, from the left; `None`: all of it.
    Reveal(Option<f32>),
    /// The prompt char one column to the right.
    Shake(bool),
    /// Duration and status segments in bold.
    Pulse(bool),
    /// One fade step less for the segment at `index` of a side.
    Fade { left: bool, index: usize },
}

/// A frame: wait, then apply.
pub type Frame = (Duration, Change);

/// Steps of a fade from muted to the segment's color.
pub const FADE_STEPS: u8 = 3;

/// The intro: lines uncovered from the left, fast then slowing down
/// (ease-out), 150 ms in all. Starts hidden.
pub fn intro_frames() -> Vec<Frame> {
    const STEPS: u8 = 5;
    let mut frames: Vec<Frame> = (1..STEPS)
        .map(|step| {
            let t = f32::from(step) / f32::from(STEPS);
            let eased = 1.0 - (1.0 - t) * (1.0 - t);
            (Duration::from_millis(30), Change::Reveal(Some(eased)))
        })
        .collect();
    frames.push((Duration::from_millis(30), Change::Reveal(None)));
    frames
}

/// The shake: right, back, right, back, 30 ms apart.
pub fn shake_frames() -> Vec<Frame> {
    [true, false, true, false]
        .into_iter()
        .map(|shifted| (Duration::from_millis(30), Change::Shake(shifted)))
        .collect()
}

/// The pulse settles after 400 ms.
pub fn pulse_frames() -> Vec<Frame> {
    vec![(Duration::from_millis(400), Change::Pulse(false))]
}

/// A fade: one step every 40 ms.
pub fn fade_frames(left: bool, index: usize) -> Vec<Frame> {
    (0..FADE_STEPS)
        .map(|_| (Duration::from_millis(40), Change::Fade { left, index }))
        .collect()
}

/// `from` moved `t` (0..=1) of the way to `to`. Between two of the 256
/// colors the result is the closest of them, so it draws everywhere.
pub fn blend(from: Paint, to: Paint, t: f32) -> Paint {
    let rgb = |paint: Paint| match paint {
        Paint::Fixed(n) => xterm_rgb(n),
        Paint::Rgb(r, g, b) => (r, g, b),
    };
    let ((r1, g1, b1), (r2, g2, b2)) = (rgb(from), rgb(to));
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| {
        let value = f32::from(a) + (f32::from(b) - f32::from(a)) * t;
        // In 0..=255 after the clamp: the cast cannot truncate.
        value.round().clamp(0.0, 255.0) as u8
    };
    let (r, g, b) = (mix(r1, r2), mix(g1, g2), mix(b1, b2));
    match (from, to) {
        (Paint::Fixed(_), Paint::Fixed(_)) => Paint::Fixed(closest_fixed((r, g, b))),
        _ => Paint::Rgb(r, g, b),
    }
}

/// The 256-color number nearest to `rgb`, skipping the 16 the terminal may
/// have redefined.
fn closest_fixed((r, g, b): (u8, u8, u8)) -> u8 {
    let distance = |n: u8| {
        let (r2, g2, b2) = xterm_rgb(n);
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
        d(r, r2) + d(g, g2) + d(b, b2)
    };
    (16..=255).min_by_key(|n| distance(*n)).unwrap_or(16)
}

/// The first `columns` columns of `text`, escape sequences kept so colors
/// stay right and the shown part draws exactly where it will stay.
pub fn reveal_line(text: &str, columns: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut used = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            out.push(c);
            if chars.peek() == Some(&'[') {
                for next in chars.by_ref() {
                    out.push(next);
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        let width = c.width().unwrap_or(0);
        if used + width > columns {
            break;
        }
        used += width;
        out.push(c);
    }
    out.push_str("\x1b[0m");
    out
}

/// Each line of `text` uncovered to `share` of its width.
pub fn reveal(text: &str, share: f32) -> String {
    text.split('\n')
        .map(|line| {
            let width = unicode_width::UnicodeWidthStr::width(
                crate::prompt::style::strip_ansi(line).as_str(),
            );
            // A share of a line width: small and positive.
            let shown = (width as f32 * share.clamp(0.0, 1.0)).ceil() as usize;
            reveal_line(line, shown)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_follow_motion_and_switches() {
        let all = Effects::from_table(&Config::default(), true);
        assert!(all.intro && all.long_command && all.error_shake && all.segment_fade);
        assert_eq!(all.long_after, LONG_AFTER);
        let off = Config::parse("[ui]\nmotion = false\n").unwrap();
        assert!(!Effects::from_table(&off, true).intro);
        assert!(!Effects::from_table(&Config::default(), false).error_shake);
        let one = Config::parse(
            "[ui.effects]\nerror_shake = false\n[plugins.duration]\nthreshold_ms = 10000\n",
        )
        .unwrap();
        let one = Effects::from_table(&one, true);
        assert!(!one.error_shake && one.intro);
        assert_eq!(one.long_after, Duration::from_secs(10));
        let documented = Config::parse(
            "[ui.effects]\nintro = false\nlong_command = false\nerror_shake = false\nsegment_fade = false\n",
        )
        .unwrap();
        assert!(documented.unknown_keys(&[]).is_empty());
    }

    #[test]
    fn failures_to_point_at() {
        assert!(is_failure(1) && is_failure(127));
        assert!(!is_failure(0) && !is_failure(130) && !is_failure(148));
    }

    #[test]
    fn frames_end_at_rest() {
        let intro = intro_frames();
        assert_eq!(intro.last().map(|f| f.1), Some(Change::Reveal(None)));
        let shares: Vec<f32> = intro
            .iter()
            .filter_map(|f| match f.1 {
                Change::Reveal(Some(share)) => Some(share),
                _ => None,
            })
            .collect();
        assert!(shares.windows(2).all(|w| w[0] < w[1]), "only grows");
        assert!(shares[0] > 0.25, "eases out: fast first");
        assert_eq!(
            shake_frames().last().map(|f| f.1),
            Some(Change::Shake(false))
        );
        assert_eq!(
            pulse_frames(),
            vec![(Duration::from_millis(400), Change::Pulse(false))]
        );
        assert_eq!(fade_frames(true, 2).len(), usize::from(FADE_STEPS));
        let total: Duration = intro.iter().map(|f| f.0).sum();
        assert_eq!(total, Duration::from_millis(150));
    }

    #[test]
    fn blends_between_colors() {
        assert_eq!(
            blend(Paint::Fixed(244), Paint::Fixed(76), 0.0),
            Paint::Fixed(244)
        );
        assert_eq!(
            blend(Paint::Fixed(244), Paint::Fixed(76), 1.0),
            Paint::Fixed(76)
        );
        let half = blend(Paint::Rgb(0, 0, 0), Paint::Rgb(200, 100, 50), 0.5);
        assert_eq!(half, Paint::Rgb(100, 50, 25));
        let mid = blend(Paint::Fixed(244), Paint::Fixed(76), 0.5);
        assert!(mid != Paint::Fixed(244) && mid != Paint::Fixed(76));
    }

    #[test]
    fn reveal_keeps_colors_and_width() {
        let line = "\x1b[38;5;31m~/src\x1b[0m \x1b[1mmain\x1b[0m";
        assert_eq!(reveal_line(line, 3), "\x1b[38;5;31m~/s\x1b[0m");
        assert_eq!(
            crate::prompt::style::strip_ansi(&reveal_line(line, 7)),
            "~/src m"
        );
        assert_eq!(
            reveal_line("日本", 3),
            "日\x1b[0m",
            "wide chars never cut in half"
        );
        let two = reveal("abcd\nxy", 0.5);
        assert_eq!(crate::prompt::style::strip_ansi(&two), "ab\nx");
        assert_eq!(
            crate::prompt::style::strip_ansi(&reveal("abcd", 1.0)),
            "abcd"
        );
    }
}
