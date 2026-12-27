//! `bgnotify`: a desktop notification when a command that ran for a while
//! (30 s by default) finishes, with the command, whether it failed and how
//! long it took. Sent through `notify-send`, through Windows notifications
//! from WSL, or else as a terminal notification escape that terminals which
//! do not support it ignore.
//!
//! `[plugins.bgnotify]`:
//! - `threshold = 30`: seconds a command must run;
//! - `ignore = ["vim", "ssh", ...]`: programs never notified (interactive
//!   ones, where you were looking at the terminal all along);
//! - `method = "auto"`: or `"notify-send"`, `"windows"`, `"terminal"`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io::{IsTerminal, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

pub mod history;

use hzksh_api::{
    Hook, HookEvent, Plugin, PluginConfig, PluginError, Registry, Shell, find_program,
};
use hzksh_seg_duration::format_duration;

/// Programs you were using in the terminal, not waiting for.
const IGNORED: &[&str] = &[
    "vim",
    "nvim",
    "vi",
    "nano",
    "emacs",
    "hx",
    "micro",
    "less",
    "more",
    "man",
    "ssh",
    "mosh",
    "top",
    "htop",
    "btop",
    "tmux",
    "screen",
    "watch",
    "fzf",
    "tig",
    "lazygit",
    "k9s",
    "ranger",
    "nnn",
    "lf",
    "yazi",
    "mc",
    "xplr",
    "python",
    "python3",
    "node",
    "bun",
    "irb",
    "psql",
    "mysql",
    "sqlite3",
    "redis-cli",
    "docker",
    "hzksh",
    "bash",
    "sh",
];
/// The longest command line shown in a notification.
const MAX_LINE: usize = 120;
/// PowerShell's app id: Windows shows toasts only for registered apps.
const WINDOWS_APP_ID: &str =
    r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";

pub struct BgNotify;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    NotifySend,
    Windows,
    Terminal,
}

/// The method `configured` names; `auto` picks Windows under WSL (where
/// `notify-send` has no one to show it), then `notify-send`, then the
/// terminal.
pub fn pick_method(configured: &str, wsl: bool, has: &dyn Fn(&str) -> bool) -> Method {
    match configured {
        "notify-send" => Method::NotifySend,
        "windows" => Method::Windows,
        "terminal" => Method::Terminal,
        _ if wsl && has("powershell.exe") => Method::Windows,
        _ if has("notify-send") => Method::NotifySend,
        _ => Method::Terminal,
    }
}

/// The program a line runs, past `sudo`, `env`, `time` and `VAR=x`.
pub fn program(line: &str) -> Option<&str> {
    line.split_whitespace()
        .find(|word| {
            !matches!(*word, "sudo" | "env" | "time" | "nohup" | "exec") && !word.contains('=')
        })
        .map(|word| word.rsplit('/').next().unwrap_or(word))
}

/// Title and body: `Finished in 1m 2s` / `Failed (status 2) after 1m 2s`,
/// and the command, cut to [`MAX_LINE`] characters.
pub fn message(line: &str, status: i32, duration: Duration) -> (String, String) {
    let took = format_duration(duration);
    let title = match status {
        0 => format!("Finished in {took}"),
        130 => format!("Interrupted after {took}"),
        code => format!("Failed (status {code}) after {took}"),
    };
    let line = line.trim();
    let body = match line.chars().count() > MAX_LINE {
        true => format!("{}…", line.chars().take(MAX_LINE - 1).collect::<String>()),
        false => line.to_owned(),
    };
    (title, body)
}

/// A PowerShell script showing a Windows toast; text goes in single
/// quotes, which PowerShell also ends at the typographic ones: every one of
/// them is doubled, which reads as itself.
pub fn windows_script(title: &str, body: &str) -> String {
    let quote = |text: &str| {
        let mut out = String::from("'");
        for c in text.chars() {
            if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
                out.push(c);
            }
            out.push(c);
        }
        out.push('\'');
        out
    };
    format!(
        "$m = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]; \
         $x = $m::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
         $t = $x.GetElementsByTagName('text'); \
         [void]$t.Item(0).AppendChild($x.CreateTextNode({})); \
         [void]$t.Item(1).AppendChild($x.CreateTextNode({})); \
         $m::CreateToastNotifier({}).Show([Windows.UI.Notifications.ToastNotification]::new($x))",
        quote(&format!("hzksh: {title}")),
        quote(body),
        quote(WINDOWS_APP_ID)
    )
}

/// `-EncodedCommand` takes base64 of UTF-16LE: no quoting to get wrong
/// between the shell, `powershell.exe` and the command line.
pub fn encode_powershell(script: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            match i <= chunk.len() {
                true => out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize])),
                false => out.push('='),
            }
        }
    }
    out
}

