//! What the shell tells the terminal around each prompt and command: the
//! working directory (so a new tab opens there), marks where a prompt, a
//! command's output and its end are (so the terminal can jump between
//! commands and flag the failed ones), and the window title.

use std::path::Path;

use crate::config::Config;

/// `[terminal]` of config.toml.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Integration {
    /// Directory reports and command marks.
    pub marks: bool,
    /// The window title.
    pub title: bool,
    /// Clickable directory and branch in the prompt (OSC 8).
    pub links: bool,
    /// Progress in the tab while a command runs (OSC 9;4), where the
    /// terminal shows it.
    pub progress: bool,
    /// A thin line between a command's output and the next prompt.
    pub separator: bool,
}

impl Integration {
    /// Off on the Linux console, which prints sequences it does not know.
    pub fn from_config(config: &Config, term: Option<&str>) -> Self {
        Self::detect(config, term, &|name| std::env::var(name).ok())
    }

    /// `env` tells the terminal apart: only some draw progress in the tab.
    pub fn detect(
        config: &Config,
        term: Option<&str>,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        let section = config.section("terminal");
        let flag = |key: &str, default: bool| {
            section
                .and_then(|table| table.get(key))
                .and_then(toml::Value::as_bool)
                .unwrap_or(default)
        };
        let capable = term.is_none_or(|term| term != "linux" && term != "dumb");
        let shows_progress = env("WT_SESSION").is_some()
            || env("ConEmuANSI").is_some_and(|value| value == "ON")
            || env("TERM_PROGRAM").is_some_and(|name| name == "WezTerm" || name == "ghostty");
        Self {
            marks: capable && flag("integration", true),
            title: capable && flag("title", true),
            links: capable && flag("links", true),
            progress: capable && shows_progress && flag("progress", true),
            separator: flag("separator", false),
        }
    }
}

/// Bytes kept as they are in a `file://` URL path.
fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte)
}

