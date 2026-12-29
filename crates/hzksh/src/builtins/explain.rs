//! `explain LINE`: what each part of a command line does, without the
//! network. Options come from the man pages and `--help` of the programs
//! installed (the cache Tab reads), builtins from `help`, and pipes,
//! redirections and `&&` from the shell itself. A line that would make the
//! shell ask before running it says why.

use std::io::Write;

use hzksh_api::ui::{Colors, Role};

use super::core::{Kind, kinds};
use super::io_error;
use crate::ShellError;
use crate::editor::highlight::paint_code;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: explain COMMAND...";
/// The widest part shown before its meaning.
const MAX_WIDTH: usize = 24;

/// A piece of the line: a simple command, or what joins two of them.
#[derive(Debug, PartialEq, Eq)]
enum Part<'a> {
    Command(&'a str),
    Joiner(&'a str),
}

/// `line` split at `|`, `||`, `&&`, `;` and `&` outside quotes, keeping the
/// joiners. `>&`, `&>` and `>|` stay in their command: they redirect.
fn split(line: &str) -> Vec<Part<'_>> {
    let bytes = line.as_bytes();
    let mut parts = Vec::new();
    let mut quote: Option<u8> = None;
    let mut start = 0;
    let mut at = 0;
    while at < bytes.len() {
        let c = bytes[at];
        let before = at.checked_sub(1).map(|i| bytes[i]);
        let next = bytes.get(at + 1).copied();
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(c),
            (None, b'\\') => at += 1,
            (None, b'&') if matches!(before, Some(b'>' | b'<')) || next == Some(b'>') => {}
            (None, b'|') if before == Some(b'>') => {}
            (None, b'|' | b'&' | b';' | b'\n') => {
                let width = match (c, next) {
                    (b'|', Some(b'|' | b'&')) | (b'&', Some(b'&')) => 2,
                    _ => 1,
                };
                parts.push(Part::Command(&line[start..at]));
                parts.push(Part::Joiner(&line[at..at + width]));
                at += width;
                start = at;
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    parts.push(Part::Command(&line[start.min(line.len())..]));
    parts
        .into_iter()
        .filter(|part| !matches!(part, Part::Command(text) if text.trim().is_empty()))
        .collect()
}

fn joiner(joiner: &str) -> &'static str {
    match joiner {
        "|" => "sends the output of the command before into the next one",
        "|&" => "sends the output and the errors into the next command",
        "&&" => "runs the next command only if this one worked",
        "||" => "runs the next command only if this one failed",
        "&" => "runs the command before in the background",
        _ => "then runs the next command",
    }
}

/// A redirection word: its operator and target (empty when the target is
/// the next word).
fn redirection(word: &str) -> Option<(&str, &str)> {
    let digits = word.len() - word.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let rest = &word[digits..];
    let operator = ["&>>", "&>", ">>", ">&", ">|", "<<<", "<<", "<&", ">", "<"]
        .into_iter()
        .find(|operator| rest.starts_with(operator))?;
    let end = digits + operator.len();
    Some((&word[..end], &word[end..]))
}

/// What a redirection does, its target filled in.
fn redirect_meaning(operator: &str, target: &str) -> String {
    let errors = operator.starts_with('2');
    let op = operator.trim_start_matches(|c: char| c.is_ascii_digit());
    let null = target == "/dev/null";
    let text = match (op, errors) {
        (">&", _) if target == "1" => "sends the errors where the output goes".to_owned(),
        (">&", _) if target == "2" => "sends the output to the errors".to_owned(),
        ("&>" | "&>>", _) if null => "discards the output and the errors".to_owned(),
        (">" | ">|" | ">>", true) if null => "discards the errors".to_owned(),
        (">" | ">|" | ">>", false) if null => "discards the output".to_owned(),
        ("&>", _) => format!("writes the output and the errors to {target}, replacing it"),
        ("&>>", _) => format!("adds the output and the errors to the end of {target}"),
        (">" | ">|", true) => format!("writes the errors to {target}, replacing it"),
        (">" | ">|", false) => format!("writes the output to {target}, replacing it"),
        (">>", true) => format!("adds the errors to the end of {target}"),
        (">>", false) => format!("adds the output to the end of {target}"),
        ("<<<", _) => "reads the input from this text".to_owned(),
        ("<<", _) => format!("takes the lines below as input, up to {target}"),
        ("<", _) => format!("reads the input from {target}"),
        _ => format!("redirects to {target}"),
    };
    tr(&text).into_owned()
}

/// Leading words that change how the rest runs.
fn prefix(word: &str) -> Option<&'static str> {
    Some(match word {
        "sudo" | "doas" => "runs the rest as root",
        "env" => "runs the rest with the variables given",
        "nohup" => "keeps the rest running after the terminal closes",
        "time" => "prints how long the rest took",
        "nice" => "runs the rest with a lower priority",
        "command" => "runs the rest skipping functions and aliases",
        "exec" => "replaces the shell with the rest",
        "builtin" => "runs the builtin, even with a function of the same name",
        _ => return None,
    })
}