/// Starts `command` in its own process group (Ctrl+C at the prompt does
/// not reach it) and reaps it on a thread.
fn spawn(mut command: Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// Shows `title` and `body` on the desktop the way `[plugins.bgnotify]
/// method` says (`auto` when unset), for the shell's own notices.
pub fn notify(configured: &str, title: &str, body: &str, shell: &dyn Shell) {
    let path = shell.var("PATH").unwrap_or_default();
    let wsl = shell
        .var("WSL_DISTRO_NAME")
        .is_some_and(|name| !name.is_empty());
    let method = pick_method(configured, wsl, &|name| find_program(&path, name).is_some());
    send(method, title, body, shell);
}

/// `--` first after the options: a body such as `-rf` is not one.
fn notify_send(title: &str, body: &str) -> Command {
    let mut command = Command::new("notify-send");
    command.args(["--app-name=hzksh", "--", title, body]);
    command
}

/// The OSC 777 escape; control characters in the text would end it early.
fn terminal_notice(title: &str, body: &str) -> String {
    let clean = |text: &str| text.replace(|c: char| c.is_control() || c == ';', " ");
    format!("\x1b]777;notify;{};{}\x1b\\", clean(title), clean(body))
}

fn send(method: Method, title: &str, body: &str, shell: &dyn Shell) {
    match method {
        Method::NotifySend => spawn(notify_send(title, body)),
        Method::Windows => {
            let program = shell
                .var("PATH")
                .and_then(|path| find_program(&path, "powershell.exe"));
            let mut command = Command::new(program.unwrap_or_else(|| "powershell.exe".into()));
            command.args(["-NoProfile", "-NonInteractive", "-EncodedCommand"]);
            command.arg(encode_powershell(&windows_script(title, body)));
            spawn(command);
        }
        Method::Terminal => {
            let mut stderr = std::io::stderr();
            if stderr.is_terminal() {
                let _ = write!(stderr, "{}", terminal_notice(title, body));
            }
        }
    }
}

struct Notify {
    threshold: Duration,
    ignore: Vec<String>,
    method: String,
}

impl Hook for Notify {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        let HookEvent::Postexec {
            line,
            status,
            duration,
        } = event
        else {
            return Ok(());
        };
        if *duration < self.threshold {
            return Ok(());
        }
        let Some(program) = program(line) else {
            return Ok(());
        };
        if self.ignore.iter().any(|ignored| ignored == program) {
            return Ok(());
        }
        let wsl = shell.var("WSL_DISTRO_NAME").is_some();
        let path = shell.var("PATH").unwrap_or_default();
        let method = pick_method(&self.method, wsl, &|name| {
            find_program(&path, name).is_some()
        });
        let (title, body) = message(line, *status, *duration);
        send(method, &title, &body, shell);
        let var = |name: &str| shell.var(name);
        history::record(
            &var,
            &history::Notice::now("command", Some(*status), line.trim(), &title),
        );
        Ok(())
    }
}

impl Plugin for BgNotify {
    fn name(&self) -> &'static str {
        "bgnotify"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let seconds = u64::try_from(config.int("threshold", 30)).unwrap_or(30);
        let ignore = match config.raw().get("ignore").and_then(toml::Value::as_array) {
            Some(list) => list
                .iter()
                .filter_map(toml::Value::as_str)
                .map(String::from)
                .collect(),
            None => IGNORED.iter().map(|name| (*name).to_owned()).collect(),
        };
        registry.hook(Notify {
            threshold: Duration::from_secs(seconds),
            ignore,
            method: config.str("method", "auto").to_owned(),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_say_how_it_ended() {
        let minute = Duration::from_secs(62);
        assert_eq!(message("make", 0, minute).0, "Finished in 1m 2s");
        assert_eq!(
            message("make", 2, minute).0,
            "Failed (status 2) after 1m 2s"
        );
        assert_eq!(message("make", 130, minute).0, "Interrupted after 1m 2s");
        let long = "x".repeat(200);
        let body = message(&long, 0, minute).1;
        assert_eq!(body.chars().count(), MAX_LINE);
        assert!(body.ends_with('…'));
    }

    #[test]
    fn the_program_skips_prefixes() {
        assert_eq!(program("sudo apt upgrade"), Some("apt"));
        assert_eq!(program("CI=1 /usr/bin/cargo test"), Some("cargo"));
        assert_eq!(program("time env A=b vim x"), Some("vim"));
        assert_eq!(program("   "), None);
    }

    #[test]
    fn auto_picks_by_platform() {
        let all = |_: &str| true;
        let none = |_: &str| false;
        assert_eq!(pick_method("auto", true, &all), Method::Windows);
        assert_eq!(pick_method("auto", false, &all), Method::NotifySend);
        assert_eq!(pick_method("auto", false, &none), Method::Terminal);
        assert_eq!(pick_method("terminal", true, &all), Method::Terminal);
    }

    #[test]
    fn powershell_text_is_quoted_and_encoded() {
        let script = windows_script("Finished in 2s", "echo 'it''s'");
        assert!(script.contains("'echo ''it''''s'''"));
        // "hi" in UTF-16LE is 68 00 69 00.
        assert_eq!(encode_powershell("hi"), "aABpAA==");
        assert_eq!(encode_powershell("a"), "YQA=");
    }

    #[test]
    fn text_stays_text() {
        for quote in ['\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'] {
            let script = windows_script("t", &format!("it{quote}; calc #"));
            assert!(script.contains(&format!("'it{quote}{quote}; calc #'")));
        }
        let args: Vec<_> = notify_send("t", "-u")
            .get_args()
            .map(ToOwned::to_owned)
            .collect();
        assert_eq!(args, ["--app-name=hzksh", "--", "t", "-u"]);
        assert_eq!(
            terminal_notice("a\u{9c}b", "c\nd;e"),
            "\x1b]777;notify;a b;c d e\x1b\\"
        );
    }
}
