//! `rx [-i] [-g] [-r REPLACEMENT] [--color] PATTERN [TEXT...]`: tries a
//! regular expression, with the engine `[[ =~ ]]` and `hl` use, on TEXT or
//! on each line of the input. Each line that matches is shown with the
//! match painted and, under it, the span of the match and of every group,
//! numbered and named. `-g` shows every match, `-i` ignores case and `-r`
//! shows the line after the replacement (`$1`, `${name}`).

use std::io::{BufRead, BufReader, Write};

use hzksh_api::ui::{Colors, Role};
use regex::{Captures, Regex, RegexBuilder};

use super::hl::paint_roles;
use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: rx [-i] [-g] [-r REPLACEMENT] [--color] PATTERN [TEXT...]";

/// The colors of the groups, in turn; the whole match is `Role::Accent`.
const GROUPS: [Role; 6] = [
    Role::String,
    Role::Keyword,
    Role::Variable,
    Role::Option,
    Role::Error,
    Role::Ok,
];

fn group_role(group: usize) -> Role {
    match group {
        0 => Role::Accent,
        _ => GROUPS[(group - 1) % GROUPS.len()],
    }
}

#[derive(Default)]
struct Options {
    ignore_case: bool,
    all: bool,
    replacement: Option<String>,
    color: bool,
}

/// The column (counted in characters, from 1) where the regex engine's
/// message puts its `^` under the pattern, and the reason on its last line.
pub(super) fn error_place(message: &str) -> (Option<usize>, String) {
    let lines: Vec<&str> = message.lines().collect();
    let reason = lines
        .last()
        .map(|line| line.trim().trim_start_matches("error: ").to_owned())
        .unwrap_or_default();
    let column = lines
        .iter()
        .find(|line| line.contains('^') && line.chars().all(|c| c == ' ' || c == '^'))
        .and_then(|line| line.chars().position(|c| c == '^'))
        .map(|at| at.saturating_sub(4) + 1);
    (column, reason)
}

fn compile(pattern: &str, ignore_case: bool) -> Result<Regex, ShellError> {
    RegexBuilder::new(pattern)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|error| {
            let (column, reason) = error_place(&error.to_string());
            let Some(column) = column else {
                return ShellError::new(
                    "BUILTIN_USAGE",
                    format!("rx: {pattern}: not a valid pattern: {reason}"),
                );
            };
            let caret = " ".repeat(column - 1);
            ShellError::new(
                "BUILTIN_USAGE",
                format!(
                    "rx: not a valid pattern at column {column}: {reason}\n  {pattern}\n  {caret}^"
                ),
            )
        })
}

/// The character offsets of a byte span of `line`.
fn columns(line: &str, start: usize, end: usize) -> (usize, usize) {
    let count = |at: usize| line[..at].chars().count();
    (count(start), count(end))
}

/// `line` with each match painted: the whole match, then each group over
/// it, so an inner group shows through the one around it.
fn paint(line: &str, matches: &[Captures<'_>], colors: &Colors) -> String {
    if !colors.enabled() {
        return line.to_owned();
    }
    let mut roles = vec![None; line.len()];
    for found in matches {
        for (group, span) in found.iter().enumerate() {
            let Some(span) = span else { continue };
            for slot in &mut roles[span.range()] {
                *slot = Some(group_role(group));
            }
        }
    }
    String::from_utf8_lossy(&paint_roles(line.as_bytes(), &roles, colors)).into_owned()
}

/// The lines under a matching line: each match's span and text, then each
/// group's number, name and text (`-` for one that took no part).
fn describe(line: &str, regex: &Regex, matches: &[Captures<'_>], colors: &Colors) -> String {
    let names: Vec<Option<&str>> = regex.capture_names().collect();
    let mut out = String::new();
    for found in matches {
        for (group, span) in found.iter().enumerate() {
            let indent = if group == 0 { "  " } else { "    " };
            let label = match (group, names.get(group).copied().flatten()) {
                (0, _) => String::new(),
                (_, Some(name)) => format!("{group} {name} "),
                (_, None) => format!("{group} "),
            };
            let Some(span) = span else {
                out.push_str(&format!("{indent}{label}-\n"));
                continue;
            };
            let (start, end) = columns(line, span.start(), span.end());
            let text = colors.paint(group_role(group), &format!("{:?}", span.as_str()));
            match group {
                0 => out.push_str(&format!("{indent}[{start}..{end}] {text}\n")),
                _ => out.push_str(&format!("{indent}{label}{text}\n")),
            }
        }
    }
    out
}

/// What `rx` prints for one line, `None` when the pattern does not match.
fn show(line: &str, regex: &Regex, options: &Options, colors: &Colors) -> Option<String> {
    let matches: Vec<Captures<'_>> = match options.all {
        true => regex.captures_iter(line).collect(),
        false => regex.captures(line).into_iter().collect(),
    };
    if matches.is_empty() {
        return None;
    }
    let mut out = paint(line, &matches, colors);
    out.push('\n');
    out.push_str(&describe(line, regex, &matches, colors));
    if let Some(replacement) = &options.replacement {
        let replaced = match options.all {
            true => regex.replace_all(line, replacement.as_str()),
            false => regex.replace(line, replacement.as_str()),
        };
        out.push_str(&format!("  → {replaced}\n"));
    }
    Some(out)
}

fn parse_args(args: &[String]) -> Result<(Options, String, Vec<String>), ShellError> {
    let mut options = Options::default();
    let mut words = Vec::new();
    let mut only_words = false;
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--" if !only_words => only_words = true,
            "-i" if !only_words => options.ignore_case = true,
            "-g" if !only_words => options.all = true,
            "--color" if !only_words => options.color = true,
            "-r" if !only_words => {
                let Some(replacement) = rest.next() else {
                    return Err(ShellError::new("BUILTIN_USAGE", USAGE));
                };
                options.replacement = Some(replacement.clone());
            }
            flag if flag.starts_with('-') && flag.len() > 1 && !only_words && words.is_empty() => {
                return Err(ShellError::new("BUILTIN_USAGE", USAGE));
            }
            word => words.push(word.to_owned()),
        }
    }
    if words.is_empty() {
        return Err(ShellError::new("BUILTIN_USAGE", USAGE));
    }
    let pattern = words.remove(0);
    Ok((options, pattern, words))
}

