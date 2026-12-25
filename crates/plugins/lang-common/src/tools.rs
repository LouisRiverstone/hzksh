//! Small helpers shared by the language segments.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use hzksh_seg_common::output_within;

/// Longer than a segment's usual limit: a tool on a JVM starts slowly, the
/// answer is cached and the prompt does not wait for it.
const VERSION_LIMIT: Duration = Duration::from_secs(3);

/// Runs `binary args` and returns its trimmed stdout (or stderr, which some
/// tools use for `--version`).
pub fn run_version(binary: &Path, args: &[&str]) -> Option<String> {
    run_version_with(binary, args, &[])
}

/// [`run_version`] with `env` added to the tool's environment.
pub fn run_version_with(binary: &Path, args: &[&str], env: &[(&str, &str)]) -> Option<String> {
    let mut command = Command::new(binary);
    command.args(args).envs(env.iter().copied());
    let output = output_within(&mut command, VERSION_LIMIT)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_from_either_output_and_none_from_a_hung_tool() {
        let sh = Path::new("/bin/sh");
        assert_eq!(
            run_version(sh, &["-c", "echo v1.2 >&2"]).as_deref(),
            Some("v1.2")
        );
        let started = std::time::Instant::now();
        assert_eq!(run_version(sh, &["-c", "sleep 20"]), None);
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
