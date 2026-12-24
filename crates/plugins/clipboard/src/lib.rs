//! `copypath [path]` and `copyfile <file>`: put a path or a file's contents
//! on the system clipboard. `copybuffer`: Ctrl+O copies the line being
//! typed. `clippaste` prints the clipboard, Alt+V puts it in the
//! line, `pasteimg FILE.png` saves the image on it.
//!
//! Order: `wl-copy` (Wayland), `xclip`/`xsel` (X11), `clip.exe` (WSL), then
//! the OSC 52 escape, which asks the terminal itself to copy (works over
//! SSH and in Windows Terminal, no program needed).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

use hzksh_api::{
    Command, Io, KeyAction, KeyOutcome, LineBuffer, Plugin, PluginConfig, PluginError, Registry,
    Shell, process, ui,
};

mod history;
mod paste;

const SERVICE_UNAVAILABLE: &str = "SERVICE_UNAVAILABLE";

pub struct Clipboard;

impl Plugin for Clipboard {
    fn name(&self) -> &'static str {
        "clipboard"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.command("copypath", CopyPath);
        registry.command("copyfile", CopyFile);
        registry.command("clipcopy", ClipCopy);
        registry.command("clippaste", ClipPaste);
        registry.command("pasteimg", PasteImage);
        registry.command("cliphist", history::ClipHistory);
        let history_key = config.str("history_key", "alt-shift-v").parse()?;
        registry.bind(history_key, history::PasteFromHistory);
        let key = config.str("paste_key", "alt-v").parse()?;
        registry.bind(key, PasteLine);
        // Under WSL, a key copies the current folder as Windows writes it.
        if std::env::var("WSL_DISTRO_NAME").is_ok_and(|name| !name.is_empty()) {
            let key = config.str("windows_path_key", "alt-shift-c").parse()?;
            registry.bind(key, CopyWindowsFolder);
        }
        Ok(())
    }
}

/// `copybuffer`: a key (Ctrl+O by default, `[plugins.copybuffer] key`)
/// copies the command line without running it.
pub struct CopyBuffer;

impl Plugin for CopyBuffer {
    fn name(&self) -> &'static str {
        "copybuffer"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let key = config.str("key", "ctrl-o").parse()?;
        registry.bind(key, CopyLine);
        Ok(())
    }
}

struct CopyLine;

impl KeyAction for CopyLine {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
        if buffer.text.trim().is_empty() {
            return Ok(KeyOutcome::Redraw);
        }
        copy(shell, &buffer.text)?;
        use std::io::IsTerminal;
        let color = std::io::stderr().is_terminal()
            && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
        let mut stderr = std::io::stderr();
        // The confirmation goes under the line being edited, which is drawn
        // again below it.
        writeln!(stderr).map_err(PluginError::from)?;
        ui::confirm(
            &mut stderr,
            "copied the command line",
            &ui::Colors::new(shell, color),
            ui::motion(shell, color),
        )?;
        Ok(KeyOutcome::Redraw)
    }
}

struct ClipPaste;

impl Command for ClipPaste {
    fn run(
        &self,
        _: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let text = paste::read_text(shell)?;
        io.stdout
            .write_all(text.as_bytes())
            .map_err(PluginError::from)?;
        Ok(0)
    }
}

struct PasteImage;

impl Command for PasteImage {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let [_, file] = args else {
            return Err(PluginError::new(
                "PASTEIMG_USAGE",
                "usage: pasteimg FILE.png",
            ));
        };
        let path = shell.cwd().join(file);
        paste::save_image(shell, &path)?;
        confirmed(io, shell, &format!("saved the image as {file}"))
    }
}

/// Alt+V: the clipboard into the line at the cursor.
struct PasteLine;

impl KeyAction for PasteLine {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
        let text = paste::read_text(shell)?;
        let text = text.trim_end_matches('\n');
        let at = buffer.cursor.min(buffer.text.len());
        buffer.text.insert_str(at, text);
        buffer.cursor = at + text.len();
        Ok(KeyOutcome::Redraw)
    }
}

struct CopyWindowsFolder;

