//! `clippaste`, Alt+V and `pasteimg FILE.png`: what the system
//! clipboard holds, with Windows line endings made Unix ones. Under WSL,
//! from `win32yank.exe` when installed, else from one `powershell.exe`
//! kept open for the session (starting one costs a fifth of a second).

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command as Process, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use hzksh_api::{PluginError, Shell, process};

pub const NO_IMAGE: &str = "NO_IMAGE";
const END: &str = "HZKSH-END";
/// Longer than this and the PowerShell session is given up.
const WAIT: Duration = Duration::from_secs(10);

/// Programs that print the clipboard, with the variable each needs set.
const READERS: [(&str, &[&str], Option<&str>); 3] = [
    ("wl-paste", &["--no-newline"], Some("WAYLAND_DISPLAY")),
    ("xclip", &["-selection", "clipboard", "-o"], Some("DISPLAY")),
    ("xsel", &["--clipboard", "--output"], Some("DISPLAY")),
];

fn wsl(shell: &dyn Shell) -> bool {
    shell
        .var("WSL_DISTRO_NAME")
        .is_some_and(|name| !name.is_empty())
}

/// `\r\n` as `\n`.
pub fn unix_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn output_of(mut command: Process, args: &[&str]) -> Option<Vec<u8>> {
    let output = command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

static POWERSHELL: Mutex<Option<Session>> = Mutex::new(None);

fn start(shell: &dyn Shell) -> Option<Session> {
    let mut command = process(shell, "powershell.exe")?;
    command
        .args([
            "-NoProfile",
            "-NoLogo",
            "-NonInteractive",
            "-STA",
            "-Command",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // From a Windows folder: a `\\wsl.localhost` one makes it warn.
    if std::path::Path::new("/mnt/c").is_dir() {
        command.current_dir("/mnt/c");
    }
    let mut child = command.spawn().ok()?;
    let stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let (send, lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    Some(Session {
        child,
        stdin,
        lines,
    })
}

/// The lines `script` prints, run in the session (started on first use).
fn ask_powershell(shell: &dyn Shell, script: &str) -> Option<Vec<String>> {
    let mut slot = POWERSHELL.lock().ok()?;
    if slot.is_none() {
        *slot = start(shell);
    }
    let session = slot.as_mut()?;
    let line = format!("try {{ {script} }} finally {{ '{END}' }}\n");
    let mut answer = Vec::new();
    let sent = session
        .stdin
        .write_all(line.as_bytes())
        .and_then(|()| session.stdin.flush())
        .is_ok();
    let finished = sent
        && loop {
            match session.lines.recv_timeout(WAIT) {
                Ok(line) if line.trim() == END => break true,
                Ok(line) => answer.push(line),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break false,
            }
        };
    if !finished {
        let _ = session.child.kill();
        *slot = None;
        return None;
    }
    Some(answer)
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some(u32::from(c - b'A')),
            b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let clean: Vec<u8> = text
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
        .collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= value(*c)? << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}

/// The text on the clipboard, Unix line endings.
pub fn read_text(shell: &dyn Shell) -> Result<String, PluginError> {
    let unavailable = || PluginError::new(crate::SERVICE_UNAVAILABLE, "no clipboard to read from");
    if wsl(shell) {
        if let Some(command) = process(shell, "win32yank.exe")
            && let Some(bytes) = output_of(command, &["-o", "--lf"])
        {
            return Ok(String::from_utf8_lossy(&bytes).into_owned());
        }
        // Base64 of UTF-8: the console's code page cannot garble it.
        let script = "$t = Get-Clipboard -Raw; if ($null -eq $t) { $t = '' }; \
                      [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($t))";
        if let Some(lines) = ask_powershell(shell, script) {
            let bytes = decode_base64(&lines.concat()).ok_or_else(unavailable)?;
            return Ok(unix_lines(&String::from_utf8_lossy(&bytes)));
        }
    }
    for (program, args, needs) in READERS {
        if needs.is_some_and(|var| shell.var(var).is_none_or(|v| v.is_empty())) {
            continue;
        }
        if let Some(command) = process(shell, program)
            && let Some(bytes) = output_of(command, args)
        {
            return Ok(unix_lines(&String::from_utf8_lossy(&bytes)));
        }
    }
    Err(unavailable())
}

/// Saves the image on the clipboard as PNG at `path` (absolute).
pub fn save_image(shell: &dyn Shell, path: &std::path::Path) -> Result<(), PluginError> {
    let none = || PluginError::new(NO_IMAGE, "pasteimg: the clipboard holds no image");
    if wsl(shell) {
        let distro = shell.var("WSL_DISTRO_NAME").unwrap_or_default();
        let windows =
            hzksh_api::paths::to_windows(&path.to_string_lossy(), &distro).ok_or_else(none)?;
        let quoted = windows.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms, System.Drawing; \
             $i = [Windows.Forms.Clipboard]::GetImage(); \
             if ($i) {{ $i.Save('{quoted}', [Drawing.Imaging.ImageFormat]::Png); 'saved' }} else {{ 'none' }}"
        );
        let lines = ask_powershell(shell, &script).ok_or_else(|| {
            PluginError::new(
                crate::SERVICE_UNAVAILABLE,
                "pasteimg: powershell.exe did not answer",
            )
        })?;
        return match lines.iter().any(|line| line.trim() == "saved") && path.is_file() {
            true => Ok(()),
            false => Err(none()),
        };
    }
    let readers: [(&str, &[&str], &str); 2] = [
        ("wl-paste", &["--type", "image/png"], "WAYLAND_DISPLAY"),
        (
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-o"],
            "DISPLAY",
        ),
    ];
    for (program, args, needs) in readers {
        if shell.var(needs).is_none_or(|v| v.is_empty()) {
            continue;
        }
        if let Some(command) = process(shell, program)
            && let Some(bytes) =
                output_of(command, args).filter(|bytes| bytes.starts_with(b"\x89PNG"))
        {
            return std::fs::write(path, bytes).map_err(PluginError::from);
        }
    }
    Err(none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_lines_and_base64_come_back_whole() {
        assert_eq!(unix_lines("a\r\nb\r\n"), "a\nb\n");
        assert_eq!(unix_lines("lone\rcarriage"), "lone\rcarriage");
        let text = "ação ✓\nok";
        assert_eq!(
            decode_base64(&crate::base64(text.as_bytes())).unwrap(),
            text.as_bytes()
        );
        assert_eq!(decode_base64("YQ==").unwrap(), b"a");
        assert_eq!(decode_base64("YWI=").unwrap(), b"ab");
    }
}