/// The meaning of an option of a program, `-xzf` read as `-x -z -f` when
/// the cluster itself is not listed.
fn option_meanings(word: &str, options: &[hzksh_api::Candidate]) -> Vec<(String, String)> {
    let find = |name: &str| {
        options
            .iter()
            .find(|option| option.value == name)
            .map(|option| option.description.clone().unwrap_or_default())
    };
    let name = word.split('=').next().unwrap_or(word);
    if let Some(found) = find(name) {
        return vec![(word.to_owned(), found)];
    }
    let cluster = word
        .strip_prefix('-')
        .filter(|rest| !rest.starts_with('-') && rest.len() > 1);
    if let Some(cluster) = cluster {
        let split: Vec<(String, String)> = cluster
            .chars()
            .map(|c| {
                let short = format!("-{c}");
                let meaning = find(&short).unwrap_or_default();
                (short, meaning)
            })
            .collect();
        if split.iter().any(|(_, meaning)| !meaning.is_empty()) {
            return split;
        }
    }
    vec![(
        word.to_owned(),
        tr("an option its help does not list").into_owned(),
    )]
}

/// The first sentence of a builtin's `help`.
pub fn builtin_summary(name: &str) -> Option<String> {
    let (_, _, description) = super::info::HELP.iter().find(|(own, _, _)| *own == name)?;
    let description = tr(description);
    Some(
        description
            .split(". ")
            .next()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_owned(),
    )
}

