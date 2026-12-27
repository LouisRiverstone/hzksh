//! `hl [-l] [--color] PATTERN...`: paints what matches each pattern (a
//! regular expression) in a color of the theme, line by line as the lines
//! come, so `tail -f log | hl error` shows each line at once. `-l` paints
//! the log levels (ERROR, WARN, INFO, DEBUG) and dates.

use std::io::{BufRead, BufReader, IsTerminal, Write};

use hzksh_api::ui::{Colors, Role};
use regex::bytes::{Regex, RegexBuilder};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const USAGE: &str = "usage: hl [-l] [--color] PATTERN...";

/// The colors given to the patterns, in turn.
const TURNS: [Role; 7] = [
    Role::Error,
    Role::String,
    Role::Ok,
    Role::Accent,
    Role::Keyword,
    Role::Variable,
    Role::Option,
];

/// A log level is a word in capitals (`ERROR`, `Error`) or, in lower case,
/// the value of a `level=` or `"level":` field or a word in brackets.
fn level(words: &str) -> String {
    let capitals: Vec<String> = words
        .split('|')
        .flat_map(|word| {
            let mut title = word.to_owned();
            title[..1].make_ascii_uppercase();
            [word.to_ascii_uppercase(), title]
        })
        .collect();
    format!(
        r#"\b({})\b|(?:\blevel=|"level":\s*"|\[)({words})\b"#,
        capitals.join("|")
    )
}

/// The patterns of `-l`, each with its color.
pub(crate) fn log_patterns() -> Vec<(Regex, Role)> {
    let date = concat!(
        r"\b\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}(?::\d{2}(?:[.,]\d+)?)?(?:Z|[+-]\d{2}:?\d{2})?)?\b",
        r"|\b(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) [ \d]\d \d{2}:\d{2}:\d{2}\b",
        r"|\b\d{2}:\d{2}:\d{2}(?:[.,]\d+)?\b",
    );
    [
        (
            level("error|err|fatal|critical|crit|panic|emerg|alert"),
            Role::Error,
        ),
        (level("warning|warn"), Role::String),
        (level("info|notice"), Role::Ok),
        (level("debug|trace"), Role::Option),
        (date.to_owned(), Role::Muted),
    ]
    .into_iter()
    .filter_map(|(pattern, role)| Some((Regex::new(&pattern).ok()?, role)))
    .collect()
}

/// A pattern with no capital letter ignores case.
fn compile(pattern: &str) -> Result<Regex, ShellError> {
    let smart = !pattern.chars().any(char::is_uppercase);
    RegexBuilder::new(pattern)
        .case_insensitive(smart)
        .build()
        .map_err(|error| {
            let reason = error.to_string();
            let reason = reason.lines().last().unwrap_or_default().trim();
            ShellError::new(
                "BUILTIN_USAGE",
                format!("hl: {pattern}: not a valid pattern: {reason}"),
            )
        })
}

/// The color of each byte of `line`: the first pattern that takes a byte
/// keeps it. A pattern with a group paints only what the group took.
pub fn paint_line(line: &[u8], patterns: &[(Regex, Role)], colors: &Colors) -> Vec<u8> {
    let mut roles: Vec<Option<Role>> = vec![None; line.len()];
    for (pattern, role) in patterns {
        for found in pattern.captures_iter(line) {
            let span = (1..found.len())
                .find_map(|group| found.get(group))
                .or_else(|| found.get(0));
            let Some(span) = span else { continue };
            for slot in &mut roles[span.range()] {
                slot.get_or_insert(*role);
            }
        }
    }
    paint_roles(line, &roles, colors)
}

/// `line` with each run of bytes of the same role in that role's color.
pub fn paint_roles(line: &[u8], roles: &[Option<Role>], colors: &Colors) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len() + 16);
    let mut at = 0;
    while at < line.len() {
        let role = roles[at];
        let end = (at..line.len())
            .find(|&next| roles[next] != role)
            .unwrap_or(line.len());
        match role {
            Some(role) => {
                out.extend_from_slice(format!("\x1b[{}m", colors.sgr(role)).as_bytes());
                out.extend_from_slice(&line[at..end]);
                out.extend_from_slice(b"\x1b[0m");
            }
            None => out.extend_from_slice(&line[at..end]),
        }
        at = end;
    }
    out
}