/// `path` as a `file://` URL.
pub fn file_url(path: &Path, host: &str) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut url = format!("file://{host}");
    for &byte in path.as_os_str().as_bytes() {
        match unreserved(byte) {
            true => url.push(char::from(byte)),
            false => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// `cwd` as a `file://` URL for the terminal (OSC 7).
pub fn cwd_report(cwd: &Path, host: &str) -> String {
    format!("\x1b]7;{}\x1b\\", file_url(cwd, host))
}

/// The tab shows a command running (OSC 9;4, state 3: no known end).
pub const PROGRESS_RUNNING: &str = "\x1b]9;4;3;0\x1b\\";

/// After a command: no progress when it worked, a full red bar until the
/// next one when it failed.
pub fn progress_end(status: i32) -> &'static str {
    match status {
        0 => "\x1b]9;4;0;0\x1b\\",
        _ => "\x1b]9;4;2;100\x1b\\",
    }
}

/// The Windows path of a directory inside WSL: `/mnt/c/x` is `C:\x`, any
/// other path is under `\\wsl.localhost\<distro>`.
pub fn windows_path(cwd: &Path, distro: &str) -> String {
    let text = cwd.to_string_lossy();
    if let Some(rest) = text.strip_prefix("/mnt/") {
        let mut parts = rest.splitn(2, '/');
        if let Some(drive) = parts.next().filter(|d| d.len() == 1) {
            let tail = parts.next().unwrap_or_default().replace('/', "\\");
            return format!("{}:\\{tail}", drive.to_ascii_uppercase());
        }
    }
    format!("\\\\wsl.localhost\\{distro}{}", text.replace('/', "\\"))
}

/// What to print before each prompt: the directory, for the terminal and,
/// under Windows Terminal in WSL, in its own form (OSC 9;9).
pub fn before_prompt(cwd: &Path, host: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = cwd_report(cwd, host);
    if env("WT_SESSION").is_some()
        && let Some(distro) = env("WSL_DISTRO_NAME")
    {
        // OSC 9;9 takes the path as is: one with control characters would
        // end the sequence and start others, so it is not sent.
        let path = windows_path(cwd, &distro);
        if !path.chars().any(char::is_control) {
            out.push_str(&format!("\x1b]9;9;{path}\x1b\\"));
        }
    }
    out
}

/// Printed right before a command runs: its output starts here (OSC 133 C).
pub const OUTPUT_START: &str = "\x1b]133;C\x1b\\";

/// Printed after a command: it ended with `status` (OSC 133 D).
pub fn command_end(status: i32) -> String {
    format!("\x1b]133;D;{status}\x1b\\")
}

/// Whether the shell may ask the terminal its background: only an
/// interactive shell, whose terminal is the one it draws on.
static ASK_BACKGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BACKGROUND_LIGHT: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();

pub fn allow_background_query() {
    ASK_BACKGROUND.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the terminal's background is light, asked once (OSC 11), for
/// `[colors] theme = "auto"`. None when it cannot be asked or did not say.
pub fn background_is_light() -> Option<bool> {
    if !ASK_BACKGROUND.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    *BACKGROUND_LIGHT.get_or_init(|| {
        query_background()
            .as_deref()
            .and_then(light_from_reply)
            // Under WSL, a terminal that does not tell its background
            // most likely follows Windows' own light or dark mode.
            .or_else(|| {
                std::env::var_os("WSL_DISTRO_NAME").and_then(|_| crate::wsl::windows_light())
            })
    })
}

/// Asks the background color and, right after, the device attributes
/// (DA1), which every terminal answers: when that answer comes first, the
/// terminal does not tell its background and there is no waiting.
fn query_background() -> Option<String> {
    query(b"\x1b]11;?\x1b\\\x1b[c")
}

/// The terminal's device attributes (DA1): `ESC [ ? 62 ; 4 ; ... c`, where
/// `4` says it draws sixel.
pub fn device_attributes() -> Option<String> {
    query(b"\x1b[c")
}

/// Writes `ask` to the terminal and reads the reply up to the DA1 answer
/// that `ask` ends with, for at most 200 ms.
fn query(ask: &[u8]) -> Option<String> {
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use nix::sys::termios::{SetArg, cfmakeraw, tcgetattr, tcsetattr};
    use std::io::{Read, Write};
    use std::os::fd::AsFd;
    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    let saved = tcgetattr(&tty).ok()?;
    let mut raw = saved.clone();
    cfmakeraw(&mut raw);
    tcsetattr(&tty, SetArg::TCSANOW, &raw).ok()?;
    let mut reply = Vec::new();
    if tty.write_all(ask).is_ok() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
        let mut buffer = [0u8; 256];
        while !answered_attributes(&reply) {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let wait = PollTimeout::try_from(left).unwrap_or(PollTimeout::ZERO);
            let mut fds = [PollFd::new(tty.as_fd(), PollFlags::POLLIN)];
            if left.is_zero() || !matches!(poll(&mut fds, wait), Ok(1..)) {
                break;
            }
            match tty.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => reply.extend_from_slice(&buffer[..read]),
            }
        }
    }
    let _ = tcsetattr(&tty, SetArg::TCSANOW, &saved);
    Some(String::from_utf8_lossy(&reply).into_owned())
}

/// The DA1 answer, `ESC [ ? ... c`, closes the reply.
fn answered_attributes(reply: &[u8]) -> bool {
    let Some(start) = reply.windows(3).position(|w| w == b"\x1b[?") else {
        return false;
    };
    reply[start..].contains(&b'c')
}

/// `ESC ] 11 ; rgb:RRRR/GGGG/BBBB`: light when its luminance is above half.
fn light_from_reply(reply: &str) -> Option<bool> {
    let color = reply.split("]11;rgb:").nth(1)?;
    let color: String = color
        .chars()
        .take_while(|c| c.is_ascii_hexdigit() || *c == '/')
        .collect();
    let channels: Vec<f64> = color
        .split('/')
        .map(|part| {
            let max = 16f64.powi(i32::try_from(part.len()).ok()?) - 1.0;
            u32::from_str_radix(part, 16)
                .ok()
                .map(|value| f64::from(value) / max)
        })
        .collect::<Option<_>>()?;
    let [red, green, blue] = channels.as_slice() else {
        return None;
    };
    Some(0.2126 * red + 0.7152 * green + 0.0722 * blue > 0.5)
}

