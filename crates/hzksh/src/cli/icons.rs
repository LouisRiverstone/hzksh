//! `hzksh icons`: every named icon as the shell draws it now, next to its
//! Nerd Font, Unicode and ASCII forms, to check the terminal's font and to
//! find the name for an override in `[icons]`.

use super::Env;
use crate::ShellError;
use crate::config::Config;
use crate::theme::Icons;
use hzksh_api::icons::ICONS;
use unicode_width::UnicodeWidthStr;

/// `text` padded with spaces to `width` columns.
fn pad(text: &str, width: usize) -> String {
    let room = width.saturating_sub(UnicodeWidthStr::width(text));
    format!("{text}{}", " ".repeat(room))
}

/// The table, one icon per line.
pub fn table(icons: &Icons) -> String {
    let name_width = ICONS.iter().map(|i| i.name.len()).max().unwrap_or(0);
    let mut out = format!(
        "\x1b[2m{}  now   nerd  unicode  ascii  marks\x1b[0m\n",
        pad("name", name_width)
    );
    for icon in ICONS {
        let mark = if icons.overridden(icon) { "*" } else { " " };
        out.push_str(&format!(
            "{}  {}{mark}  {}  {}  {}  \x1b[2m{}\x1b[0m\n",
            pad(icon.name, name_width),
            pad(icons.get(icon), 3),
            pad(icon.nerd, 4),
            pad(icon.unicode, 7),
            pad(icon.ascii, 5),
            icon.about,
        ));
    }
    out.push_str(&format!(
        "\n\x1b[2mmode: {}. * set in [icons] of config.toml, e.g. git_staged = \"S\". \
         Boxes in the nerd column: the terminal's font has no Nerd Font glyphs.\x1b[0m\n",
        format!("{:?}", icons.mode).to_lowercase()
    ));
    out
}

pub(super) fn run(args: &[String], env: &Env) -> Result<(), ShellError> {
    if let Some(extra) = args.first() {
        return Err(ShellError::new(
            "ICONS_USAGE",
            format!("unexpected {extra}; usage: hzksh icons"),
        ));
    }
    let config = Config::load(&env.config_dir.join("config.toml")).0;
    print!("{}", table(&Icons::from_config(&config)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_overrides_and_the_current_form() {
        let config = Config::parse("[icons]\nmode = \"ascii\"\ngit_staged = \"S\"\n").unwrap();
        let icons = Icons::from_config(&config);
        let out = table(&icons);
        let staged = out.lines().find(|l| l.starts_with("git_staged")).unwrap();
        assert!(staged.contains("S  *"), "{staged}");
        let ahead = out.lines().find(|l| l.starts_with("git_ahead")).unwrap();
        assert!(ahead.contains(" ^ "), "{ahead}");
        assert!(out.contains("mode: ascii"));
    }
}
