//! Colors and icons: `[colors]` (a theme plus per-role overrides, 256-color
//! numbers or `#rrggbb`) and the top-level `icons` mode of `config.toml`.

mod file;
mod palette;

use std::collections::HashMap;
use std::sync::Arc;

pub use file::{BASES, BUILTIN, ThemeFile, user_themes};
pub use palette::{Palette, xterm_rgb};

use hzksh_api::ui::{Colors, Role};

use crate::config::Config;

/// A foreground color: one of the 256 terminal colors or a truecolor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Fixed(u8),
    Rgb(u8, u8, u8),
}

impl Paint {
    /// `76`, or `"#5fd700"`.
    pub fn parse(value: &toml::Value) -> Option<Paint> {
        if let Some(number) = value.as_integer() {
            return u8::try_from(number).ok().map(Paint::Fixed);
        }
        let hex = value.as_str()?.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
        Some(Paint::Rgb(channel(0)?, channel(2)?, channel(4)?))
    }

    /// SGR parameters for the foreground, e.g. `38;5;76`.
    pub fn sgr(self) -> String {
        match self {
            Paint::Fixed(n) => format!("38;5;{n}"),
            Paint::Rgb(r, g, b) => format!("38;2;{r};{g};{b}"),
        }
    }

    /// SGR parameters for the background, e.g. `48;5;236`.
    pub fn bg_sgr(self) -> String {
        match self {
            Paint::Fixed(n) => format!("48;5;{n}"),
            Paint::Rgb(r, g, b) => format!("48;2;{r};{g};{b}"),
        }
    }

    /// Whether text on this color reads better dark than light.
    pub fn is_light(self) -> bool {
        let (r, g, b) = match self {
            Paint::Fixed(n) => xterm_rgb(n),
            Paint::Rgb(r, g, b) => (r, g, b),
        };
        let luma = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
        luma > 140.0
    }

    /// `text` in this color, then a reset.
    pub fn wrap(self, text: &str) -> String {
        format!("\x1b[{}m{text}\x1b[0m", self.sgr())
    }

    pub fn to_nu(self) -> nu_ansi_term::Color {
        match self {
            Paint::Fixed(n) => nu_ansi_term::Color::Fixed(n),
            Paint::Rgb(r, g, b) => nu_ansi_term::Color::Rgb(r, g, b),
        }
    }
}

/// Which glyphs the prompt and the completion menu may use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IconMode {
    /// Nerd Font icons.
    #[default]
    Nerd,
    /// No Nerd Font icons; other Unicode (❯, ⇡) stays.
    Unicode,
    /// ASCII only.
    Ascii,
}

impl IconMode {
    /// `icons = "unicode"`, or `mode` inside an `[icons]` table.
    pub fn from_config(config: &Config) -> Self {
        if crate::ui::screen_reader(config) {
            return IconMode::Ascii;
        }
        let value = config.table.get("icons");
        let mode = match value {
            Some(toml::Value::Table(table)) => table.get("mode").and_then(toml::Value::as_str),
            _ => value.and_then(toml::Value::as_str),
        };
        match mode {
            Some("unicode") => IconMode::Unicode,
            Some("ascii") => IconMode::Ascii,
            _ => IconMode::Nerd,
        }
    }

    /// The form of `icon` this mode draws.
    pub fn form(self, icon: &hzksh_api::icons::Icon) -> &'static str {
        match self {
            IconMode::Nerd => icon.nerd,
            IconMode::Unicode => icon.unicode,
            IconMode::Ascii => icon.ascii,
        }
    }

    /// `text` as this mode draws it: in ASCII mode the symbols segments use
    /// (`✘`, git's `⇣⇡`, arrows, `…`) become ASCII. Letters stay, so a
    /// branch or network named `café` keeps its name.
    pub fn text(self, text: &str) -> std::borrow::Cow<'_, str> {
        const SYMBOLS: [(char, &str); 10] = [
            ('✘', "x"),
            ('✔', "ok"),
            ('✓', "ok"),
            ('⇣', "v"),
            ('⇡', "^"),
            ('↓', "v"),
            ('↑', "^"),
            ('→', "->"),
            ('←', "<-"),
            ('…', "..."),
        ];
        if self != IconMode::Ascii || text.is_ascii() {
            return std::borrow::Cow::Borrowed(text);
        }
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match SYMBOLS.iter().find(|(symbol, _)| *symbol == c) {
                Some((_, ascii)) => out.push_str(ascii),
                None => out.push(c),
            }
        }
        std::borrow::Cow::Owned(out)
    }

    /// Whether `glyph` can be drawn in this mode.
    pub fn allows(self, glyph: &str) -> bool {
        match self {
            IconMode::Nerd => true,
            IconMode::Unicode => !glyph.chars().any(is_private_use),
            IconMode::Ascii => glyph.is_ascii(),
        }
    }
}

