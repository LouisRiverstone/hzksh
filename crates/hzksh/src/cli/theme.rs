//! `hzksh theme list` and `hzksh theme show [name]`.

use std::io::IsTerminal;
use std::path::Path;

use super::Env;
use crate::ShellError;
use crate::config::Config;
use crate::theme::{BASES, BUILTIN, Paint, SegmentColors, Theme, user_themes};

const USAGE: &str = "usage:
  hzksh theme list           themes you can set in [colors] theme
  hzksh theme show [name]    a sample prompt in a theme (default: the current one)";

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
        Some(_) => Err(ShellError::new("BUILTIN_USAGE", USAGE)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_use_the_theme_palette() {
        let dir = std::env::temp_dir().join(format!("hzksh-theme-cli-{}", std::process::id()));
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
