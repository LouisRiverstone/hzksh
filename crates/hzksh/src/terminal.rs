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
}

impl Integration {
    /// Off on the Linux console, which prints sequences it does not know.
    pub fn from_config(config: &Config, term: Option<&str>) -> Self {
        let section = config.section("terminal");
        let flag = |key: &str| {
            section
                .and_then(|table| table.get(key))
                .and_then(toml::Value::as_bool)
                .unwrap_or(true)
        };
        let capable = term.is_none_or(|term| term != "linux" && term != "dumb");
        Self {
            marks: capable && flag("integration"),
            title: capable && flag("title"),
        }
    }
}

/// Bytes kept as they are in a `file://` URL path.
fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte)
}

/// `cwd` as a `file://` URL for the terminal (OSC 7).
pub fn cwd_report(cwd: &Path, host: &str) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut path = String::new();
    for &byte in cwd.as_os_str().as_bytes() {
        match unreserved(byte) {
            true => path.push(char::from(byte)),
            false => path.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("\x1b]7;file://{host}{path}\x1b\\")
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
        out.push_str(&format!("\x1b]9;9;{}\x1b\\", windows_path(cwd, &distro)));
    }
    out
}

/// Printed right before a command runs: its output starts here (OSC 133 C).
pub const OUTPUT_START: &str = "\x1b]133;C\x1b\\";

/// Printed after a command: it ended with `status` (OSC 133 D).
pub fn command_end(status: i32) -> String {
    format!("\x1b]133;D;{status}\x1b\\")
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
        assert!(!console.marks && !console.title);
    }
}