/// The lines for one simple command: each word and what it does.
fn command_lines(shell: &mut Shell, text: &str) -> Vec<(String, String)> {
    let words = crate::guard::words(text);
    let mut lines = Vec::new();
    let mut rest = words.as_slice();
    while let Some((first, tail)) = rest.split_first() {
        if let Some((name, _)) = first
            .split_once('=')
            .filter(|(name, _)| crate::parse::is_valid_name(name))
        {
            lines.push((
                first.clone(),
                tr(&format!("sets {name} for this command only")).into_owned(),
            ));
        } else if let Some(meaning) = prefix(first) {
            lines.push((first.clone(), tr(meaning).into_owned()));
        } else {
            break;
        }
        rest = tail;
        // `sudo -u bob`, `nice -n 5`: the prefix's own options.
        while rest.first().is_some_and(|word| word.starts_with('-')) {
            lines.push((
                rest[0].clone(),
                tr("an option of the word before").into_owned(),
            ));
            rest = &rest[1..];
        }
    }
    let Some((name, arguments)) = rest.split_first() else {
        return lines;
    };
    let found = kinds(shell, name, false);
    let (summary, mut options) = match found.first() {
        Some(Kind::Alias(value)) => (tr(&format!("alias for `{value}`")).into_owned(), None),
        Some(Kind::Keyword) => (tr("a word of the shell's syntax").into_owned(), None),
        Some(Kind::Function) => (tr("a function defined in this shell").into_owned(), None),
        Some(Kind::Builtin) => (builtin_summary(name).unwrap_or_default(), None),
        Some(Kind::Plugin(owner)) => (
            tr(&format!("a command from plugin {owner}")).into_owned(),
            None,
        ),
        Some(Kind::File(path)) => {
            let summary = hzksh_plugin_completions::help::summary(name, &shell.cwd)
                .unwrap_or_else(|| path.display().to_string());
            (
                summary,
                hzksh_plugin_completions::help::options_of(name, &shell.cwd),
            )
        }
        None => (
            tr("not found: no command, alias or function has this name").into_owned(),
            None,
        ),
    };
    lines.push((name.clone(), summary));
    let mut words = arguments.iter();
    let mut subcommand_checked = false;
    while let Some(word) = words.next() {
        if let Some((operator, target)) = redirection(word) {
            let target = match target.is_empty() {
                true => words.next().cloned().unwrap_or_default(),
                false => target.to_owned(),
            };
            let shown = match word.ends_with(operator) {
                true => format!("{word} {target}"),
                false => word.clone(),
            };
            lines.push((shown, redirect_meaning(operator, &target)));
            continue;
        }
        if word.starts_with('-') && word.len() > 1 {
            let listed = options
                .as_ref()
                .map_or(&[][..], |parsed| parsed.options.as_slice());
            match options.is_some() {
                true => lines.extend(option_meanings(word, listed)),
                false => lines.push((word.clone(), tr("an option").into_owned())),
            }
            continue;
        }
        if !subcommand_checked && options.is_some() {
            subcommand_checked = true;
            // `git push`: the subcommand's own page has its options.
            let page =
                hzksh_plugin_completions::help::options_of_subcommand(name, word, &shell.cwd);
            let listed = options
                .as_ref()
                .and_then(|parsed| parsed.subcommands.iter().find(|sub| &sub.value == word))
                .and_then(|sub| sub.description.clone());
            if page.is_some() || listed.is_some() {
                let summary = listed
                    .or_else(|| {
                        hzksh_plugin_completions::help::summary(
                            &format!("{name}-{word}"),
                            &shell.cwd,
                        )
                    })
                    .unwrap_or_default();
                lines.push((word.clone(), summary));
                if page.is_some() {
                    options = page;
                }
                continue;
            }
        }
        lines.push((word.clone(), tr("an argument").into_owned()));
    }
    lines
}

/// Why the shell would ask before running `line` (see [`crate::guard`]).
fn questions(shell: &Shell, line: &str) -> Vec<String> {
    let mut why = Vec::new();
    if !crate::guard::hidden_characters(line).is_empty() {
        why.push(tr("it has characters that look like others or do not show").into_owned());
    }
    let home = shell.var("HOME").unwrap_or_default();
    for command in crate::guard::commands(line) {
        let words = crate::guard::words(command);
        if let Some(target) = crate::guard::rm_danger(&words, &shell.cwd, &home) {
            why.push(tr(&format!("it removes {target} and all below it")).into_owned());
        }
        if crate::guard::force_push(&words).is_some() {
            why.push(tr("it force pushes, which rewrites the branch for everyone").into_owned());
        }
        if let Some(tool) = crate::guard::changes_infrastructure(&words) {
            why.push(tr(&format!("it changes infrastructure with {tool}; the shell asks when the target looks like production")).into_owned());
        }
    }
    if crate::guard::piped_to_shell(line).is_some() {
        why.push(
            tr("it runs a script straight from a download; the shell shows it to you first")
                .into_owned(),
        );
    }
    why
}

/// `line` in the command line's colors when `colors` paints.
fn code(line: &str, colors: &Colors) -> String {
    match colors.enabled() {
        true => paint_code(line, &crate::theme::current_theme()),
        false => line.to_owned(),
    }
}

/// One part and its meaning, in a column `width` wide; a wider part takes a
/// line of its own. The padding stays outside the escapes.
fn row(part: &str, meaning: &str, width: usize, colors: &Colors) -> String {
    let count = part.chars().count();
    let shown = colors.strong(None, part);
    let meaning = colors.paint(Role::Muted, meaning);
    match count > width {
        true => format!("  {shown}\n  {:width$}  {meaning}", ""),
        false => format!("  {shown}{:pad$}  {meaning}", "", pad = width - count),
    }
}