/// The icon mode plus the user's overrides from `[icons]` in `config.toml`
/// (`git_staged = "S"`), which win in every mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Icons {
    pub mode: IconMode,
    overrides: HashMap<&'static str, String>,
}

impl Icons {
    pub fn from_config(config: &Config) -> Self {
        let overrides = match config.table.get("icons") {
            Some(toml::Value::Table(table)) => table
                .iter()
                .filter_map(|(name, value)| {
                    let icon = hzksh_api::icons::find(name)?;
                    Some((icon.name, value.as_str()?.to_owned()))
                })
                .collect(),
            _ => HashMap::new(),
        };
        Self {
            mode: IconMode::from_config(config),
            overrides,
        }
    }

    /// What `icon` is drawn as.
    pub fn get(&self, icon: &hzksh_api::icons::Icon) -> &str {
        match self.overrides.get(icon.name) {
            Some(text) => text,
            None => self.mode.form(icon),
        }
    }

    /// Whether the user replaced `icon`.
    pub fn overridden(&self, icon: &hzksh_api::icons::Icon) -> bool {
        self.overrides.contains_key(icon.name)
    }

    /// The icon called `name` as drawn; empty for an unknown name.
    pub fn named(&self, name: &str) -> &str {
        hzksh_api::icons::find(name).map_or("", |icon| self.get(icon))
    }

    /// `text` with every named icon in it drawn as [`Icons::get`] says,
    /// then the symbols of ASCII mode swapped (see [`IconMode::text`]).
    pub fn render<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        let text = match text
            .chars()
            .any(|c| hzksh_api::icons::by_glyph(c).is_some())
        {
            false => std::borrow::Cow::Borrowed(text),
            true => std::borrow::Cow::Owned(
                text.chars()
                    .map(|c| match hzksh_api::icons::by_glyph(c) {
                        Some(icon) => self.get(icon).to_owned(),
                        None => c.to_string(),
                    })
                    .collect(),
            ),
        };
        match self.mode.text(&text) {
            std::borrow::Cow::Borrowed(_) => text,
            std::borrow::Cow::Owned(swapped) => std::borrow::Cow::Owned(swapped),
        }
    }

    /// A segment's icon as drawn: a named icon in its form for this mode
    /// (or the override), any other glyph only if the mode can show it.
    /// `None` when nothing is left to draw.
    pub fn icon(&self, glyph: &str) -> Option<String> {
        let named = glyph
            .chars()
            .any(|c| hzksh_api::icons::by_glyph(c).is_some());
        if !named && !self.mode.allows(glyph) {
            return None;
        }
        let drawn = self.render(glyph);
        (!drawn.is_empty()).then(|| drawn.into_owned())
    }
}

/// The icons of the loaded config, for output written away from the shell
/// (error lines, `hzksh doctor`, the steps of `hzksh update`).
static CURRENT: std::sync::RwLock<Option<Icons>> = std::sync::RwLock::new(None);

/// Makes `config`'s icons the ones [`current_icons`] returns.
pub fn set_current_icons(config: &Config) {
    if let Ok(mut current) = CURRENT.write() {
        *current = Some(Icons::from_config(config));
    }
}