impl KeyAction for CopyWindowsFolder {
    fn act(&self, _: &mut LineBuffer, shell: &mut dyn Shell) -> Result<KeyOutcome, PluginError> {
        let distro = shell.var("WSL_DISTRO_NAME").unwrap_or_default();
        let cwd = shell.cwd().to_string_lossy().into_owned();
        let windows = hzksh_api::paths::to_windows(&cwd, &distro).unwrap_or(cwd);
        copy(shell, &windows)?;
        use std::io::IsTerminal;
        let color = std::io::stderr().is_terminal()
            && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
        let mut stderr = std::io::stderr();
        writeln!(stderr).map_err(PluginError::from)?;
        ui::confirm(
            &mut stderr,
            &format!("copied {windows}"),
            &ui::Colors::new(shell, color),
            ui::motion(shell, color),
        )?;
        Ok(KeyOutcome::Redraw)
    }
}

/// Programs that read the text to copy from stdin, in order of preference,
/// with the variable that must be set for each to work.
const PROGRAMS: [(&str, &[&str], Option<&str>); 4] = [
    ("wl-copy", &[], Some("WAYLAND_DISPLAY")),
    ("xclip", &["-selection", "clipboard"], Some("DISPLAY")),
    ("xsel", &["--clipboard", "--input"], Some("DISPLAY")),
    ("clip.exe", &[], None),
];

fn pipe_to(mut command: std::process::Command, args: &[&str], bytes: &[u8]) -> bool {
    let child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return false;
    };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(bytes).is_ok());
    child.wait().is_ok_and(|status| status.success()) && written
}

fn utf16_with_bom(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            match i <= chunk.len() {
                true => out.push(char::from(BASE64[(n >> (18 - 6 * i)) as usize & 63])),
                false => out.push('='),
            }
        }
    }
    out
}

/// OSC 52 goes to the terminal directly, so it works inside pipelines too.
fn osc52(text: &str) -> bool {
    let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") else {
        return false;
    };
    write!(tty, "\x1b]52;c;{}\x07", base64(text.as_bytes())).is_ok()
}

fn copy(shell: &dyn Shell, text: &str) -> Result<(), PluginError> {
    for (program, args, needs) in PROGRAMS {
        if needs.is_some_and(|var| shell.var(var).is_none_or(|v| v.is_empty())) {
            continue;
        }
        // clip.exe reads the Windows code page unless given UTF-16 with a BOM.
        let bytes = match program {
            "clip.exe" => utf16_with_bom(text),
            _ => text.as_bytes().to_vec(),
        };
        if let Some(command) = process(shell, program)
            && pipe_to(command, args, &bytes)
        {
            history::record(shell, text);
            return Ok(());
        }
    }
    if osc52(text) {
        history::record(shell, text);
        return Ok(());
    }
    Err(PluginError::new(
        SERVICE_UNAVAILABLE,
        "no clipboard available",
    ))
}

fn confirmed(io: &mut Io<'_>, shell: &dyn Shell, text: &str) -> Result<i32, PluginError> {
    let motion = ui::motion(shell, io.color);
    let colors = ui::Colors::new(shell, io.color);
    ui::confirm(io.stdout, text, &colors, motion).map_err(PluginError::from)?;
    Ok(0)
}

/// `clipcopy [text]`: copies the text, or stdin without it, quietly (for
/// pipes: `make 2>&1 | clipcopy`).
struct ClipCopy;

impl Command for ClipCopy {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let text = match args.len() > 1 {
            true => args[1..].join(" "),
            false => {
                let mut text = String::new();
                io.stdin
                    .read_to_string(&mut text)
                    .map_err(PluginError::from)?;
                text
            }
        };
        copy(shell, &text)?;
        Ok(0)
    }
}

struct CopyPath;

impl Command for CopyPath {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let path = match args.get(1) {
            Some(arg) => shell.cwd().join(arg),
            None => shell.cwd().to_owned(),
        };
        let path = path.canonicalize().unwrap_or(path);
        let text = path.to_string_lossy().into_owned();
        copy(shell, &text)?;
        confirmed(io, &*shell, &format!("copied {text}"))
    }
}

struct CopyFile;

impl Command for CopyFile {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let Some(name) = args.get(1) else {
            writeln!(io.stderr, "usage: copyfile <file>").map_err(PluginError::from)?;
            return Ok(2);
        };
        let file = shell.cwd().join(name);
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) => {
                writeln!(
                    io.stderr,
                    "copyfile: {}: {error}",
                    Path::new(name).display()
                )
                .map_err(PluginError::from)?;
                return Ok(1);
            }
        };
        copy(shell, &text)?;
        confirmed(io, &*shell, &format!("copied the contents of {name}"))
    }
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (input, expected) in cases {
            assert_eq!(base64(input.as_bytes()), expected, "{input}");
        }
    }
}
