//! `sysinfo [--json]`: the distribution, kernel, uptime, CPU, memory, the
//! disk of the current folder, terminal, shell, theme and font, in the
//! theme's colors; under WSL also its version and Windows'. Read from
//! `/proc`, `/sys` and config files (see [`crate::sysread`]): nothing runs,
//! except the one time Windows' version is asked to the registry and kept.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;
use crate::sysread::{Root, Space};
use crate::theme::{Icons, Theme};

const USAGE: &str = "usage: sysinfo [--json]";

/// WSL, when the shell runs in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wsl {
    pub version: u8,
    pub distro: String,
    pub wslg: Option<String>,
    pub windows: Option<String>,
}

/// Everything `sysinfo` shows; what could not be read is None.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub user: String,
    pub host: String,
    /// Pretty name and `ID` of the distribution.
    pub os: Option<(String, String)>,
    pub kernel: Option<String>,
    pub uptime: Option<u64>,
    pub cpu: Option<(String, usize)>,
    /// Total and available, in bytes.
    pub memory: Option<(u64, u64)>,
    pub disk: Option<(PathBuf, Space)>,
    pub terminal: Option<String>,
    pub shell: String,
    pub theme: String,
    pub font: Option<String>,
    /// `nerd`, `unicode` or `ascii`.
    pub icons: &'static str,
    pub wsl: Option<Wsl>,
    /// The graphics cards; under WSL with none, `/dev/dxg` stands for the
    /// Windows GPU.
    pub gpus: Vec<String>,
    pub dxg: bool,
    /// The machine's battery: charge in percent and state (`Discharging`).
    pub battery: Option<(u8, String)>,
}

/// What the environment says.
pub struct Env<'a> {
    pub root: &'a Root,
    pub vars: &'a dyn Fn(&str) -> Option<String>,
    pub cwd: &'a Path,
    pub theme: String,
    pub icons: &'static str,
    pub host: String,
    /// Windows' version, asked only under WSL.
    pub windows: &'a dyn Fn() -> Option<String>,
}

pub fn gather(env: &Env<'_>) -> Facts {
    let vars = env.vars;
    let distro = crate::wsl::distro(vars);
    let wsl = match (env.root.wsl(), distro) {
        (Some(version), Some(distro)) => Some(Wsl {
            version,
            distro,
            wslg: env.root.wslg(),
            windows: (env.windows)(),
        }),
        _ => None,
    };
    let data = hzksh_api::paths::data_home(vars);
    let font = match wsl.is_some() {
        true => windows_terminal_font(data.as_deref()),
        false => terminal_font(vars),
    };
    Facts {
        user: vars("USER").or_else(|| vars("LOGNAME")).unwrap_or_default(),
        host: env.host.clone(),
        os: env.root.os_release(),
        kernel: env.root.kernel(),
        uptime: env.root.uptime(),
        cpu: env.root.cpu(),
        memory: env.root.memory(),
        disk: crate::sysread::space(env.cwd).map(|space| (env.cwd.to_path_buf(), space)),
        terminal: terminal(vars),
        shell: format!("hzksh {}", env!("CARGO_PKG_VERSION")),
        theme: env.theme.clone(),
        font,
        icons: env.icons,
        wsl,
        gpus: env.root.gpus(),
        dxg: env.root.dxg(),
        battery: hzksh_seg_battery::charge(&env.root.path("/sys/class/power_supply"))
            .map(|charge| (charge.percent, charge.status)),
    }
}

/// The terminal by the variables it sets, with `TERM` beside.
pub fn terminal(vars: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let term = vars("TERM").filter(|term| !term.is_empty());
    let set = |name: &str| vars(name).is_some_and(|value| !value.is_empty());
    let name = match () {
        () if set("WT_SESSION") => Some("Windows Terminal".to_owned()),
        () if set("KITTY_WINDOW_ID") => Some("kitty".to_owned()),
        () if set("ALACRITTY_WINDOW_ID") => Some("Alacritty".to_owned()),
        () if set("WEZTERM_EXECUTABLE") => Some("WezTerm".to_owned()),
        () if set("KONSOLE_VERSION") => Some("Konsole".to_owned()),
        () if set("VTE_VERSION") => Some("GNOME Terminal (VTE)".to_owned()),
        () => vars("TERM_PROGRAM")
            .filter(|name| !name.is_empty())
            .map(|name| match vars("TERM_PROGRAM_VERSION") {
                Some(version) if !version.is_empty() => format!("{name} {version}"),
                _ => name,
            }),
    };
    match (name, term) {
        (Some(name), Some(term)) => Some(format!("{name} ({term})")),
        (name, term) => name.or(term),
    }
}