/// Sets the window title; control characters are dropped.
pub fn title(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).take(80).collect();
    format!("\x1b]2;{clean}\x1b\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_the_directory_as_a_url() {
        assert_eq!(
            cwd_report(Path::new("/home/u/my dir"), "box"),
            "\x1b]7;file://box/home/u/my%20dir\x1b\\"
        );
    }

    #[test]
    fn wsl_paths_in_windows_form() {
        assert_eq!(
            windows_path(Path::new("/mnt/c/Users/u"), "Ubuntu"),
            "C:\\Users\\u"
        );
        assert_eq!(
            windows_path(Path::new("/home/u/src"), "Ubuntu"),
            "\\\\wsl.localhost\\Ubuntu\\home\\u\\src"
        );
        let env = |name: &str| match name {
            "WT_SESSION" => Some("1".to_owned()),
            "WSL_DISTRO_NAME" => Some("Ubuntu".to_owned()),
            _ => None,
        };
        let out = before_prompt(Path::new("/home/u"), "box", &env);
        assert!(
            out.ends_with("\x1b]9;9;\\\\wsl.localhost\\Ubuntu\\home\\u\x1b\\"),
            "{out:?}"
        );
        assert!(!before_prompt(Path::new("/"), "box", &|_| None).contains("9;9"));
    }

    #[test]
    fn titles_drop_control_characters() {
        assert_eq!(title("vim\x1b[31m x"), "\x1b]2;vim[31m x\x1b\\");
    }

    #[test]
    fn off_where_the_terminal_cannot_take_it() {
        let config = Config::parse("[terminal]\ntitle = false\n").unwrap();
        let on = Integration::from_config(&config, Some("xterm-256color"));
        assert!(on.marks && !on.title);
        let console = Integration::from_config(&Config::default(), Some("linux"));
        assert!(!console.marks && !console.title && !console.links);
    }

    #[test]
    fn background_replies_tell_light_from_dark() {
        assert_eq!(
            light_from_reply("\x1b]11;rgb:ffff/ffff/ffff\x1b\\\x1b[?62c"),
            Some(true)
        );
        assert_eq!(
            light_from_reply("\x1b]11;rgb:1a1a/1b1b/2626\x07"),
            Some(false)
        );
        assert_eq!(light_from_reply("\x1b]11;rgb:fd/f6/e3\x07"), Some(true));
        assert_eq!(light_from_reply("\x1b[?1;2c"), None);
        assert!(answered_attributes(b"\x1b]11;rgb:0/0/0\x07\x1b[?62;22c"));
        assert!(!answered_attributes(b"\x1b]11;rgb:0/0/0\x07"));
    }

    #[test]
    fn progress_only_where_the_tab_shows_it() {
        let config = Config::default();
        let windows = |name: &str| (name == "WT_SESSION").then(|| "x".to_owned());
        assert!(Integration::detect(&config, Some("xterm"), &windows).progress);
        assert!(!Integration::detect(&config, Some("xterm"), &|_| None).progress);
        let off = Config::parse("[terminal]\nprogress = false\n").unwrap();
        assert!(!Integration::detect(&off, Some("xterm"), &windows).progress);
        assert_eq!(progress_end(0), "\x1b]9;4;0;0\x1b\\");
        let separated = Config::parse("[terminal]\nseparator = true\n").unwrap();
        assert!(Integration::detect(&separated, Some("xterm"), &|_| None).separator);
        assert!(!Integration::detect(&config, Some("xterm"), &|_| None).separator);
    }

    #[test]
    fn a_directory_with_control_characters_sends_no_windows_path() {
        let env = |name: &str| match name {
            "WT_SESSION" => Some("1".to_owned()),
            "WSL_DISTRO_NAME" => Some("Ubuntu".to_owned()),
            _ => None,
        };
        let out = before_prompt(Path::new("/tmp/x\x1b]0;pwned\x07"), "box", &env);
        assert!(!out.contains("]9;9;"), "{out:?}");
        assert!(!out.contains("\x1b]0;") && !out.contains('\x07'), "{out:?}");
    }
}
