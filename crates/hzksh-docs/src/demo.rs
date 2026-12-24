//! `hzksh-docs demo <hzksh binary> <out.svg>`: records a short scripted
//! session of hzksh in a pseudo-terminal and writes it as an animated SVG,
//! for the README. The session runs in a throwaway home with a sample
//! project, so nothing of the machine it is recorded on shows up.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use nix::pty::{Winsize, openpty};

const ROWS: u16 = 18;
const COLS: u16 = 92;
/// Delay between typed characters.
const TYPING: Duration = Duration::from_millis(65);
/// How long the last frame stays before the animation starts over.
const HOLD_END: f64 = 3.0;
/// Frames closer than this are merged into the later one.
const MERGE: f64 = 0.012;

const FONT_SIZE: f64 = 14.0;
const CELL_WIDTH: f64 = 8.4;
const LINE_HEIGHT: f64 = 20.0;
const PADDING: f64 = 18.0;
const BACKGROUND: &str = "#16181d";
const FOREGROUND: &str = "#d4d7de";

/// One step of the scripted session.
enum Step {
    /// Typed one character at a time.
    Type(&'static str),
    /// Sent at once (Enter, Tab, arrows).
    Keys(&'static str),
    Wait(u64),
}

const SCRIPT: &[Step] = &[
    Step::Wait(1400),
    Step::Type("cd projects/shop"),
    Step::Keys("\r"),
    Step::Wait(1300),
    Step::Type("git status --short"),
    Step::Keys("\r"),
    Step::Wait(1500),
    Step::Type("npm run "),
    Step::Wait(300),
    Step::Keys("\t"),
    Step::Wait(1800),
    Step::Keys("\x1b"),
    Step::Wait(150),
    Step::Keys("\x15"),
    Step::Wait(500),
    Step::Type("git s"),
    Step::Wait(1200),
    Step::Keys("\x1b[C"),
    Step::Wait(700),
    Step::Keys("\r"),
    Step::Wait(1500),
    Step::Type("ls src/missing"),
    Step::Keys("\r"),
    Step::Wait(1400),
    Step::Type("echo !$"),
    Step::Keys("\r"),
    Step::Wait(1600),
];

/// A run of cells with the same look.
#[derive(Debug, Clone, PartialEq)]
struct Run {
    col: u16,
    width: u16,
    text: String,
    fg: Option<String>,
    bg: Option<String>,
    bold: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Frame {
    rows: Vec<Vec<Run>>,
    cursor: Option<(u16, u16)>,
}

/// The sample project and settings the session runs with.
fn fixture() -> Result<PathBuf, String> {
    let home = std::env::temp_dir().join(format!("hzksh-demo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let write = |path: &str, text: &str| -> Result<(), String> {
        let path = home.join(path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
    };
    write(".hzkshrc", "# demo\n")?;
    write(
        ".config/hzksh/config.toml",
        "icons = \"unicode\"\n\n[update]\ncheck = false\n\n[prompt]\nright = [\"status\", \"duration\", \"node\", \"time\"]\n",
    )?;
    write(
        "projects/shop/package.json",
        "{\n  \"name\": \"shop\",\n  \"scripts\": {\n    \"dev\": \"vite\",\n    \"build\": \"vite build\",\n    \"test\": \"vitest run\",\n    \"lint\": \"eslint src\"\n  }\n}\n",
    )?;
    write("projects/shop/src/cart.ts", "export const total = 0;\n")?;
    write("projects/shop/src/checkout.ts", "export {};\n")?;
    let project = home.join("projects/shop");
    let git = |args: &[&str]| -> Result<(), String> {
        let status = Command::new("git")
            .args(["-c", "user.name=demo", "-c", "user.email=demo@example.com"])
            .args(args)
            .current_dir(&project)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("git: {e}"))?;
        match status.success() {
            true => Ok(()),
            false => Err(format!("git {args:?} failed")),
        }
    };
    git(&["init", "-q", "-b", "main"])?;
    git(&["add", "."])?;
    git(&["commit", "-q", "-m", "first"])?;
    write("projects/shop/src/cart.ts", "export const total = 42;\n")?;
    write("projects/shop/src/coupon.ts", "export {};\n")?;
    Ok(home)
}

/// Hex of a 256-color index, with a calm 16-color base.
fn palette(index: u8) -> String {
    const BASE: [&str; 16] = [
        "#2a2d35", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#c8ccd4",
        "#5c6370", "#ef8891", "#b5d99c", "#f0d197", "#8cc4f5", "#d7a1e7", "#7fcbd6", "#eef0f4",
    ];
    if let Some(hex) = BASE.get(usize::from(index)) {
        return (*hex).to_owned();
    }
    if index >= 232 {
        let level = 8 + 10 * (index - 232);
        return format!("#{level:02x}{level:02x}{level:02x}");
    }
    let cube = index - 16;
    let step = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
    format!(
        "#{:02x}{:02x}{:02x}",
        step(cube / 36),
        step(cube / 6 % 6),
        step(cube % 6)
    )
}

fn color(value: vt100::Color) -> Option<String> {
    match value {
        vt100::Color::Default => None,
        vt100::Color::Idx(index) => Some(palette(index)),
        vt100::Color::Rgb(r, g, b) => Some(format!("#{r:02x}{g:02x}{b:02x}")),
    }
}

fn snapshot(screen: &vt100::Screen) -> Frame {
    snapshot_sized(screen, ROWS, COLS)
}

fn snapshot_sized(screen: &vt100::Screen, height: u16, width: u16) -> Frame {
    let mut rows = Vec::with_capacity(usize::from(height));
    for row in 0..height {
        let mut runs: Vec<Run> = Vec::new();
        for col in 0..width {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let (mut fg, mut bg) = (color(cell.fgcolor()), color(cell.bgcolor()));
            if cell.inverse() {
                (fg, bg) = (
                    Some(bg.unwrap_or_else(|| BACKGROUND.to_owned())),
                    Some(fg.unwrap_or_else(|| FOREGROUND.to_owned())),
                );
            }
            if cell.dim() {
                fg = Some("#6b7180".to_owned());
            }
            let text = match cell.contents() {
                "" => " ",
                text => text,
            };
            let width = if cell.is_wide() { 2 } else { 1 };
            match runs.last_mut() {
                Some(run)
                    if run.fg == fg
                        && run.bg == bg
                        && run.bold == cell.bold()
                        && run.col + run.width == col =>
                {
                    run.text.push_str(text);
                    run.width += width;
                }
                _ => runs.push(Run {
                    col,
                    width,
                    text: text.to_owned(),
                    fg,
                    bg,
                    bold: cell.bold(),
                }),
            }
        }
        runs.retain(|run| run.bg.is_some() || !run.text.trim().is_empty());
        rows.push(runs);
    }
    let cursor = (!screen.hide_cursor()).then(|| screen.cursor_position());
    Frame { rows, cursor }
}

/// Feeds output to the terminal, answering cursor position queries the way
/// a terminal does, and keeps a frame per change.
struct Recorder {
    parser: vt100::Parser,
    started: Instant,
    frames: Vec<(f64, Frame)>,
}

impl Recorder {
    fn feed(&mut self, bytes: &[u8], at: Instant, answer: &mut File) {
        const QUERY: &[u8] = b"\x1b[6n";
        let mut rest = bytes;
        while let Some(at_query) = rest.windows(QUERY.len()).position(|w| w == QUERY) {
            self.parser.process(&rest[..at_query]);
            let (row, col) = self.parser.screen().cursor_position();
            let _ = write!(answer, "\x1b[{};{}R", row + 1, col + 1);
            rest = &rest[at_query + QUERY.len()..];
        }
        self.parser.process(rest);
        let frame = snapshot(self.parser.screen());
        let time = at.duration_since(self.started).as_secs_f64();
        match self.frames.last_mut() {
            Some((_, last)) if *last == frame => {}
            Some((last_time, last)) if time - *last_time < MERGE => *last = frame,
            _ => self.frames.push((time, frame)),
        }
    }

    /// Reads output for `wait`.
    fn pump(&mut self, output: &Receiver<(Instant, Vec<u8>)>, wait: Duration, answer: &mut File) {
        let until = Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match output.recv_timeout(left) {
                Ok((at, bytes)) => self.feed(&bytes, at, answer),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

fn record(binary: &Path, home: &Path) -> Result<Vec<(f64, Frame)>, String> {
    let size = Winsize {
        ws_row: ROWS,
        ws_col: COLS,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let pty = openpty(&size, None).map_err(|e| format!("openpty: {e}"))?;
    let slave: OwnedFd = pty.slave;
    let stdio = |fd: &OwnedFd| -> Result<Stdio, String> {
        Ok(Stdio::from(fd.try_clone().map_err(|e| e.to_string())?))
    };
    let mut command = Command::new(binary);
    command
        .env_clear()
        .env("HOME", home)
        .env("TERM", "xterm-256color")
        .env("LANG", "C.UTF-8")
        .env("USER", "demo")
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .current_dir(home)
        .stdin(stdio(&slave)?)
        .stdout(stdio(&slave)?)
        .stderr(stdio(&slave)?);
    // SAFETY: only async-signal-safe calls between fork and exec: a new
    // session with the pty (fd 0) as its controlling terminal.
    unsafe {
        command.pre_exec(|| {
            nix::unistd::setsid().map_err(std::io::Error::from)?;
            // The request's integer type differs between Linux and macOS.
            #[allow(clippy::useless_conversion)]
            let tiocsctty = nix::libc::TIOCSCTTY.into();
            if nix::libc::ioctl(0, tiocsctty, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("{}: {e}", binary.display()))?;
    drop(slave);
    let mut input = File::from(pty.master);
    let mut reader = input.try_clone().map_err(|e| e.to_string())?;
    let (sender, output) = channel();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        while let Ok(read) = reader.read(&mut buffer) {
            if read == 0
                || sender
                    .send((Instant::now(), buffer[..read].to_vec()))
                    .is_err()
            {
                break;
            }
        }
    });
    let mut recorder = Recorder {
        parser: vt100::Parser::new(
            std::num::NonZeroU16::new(ROWS).ok_or("rows")?,
            std::num::NonZeroU16::new(COLS).ok_or("cols")?,
            0,
        ),
        started: Instant::now(),
        frames: Vec::new(),
    };
    for step in SCRIPT {
        match step {
            Step::Wait(millis) => {
                recorder.pump(&output, Duration::from_millis(*millis), &mut input);
            }
            Step::Keys(keys) => {
                input
                    .write_all(keys.as_bytes())
                    .map_err(|e| e.to_string())?;
                recorder.pump(&output, TYPING, &mut input);
            }
            Step::Type(text) => {
                for c in text.chars() {
                    let mut buffer = [0u8; 4];
                    input
                        .write_all(c.encode_utf8(&mut buffer).as_bytes())
                        .map_err(|e| e.to_string())?;
                    recorder.pump(&output, TYPING, &mut input);
                }
            }
        }
    }
    let _ = input.write_all(b"exit\r");
    let _ = input.as_raw_fd();
    let _ = child.wait();
    Ok(recorder.frames)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn frame_svg(frame: &Frame, out: &mut String) {
    frame_svg_in(frame, FOREGROUND, out);
}

/// A frame, with `foreground` for text that has no color of its own.
fn frame_svg_in(frame: &Frame, foreground: &str, out: &mut String) {
    for (row, runs) in frame.rows.iter().enumerate() {
        let top = PADDING + row as f64 * LINE_HEIGHT;
        let baseline = top + LINE_HEIGHT * 0.72;
        for run in runs {
            let x = PADDING + f64::from(run.col) * CELL_WIDTH;
            let width = f64::from(run.width) * CELL_WIDTH;
            if let Some(bg) = &run.bg {
                let _ = write!(
                    out,
                    r#"<rect x="{x:.1}" y="{top:.1}" width="{width:.1}" height="{LINE_HEIGHT}" fill="{bg}"/>"#
                );
            }
            let text = run.text.trim_end();
            if text.is_empty() {
                continue;
            }
            let fill = run.fg.as_deref().unwrap_or(foreground);
            let weight = if run.bold {
                r#" font-weight="600""#
            } else {
                ""
            };
            let cells = text.chars().count().max(1) as f64;
            let length = (cells * CELL_WIDTH).min(width);
            let _ = write!(
                out,
                r#"<text x="{x:.1}" y="{baseline:.1}" fill="{fill}"{weight} textLength="{length:.1}" lengthAdjust="spacingAndGlyphs">{}</text>"#,
                escape(text)
            );
        }
    }
    if let Some((row, col)) = frame.cursor {
        let x = PADDING + f64::from(col) * CELL_WIDTH;
        let y = PADDING + f64::from(row) * LINE_HEIGHT + 2.0;
        let _ = write!(
            out,
            r#"<rect x="{x:.1}" y="{y:.1}" width="2" height="{:.1}" fill="{foreground}"/>"#,
            LINE_HEIGHT - 4.0
        );
    }
}

/// The frames side by side on a film strip that a CSS animation slides
/// under the window, one frame per step (no tweening).
fn svg(frames: &[(f64, Frame)]) -> String {
    let width = 2.0 * PADDING + f64::from(COLS) * CELL_WIDTH;
    let height = 2.0 * PADDING + f64::from(ROWS) * LINE_HEIGHT;
    let total = frames.last().map_or(1.0, |(time, _)| time + HOLD_END);
    let mut keyframes = String::new();
    for (index, (time, _)) in frames.iter().enumerate() {
        let percent = time / total * 100.0;
        let _ = write!(
            keyframes,
            "{percent:.3}%{{transform:translateX({:.1}px)}}",
            -(index as f64) * width
        );
    }
    let last = -((frames.len().saturating_sub(1)) as f64) * width;
    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width:.0}" height="{height:.0}" viewBox="0 0 {width:.0} {height:.0}" role="img" aria-label="hzksh: typing commands with the two-line prompt, completions and suggestions"><style>.film{{animation:play {total:.2}s steps(1,end) infinite}}@keyframes play{{{keyframes}100%{{transform:translateX({last:.1}px)}}}}@media (prefers-reduced-motion:reduce){{.film{{animation:none;transform:translateX({last:.1}px)}}}}text{{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,"DejaVu Sans Mono",monospace;font-size:{FONT_SIZE}px;white-space:pre}}</style><rect width="100%" height="100%" rx="8" fill="{BACKGROUND}"/><svg width="{width:.0}" height="{height:.0}"><g class="film">"#
    );
    for (index, (_, frame)) in frames.iter().enumerate() {
        let _ = write!(
            out,
            r#"<g transform="translate({:.1},0)">"#,
            index as f64 * width
        );
        frame_svg(frame, &mut out);
        out.push_str("</g>");
    }
    out.push_str("</g></svg></svg>\n");
    out
}

/// The first `key = "#rrggbb"` of a theme file.
fn theme_color(source: &str, key: &str) -> Option<String> {
    source.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key)
            .then(|| value.trim().trim_matches('"').to_owned())
            .filter(|value| value.starts_with('#'))
    })
}

/// `(name, background, foreground)` of every theme a picture is drawn of:
/// the two bases, then the bundled themes, each in its own colors.
pub fn themes() -> Vec<(String, String, String)> {
    let light = ("#fafaf7".to_owned(), "#2a2d35".to_owned());
    let dark = (BACKGROUND.to_owned(), FOREGROUND.to_owned());
    let mut found = vec![
        ("dark".to_owned(), dark.0.clone(), dark.1.clone()),
        ("light".to_owned(), light.0.clone(), light.1.clone()),
    ];
    for (name, source) in hzksh::theme::BUILTIN {
        let base = match source.contains("base = \"light\"") {
            true => &light,
            false => &dark,
        };
        found.push((
            (*name).to_owned(),
            theme_color(source, "background").unwrap_or_else(|| base.0.clone()),
            theme_color(source, "foreground").unwrap_or_else(|| base.1.clone()),
        ));
    }
    found
}

/// A still picture of `text` (a command's colored output), as wide as its
/// longest line. It is read on a terminal wider than any sample, so no
/// line wraps.
fn still(text: &str, background: &str, foreground: &str, label: &str) -> String {
    const READ_WIDTH: u16 = 240;
    let cols = READ_WIDTH;
    let text = text.trim_end_matches('\n');
    let rows = u16::try_from(text.lines().count().max(1)).unwrap_or(1);
    let (Some(height), Some(width)) = (
        std::num::NonZeroU16::new(rows),
        std::num::NonZeroU16::new(cols),
    ) else {
        return String::new();
    };
    let mut parser = vt100::Parser::new(height, width, 0);
    parser.process(text.replace('\n', "\r\n").as_bytes());
    let mut frame = snapshot_sized(parser.screen(), rows, cols);
    frame.cursor = None;
    // As wide as the longest line, not the whole terminal.
    let used = frame
        .rows
        .iter()
        .filter_map(|runs| runs.last())
        .map(|run| run.col + u16::try_from(run.text.trim_end().chars().count()).unwrap_or(0))
        .max()
        .unwrap_or(cols)
        .max(20);
    let width = 2.0 * PADDING + f64::from(used) * CELL_WIDTH;
    let height = 2.0 * PADDING + f64::from(rows) * LINE_HEIGHT;
    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width:.0}" height="{height:.0}" viewBox="0 0 {width:.0} {height:.0}" role="img" aria-label="{}"><style>text{{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,"DejaVu Sans Mono",monospace;font-size:{FONT_SIZE}px;white-space:pre}}</style><rect width="100%" height="100%" rx="8" fill="{background}"/>"#,
        escape(label)
    );
    frame_svg_in(&frame, foreground, &mut out);
    out.push_str("</svg>\n");
    out
}

/// `hzksh-docs shots <hzksh binary> <dir>`: a picture of every theme
/// (`theme-<name>.svg`, from `hzksh theme show`) and every prompt design
/// (`design-<name>.svg`, from `hzksh design show`), for the configuration
/// page. Icons are the Unicode ones: a browser has no Nerd Font.
pub fn shots(binary: &Path, out: &Path) -> Result<(), String> {
    let home = std::env::temp_dir().join(format!("hzksh-shots-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".config/hzksh")).map_err(|e| e.to_string())?;
    std::fs::write(
        home.join(".config/hzksh/config.toml"),
        "icons = \"unicode\"\n\n[update]\ncheck = false\n",
    )
    .map_err(|e| e.to_string())?;
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let capture = |args: &[&str]| -> Result<String, String> {
        let output = Command::new(binary)
            .args(args)
            .env("HOME", &home)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("NO_COLOR")
            .env("COLUMNS", COLS.to_string())
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("LC_ALL", "C.UTF-8")
            .output()
            .map_err(|e| format!("{}: {e}", binary.display()))?;
        match output.status.success() {
            true => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
            false => Err(format!(
                "{} {}: {}",
                binary.display(),
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        }
    };
    let mut written = 0;
    for (name, background, foreground) in themes() {
        let text = capture(&["theme", "show", &name])?;
        // The first line is the theme's name, which the caption already says.
        let text = text
            .split_once('\n')
            .map_or(text.as_str(), |(_, rest)| rest);
        let label =
            format!("The {name} theme: the prompt, highlighted commands, a list and the palette");
        let file = out.join(format!("theme-{name}.svg"));
        std::fs::write(&file, still(text, &background, &foreground, &label))
            .map_err(|e| format!("{}: {e}", file.display()))?;
        written += 1;
    }
    for name in hzksh::prompt::style::DESIGNS {
        let text = capture(&["design", "show", name])?;
        let label = format!("The {name} prompt design");
        let file = out.join(format!("design-{name}.svg"));
        std::fs::write(&file, still(&text, BACKGROUND, FOREGROUND, &label))
            .map_err(|e| format!("{}: {e}", file.display()))?;
        written += 1;
    }
    let _ = std::fs::remove_dir_all(&home);
    println!("{written} pictures in {}", out.display());
    Ok(())
}

pub fn run(binary: &Path, out: &Path) -> Result<(), String> {
    // The session starts in the demo home: a relative path would not resolve.
    let binary = binary
        .canonicalize()
        .map_err(|e| format!("{}: {e}", binary.display()))?;
    let binary = binary.as_path();
    let home = fixture()?;
    let frames = record(binary, &home);
    let _ = std::fs::remove_dir_all(&home);
    let frames = frames?;
    if frames.is_empty() {
        return Err("nothing was recorded".to_owned());
    }
    std::fs::write(out, svg(&frames)).map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "{} frames, {:.1}s, {}",
        frames.len(),
        frames.last().map_or(0.0, |f| f.0),
        out.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stills_are_as_wide_as_their_text_in_the_theme_colors() {
        let svg = still(
            "\x1b[31mred\x1b[0m line\nsecond\n",
            "#fdf6e3",
            "#586e75",
            "a <b>",
        );
        let long = still(&"x".repeat(120), "#000", "#fff", "long");
        // 120 columns kept on one line: 2 * 18 + 120 * 8.4.
        assert!(long.contains(r#"width="1044""#), "{long}");
        assert!(svg.contains(r##"fill="#fdf6e3""##));
        assert!(
            svg.contains(r##"fill="#586e75""##),
            "uncolored text in the foreground"
        );
        assert!(svg.contains(">red</text>"));
        assert!(svg.contains(r#"aria-label="a &lt;b&gt;""#));
        // 20 columns at least: 2 * 18 + 20 * 8.4.
        assert!(svg.contains(r#"width="204""#), "{svg}");
        let themes = themes();
        let solarized = themes
            .iter()
            .find(|(name, _, _)| name == "solarized-light")
            .unwrap();
        assert_eq!(
            (solarized.1.as_str(), solarized.2.as_str()),
            ("#fdf6e3", "#586e75")
        );
        assert_eq!(themes[0].0, "dark");
    }

    #[test]
    fn palette_covers_the_cube_and_grays() {
        assert_eq!(palette(1), "#e06c75");
        assert_eq!(palette(16), "#000000");
        assert_eq!(palette(231), "#ffffff");
        assert_eq!(palette(232), "#080808");
        assert_eq!(palette(160), "#d70000");
    }

    #[test]
    fn screens_become_runs() {
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(ROWS).unwrap(),
            std::num::NonZeroU16::new(COLS).unwrap(),
            0,
        );
        parser.process(b"\x1b[31mred\x1b[0m plain \x1b[1mbold");
        let frame = snapshot(parser.screen());
        let texts: Vec<(&str, Option<&str>, bool)> = frame.rows[0]
            .iter()
            .map(|r| (r.text.trim_end(), r.fg.as_deref(), r.bold))
            .collect();
        assert_eq!(texts[0], ("red", Some("#e06c75"), false));
        assert_eq!(texts[1], (" plain", None, false));
        assert_eq!(texts[2], ("bold", None, true));
        let svg = svg(&[(0.0, frame)]);
        assert!(svg.contains(">red</text>"));
        assert!(svg.contains("prefers-reduced-motion"));
    }
}