/// The font face in the first profile of Windows Terminal that sets one,
/// or in the profile `hzksh wsl profile` wrote. The folder must already be
/// known: no Windows program runs to find it.
pub fn windows_terminal_font(data: Option<&Path>) -> Option<String> {
    let local = crate::wsl::kept_windows_home(data)?.join("AppData/Local");
    let files = [
        "Packages/Microsoft.WindowsTerminal_8wekyb3d8bbwe/LocalState/settings.json",
        "Packages/Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe/LocalState/settings.json",
        "Microsoft/Windows Terminal/settings.json",
        "Microsoft/Windows Terminal/Fragments/hzksh/hzksh.json",
    ];
    files
        .iter()
        .find_map(|file| json_face(&std::fs::read_to_string(local.join(file)).ok()?))
}

/// The first `"face": "..."` of a Windows Terminal settings file (which
/// may hold comments, so it is not parsed as JSON).
fn json_face(text: &str) -> Option<String> {
    let at = text.find("\"face\"")?;
    let rest = text[at + 6..].trim_start().strip_prefix(':')?.trim_start();
    let value = rest.strip_prefix('"')?;
    let end = value.find('"')?;
    Some(value[..end].to_owned()).filter(|face| !face.is_empty())
}

/// The font of kitty, Alacritty, Ghostty or foot, from their config file.
pub fn terminal_font(vars: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let config = hzksh_api::paths::config_home(vars)?;
    let term = vars("TERM").unwrap_or_default();
    let set = |name: &str| vars(name).is_some_and(|value| !value.is_empty());
    let read = |file: &str| std::fs::read_to_string(config.join(file)).ok();
    let key_value = |text: &str, key: &str, separator: char| {
        text.lines().find_map(|line| {
            let (name, value) = line.trim().split_once(separator)?;
            (name.trim() == key).then(|| value.trim().trim_matches('"').to_owned())
        })
    };
    if set("KITTY_WINDOW_ID") || term == "xterm-kitty" {
        let text = read("kitty/kitty.conf")?;
        return text.lines().find_map(|line| {
            let value = line.trim().strip_prefix("font_family")?;
            Some(value.trim().to_owned()).filter(|face| !face.is_empty())
        });
    }
    if vars("TERM_PROGRAM").as_deref() == Some("ghostty") || term == "xterm-ghostty" {
        return key_value(&read("ghostty/config")?, "font-family", '=');
    }
    if set("ALACRITTY_WINDOW_ID") || term == "alacritty" {
        let text = read("alacritty/alacritty.toml")?;
        let table: toml::Table = text.parse().ok()?;
        let font = table.get("font")?.get("normal")?.get("family")?;
        return font.as_str().map(str::to_owned);
    }
    if term.starts_with("foot") {
        let value = key_value(&read("foot/foot.ini")?, "font", '=')?;
        return value.split([':', ',']).next().map(str::to_owned);
    }
    None
}

/// The label of each row, as drawn and as the JSON key.
const ROWS: [(&str, &str); 14] = [
    ("os", "\u{f17c}"),
    ("kernel", "\u{f013}"),
    ("uptime", "\u{f017}"),
    ("cpu", "\u{f4bc}"),
    ("gpu", "\u{f08ae}"),
    ("memory", "\u{f035b}"),
    ("disk", "\u{f0a0}"),
    ("battery", "\u{f0079}"),
    ("terminal", "\u{f489}"),
    ("shell", "\u{f120}"),
    ("theme", "\u{f53f}"),
    ("font", "\u{f031}"),
    ("wsl", "\u{f17a}"),
    ("windows", "\u{f17a}"),
];