pub fn hl(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut logs = false;
    let mut forced = false;
    let mut patterns = Vec::new();
    let mut only_patterns = false;
    for arg in &args[1..] {
        match arg.as_str() {
            "--" if !only_patterns => only_patterns = true,
            "-l" | "--logs" if !only_patterns => logs = true,
            "--color" if !only_patterns => forced = true,
            flag if flag.starts_with('-') && flag.len() > 1 && !only_patterns => {
                return Err(ShellError::new("BUILTIN_USAGE", USAGE));
            }
            pattern => patterns.push(pattern),
        }
    }
    if patterns.is_empty() && !logs {
        // `hl` alone at the terminal pages through the history, as it did
        // before it painted output.
        if std::io::stdin().is_terminal()
            && shell
                .plugins
                .registry
                .commands
                .get("history")
                .is_some_and(|entry| !shell.plugins.is_disabled(entry.owner))
        {
            return Ok(crate::exec::run_line(
                shell,
                &format!("history {} | less", 1_000_000),
            ));
        }
        return Err(ShellError::new("BUILTIN_USAGE", USAGE));
    }
    let mut compiled = Vec::new();
    for (turn, pattern) in patterns.iter().enumerate() {
        compiled.push((compile(pattern)?, TURNS[turn % TURNS.len()]));
    }
    if logs {
        compiled.extend(log_patterns());
    }
    let color = forced || (io.tty() && crate::error::no_color_unset());
    let colors = Colors::new(&*shell, color);
    let mut input = BufReader::new(&mut io.stdin);
    let mut line = Vec::new();
    loop {
        line.clear();
        // `read_until` returns as soon as a line is whole: nothing waits
        // for more input.
        let read = match input.read_until(b'\n', &mut line) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error(error)),
        };
        if read == 0 {
            return Ok(0);
        }
        let (body, end) = match line.strip_suffix(b"\n") {
            Some(body) => (body, &b"\n"[..]),
            None => (&line[..], &b""[..]),
        };
        let painted = match colors.enabled() {
            true => paint_line(body, &compiled, &colors),
            false => body.to_vec(),
        };
        let written = io
            .stdout
            .write_all(&painted)
            .and_then(|()| io.stdout.write_all(end))
            .and_then(|()| io.stdout.flush());
        match written {
            Ok(()) => {}
            // The reader went away (`| head`): done, as `grep` would be.
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => return Ok(0),
            Err(error) => return Err(io_error(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors() -> Colors {
        Colors::from_roles(|role| match role {
            Role::Error => "31".into(),
            Role::String => "33".into(),
            Role::Ok => "32".into(),
            Role::Muted => "90".into(),
            Role::Option => "34".into(),
            _ => "35".into(),
        })
    }

    fn paint(line: &str, patterns: &[(Regex, Role)]) -> String {
        String::from_utf8(paint_line(line.as_bytes(), patterns, &colors())).unwrap()
    }

    #[test]
    fn each_pattern_its_color_and_the_first_one_wins() {
        let patterns = vec![
            (compile("erro").unwrap(), Role::Error),
            (compile(r"id=(\d+)").unwrap(), Role::String),
            (compile("o").unwrap(), Role::Ok),
        ];
        assert_eq!(
            paint("ERRO id=42", &patterns),
            "\x1b[31mERRO\x1b[0m id=\x1b[33m42\x1b[0m"
        );
        assert_eq!(paint("no", &patterns), "n\x1b[32mo\x1b[0m");
        assert_eq!(paint("", &patterns), "");
        // A capital letter makes the pattern match case.
        assert!(!compile("Warn").unwrap().is_match(b"warn"));
        assert!(compile("(").is_err());
    }

    #[test]
    fn log_levels_and_dates() {
        let patterns = log_patterns();
        let line = paint(
            "2026-12-26T10:00:01Z ERROR db down; level=warn; [info] Debug",
            &patterns,
        );
        assert_eq!(
            line,
            "\x1b[90m2026-12-26T10:00:01Z\x1b[0m \x1b[31mERROR\x1b[0m db down; level=\x1b[33mwarn\x1b[0m; [\x1b[32minfo\x1b[0m] \x1b[34mDebug\x1b[0m"
        );
        // A lower-case word on its own is just a word.
        assert_eq!(paint("no error here", &patterns), "no error here");
        assert_eq!(
            paint("Dec 26 10:00:01 host", &patterns),
            "\x1b[90mDec 26 10:00:01\x1b[0m host"
        );
    }
}