fn write(stdout: &mut dyn Write, text: &str) -> Result<bool, ShellError> {
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(io_error(error)),
    }
}

pub fn rx(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let (options, pattern, words) = parse_args(args)?;
    let regex = compile(&pattern, options.ignore_case)?;
    let color = options.color || (io.tty() && crate::error::no_color_unset());
    let colors = Colors::new(&*shell, color);
    let mut matched = false;
    if !words.is_empty() {
        if let Some(out) = show(&words.join(" "), &regex, &options, &colors) {
            matched = true;
            write(&mut io.stdout, &out)?;
        }
        return Ok(no_match(io, matched));
    }
    let mut input = BufReader::new(&mut io.stdin);
    let mut line = Vec::new();
    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error(error)),
        }
        let body = line.strip_suffix(b"\n").unwrap_or(&line);
        let body = body.strip_suffix(b"\r").unwrap_or(body);
        let Some(out) = show(&String::from_utf8_lossy(body), &regex, &options, &colors) else {
            continue;
        };
        matched = true;
        // The reader went away (`| head`): done, as `grep` would be.
        if !write(&mut io.stdout, &out)? {
            return Ok(0);
        }
    }
    Ok(no_match(io, matched))
}

/// 0 when something matched; else says so on stderr and gives 1.
fn no_match(io: &mut StdIo, matched: bool) -> i32 {
    if matched {
        return 0;
    }
    let _ = writeln!(io.stderr, "{}", tr("rx: no match"));
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors() -> Colors {
        Colors::from_roles(|role| match role {
            Role::Accent => "7".into(),
            Role::String => "33".into(),
            Role::Keyword => "35".into(),
            _ => "36".into(),
        })
    }

    fn options(all: bool, replacement: Option<&str>) -> Options {
        Options {
            all,
            replacement: replacement.map(str::to_owned),
            ..Options::default()
        }
    }

    #[test]
    fn groups_are_numbered_and_named() {
        let regex = compile(r"(?<year>\d{4})-(\d\d)(x)?", false).unwrap();
        let out = show(
            "on 2026-12 ok",
            &regex,
            &options(false, None),
            &Colors::default(),
        );
        assert_eq!(
            out.as_deref(),
            Some(
                "on 2026-12 ok\n  [3..10] \"2026-12\"\n    1 year \"2026\"\n    2 \"12\"\n    3 -\n"
            )
        );
        assert!(show("nothing", &regex, &options(false, None), &Colors::default()).is_none());
    }

    #[test]
    fn every_match_and_the_replacement() {
        let regex = compile(r"(\w)é", false).unwrap();
        let one = show(
            "café olé",
            &regex,
            &options(false, Some("<$1>")),
            &Colors::default(),
        );
        assert_eq!(
            one.as_deref(),
            Some("café olé\n  [2..4] \"fé\"\n    1 \"f\"\n  → ca<f> olé\n")
        );
        let all = show(
            "café olé",
            &regex,
            &options(true, Some("<$1>")),
            &Colors::default(),
        );
        assert_eq!(
            all.as_deref(),
            Some(
                "café olé\n  [2..4] \"fé\"\n    1 \"f\"\n  [6..8] \"lé\"\n    1 \"l\"\n  → ca<f> o<l>\n"
            )
        );
    }

    #[test]
    fn the_match_and_its_groups_are_painted() {
        let regex = compile(r"a(b)c", false).unwrap();
        let matches: Vec<Captures<'_>> = regex.captures("xabcx").into_iter().collect();
        assert_eq!(
            paint("xabcx", &matches, &colors()),
            "x\x1b[7ma\x1b[0m\x1b[33mb\x1b[0m\x1b[7mc\x1b[0mx"
        );
    }

    #[test]
    fn case_and_syntax_errors_with_their_column() {
        assert!(compile("abc", true).unwrap().is_match("ABC"));
        assert!(!compile("abc", false).unwrap().is_match("ABC"));
        let error = compile("ab(c", false).unwrap_err();
        assert_eq!(
            error.message,
            "rx: not a valid pattern at column 3: unclosed group\n  ab(c\n    ^"
        );
        let error = compile(r"a\q", false).unwrap_err();
        assert!(error.message.contains("column 2"), "{}", error.message);
    }

    #[test]
    fn arguments() {
        let words = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
        let (options, pattern, text) = parse_args(&words("rx -g -r $1 a(b) one two")).unwrap();
        assert!(options.all && options.replacement.as_deref() == Some("$1"));
        assert_eq!((pattern.as_str(), text.len()), ("a(b)", 2));
        let (_, pattern, _) = parse_args(&words("rx -- -x")).unwrap();
        assert_eq!(pattern, "-x");
        assert!(parse_args(&words("rx -z a")).is_err());
        assert!(parse_args(&words("rx -r")).is_err());
        assert!(parse_args(&words("rx")).is_err());
    }
}