/// `8.0 GB of 16.0 GB (50%)`.
fn share(used: u64, total: u64, percent: u64) -> String {
    let used = super::sizes::size_label(used);
    let total = super::sizes::size_label(total);
    tr(&format!("{used} of {total} ({percent}%)")).into_owned()
}

/// The battery's state in words, from what `/sys` writes.
fn battery_state(status: &str) -> Option<String> {
    let state = match status {
        "Charging" => "charging",
        "Discharging" => "discharging",
        "Full" => "full",
        "Not charging" => "not charging",
        _ => return None,
    };
    Some(tr(state).into_owned())
}

fn icon_label(icons: &str) -> String {
    let label = match icons {
        "unicode" => "Unicode icons",
        "ascii" => "ASCII icons",
        _ => "Nerd Font icons",
    };
    tr(label).into_owned()
}

/// Each row's key and value, in order; rows with nothing to say left out.
/// The flag marks a value past 90%, painted as an error.
pub fn rows(facts: &Facts) -> Vec<(&'static str, String, bool)> {
    let mut rows = Vec::new();
    let mut push = |key: &'static str, value: Option<String>, full: bool| {
        if let Some(value) = value {
            rows.push((key, value, full));
        }
    };
    push("os", facts.os.as_ref().map(|(name, _)| name.clone()), false);
    push("kernel", facts.kernel.clone(), false);
    push("uptime", facts.uptime.map(hzksh_seg_uptime::human), false);
    push(
        "cpu",
        facts
            .cpu
            .as_ref()
            .map(|(model, threads)| match model.is_empty() {
                true => tr(&format!("{threads} threads")).into_owned(),
                false => tr(&format!("{model} ({threads} threads)")).into_owned(),
            }),
        false,
    );
    let gpu = match (facts.gpus.is_empty(), facts.dxg) {
        (false, _) => Some(facts.gpus.join(", ")),
        (true, true) => Some(tr("the Windows GPU, through WSL (dxg)").into_owned()),
        (true, false) => None,
    };
    push("gpu", gpu, false);
    if let Some((total, available)) = facts.memory {
        let used = total.saturating_sub(available);
        let percent = (used * 100).checked_div(total).unwrap_or(0);
        push("memory", Some(share(used, total, percent)), percent >= 90);
    }
    if let Some((path, space)) = &facts.disk {
        let percent = space.percent();
        let value = format!(
            "{}  {}",
            share(space.used, space.used + space.available, percent),
            path.display()
        );
        push("disk", Some(value), percent >= 90);
    }
    push(
        "battery",
        facts
            .battery
            .as_ref()
            .map(|(percent, status)| match battery_state(status) {
                Some(state) => format!("{percent}% ({state})"),
                None => format!("{percent}%"),
            }),
        facts
            .battery
            .as_ref()
            .is_some_and(|(percent, status)| *percent <= 10 && status != "Charging"),
    );
    push("terminal", facts.terminal.clone(), false);
    push("shell", Some(facts.shell.clone()), false);
    push("theme", Some(facts.theme.clone()), false);
    let icons = icon_label(facts.icons);
    push(
        "font",
        Some(match &facts.font {
            Some(font) => format!("{font} ({icons})"),
            None => icons,
        }),
        false,
    );
    if let Some(wsl) = &facts.wsl {
        let mut value = format!("WSL {} ({})", wsl.version, wsl.distro);
        if let Some(wslg) = &wsl.wslg {
            value.push_str(&format!(", WSLg {wslg}"));
        }
        push("wsl", Some(value), false);
        push("windows", wsl.windows.clone(), false);
    }
    rows
}