/// The icons of the loaded config; Nerd Font before any is loaded.
pub fn current_icons() -> Icons {
    CURRENT
        .read()
        .ok()
        .and_then(|current| current.clone())
        .unwrap_or_default()
}

/// A named icon as drawn now, followed by a space; empty when there is
/// nothing to draw (the mode has no form for it).
pub fn icon_prefix(glyph: &str) -> String {
    let drawn = current_icons().render(glyph).into_owned();
    match drawn.is_empty() {
        true => drawn,
        false => format!("{drawn} "),
    }
}

/// Nerd Font icons live in the Private Use Areas.
fn is_private_use(c: char) -> bool {
    matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{10ffff}')
}

/// `LS_COLORS` set at startup when there is none, so `ls`, `tree` and path
/// completions come out colored: directories blue, links cyan, executables
/// green, archives red, images and video magenta, audio cyan.
pub const DEFAULT_LS_COLORS: &str = "rs=0:di=01;34:ln=01;36:mh=00:pi=40;33:so=01;35:do=01;35:\
bd=40;33;01:cd=40;33;01:or=40;31;01:mi=00:su=37;41:sg=30;43:ca=00:tw=30;42:ow=34;42:st=37;44:\
ex=01;32:*.tar=01;31:*.tgz=01;31:*.zip=01;31:*.gz=01;31:*.xz=01;31:*.zst=01;31:*.bz2=01;31:\
*.7z=01;31:*.rar=01;31:*.deb=01;31:*.rpm=01;31:*.jpg=01;35:*.jpeg=01;35:*.png=01;35:\
*.gif=01;35:*.svg=01;35:*.webp=01;35:*.bmp=01;35:*.ico=01;35:*.mp4=01;35:*.mkv=01;35:\
*.webm=01;35:*.mov=01;35:*.mp3=00;36:*.flac=00;36:*.ogg=00;36:*.wav=00;36";

/// Nerd Font icon for a file or directory in the completion menu.
pub fn file_icon(name: &str, is_dir: bool) -> &'static str {
    if is_dir {
        return match name {
            ".git" => "\u{e5fb}",
            ".github" => "\u{e5fd}",
            "node_modules" => "\u{e5fa}",
            _ => "\u{f07b}",
        };
    }
    match name {
        "Cargo.toml" | "Cargo.lock" => return "\u{e7a8}",
        "package.json" | "package-lock.json" => return "\u{e71e}",
        "Dockerfile" | "docker-compose.yml" | "compose.yaml" => return "\u{f308}",
        "Makefile" | "justfile" => return "\u{f489}",
        ".gitignore" | ".gitattributes" | ".gitmodules" => return "\u{f1d3}",
        "tsconfig.json" => return "\u{e69d}",
        "go.mod" | "go.sum" | "go.work" => return "\u{e627}",
        "composer.json" | "composer.lock" => return "\u{e783}",
        "bun.lockb" | "bun.lock" | "bunfig.toml" => return "\u{e76f}",
        _ => {}
    }
    let upper = name.to_ascii_uppercase();
    if upper.starts_with("README") {
        return "\u{f405}";
    }
    if upper.starts_with("LICENSE") || upper.starts_with("LICENCE") || upper == "COPYING" {
        return "\u{e60a}";
    }
    if name == ".env" || name.starts_with(".env.") {
        return "\u{f43d}";
    }
    if name.starts_with("tsconfig.") && name.ends_with(".json") {
        return "\u{e69d}";
    }
    let extension = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match extension.as_deref() {
        Some("rs") => "\u{e7a8}",
        Some("js" | "mjs" | "cjs" | "jsx") => "\u{e74e}",
        Some("ts" | "tsx" | "mts") => "\u{e628}",
        Some("vue") => "\u{e6a0}",
        Some("go") => "\u{e627}",
        Some("php") => "\u{e73d}",
        Some("py") => "\u{e73c}",
        Some("rb") => "\u{e739}",
        Some("lua") => "\u{e620}",
        Some("java" | "jar") => "\u{e738}",
        Some("c" | "h") => "\u{e61e}",
        Some("cpp" | "cc" | "hpp") => "\u{e61d}",
        Some("sh" | "bash") => "\u{f489}",
        Some("html" | "htm") => "\u{e736}",
        Some("css" | "scss" | "sass" | "less") => "\u{e749}",
        Some("json") => "\u{e60b}",
        Some("toml" | "yml" | "yaml" | "ini" | "conf" | "env") => "\u{e615}",
        Some("md") => "\u{f48a}",
        Some("txt" | "log") => "\u{f15c}",
        Some("lock") => "\u{f023}",
        Some("pdf") => "\u{f1c1}",
        Some("png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "bmp" | "ico") => "\u{f1c5}",
        Some("mp4" | "mkv" | "webm" | "mov") => "\u{f1c8}",
        Some("mp3" | "flac" | "ogg" | "wav") => "\u{f1c7}",
        Some(
            "zip" | "tar" | "gz" | "tgz" | "xz" | "zst" | "bz2" | "7z" | "rar" | "deb" | "rpm",
        ) => "\u{f410}",
        Some("sql" | "sqlite" | "db") => "\u{f1c0}",
        Some("kt" | "kts") => "\u{e634}",
        Some("swift") => "\u{e699}",
        Some("zig") => "\u{e6a9}",
        Some("ex" | "exs" | "heex") => "\u{e62d}",
        Some("dart") => "\u{e64c}",
        Some("svelte") => "\u{e697}",
        Some("tf" | "tfvars" | "hcl") => "\u{e69a}",
        Some("proto") => "\u{f40d}",
        Some("ttf" | "otf" | "woff" | "woff2") => "\u{e659}",
        Some("csv" | "tsv") => "\u{e64a}",
        Some("xls" | "xlsx" | "ods") => "\u{e6a6}",
        _ => "\u{f15b}",
    }
}

