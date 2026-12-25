//! Shared pieces of the prompt segment crates: environment and config file
//! helpers, [`segment_plugin!`] to register one segment as one plugin, and
//! test helpers.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod testing;

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

pub use hzksh_api;
use hzksh_api::PromptCtx;

/// Declares `pub fn plugin()` for a crate whose plugin registers exactly one
/// segment, so it can be turned off in `[plugins]` by `name`.
#[macro_export]
macro_rules! segment_plugin {
    ($name:literal, $segment:expr $(,)?) => {
        /// The plugin that registers this crate's segment.
        pub struct SegmentPlugin;

        impl $crate::hzksh_api::Plugin for SegmentPlugin {
            fn name(&self) -> &'static str {
                $name
            }
            fn init(
                &self,
                registry: &mut $crate::hzksh_api::Registry,
                _: &$crate::hzksh_api::PluginConfig,
            ) -> Result<(), $crate::hzksh_api::PluginError> {
                registry.segment($segment);
                Ok(())
            }
        }

        /// The plugin of this crate's segment.
        pub fn plugin() -> SegmentPlugin {
            SegmentPlugin
        }
    };
}

/// How long a program asked while the prompt is drawn may take.
pub const SEGMENT_LIMIT: Duration = Duration::from_millis(300);

/// Runs `command` in a process group of its own, with no stdin and both
/// outputs captured. `None` when it cannot start or is not done within
/// `limit`; the whole group is then killed.
pub fn output_within(command: &mut Command, limit: Duration) -> Option<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .ok()?;
    let group = Pid::from_raw(i32::try_from(child.id()).ok()?);
    let stdout = drain(child.stdout.take()?);
    let stderr = drain(child.stderr.take()?);
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = killpg(group, Signal::SIGKILL);
                let _ = child.wait();
                return None;
            }
        }
    };
    // Something the program left behind may still hold a pipe.
    let read = |pipe: &mpsc::Receiver<Vec<u8>>| {
        let left = deadline.saturating_duration_since(Instant::now());
        pipe.recv_timeout(left.max(Duration::from_millis(50)))
            .or_else(|_| {
                let _ = killpg(group, Signal::SIGKILL);
                pipe.recv_timeout(Duration::from_millis(50))
            })
            .ok()
    };
    Some(Output {
        status,
        stdout: read(&stdout)?,
        stderr: read(&stderr)?,
    })
}

fn drain(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    receiver
}

/// A non-empty environment variable.
pub fn env(ctx: &PromptCtx<'_>, name: &str) -> Option<String> {
    (ctx.env)(name).filter(|value| !value.is_empty())
}

pub fn home(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    env(ctx, "HOME").map(PathBuf::from)
}

/// The string value of the first `"key": "value"` in a JSON text, without
/// parsing the rest (config files the prompt reads on every draw).
pub fn json_string(text: &str, key: &str) -> Option<String> {
    let quoted = format!("\"{key}\"");
    let after = &text[text.find(&quoted)? + quoted.len()..];
    let value = after
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    Some(value[..value.find('"')?].to_owned())
}

/// `key` in `[section]` of an INI file.
pub fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut in_section = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with(['#', ';']) || line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_section = name.trim() == section;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() == key {
            return Some(value.trim().to_owned()).filter(|v| !v.is_empty());
        }
    }
    None
}

/// The text of a TOML basic (`"..."`) or literal (`'...'`) string, a
/// comment after it left out.
pub fn toml_string(value: &str) -> Option<String> {
    let mut chars = value.trim().chars();
    let quote = chars.next().filter(|c| matches!(c, '"' | '\''))?;
    let mut text = String::new();
    while let Some(c) = chars.next() {
        match c {
            c if c == quote => return Some(text),
            '\\' if quote == '"' => text.push(match chars.next()? {
                'n' => '\n',
                't' => '\t',
                other => other,
            }),
            c => text.push(c),
        }
    }
    None
}

/// IPv4 addresses of the interfaces that are up, by interface name, in
/// the order the kernel lists them. Loopback is left out.
pub fn ipv4_interfaces() -> Vec<(String, std::net::Ipv4Addr)> {
    let Ok(addresses) = nix::ifaddrs::getifaddrs() else {
        return Vec::new();
    };
    addresses
        .filter(|ifa| {
            ifa.flags.contains(nix::net::if_::InterfaceFlags::IFF_UP)
                && !ifa
                    .flags
                    .contains(nix::net::if_::InterfaceFlags::IFF_LOOPBACK)
        })
        .filter_map(|ifa| {
            let ip = ifa.address?.as_sockaddr_in()?.ip();
            Some((ifa.interface_name, ip))
        })
        .collect()
}

/// Bytes as a short human size: `3.2G`, `512M`, `40K`.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    match value < 10.0 && unit > 0 {
        true => format!("{value:.1}{}", UNITS[unit]),
        false => format!("{value:.0}{}", UNITS[unit]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_program_is_given_up_on_with_its_children() {
        let sh = |script: &str, limit| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            output_within(&mut command, limit)
        };
        let out = sh("echo out; echo err >&2", Duration::from_secs(5)).unwrap();
        assert_eq!(
            (&out.stdout[..], &out.stderr[..]),
            (&b"out\n"[..], &b"err\n"[..])
        );
        let started = Instant::now();
        assert!(sh("sleep 20 & wait", Duration::from_millis(200)).is_none());
        let left = sh("sleep 20 & echo hi", Duration::from_millis(200)).unwrap();
        assert_eq!(left.stdout, b"hi\n");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human_bytes(512), "512B");
        assert_eq!(human_bytes(40 * 1024), "40K");
        assert_eq!(human_bytes(3_435_973_837), "3.2G");
    }

    #[test]
    fn ini_sections_and_comments() {
        let text = "[default]\nregion = us-east-1\n\n[profile work]\n# comment\nregion = sa-east-1\nempty =\n";
        assert_eq!(
            ini_value(text, "profile work", "region").as_deref(),
            Some("sa-east-1")
        );
        assert_eq!(
            ini_value(text, "default", "region").as_deref(),
            Some("us-east-1")
        );
        assert_eq!(ini_value(text, "profile work", "empty"), None);
        assert_eq!(ini_value(text, "missing", "region"), None);
    }
}