/// The card: `user@host`, a rule, then each row; painted, with the theme's
/// colors and (as the icon mode allows) an icon on each row.
pub fn render(facts: &Facts, painted: bool, theme: &Theme, icons: &Icons) -> String {
    let rows = rows(facts);
    let labels: Vec<String> = rows.iter().map(|(key, ..)| tr(key).into_owned()).collect();
    let width = labels
        .iter()
        .map(|label| unicode_width::UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or(0);
    let title = format!("{}@{}", facts.user, facts.host);
    let mut out = String::new();
    let logo = facts
        .os
        .as_ref()
        .map(|(_, id)| hzksh_seg_os_icon::icon(id))
        .and_then(|glyph| icons.icon(glyph));
    match (painted, logo) {
        (true, Some(logo)) => out.push_str(&format!(
            "\x1b[{}m{logo} \x1b[1m{title}\x1b[0m\n",
            theme.accent.sgr()
        )),
        (true, None) => out.push_str(&format!("\x1b[1;{}m{title}\x1b[0m\n", theme.accent.sgr())),
        (false, _) => out.push_str(&format!("{title}\n")),
    }
    out.push_str(&"─".repeat(unicode_width::UnicodeWidthStr::width(title.as_str()).max(8)));
    out.push('\n');
    for ((key, value, full), label) in rows.iter().zip(&labels) {
        let pad = width - unicode_width::UnicodeWidthStr::width(label.as_str());
        if !painted {
            out.push_str(&format!("{label}{}  {value}\n", " ".repeat(pad)));
            continue;
        }
        let glyph = ROWS
            .iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, glyph)| icons.icon(glyph))
            .map(|glyph| format!("{glyph} "))
            .unwrap_or_default();
        let value = match full {
            true => format!("\x1b[{}m{value}\x1b[0m", theme.error.sgr()),
            false => value.clone(),
        };
        out.push_str(&format!(
            "\x1b[{}m{glyph}{label}\x1b[0m{}  {value}\n",
            theme.accent.sgr(),
            " ".repeat(pad)
        ));
    }
    out
}

/// The facts as one JSON object; what could not be read is null.
pub fn json(facts: &Facts) -> String {
    let os = facts.os.as_ref();
    let value = serde_json::json!({
        "user": facts.user,
        "host": facts.host,
        "os": os.map(|(name, _)| name),
        "os_id": os.map(|(_, id)| id),
        "kernel": facts.kernel,
        "uptime_seconds": facts.uptime,
        "cpu": facts.cpu.as_ref().map(|(model, _)| model),
        "cpu_threads": facts.cpu.as_ref().map(|(_, threads)| threads),
        "memory_total": facts.memory.map(|(total, _)| total),
        "memory_available": facts.memory.map(|(_, available)| available),
        "disk_path": facts.disk.as_ref().map(|(path, _)| path.display().to_string()),
        "disk_total": facts.disk.as_ref().map(|(_, space)| space.total),
        "disk_used": facts.disk.as_ref().map(|(_, space)| space.used),
        "disk_available": facts.disk.as_ref().map(|(_, space)| space.available),
        "terminal": facts.terminal,
        "shell": facts.shell,
        "theme": facts.theme,
        "font": facts.font,
        "icons": facts.icons,
        "gpus": facts.gpus,
        "wsl_gpu": facts.dxg,
        "battery_percent": facts.battery.as_ref().map(|(percent, _)| percent),
        "battery_status": facts.battery.as_ref().map(|(_, status)| status),
        "wsl": facts.wsl.as_ref().map(|wsl| serde_json::json!({
            "version": wsl.version,
            "distro": wsl.distro,
            "wslg": wsl.wslg,
            "windows": wsl.windows,
        })),
    });
    format!("{value:#}\n")
}

/// `[colors] theme`, `dark` when unset.
fn theme_name(shell: &Shell) -> String {
    shell
        .config
        .section("colors")
        .and_then(|colors| colors.get("theme"))
        .and_then(toml::Value::as_str)
        .unwrap_or("dark")
        .to_owned()
}