/// Every color the shell draws with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Prompt char after success / failure, and muted text (stale
    /// segments, the continuation mark).
    pub ok: Paint,
    pub error: Paint,
    pub muted: Paint,
    /// Current directory: its path, the bold last part, shortened parts.
    pub dir: Paint,
    pub dir_anchor: Paint,
    pub dir_short: Paint,
    /// Syntax highlighting.
    pub command: Paint,
    pub unknown_command: Paint,
    pub keyword: Paint,
    pub option: Paint,
    pub string: Paint,
    pub variable: Paint,
    pub operator: Paint,
    pub comment: Paint,
    /// Autosuggestion and completion descriptions.
    pub suggestion: Paint,
    /// Background of the `classic` prompt style.
    pub prompt_bg: Paint,
    /// The one highlight: the selected completion and its marker, the
    /// typed part of each candidate. Defaults to `dir_anchor`.
    pub accent: Paint,
    /// Background of the selected completion. Defaults to `prompt_bg`.
    pub selection: Paint,
}

impl Theme {
    pub const DARK: Theme = Theme {
        ok: Paint::Fixed(76),
        error: Paint::Fixed(196),
        muted: Paint::Fixed(244),
        dir: Paint::Fixed(31),
        dir_anchor: Paint::Fixed(39),
        dir_short: Paint::Fixed(103),
        command: Paint::Fixed(39),
        unknown_command: Paint::Fixed(196),
        keyword: Paint::Fixed(170),
        option: Paint::Fixed(110),
        string: Paint::Fixed(178),
        variable: Paint::Fixed(81),
        operator: Paint::Fixed(244),
        comment: Paint::Fixed(244),
        suggestion: Paint::Fixed(242),
        prompt_bg: Paint::Fixed(236),
        accent: Paint::Fixed(39),
        selection: Paint::Fixed(236),
    };

    /// Darker colors that read on a light background.
    pub const LIGHT: Theme = Theme {
        ok: Paint::Fixed(28),
        error: Paint::Fixed(160),
        muted: Paint::Fixed(245),
        dir: Paint::Fixed(25),
        dir_anchor: Paint::Fixed(19),
        dir_short: Paint::Fixed(60),
        command: Paint::Fixed(19),
        unknown_command: Paint::Fixed(160),
        keyword: Paint::Fixed(90),
        option: Paint::Fixed(25),
        string: Paint::Fixed(130),
        variable: Paint::Fixed(31),
        operator: Paint::Fixed(240),
        comment: Paint::Fixed(245),
        suggestion: Paint::Fixed(248),
        prompt_bg: Paint::Fixed(254),
        accent: Paint::Fixed(19),
        selection: Paint::Fixed(254),
    };

