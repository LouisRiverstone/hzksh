//! `hzksh theme list` and `hzksh theme show [name]`.

use std::io::IsTerminal;
use std::path::Path;

use super::Env;
use crate::ShellError;
use crate::config::Config;
use crate::theme::{BASES, BUILTIN, Paint, SegmentColors, Theme, user_themes};

const USAGE: &str = "usage:
  hzksh theme list           themes you can set in [colors] theme
  hzksh theme show [name]    a sample prompt in a theme (default: the current one)
  hzksh theme check [name] [--background '#rrggbb']
                             whether each color reads on the background
  hzksh theme export [name]  the theme (with your [colors] changes) as one file
  hzksh theme import FILE [name] [--force]
                             save a theme file and use it";

pub(crate) const THEME_LOW_CONTRAST: &str = "THEME_LOW_CONTRAST";

/// Contrast text needs (WCAG AA), and what hints get: suggestions,
/// comments, muted and shortened parts are meant to step back.
const TEXT: f64 = 4.5;
const HINT: f64 = 3.0;

fn rgb(paint: Paint) -> (u8, u8, u8) {
    match paint {
        Paint::Fixed(n) => crate::theme::xterm_rgb(n),
        Paint::Rgb(r, g, b) => (r, g, b),
    }
}

/// Relative luminance of an sRGB color (WCAG 2).
fn luminance(paint: Paint) -> f64 {
    let (r, g, b) = rgb(paint);
    let linear = |c: u8| {
        let c = f64::from(c) / 255.0;
        match c <= 0.040_45 {
            true => c / 12.92,
            false => ((c + 0.055) / 1.055).powf(2.4),
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// How far apart two colors are, from 1:1 (the same) to 21:1.
pub fn contrast(a: Paint, b: Paint) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn hex(paint: Paint) -> String {
    let (r, g, b) = rgb(paint);
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The background `config`'s theme is made for: its palette's, else a
/// typical one for its base.
fn default_background(config: &Config) -> Paint {
    let declared = config
        .theme_file
        .as_ref()
        .and_then(|file| file.palette.as_ref())
        .and_then(|palette| palette.background);
    let named = config
        .section("colors")
        .and_then(|colors| colors.get("theme"))
        .and_then(toml::Value::as_str);
    let light = named == Some("light") || config.theme_file.as_ref().is_some_and(|file| file.light);
    declared.unwrap_or(match light {
        true => Paint::Rgb(0xff, 0xff, 0xff),
        false => Paint::Rgb(0x1c, 0x1c, 0x1c),
    })
}

/// One line per color with its contrast, and how many fall short.
pub fn check(config: &Config, background: Option<Paint>) -> (String, usize) {
    let theme = Theme::from_config(config);
    let ground = background.unwrap_or_else(|| default_background(config));
    let roles = [
        ("command", theme.command, TEXT),
        ("unknown_command", theme.unknown_command, TEXT),
        ("keyword", theme.keyword, TEXT),
        ("option", theme.option, TEXT),
        ("string", theme.string, TEXT),
        ("variable", theme.variable, TEXT),
        ("operator", theme.operator, TEXT),
        ("ok", theme.ok, TEXT),
        ("error", theme.error, TEXT),
        ("dir", theme.dir, TEXT),
        ("dir_anchor", theme.dir_anchor, TEXT),
        ("accent", theme.accent, TEXT),
        ("comment", theme.comment, HINT),
        ("suggestion", theme.suggestion, HINT),
        ("muted", theme.muted, HINT),
        ("dir_short", theme.dir_short, HINT),
    ];
    let mut out = format!("on {}\n", hex(ground));
    let mut low = 0;
    let mut line = |name: &str, paint: Paint, on: Paint, needs: f64| {
        let ratio = contrast(paint, on);
        let mark = match ratio >= needs {
            true => "ok  ",
            false => {
                low += 1;
                "LOW "
            }
        };
        out.push_str(&format!(
            "{mark}{name:<16} {}  {ratio:>4.1}:1  (needs {needs}:1)\n",
            hex(paint)
        ));
    };
    for (name, paint, needs) in roles {
        line(name, paint, ground, needs);
    }
    line("selected", theme.accent, theme.selection, TEXT);
    (out, low)
}

/// Default colors of the segments in the sample, as their plugins draw them.
const GIT_DIRTY: u8 = 178;
const NODE: u8 = 70;
const RUST: u8 = 37;
const TIME: u8 = 66;

fn current(env: &Env) -> String {
    let (config, _) = Config::load(&env.config_dir.join("config.toml"));
    config
        .section("colors")
        .and_then(|colors| colors.get("theme"))
        .and_then(toml::Value::as_str)
        .unwrap_or("dark")
        .to_owned()
}

fn list(env: &Env) {
    let current = current(env);
    // The current theme: the check icon on a terminal with icons, else `*`.
    let check = match std::io::stdout().is_terminal() {
        true => crate::theme::current_icons()
            .render(hzksh_api::icons::MSG_OK)
            .into_owned(),
        false => String::new(),
    };
    let check = if check.is_empty() {
        "*".to_owned()
    } else {
        check
    };
    let mine = user_themes(&env.config_dir.join("themes"));
    let builtin = BASES
        .iter()
        .copied()
        .chain(BUILTIN.iter().map(|(name, _)| *name));
    for name in builtin {
        let marker = if name == current { check.as_str() } else { " " };
        let shadowed = if mine.iter().any(|m| m == name) {
            "  (yours replaces it)"
        } else {
            ""
        };
        println!("{marker} {name}{shadowed}");
    }
    for name in mine.iter().filter(|m| !BUILTIN.iter().any(|(b, _)| b == m)) {
        let marker = if *name == current {
            check.as_str()
        } else {
            " "
        };
        println!("{marker} {name}  (yours)");
    }
}

/// The theme `name` alone, as `[colors] theme = "<name>"` would load it.
fn load(name: &str, themes: &Path) -> Result<Config, ShellError> {
    let mut config = Config::parse(&format!("[colors]\ntheme = {name:?}\n"))?;
    config.resolve_theme(Some(themes))?;
    Ok(config)
}

/// Two prompts and a palette strip, drawn in `config`'s colors.
pub fn sample(config: &Config) -> String {
    let theme = Theme::from_config(config);
    let segments = SegmentColors::from_config(config);
    let bold = |paint: Paint, text: &str| format!("\x1b[1;{}m{text}\x1b[0m", paint.sgr());
    let line = [
        format!(
            "{}{}",
            theme.dir.wrap("~/projects/"),
            bold(theme.dir_anchor, "hzksh")
        ),
        segments.paint("git", GIT_DIRTY).wrap("main ⇡1 !2"),
        segments.paint("node", NODE).wrap("node 22.11.0"),
        segments.paint("rust", RUST).wrap("rust 1.92.0"),
        segments.paint("time", TIME).wrap("12:00"),
    ]
    .join("  ");
    let command = [
        theme.command.wrap("git"),
        "commit".to_owned(),
        theme.option.wrap("-m"),
        theme.string.wrap("\"fix\""),
        bold(theme.operator, "&&"),
        theme.command.wrap("echo"),
        theme.variable.wrap("$HOME"),
        theme.comment.wrap("# done"),
    ]
    .join(" ");
    let failed = format!(
        "{} {} {}",
        theme.error.wrap("❯"),
        bold(theme.unknown_command, "gti"),
        theme.suggestion.wrap("status"),
    );
    let swatches: String = config
        .theme_file
        .as_ref()
        .and_then(|file| file.palette.as_ref())
        .map(|palette| {
            palette
                .chromatic
                .iter()
                .map(|(name, paint)| format!("{} {name}  ", paint.wrap("██")))
                .collect()
        })
        .unwrap_or_default();
    let selected = format!(
        "\x1b[{};{}m❯ checkout\x1b[0m",
        theme.accent.sgr(),
        theme.selection.bg_sgr()
    );
    let menu = format!(
        "{selected}  cherry-pick  {}",
        theme.suggestion.wrap("switch branches")
    );
    let mut out = format!(
        "{line}\n{} {command}\n{failed}\n{menu}\n",
        theme.ok.wrap("❯")
    );
    if !swatches.is_empty() {
        out.push_str(&format!("{}\n", swatches.trim_end()));
    }
    out
}

fn check_named(
    args: &[String],
    background: Option<Paint>,
    env: &Env,
    themes: &Path,
) -> Result<(), ShellError> {
    let name = args.first().cloned().unwrap_or_else(|| current(env));
    let config = load(&name, themes)?;
    let (text, low) = check(&config, background);
    print!("{name} {text}");
    if low == 0 {
        return Ok(());
    }
    let colors = match low {
        1 => "1 color".to_owned(),
        n => format!("{n} colors"),
    };
    Err(ShellError::new(
        THEME_LOW_CONTRAST,
        format!("{name}: {colors} hard to read on this background; set them in [colors]"),
    ))
}

pub fn run(args: &[String], env: &Env) -> Result<(), ShellError> {
    let themes = env.config_dir.join("themes");
    match args.first().map(String::as_str) {
        Some("list") | None => {
            list(env);
            Ok(())
        }
        Some("show") => {
            let name = args.get(1).cloned().unwrap_or_else(|| current(env));
            let config = load(&name, &themes)?;
            print!("{name}\n{}", sample(&config));
            Ok(())
        }
        Some("check") => {
            let mut rest = args[1..].to_vec();
            let mut ground = None;
            if let Some(at) = rest.iter().position(|arg| arg == "--background") {
                let value = rest.get(at + 1).map(|v| toml::Value::String(v.clone()));
                let Some(paint) = value.as_ref().and_then(Paint::parse) else {
                    return Err(ShellError::new("BUILTIN_USAGE", USAGE));
                };
                ground = Some(paint);
                rest.drain(at..at + 2);
            }
            check_named(&rest, ground, env, &themes)
        }
        Some("export") => super::share::theme_export(&args[1..], env),
        Some("import") => super::share::theme_import(&args[1..], env),
        Some(_) => Err(ShellError::new("BUILTIN_USAGE", USAGE)),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn contrast_follows_wcag() {
        let black = Paint::Rgb(0, 0, 0);
        let white = Paint::Rgb(255, 255, 255);
        assert!((contrast(black, white) - 21.0).abs() < 0.01);
        assert!((contrast(white, white) - 1.0).abs() < 0.01);
        // #767676 on white is the classic 4.54:1.
        assert!((contrast(Paint::Rgb(0x76, 0x76, 0x76), white) - 4.54).abs() < 0.01);
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-theme-check-{}", std::process::id())),
        );
        let (text, low) = check(&load("dracula", &dir).unwrap(), None);
        assert!(text.starts_with("on #282a36\n"));
        assert_eq!(
            low,
            text.lines().filter(|line| line.starts_with("LOW")).count()
        );
    }

    use super::*;

    #[test]
    fn samples_use_the_theme_palette() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-theme-cli-{}", std::process::id())),
        );
        let dracula = load("dracula", &dir).unwrap();
        let text = sample(&dracula);
        assert!(
            text.contains("38;2;139;233;253mgit"),
            "commands in dracula's accent (cyan)"
        );
        assert!(
            text.contains("38;2;241;250;140mmain"),
            "dirty git in dracula yellow"
        );
        assert!(text.contains("\x1b[0m pink"));
        assert!(
            text.contains("38;2;139;233;253;48;2;68;71;90m❯ checkout"),
            "selected completion: dracula cyan on its prompt background"
        );
        let plain = sample(&load("dark", &dir).unwrap());
        assert!(plain.contains("38;5;178mmain"));
        assert!(load("nope", &dir).is_err());
    }
}