pub fn sysinfo(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let as_json = match &args[1..] {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => return Err(ShellError::new("BUILTIN_USAGE", USAGE)),
    };
    let icons = crate::theme::current_icons();
    let icon_mode = match icons.mode {
        crate::theme::IconMode::Nerd => "nerd",
        crate::theme::IconMode::Unicode => "unicode",
        crate::theme::IconMode::Ascii => "ascii",
    };
    let data = hzksh_api::paths::data_home(&|name| shell.var(name));
    let windows = || crate::wsl::kept_windows_version(data.as_deref(), false);
    let vars = |name: &str| shell.var(name);
    let root = Root::real();
    let facts = gather(&Env {
        root: &root,
        vars: &vars,
        cwd: &shell.cwd,
        theme: theme_name(shell),
        icons: icon_mode,
        host: crate::config::this_host(),
        windows: &windows,
    });
    let out = match as_json {
        true => json(&facts),
        false => {
            let painted = io.tty() && crate::error::no_color_unset();
            render(&facts, painted, &crate::theme::current_theme(), &icons)
        }
    };
    io.stdout.write_all(out.as_bytes()).map_err(io_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysread::fake;

    fn wsl_root(name: &str) -> (Root, hzksh_testdir::TempDir) {
        fake(
            name,
            &[
                (
                    "/etc/os-release",
                    "PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\n",
                ),
                (
                    "/proc/sys/kernel/osrelease",
                    "6.6.87.2-microsoft-standard-WSL2\n",
                ),
                ("/proc/uptime", "11520.42 1.0\n"),
                (
                    "/proc/cpuinfo",
                    "processor\t: 0\nmodel name\t: Test CPU\nprocessor\t: 1\n",
                ),
                (
                    "/proc/meminfo",
                    "MemTotal: 16777216 kB\nMemAvailable: 1048576 kB\n",
                ),
                (
                    "/proc/version",
                    "Linux version 6.6.87.2-microsoft-standard-WSL2\n",
                ),
                ("/mnt/wslg/versions.txt", "WSLg ( x86_64 ): 1.0.66\n"),
                ("/dev/dxg", ""),
                ("/sys/class/power_supply/BAT1/type", "Battery\n"),
                ("/sys/class/power_supply/BAT1/capacity", "8\n"),
                ("/sys/class/power_supply/BAT1/status", "Discharging\n"),
            ],
        )
    }

    fn env_var(name: &str) -> Option<String> {
        match name {
            "WSL_DISTRO_NAME" => Some("Ubuntu".to_owned()),
            "USER" => Some("me".to_owned()),
            "TERM" => Some("xterm-256color".to_owned()),
            "WT_SESSION" => Some("1".to_owned()),
            _ => None,
        }
    }

    #[test]
    fn the_card_says_what_the_system_is() {
        let (root, dir) = wsl_root("card");
        let windows = || Some("Windows 11 Pro 24H2 (build 26100)".to_owned());
        let facts = gather(&Env {
            root: &root,
            vars: &env_var,
            cwd: &dir,
            theme: "nord".to_owned(),
            icons: "unicode",
            host: "box".to_owned(),
            windows: &windows,
        });
        assert_eq!(facts.cpu, Some(("Test CPU".to_owned(), 2)));
        assert_eq!(
            facts.terminal.as_deref(),
            Some("Windows Terminal (xterm-256color)")
        );
        let card = render(&facts, false, &Theme::DARK, &Icons::default());
        let lines: Vec<&str> = card.lines().collect();
        assert_eq!(lines[0], "me@box");
        assert!(lines.contains(&"os        Ubuntu 24.04.1 LTS"), "{card}");
        assert!(lines.contains(&"uptime    3h 12m"), "{card}");
        assert!(lines.contains(&"cpu       Test CPU (2 threads)"), "{card}");
        assert!(
            lines.contains(&"memory    15.0 GB of 16.0 GB (93%)"),
            "{card}"
        );
        assert!(lines.contains(&"theme     nord"), "{card}");
        assert!(
            lines.contains(&"gpu       the Windows GPU, through WSL (dxg)"),
            "{card}"
        );
        assert!(lines.contains(&"battery   8% (discharging)"), "{card}");
        assert!(lines.contains(&"font      Unicode icons"), "{card}");
        assert!(
            lines.contains(&"wsl       WSL 2 (Ubuntu), WSLg 1.0.66"),
            "{card}"
        );
        assert!(
            lines.contains(&"windows   Windows 11 Pro 24H2 (build 26100)"),
            "{card}"
        );
        // Painted: the memory past 90% in the error color, icons by mode.
        let painted = render(&facts, true, &Theme::DARK, &Icons::default());
        assert!(painted.contains(&format!("\x1b[{}m15.0 GB", Theme::DARK.error.sgr())));
        assert!(painted.contains("\u{f035b} "));
        let value: serde_json::Value = serde_json::from_str(&json(&facts)).unwrap();
        assert_eq!(value["os_id"], "ubuntu");
        assert_eq!(value["cpu_threads"], 2);
        assert_eq!(value["wsl"]["windows"], "Windows 11 Pro 24H2 (build 26100)");
        assert!(value["disk_total"].as_u64().is_some());
        assert_eq!(value["wsl_gpu"], true);
        assert_eq!(value["gpus"], serde_json::json!([]));
        assert_eq!(value["battery_percent"], 8);
        assert_eq!(value["battery_status"], "Discharging");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn outside_wsl_windows_is_never_asked() {
        let (root, dir) = wsl_root("native");
        let asked = std::cell::Cell::new(false);
        let windows = || {
            asked.set(true);
            None
        };
        let vars = |name: &str| (name != "WSL_DISTRO_NAME").then(|| env_var(name)).flatten();
        let facts = gather(&Env {
            root: &root,
            vars: &vars,
            cwd: &dir,
            theme: "dark".to_owned(),
            icons: "nerd",
            host: "box".to_owned(),
            windows: &windows,
        });
        assert_eq!(facts.wsl, None);
        assert!(!asked.get());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn terminals_and_their_fonts() {
        assert_eq!(
            json_face("{\n // comment\n \"font\": { \"face\" : \"GeistMono Nerd Font\" }\n}"),
            Some("GeistMono Nerd Font".to_owned())
        );
        assert_eq!(json_face("{}"), None);
        let config = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-sysinfo-font-{}", std::process::id())),
        );
        std::fs::create_dir_all(config.join("kitty")).unwrap();
        std::fs::write(
            config.join("kitty/kitty.conf"),
            "# x\nfont_family      JetBrainsMono Nerd Font\n",
        )
        .unwrap();
        std::fs::create_dir_all(config.join("alacritty")).unwrap();
        std::fs::write(
            config.join("alacritty/alacritty.toml"),
            "[font.normal]\nfamily = \"Hack Nerd Font\"\n",
        )
        .unwrap();
        let dir = config.display().to_string();
        let kitty = |name: &str| match name {
            "XDG_CONFIG_HOME" => Some(dir.clone()),
            "TERM" => Some("xterm-kitty".to_owned()),
            _ => None,
        };
        assert_eq!(
            terminal_font(&kitty).as_deref(),
            Some("JetBrainsMono Nerd Font")
        );
        assert_eq!(terminal(&kitty).as_deref(), Some("xterm-kitty"));
        let alacritty = |name: &str| match name {
            "XDG_CONFIG_HOME" => Some(dir.clone()),
            "TERM" => Some("alacritty".to_owned()),
            "ALACRITTY_WINDOW_ID" => Some("1".to_owned()),
            _ => None,
        };
        assert_eq!(terminal_font(&alacritty).as_deref(), Some("Hack Nerd Font"));
        assert_eq!(
            terminal(&alacritty).as_deref(),
            Some("Alacritty (alacritty)")
        );
        let _ = std::fs::remove_dir_all(config);
    }

    #[test]
    fn windows_names_itself_by_its_build() {
        let lines = [
            "    ProductName    REG_SZ    Windows 10 Pro",
            "    DisplayVersion    REG_SZ    24H2",
            "    CurrentBuild    REG_SZ    26100",
        ]
        .map(str::to_owned);
        assert_eq!(
            crate::wsl::windows_version_from(&lines).as_deref(),
            Some("Windows 11 Pro 24H2 (build 26100)")
        );
        assert_eq!(crate::wsl::windows_version_from(&[]), None);
    }
}