    /// The roles a palette gives: green for success, red for errors, and
    /// so on.
    fn from_palette(palette: &Palette) -> Theme {
        let named = |name: &str, fallbacks: &[&str]| palette.named(name, fallbacks);
        Theme {
            ok: named("green", &[]),
            error: named("red", &[]),
            muted: palette.muted,
            dir: named("blue", &["cyan"]),
            dir_anchor: named("cyan", &["blue"]),
            dir_short: palette.muted,
            command: named("cyan", &["blue"]),
            unknown_command: named("red", &[]),
            keyword: named("purple", &["pink", "blue"]),
            option: named("cyan", &["blue"]),
            string: named("yellow", &["orange"]),
            variable: named("orange", &["pink", "cyan"]),
            operator: palette.muted,
            comment: palette.muted,
            suggestion: palette.muted,
            prompt_bg: Theme::DARK.prompt_bg,
            accent: named("cyan", &["blue"]),
            selection: Theme::DARK.selection,
        }
    }

    /// The theme `[colors] theme` names (`dark`, `light`, a built-in theme
    /// or one of the user's files), then each color set in `[colors]`.
    pub fn from_config(config: &Config) -> Self {
        let colors = config.section("colors");
        let file = config.theme_file.as_ref();
        let named_base = colors
            .and_then(|t| t.get("theme"))
            .and_then(toml::Value::as_str);
        let light = match named_base {
            // The terminal's own background decides; dark when unknown.
            Some("auto") => crate::terminal::background_is_light().unwrap_or(false),
            _ => file.map_or(named_base == Some("light"), |file| file.light),
        };
        let mut base = if light { Theme::LIGHT } else { Theme::DARK };
        if let Some(palette) = file.and_then(|file| file.palette.as_ref()) {
            base = Theme {
                prompt_bg: base.prompt_bg,
                ..Theme::from_palette(palette)
            };
        }
        // The user's [colors] win over the theme file's.
        let pick = |key: &str, default: Paint| {
            colors
                .and_then(|t| t.get(key))
                .or_else(|| file.and_then(|file| file.colors.get(key)))
                .and_then(Paint::parse)
                .unwrap_or(default)
        };
        let dir_anchor = pick("dir_anchor", base.dir_anchor);
        let prompt_bg = pick("prompt_bg", base.prompt_bg);
        // Unless set, the accent is the directory's and the selection
        // the classic prompt's background: one less color to pick. A
        // command that exists is painted in the accent too.
        let accent = pick("accent", dir_anchor);
        Theme {
            accent,
            selection: pick("selection", prompt_bg),
            ok: pick("ok", base.ok),
            error: pick("error", base.error),
            muted: pick("muted", base.muted),
            dir: pick("dir", base.dir),
            dir_anchor,
            dir_short: pick("dir_short", base.dir_short),
            command: pick("command", accent),
            unknown_command: pick("unknown_command", base.unknown_command),
            keyword: pick("keyword", base.keyword),
            option: pick("option", base.option),
            string: pick("string", base.string),
            variable: pick("variable", base.variable),
            operator: pick("operator", base.operator),
            comment: pick("comment", base.comment),
            suggestion: pick("suggestion", base.suggestion),
            prompt_bg,
        }
    }
}

impl Theme {
    /// The color of a role plugins and messages use.
    pub fn role(&self, role: Role) -> Paint {
        match role {
            Role::Ok => self.ok,
            Role::Error => self.error,
            Role::Muted => self.muted,
            Role::Accent => self.accent,
            Role::Command => self.command,
            Role::Keyword => self.keyword,
            Role::Option => self.option,
            Role::String => self.string,
            Role::Variable => self.variable,
            Role::Selection => self.selection,
        }
    }

