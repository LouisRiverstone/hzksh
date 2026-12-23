//! `hzksh design list` and `hzksh design show [name]`: the prompt designs,
//! drawn with sample segments in the current theme's colors.

use super::Env;
use crate::ShellError;
use crate::config::Config;
use crate::prompt::layout;
use crate::prompt::style::{self, DESIGNS, Design, Part, Side};
use crate::theme::{IconMode, Paint, SegmentColors, Theme};

const USAGE: &str = "usage:
  hzksh design list           every design, drawn in your colors
  hzksh design show [name]    one design (default: the current one)
  hzksh design export         your design's [prompt] keys as one file
  hzksh design import FILE    use the design in a file; your segments stay";

/// Default colors of the sample segments, as their plugins draw them.
const GIT: u8 = 76;
const NODE: u8 = 70;
const RUST: u8 = 37;
const TIME: u8 = 66;

/// Width the samples are drawn for.
pub const SAMPLE_WIDTH: usize = 90;

fn part(text: &str, color: Paint, bold: bool) -> Part {
    let weight = if bold { "1;" } else { "" };
    Part {
        styled: format!("\x1b[{weight}{}m{text}\x1b[0m", color.sgr()),
        plain: text.to_owned(),
        color,
        bold,
    }
}

/// A prompt drawn in `design` and `config`'s colors and icon mode, with a
/// typed command after the prompt char.
pub fn sample(design: &Design, config: &Config) -> String {
    let theme = Theme::from_config(config);
    let colors = SegmentColors::from_config(config);
    let icons = IconMode::from_config(config);
    let nerd = icons == IconMode::Nerd;
    let icon = |glyph: &str, text: &str| match nerd {
        true => format!("{glyph} {text}"),
        false => text.to_owned(),
    };
    let left = [
        part(
            &icon("\u{f07c}", "~/projects/hzksh"),
            theme.dir_anchor,
            true,
        ),
        part(
            &icon("\u{e725}", "main ⇡1 !2"),
            colors.paint("git", GIT),
            false,
        ),
    ];
    let right = [
        part(
            &icon("\u{e718}", "22.11.0"),
            colors.paint("node", NODE),
            false,
        ),
        part(
            &icon("\u{e7a8}", "1.92.0"),
            colors.paint("rust", RUST),
            false,
        ),
        part(
            &icon("\u{f017}", "12:00"),
            colors.paint("time", TIME),
            false,
        ),
    ];
    let draw = |parts: &[Part], side| {
        style::draw(design, parts, side, icons, theme.prompt_bg, theme.muted)
    };
    let right_line = match design.right_side {
        true => draw(&right, Side::Right),
        false => String::new(),
    };
    let left_line = draw(&left, Side::Left);
    let char = theme
        .ok
        .wrap(if icons == IconMode::Ascii { ">" } else { "❯" });
    let command = format!("{} status", theme.command.wrap("git"));
    if design.lines == 1 {
        return format!(
            "{}{char} {command}\n",
            layout(design, theme.muted, &left_line, "", SAMPLE_WIDTH)
        );
    }
    let top = match design.fill.is_empty() {
        true => {
            // Without a fill the right side sits at the end of the line.
            let text = layout(design, theme.muted, &left_line, "", SAMPLE_WIDTH);
            let (first, second) = text.split_once('\n').unwrap_or((&text, ""));
            let used = width(first) + width(&right_line);
            let gap = SAMPLE_WIDTH.saturating_sub(used).max(1);
            format!("{first}{}{right_line}\n{second}", " ".repeat(gap))
        }
        false => layout(design, theme.muted, &left_line, &right_line, SAMPLE_WIDTH),
    };
    format!("{top}{char} {command}\n")
}

fn width(text: &str) -> usize {
    use unicode_width::UnicodeWidthStr;
    style::strip_ansi(text).width()
}

fn current(env: &Env) -> Config {
    Config::load(&env.config_dir.join("config.toml")).0
}

pub(super) fn run(args: &[String], env: &Env) -> Result<(), ShellError> {
    let config = current(env);
    match args.first().map(String::as_str) {
        Some("list") | None => {
            for name in DESIGNS {
                let design = Design::preset(name).unwrap_or_default();
                println!("{name}\n{}", sample(&design, &config));
            }
            Ok(())
        }
        Some("show") => {
            let design = match args.get(1) {
                Some(name) => Design::preset(name).ok_or_else(|| {
                    ShellError::new(
                        "DESIGN_UNKNOWN",
                        format!("no design {name}; designs: {}", DESIGNS.join(", ")),
                    )
                })?,
                None => Design::from_table(config.section("prompt")),
            };
            print!("{}", sample(&design, &config));
            Ok(())
        }
        Some("export") => super::share::design_export(env),
        Some("import") => super::share::design_import(&args[1..], env),
        Some(_) => Err(ShellError::new("BUILTIN_USAGE", USAGE)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_design_draws_two_or_one_lines() {
        let config = Config::default();
        for name in DESIGNS {
            let design = Design::preset(name).unwrap();
            let text = style::strip_ansi(&sample(&design, &config));
            let lines = text.lines().count();
            assert_eq!(lines, usize::from(design.lines), "{name}: {text}");
            assert!(text.contains("git status"), "{name}");
        }
        let frame = style::strip_ansi(&sample(&Design::preset("frame").unwrap(), &config));
        assert!(frame.starts_with("╭─ "), "{frame}");
        assert!(frame.contains("╰─❯ git status"), "{frame}");
        assert!(frame.contains("──"), "the gap is filled: {frame}");
    }
}
