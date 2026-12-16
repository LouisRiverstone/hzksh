//! Small helpers shared by the language segments.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn find_in_path(path_var: &str, name: &str) -> Option<PathBuf> {
    path_var
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join(name))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// Runs `binary args` and returns its trimmed stdout (or stderr, which some
/// tools use for `--version`).
pub fn run_version(binary: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let text = match output.stdout.is_empty() {
        true => output.stderr,
        false => output.stdout,
    };
    let text = String::from_utf8_lossy(&text).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// First dotted version number in `text`: `go version go1.23.4 linux` →
/// `1.23.4`, `PHP 8.3.6 (cli)` → `8.3.6`.
pub fn first_version(text: &str) -> Option<String> {
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if !c.is_ascii_digit() {
            continue;
        }
        let end = text[start..]
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .map_or(text.len(), |offset| start + offset);
        let candidate = text[start..end].trim_end_matches('.');
        if candidate.contains('.') {
            return Some(candidate.to_owned());
        }
        while chars.peek().is_some_and(|(i, _)| *i < end) {
            chars.next();
        }
    }
    None
}

/// `"version"` field of a `package.json`.
pub fn package_version(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let after_key = &text[text.find("\"version\"")? + "\"version\"".len()..];
    let value = after_key
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    Some(value[..value.find('"')?].to_owned())
}