    /// SGR parameters of `role`: a background for `Selection`.
    pub fn role_sgr(&self, role: Role) -> String {
        match role {
            Role::Selection => self.role(role).bg_sgr(),
            _ => self.role(role).sgr(),
        }
    }

    /// The theme's colors when `color`, plain text otherwise.
    pub fn colors(&self, color: bool) -> Colors {
        match color {
            true => Colors::from_roles(|role| self.role_sgr(role)),
            false => Colors::default(),
        }
    }
}

/// The theme of the loaded config, for output written away from the
/// editor (error lines, `jobs`, `type`).
static CURRENT_THEME: std::sync::RwLock<Option<Theme>> = std::sync::RwLock::new(None);

pub fn set_current_theme(theme: Theme) {
    if let Ok(mut current) = CURRENT_THEME.write() {
        *current = Some(theme);
    }
}

/// The loaded theme; the dark one before any config is loaded.
pub fn current_theme() -> Theme {
    CURRENT_THEME
        .read()
        .ok()
        .and_then(|current| *current)
        .unwrap_or(Theme::DARK)
}

/// The colors segments are drawn with: their own, remapped to the theme's
/// palette, or the one the theme or `[colors.segments]` gives by name.
#[derive(Debug, Clone, Default)]
pub struct SegmentColors {
    remap: Option<Arc<[Paint; 256]>>,
    by_name: Arc<HashMap<String, Paint>>,
}

impl SegmentColors {
    pub fn from_config(config: &Config) -> Self {
        let file = config.theme_file.as_ref();
        let mut by_name = file.map(|file| file.segments.clone()).unwrap_or_default();
        let user = config
            .section("colors")
            .and_then(|colors| colors.get("segments"))
            .and_then(toml::Value::as_table);
        for (name, value) in user.into_iter().flatten() {
            if let Some(paint) = Paint::parse(value) {
                by_name.insert(name.clone(), paint);
            }
        }
        SegmentColors {
            remap: file
                .and_then(|file| file.palette.as_ref())
                .map(|palette| Arc::new(palette.table())),
            by_name: Arc::new(by_name),
        }
    }