pub fn explain(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.len() < 2 {
        return Err(ShellError::new("BUILTIN_USAGE", USAGE));
    }
    let line = args[1..].join(" ");
    let mut lines: Vec<(String, String)> = Vec::new();
    for part in split(&line) {
        match part {
            Part::Command(text) => lines.extend(command_lines(shell, text)),
            Part::Joiner(text) => lines.push((text.to_owned(), tr(joiner(text)).into_owned())),
        }
    }
    let width = lines
        .iter()
        .map(|(part, _)| part.chars().count())
        .filter(|width| *width <= MAX_WIDTH)
        .max()
        .unwrap_or(0);
    let color = io.tty() && shell.var("NO_COLOR").is_none();
    let colors = Colors::new(&*shell, color);
    writeln!(io.stdout, "{}", code(&line, &colors)).map_err(io_error)?;
    for (part, meaning) in &lines {
        let meaning = meaning.split_whitespace().collect::<Vec<_>>().join(" ");
        writeln!(io.stdout, "{}", row(part, &meaning, width, &colors)).map_err(io_error)?;
    }
    let why = questions(shell, &line);
    if !why.is_empty() {
        writeln!(
            io.stdout,
            "{}",
            tr("the shell asks before running this line:")
        )
        .map_err(io_error)?;
        for reason in why {
            writeln!(io.stdout, "  {reason}").map_err(io_error)?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_is_split_at_joiners_but_not_redirections() {
        let parts = split("a 2>&1 | b && c &> log; d >| f &");
        assert_eq!(
            parts,
            [
                Part::Command("a 2>&1 "),
                Part::Joiner("|"),
                Part::Command(" b "),
                Part::Joiner("&&"),
                Part::Command(" c &> log"),
                Part::Joiner(";"),
                Part::Command(" d >| f "),
                Part::Joiner("&"),
            ]
        );
        assert_eq!(split("echo 'a | b'"), [Part::Command("echo 'a | b'")]);
    }

    #[test]
    fn redirections_say_where_things_go() {
        assert_eq!(redirection("2>/dev/null"), Some(("2>", "/dev/null")));
        assert_eq!(redirection(">>"), Some((">>", "")));
        assert_eq!(redirection("file"), None);
        assert_eq!(redirect_meaning("2>", "/dev/null"), "discards the errors");
        assert_eq!(
            redirect_meaning("2>&", "1"),
            "sends the errors where the output goes"
        );
        assert_eq!(
            redirect_meaning(">>", "log"),
            "adds the output to the end of log"
        );
    }

    /// `text` without its escape sequences.
    fn visible(text: &str) -> String {
        let mut pieces = text.split('\x1b');
        let first = pieces.next().unwrap_or_default().to_owned();
        pieces.fold(first, |out, piece| {
            out + piece.split_once('m').map_or("", |(_, rest)| rest)
        })
    }

    #[test]
    fn color_keeps_the_text_and_the_columns() {
        let (plain, color) = (Colors::default(), Colors::fallback());
        assert_eq!(row("-l", "long", 4, &plain), "  -l    long");
        assert_eq!(row("--all", "all", 4, &plain), "  --all\n        all");
        assert_eq!(code("ls -l | wc", &plain), "ls -l | wc");
        for part in ["-l", "--all", "é"] {
            let painted = row(part, "it", 4, &color);
            assert_ne!(painted, row(part, "it", 4, &plain));
            assert_eq!(visible(&painted), row(part, "it", 4, &plain));
        }
        assert_eq!(visible(&code("ls -l | wc", &color)), "ls -l | wc");
    }

    #[test]
    fn clustered_short_options_are_read_one_by_one() {
        let option = |value: &str, description: &str| hzksh_api::Candidate {
            value: value.to_owned(),
            description: Some(description.to_owned()),
            icon: None,
        };
        let options = [
            option("-x", "extract"),
            option("-z", "gzip"),
            option("-f", "file"),
            option("--color", "colors"),
        ];
        let read = option_meanings("-xzf", &options);
        assert_eq!(read[0], ("-x".to_owned(), "extract".to_owned()));
        assert_eq!(read.len(), 3);
        assert_eq!(option_meanings("--color=auto", &options)[0].1, "colors");
        assert_eq!(
            option_meanings("-q", &options)[0].1,
            "an option its help does not list"
        );
    }
}