    /// The color for segment `name`, which asked for terminal color `color`.
    pub fn paint(&self, name: &str, color: u8) -> Paint {
        if let Some(paint) = self.by_name.get(name) {
            return *paint;
        }
        match &self.remap {
            Some(table) => table[usize::from(color)],
            None => Paint::Fixed(color),
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Theme::DARK
    }
}

#[cfg(test)]
mod hex_tests {
    #[test]
    fn a_sign_is_not_a_hex_digit() {
        let paint = |text: &str| super::Paint::parse(&toml::Value::String(text.to_owned()));
        assert_eq!(paint("#+f+f+f"), None);
        assert!(paint("#0f0f0f").is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_mode_rewrites_symbols_only() {
        assert_eq!(IconMode::Ascii.text("main ⇣1⇡2 *1"), "main v1^2 *1");
        assert_eq!(IconMode::Ascii.text("✘127"), "x127");
        assert_eq!(IconMode::Ascii.text("café"), "café");
        assert_eq!(IconMode::Unicode.text("✘1"), "✘1");
        assert_eq!(IconMode::Nerd.text("⇡1"), "⇡1");
    }

    #[test]
    fn parses_256_and_truecolor() {
        assert_eq!(
            Paint::parse(&toml::Value::Integer(76)),
            Some(Paint::Fixed(76))
        );
        assert_eq!(
            Paint::parse(&toml::Value::String("#5fD700".into())),
            Some(Paint::Rgb(0x5f, 0xd7, 0))
        );
        assert_eq!(Paint::parse(&toml::Value::Integer(300)), None);
        assert_eq!(Paint::parse(&toml::Value::String("#12345".into())), None);
        assert_eq!(Paint::parse(&toml::Value::String("green".into())), None);
        assert_eq!(Paint::Rgb(1, 2, 3).wrap("x"), "\x1b[38;2;1;2;3mx\x1b[0m");
    }

    #[test]
    fn theme_then_overrides() {
        let config = Config::parse("[colors]\ntheme = \"light\"\ncommand = \"#00ff00\"\n").unwrap();
        let theme = Theme::from_config(&config);
        assert_eq!(theme.command, Paint::Rgb(0, 255, 0));
        assert_eq!(theme.keyword, Theme::LIGHT.keyword);
        assert_eq!(Theme::from_config(&Config::default()), Theme::DARK);
    }

    #[test]
    fn accent_and_selection_follow_until_set() {
        let follow = Config::parse("[colors]\ndir_anchor = 33\nprompt_bg = 235\n").unwrap();
        let theme = Theme::from_config(&follow);
        assert_eq!(
            (theme.accent, theme.selection),
            (Paint::Fixed(33), Paint::Fixed(235))
        );
        let own =
            Config::parse("[colors]\ndir_anchor = 33\naccent = 170\nselection = 237\n").unwrap();
        let theme = Theme::from_config(&own);
        assert_eq!(
            (theme.accent, theme.selection),
            (Paint::Fixed(170), Paint::Fixed(237))
        );
        assert_eq!(theme.role_sgr(Role::Selection), "48;5;237");
        assert_eq!(theme.role_sgr(Role::Accent), "38;5;170");
        let colors = theme.colors(true);
        assert_eq!(colors.paint(Role::Accent, "x"), "\x1b[38;5;170mx\x1b[0m");
        assert!(!theme.colors(false).enabled());
    }

    #[test]
    fn file_icons() {
        assert_eq!(file_icon("src", true), "\u{f07b}");
        assert_eq!(file_icon(".git", true), "\u{e5fb}");
        assert_eq!(file_icon("main.RS", false), "\u{e7a8}");
        assert_eq!(file_icon("Cargo.toml", false), "\u{e7a8}");
        assert_eq!(file_icon("archive.tar.gz", false), "\u{f410}");
        assert_eq!(file_icon("README", false), "\u{f405}");
        assert_eq!(file_icon("README.md", false), "\u{f405}");
        assert_eq!(file_icon("LICENSE-MIT", false), "\u{e60a}");
        assert_eq!(file_icon(".env.local", false), "\u{f43d}");
        assert_eq!(file_icon("tsconfig.build.json", false), "\u{e69d}");
        assert_eq!(file_icon("go.mod", false), "\u{e627}");
        assert_eq!(file_icon("bun.lockb", false), "\u{e76f}");
        assert_eq!(file_icon("App.kt", false), "\u{e634}");
        assert_eq!(file_icon("report.xlsx", false), "\u{e6a6}");
        assert_eq!(file_icon("notes", false), "\u{f15b}");
        let colors = lscolors::LsColors::from_string(DEFAULT_LS_COLORS);
        assert!(colors.style_for_str("photo.png").is_some());
    }

    #[test]
    fn icon_modes() {
        let nerd_branch = "\u{f126}";
        assert!(IconMode::Nerd.allows(nerd_branch));
        assert!(!IconMode::Unicode.allows(nerd_branch));
        assert!(IconMode::Unicode.allows("⇡"));
        assert!(!IconMode::Ascii.allows("⇡"));
        let config = Config::parse("icons = \"ascii\"\n").unwrap();
        assert_eq!(IconMode::from_config(&config), IconMode::Ascii);
    }

    #[test]
    fn output_icons_follow_the_mode() {
        use hzksh_api::icons::{MSG_ERROR, MSG_OK};
        let icons = |text: &str| Icons::from_config(&Config::parse(text).unwrap());
        assert_eq!(icons("").render(MSG_OK), MSG_OK);
        assert_eq!(icons("icons = \"unicode\"").render(MSG_OK), "✓");
        assert_eq!(icons("icons = \"ascii\"").render(MSG_OK), "ok");
        assert_eq!(icons("icons = \"unicode\"").render(MSG_ERROR), "");
        assert_eq!(icons("[icons]\nmsg_ok = \"+\"").render(MSG_OK), "+");
    }
}
