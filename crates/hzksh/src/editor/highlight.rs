//! Syntax highlighting while typing.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use nu_ansi_term::Style;
use reedline::{AbbrExpandContext, AutoPairAction, AutoPairContext, Highlighter, StyledText};

use super::commands::{CommandIndex, Known};
use crate::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Plain,
    Command,
    Keyword,
    UnknownCommand,
    Option,
    Path,
    Quoted,
    Variable,
    Operator,
    Comment,
    Assignment,
}

/// Without colors (`NO_COLOR`): a command that does not exist is bold and
/// underlined, paths underlined, comments italic, the rest plain.
fn plain_style(role: Role) -> Style {
    match role {
        Role::UnknownCommand => Style::new().bold().underline(),
        Role::Path => Style::new().underline(),
        Role::Comment => Style::new().italic(),
        _ => Style::new(),
    }
}

fn style(role: Role, theme: &Theme) -> Style {
    match role {
        Role::Plain => Style::new(),
        Role::Command => theme.command.to_nu().normal(),
        Role::Keyword => theme.keyword.to_nu().normal(),
        Role::UnknownCommand => theme.unknown_command.to_nu().bold(),
        Role::Option => theme.option.to_nu().normal(),
        Role::Path => Style::new().underline(),
        Role::Quoted => theme.string.to_nu().normal(),
        Role::Variable | Role::Assignment => theme.variable.to_nu().normal(),
        Role::Operator => theme.operator.to_nu().bold(),
        Role::Comment => theme.comment.to_nu().italic(),
    }
}

pub struct ShellHighlighter {
    pub commands: CommandIndex,
    pub cwd: Arc<RwLock<PathBuf>>,
    /// Receives the command names of the line, for segments shown only
    /// while a command is typed.
    pub typed: crate::prompt::TypedCommands,
    /// Refreshed before each prompt, so `hzksh reload` recolors.
    pub theme: Arc<RwLock<Theme>>,
    /// The shell's aliases (in the completion state): `k` also counts as
    /// the `kubectl` it stands for.
    pub completion: Arc<RwLock<super::complete::CompletionState>>,
}

/// How many aliases deep a command is followed (`alias a=b b=c`).
const ALIAS_DEPTH: usize = 4;

/// `commands` plus the command each alias stands for (`k` → `kubectl`,
/// `kgp='kubectl get pods'` → `kubectl`, past `sudo` and `VAR=x`).
pub fn with_alias_targets(
    commands: Vec<String>,
    aliases: &std::collections::HashMap<String, String>,
) -> Vec<String> {
    let mut all = commands.clone();
    for command in commands {
        let mut current = command;
        for _ in 0..ALIAS_DEPTH {
            let Some(value) = aliases.get(&current) else {
                break;
            };
            let target = value
                .split_whitespace()
                .find(|word| !word.contains('=') && !PRECOMMANDS.contains(word));
            let Some(target) = target.map(unquote) else {
                break;
            };
            if all.contains(&target) {
                break;
            }
            all.push(target.clone());
            current = target;
        }
    }
    all
}

/// Accumulates styled text, merging runs of the same role.
#[derive(Default)]
struct Painter {
    runs: Vec<(Role, String)>,
    /// Words in command position.
    commands: Vec<String>,
}

impl Painter {
    fn push(&mut self, role: Role, text: &str) {
        if let Some((last, run)) = self.runs.last_mut()
            && *last == role
        {
            run.push_str(text);
            return;
        }
        self.runs.push((role, text.to_owned()));
    }
}

fn is_operator(c: char) -> bool {
    matches!(c, '|' | '&' | ';' | '<' | '>' | '(' | ')')
}

/// Operators after which a new command starts.
fn starts_command(op: &str) -> bool {
    matches!(op, "|" | "||" | "&&" | "&" | ";" | "(" | "|&")
}

/// Commands that run the next word as a command: it is colored and
/// matched as one too.
const PRECOMMANDS: [&str; 7] = ["sudo", "command", "env", "nice", "time", "nohup", "exec"];

fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Removes quotes and backslashes to get what the shell will see.
fn unquote(word: &str) -> String {
    word.chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\'))
        .collect()
}

fn expand_home(word: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    match word.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            PathBuf::from(format!("{home}{rest}"))
        }
        _ => PathBuf::from(word),
    }
}

/// Paints the inside of a word: quoted spans and `$VAR`s get their own color.
fn paint_word(painter: &mut Painter, word: &str, base: Role) {
    let mut chars = word.char_indices().peekable();
    let mut quote: Option<char> = None;
    while let Some((index, c)) = chars.next() {
        let text = &word[index..index + c.len_utf8()];
        match (quote, c) {
            (None, '\'' | '"') => {
                quote = Some(c);
                painter.push(Role::Quoted, text);
            }
            (Some(open), _) if c == open => {
                quote = None;
                painter.push(Role::Quoted, text);
            }
            (Some('\''), _) => painter.push(Role::Quoted, text),
            (_, '$') => {
                painter.push(Role::Variable, text);
                while let Some((next_index, next)) = chars.peek().copied() {
                    if !(next.is_ascii_alphanumeric() || matches!(next, '_' | '{' | '}' | '?')) {
                        break;
                    }
                    painter.push(
                        Role::Variable,
                        &word[next_index..next_index + next.len_utf8()],
                    );
                    chars.next();
                }
            }
            (Some(_), _) => painter.push(Role::Quoted, text),
            (None, _) => painter.push(base, text),
        }
    }
}

/// Where each quote, `` ` ``, `$(`, `(`, `${` and `{` that is still open
/// starts: drawn in the error color while the line is typed. A comment and
/// the rest after a here-document (`<<`) are not looked at.
pub fn unclosed(line: &str) -> Vec<usize> {
    let bytes = line.as_bytes();
    // (where it opened, the character that closes it)
    let mut open: Vec<(usize, u8)> = Vec::new();
    let mut at = 0;
    let mut word_start = true;
    while at < bytes.len() {
        let c = bytes[at];
        let inside = open.last().map(|(_, close)| *close);
        match (inside, c) {
            (Some(b'\''), b'\'') => {
                open.pop();
            }
            (Some(b'\''), _) => {}
            (_, b'\\') => at += 1,
            (Some(close), _) if c == close => {
                open.pop();
            }
            (_, b'$') if matches!(bytes.get(at + 1), Some(b'(' | b'{')) => {
                let close = match bytes[at + 1] {
                    b'(' => b')',
                    _ => b'}',
                };
                open.push((at, close));
                at += 1;
            }
            (_, b'`') => open.push((at, b'`')),
            (Some(b'"'), _) => {}
            (_, b'"') => open.push((at, b'"')),
            (_, b'\'') => open.push((at, b'\'')),
            (_, b'(') => open.push((at, b')')),
            (_, b'{') => open.push((at, b'}')),
            (_, b'#') if word_start => {
                at = line[at..]
                    .find('\n')
                    .map_or(bytes.len(), |offset| at + offset);
                continue;
            }
            (_, b'<') if bytes.get(at + 1) == Some(&b'<') => {
                // `<<<` is a here-string and `((1<<2))` a shift.
                if bytes.get(at + 2) == Some(&b'<') {
                    at += 2;
                } else if open.iter().any(|&(at, close)| {
                    let rest = &bytes[at..];
                    close == b')' && (rest.starts_with(b"((") || rest.starts_with(b"$(("))
                }) {
                    at += 1;
                } else {
                    break;
                }
            }
            _ => {}
        }
        word_start = c.is_ascii_whitespace() || matches!(c, b';' | b'|' | b'&' | b'(');
        at += 1;
    }
    open.into_iter().map(|(at, _)| at).collect()
}

/// Splits `line` into a word: up to unquoted whitespace or operator.
fn word_end(line: &str, start: usize) -> usize {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (offset, c) in line[start..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (_, '\\') if quote != Some('\'') => escaped = true,
            (None, '\'' | '"') => quote = Some(c),
            (Some(open), _) if c == open => quote = None,
            (None, c) if c.is_whitespace() || is_operator(c) => return start + offset,
            _ => {}
        }
    }
    line.len()
}

impl ShellHighlighter {
    fn command_role(&self, word: &str) -> Role {
        let cwd = self.cwd.read().map(|c| c.clone()).unwrap_or_default();
        let name = unquote(word);
        match self.commands.knows(&name, &cwd) {
            Known::Yes => Role::Command,
            Known::No => Role::UnknownCommand,
            Known::Unknown => Role::Plain,
        }
    }

    fn argument_role(&self, word: &str) -> Role {
        if word.starts_with('-') {
            return Role::Option;
        }
        let cwd = self.cwd.read().map(|c| c.clone()).unwrap_or_default();
        let path = expand_home(&unquote(word));
        if !word.is_empty() && cwd.join(&path).exists() {
            return Role::Path;
        }
        Role::Plain
    }

    fn paint(&self, line: &str) -> Painter {
        paint_with(
            line,
            |word| self.command_role(word),
            |word| self.argument_role(word),
        )
    }
}

/// The rules of the line's colors; how a command and an argument look is
/// up to the caller.
fn paint_with(
    line: &str,
    command_role: impl Fn(&str) -> Role,
    argument_role: impl Fn(&str) -> Role,
) -> Painter {
    let mut painter = Painter::default();
    let mut expect_command = true;
    let mut pos = 0;
    while pos < line.len() {
        let Some(c) = line[pos..].chars().next() else {
            break;
        };
        let char_end = pos + c.len_utf8();
        if c.is_whitespace() {
            if c == '\n' {
                expect_command = true;
            }
            painter.push(Role::Plain, &line[pos..char_end]);
            pos = char_end;
            continue;
        }
        if c == '#' {
            let end = line[pos..].find('\n').map_or(line.len(), |at| pos + at);
            painter.push(Role::Comment, &line[pos..end]);
            pos = end;
            continue;
        }
        if is_operator(c) {
            let len = line[pos..].chars().take_while(|c| is_operator(*c)).count();
            let op = &line[pos..pos + len];
            expect_command = starts_command(op);
            painter.push(Role::Operator, op);
            pos += len;
            continue;
        }
        let end = word_end(line, pos);
        let word = &line[pos..end];
        if expect_command && is_assignment(word) {
            paint_word(&mut painter, word, Role::Assignment);
        } else if expect_command && crate::parse::KEYWORDS.contains(&word) {
            painter.push(Role::Keyword, word);
            // A command follows `then`, `do`, `{`...; a name follows
            // `for`/`function`, a word `case`, a separator `fi`/`done`.
            expect_command = !matches!(
                word,
                "for" | "select" | "function" | "case" | "in" | "fi" | "done" | "esac" | "}" | "[["
            );
        } else if expect_command {
            let role = match word {
                "!" => Role::Operator,
                _ => command_role(word),
            };
            if word != "!" {
                painter.commands.push(unquote(word));
            }
            paint_word(&mut painter, word, role);
            expect_command = word == "!" || PRECOMMANDS.contains(&word);
        } else {
            paint_word(&mut painter, word, argument_role(word));
        }
        pos = end;
    }
    painter
}

/// Code the shell prints (a function's definition, an alias's value) in the
/// command line's colors. Nothing is looked up in `PATH` or on disk, so
/// every command is colored as one that exists.
pub fn paint_code(code: &str, theme: &Theme) -> String {
    let argument_role = |word: &str| match word.starts_with('-') {
        true => Role::Option,
        false => Role::Plain,
    };
    let paint = |text: &str| -> String {
        paint_with(text, |_| Role::Command, argument_role)
            .runs
            .iter()
            .map(|(role, run)| style(*role, theme).paint(run.as_str()).to_string())
            .collect()
    };
    // `name () {`: after `()` the `{` would read as an argument, so the
    // body is painted on its own.
    let Some((name, body)) = code
        .split_once(" () ")
        .filter(|(name, _)| !name.contains('\n'))
    else {
        return paint(code);
    };
    let name = style(Role::Command, theme).paint(name);
    let parens = style(Role::Operator, theme).paint("()");
    format!("{name} {parens} {}", paint(body))
}

/// Whether typing `open` at `cursor` should also type its closer: not
/// before a word (`(|foo` stays `(foo`), not after a backslash (`\(`), and a
/// quote not right after a letter or digit (`don't`).
pub fn opens_pair(buffer: &str, cursor: usize, (open, close): (char, char)) -> bool {
    let before = buffer
        .get(..cursor)
        .and_then(|text| text.chars().next_back());
    let after = buffer.get(cursor..).and_then(|text| text.chars().next());
    if before == Some('\\') {
        return false;
    }
    let is_quote = open == close;
    if is_quote && before.is_some_and(char::is_alphanumeric) {
        return false;
    }
    after.is_none_or(|next| {
        next.is_whitespace() || matches!(next, ')' | ']' | '}' | ';' | '|' | '&')
    })
}

const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// The byte offsets of the bracket or quote at `cursor` (or just before
/// it) and of its partner. Brackets inside quotes are skipped. `None` when
/// the cursor is on neither or it has no partner (a quote still open).
pub fn matching_pair(line: &str, cursor: usize) -> Option<[usize; 2]> {
    // Brackets outside quotes, and the opening and closing offsets of each
    // closed quote.
    let mut brackets = Vec::new();
    let mut quotes: Vec<[usize; 2]> = Vec::new();
    let mut quote: Option<(char, usize)> = None;
    let mut escaped = false;
    for (at, c) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(('\'', from)), '\'') => {
                quotes.push([from, at]);
                quote = None;
            }
            (Some(('\'', _)), _) => {}
            (_, '\\') => escaped = true,
            (Some(('"', from)), '"') => {
                quotes.push([from, at]);
                quote = None;
            }
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some((c, at)),
            (None, _) if PAIRS.iter().any(|(o, cl)| c == *o || c == *cl) => brackets.push((at, c)),
            (None, _) => {}
        }
    }
    let quote_at = |spot: usize| {
        quotes.iter().find_map(|&[open, close]| match spot {
            _ if spot == open => Some([open, close]),
            _ if spot == close => Some([close, open]),
            _ => None,
        })
    };
    // On the character first, then just before it; a bracket wins over a
    // quote at the same spot.
    let spots = [Some(cursor), cursor.checked_sub(1)];
    spots.into_iter().flatten().find_map(|spot| {
        brackets
            .iter()
            .position(|(at, _)| *at == spot)
            .and_then(|here| bracket_partner(&brackets, here))
            .or_else(|| quote_at(spot))
    })
}

/// The bracket at `here` and the one that closes (or opens) it.
fn bracket_partner(brackets: &[(usize, char)], here: usize) -> Option<[usize; 2]> {
    let (at, c) = brackets[here];
    let (open, close) = *PAIRS.iter().find(|(o, cl)| c == *o || c == *cl)?;
    let mut depth = 0usize;
    let partner = match c == open {
        true => brackets[here + 1..].iter().find(|(_, other)| {
            if *other == open {
                depth += 1;
            }
            if *other == close {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        }),
        false => brackets[..here].iter().rev().find(|(_, other)| {
            if *other == close {
                depth += 1;
            }
            if *other == open {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        }),
    }?;
    Some([at, partner.0])
}

impl Highlighter for ShellHighlighter {
    /// Skipping over a closer and deleting an empty pair always happen;
    /// opening one depends on what is around the cursor.
    fn should_auto_pair(&self, context: &AutoPairContext<'_>) -> bool {
        match context.action() {
            AutoPairAction::Open if context.selection().is_none() => {
                opens_pair(context.buffer(), context.insertion_point(), context.pair())
            }
            _ => true,
        }
    }

    fn highlight(&self, line: &str, cursor: usize) -> StyledText {
        let mut styled = StyledText::new();
        let painter = self.paint(line);
        let theme = self.theme.read().map(|t| *t).unwrap_or_default();
        let commands = match self.completion.read() {
            Ok(state) if !state.aliases.is_empty() => {
                with_alias_targets(painter.commands, &state.aliases)
            }
            _ => painter.commands,
        };
        if let Ok(mut typed) = self.typed.write() {
            *typed = commands;
        }
        // The bracket or quote at the cursor and the one that closes (or
        // opens) it are underlined, so a long `$( ... )` or string shows
        // where it ends.
        let pair = matching_pair(line, cursor);
        let open = unclosed(line);
        let mut offset = 0;
        let plain = self.completion.read().is_ok_and(|state| state.plain);
        let error = match plain {
            true => Style::new().bold().underline(),
            false => theme.error.to_nu().bold(),
        };
        for (role, text) in painter.runs {
            let base = match plain {
                true => plain_style(role),
                false => style(role, &theme),
            };
            let end = offset + text.len();
            let mut inside: Vec<usize> = pair
                .iter()
                .flatten()
                .chain(open.iter())
                .copied()
                .filter(|at| (offset..end).contains(at))
                .collect();
            inside.sort_unstable();
            inside.dedup();
            if inside.is_empty() {
                styled.push((base, text));
                offset = end;
                continue;
            }
            let mut from = 0;
            for at in inside {
                let local = at - offset;
                if local > from {
                    styled.push((base, text[from..local].to_owned()));
                }
                let width = text[local..].chars().next().map_or(1, char::len_utf8);
                let mark = match open.contains(&at) {
                    true => error,
                    false => base.bold().underline(),
                };
                styled.push((mark, text[local..local + width].to_owned()));
                from = local + width;
            }
            if from < text.len() {
                styled.push((base, text[from..].to_owned()));
            }
            offset = end;
        }
        styled
    }

    /// Abbreviations expand in command position (also after `sudo` and
    /// the like); global ones anywhere. reedline passes the byte offset
    /// where the word starts.
    fn should_expand_abbr(&self, line: &str, word_start: usize, _: AbbrExpandContext) -> bool {
        let word = line
            .get(word_start..)
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap_or("");
        let global = match self.completion.read() {
            Ok(state) => match state.abbreviations.get(word) {
                Some(global) => *global,
                None => return false,
            },
            Err(_) => false,
        };
        global || in_command_position(line.get(..word_start).unwrap_or(line))
    }
}

/// Words that run the command after them: an abbreviation still expands
/// there (`sudo gco`).
const COMMAND_PREFIXES: [&str; 9] = [
    "sudo", "doas", "command", "builtin", "exec", "time", "nice", "nohup", "env",
];

/// Whether a word after `before` starts a command.
fn in_command_position(before: &str) -> bool {
    let mut before = before.trim_end();
    loop {
        if before.is_empty() || before.ends_with(is_operator) {
            return true;
        }
        let (rest, last) = before
            .rsplit_once(char::is_whitespace)
            .unwrap_or(("", before));
        if !COMMAND_PREFIXES.contains(&last) {
            return false;
        }
        before = rest.trim_end();
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn unclosed_quotes_and_brackets_are_found() {
        assert_eq!(unclosed("echo \"hi"), [5]);
        assert_eq!(unclosed("echo 'it' \"a $(date"), [10, 13]);
        assert_eq!(
            unclosed("echo \"$(date)\" ${HOME} {a,b}"),
            Vec::<usize>::new()
        );
        assert_eq!(unclosed("echo it\\'s"), Vec::<usize>::new());
        assert_eq!(unclosed("ls # don't"), Vec::<usize>::new());
        assert_eq!(unclosed("cat <<EOF\nit's\nEOF"), Vec::<usize>::new());
        assert_eq!(unclosed("f() { echo"), [4]);
        assert_eq!(unclosed("echo `date"), [5]);
        assert_eq!(unclosed("case x in a) ;; esac"), Vec::<usize>::new());
        assert_eq!(unclosed("cat <<< x; echo 'a"), [16]);
        assert_eq!(unclosed("echo $((1<<2)) 'a"), [15]);
        assert_eq!(unclosed("((x<<=1)); echo 'a"), [16]);
    }

    #[test]
    fn without_color_an_unknown_command_still_stands_out() {
        assert_eq!(
            plain_style(Role::UnknownCommand),
            Style::new().bold().underline()
        );
        assert_eq!(plain_style(Role::Command), Style::new());
        assert_eq!(plain_style(Role::Keyword), Style::new());
    }

    #[test]
    fn brackets_find_their_partner_outside_quotes() {
        use super::matching_pair;
        let line = "echo $(ls (a) \")\") done";
        // On the `(` of `$(`: its `)` is the last one, not the quoted one.
        assert_eq!(matching_pair(line, 6), Some([6, 17]));
        // Just after the closer works too, and from the closer back.
        assert_eq!(matching_pair(line, 18), Some([17, 6]));
        assert_eq!(matching_pair("x[1]", 1), Some([1, 3]));
        assert_eq!(matching_pair("echo (", 5), None);
        assert_eq!(matching_pair("echo hi", 2), None);
    }

    #[test]
    fn quotes_find_their_partner() {
        use super::matching_pair;
        let line = r#"echo "a 'b' \" c" 'd"e'"#;
        // From either side of a double-quoted string; the escaped `"` and
        // the single quotes inside do not count.
        assert_eq!(matching_pair(line, 5), Some([5, 16]));
        assert_eq!(matching_pair(line, 17), Some([16, 5]));
        // A single-quoted string with a `"` inside.
        assert_eq!(matching_pair(line, 18), Some([18, 22]));
        // A quote left open has no partner.
        assert_eq!(matching_pair("echo \"abc", 5), None);
        // The character at the cursor wins over the one before it.
        assert_eq!(matching_pair("(\"a\")", 1), Some([1, 3]));
        assert_eq!(matching_pair("(\"a\")", 5), Some([4, 0]));
    }

    #[test]
    fn pairs_open_only_where_they_help() {
        let paren = ('(', ')');
        let quote = ('"', '"');
        let single = ('\'', '\'');
        assert!(super::opens_pair("echo ", 5, paren));
        assert!(super::opens_pair("", 0, quote));
        assert!(super::opens_pair("f()", 2, paren), "before a closer");
        assert!(!super::opens_pair("echo foo", 5, paren), "before a word");
        assert!(!super::opens_pair("echo \\", 6, paren), "after a backslash");
        assert!(!super::opens_pair("echo don", 8, single), "inside a word");
        assert!(
            super::opens_pair("echo a", 6, paren),
            "a bracket after a word"
        );
    }

    use super::*;

    fn visible(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c != '\x1b' {
                out.push(c);
                continue;
            }
            chars.by_ref().find(|c| *c == 'm');
        }
        out
    }

    #[test]
    fn printed_code_is_colored_without_changing_its_text() {
        let code = "f () {\n    if ls -l; then\n        echo \"$HOME\" | nothing\n    fi\n}";
        let theme = Theme::DARK;
        let painted = paint_code(code, &theme);
        assert_eq!(visible(&painted), code);
        let shown = |role, text: &str| style(role, &theme).paint(text).to_string();
        assert!(painted.starts_with(&shown(Role::Command, "f")));
        for (role, text) in [
            (Role::Keyword, "{"),
            (Role::Keyword, "if"),
            (Role::Command, "ls"),
            (Role::Option, "-l"),
            (Role::Command, "nothing"),
        ] {
            assert!(painted.contains(&shown(role, text)), "{text}: {painted:?}");
        }
    }

    fn roles(line: &str) -> Vec<(Role, String)> {
        let highlighter = ShellHighlighter {
            commands: CommandIndex::with_names(&["ls", "echo", "git"]),
            cwd: Arc::new(RwLock::new(PathBuf::from("/"))),
            typed: Default::default(),
            theme: Default::default(),
            completion: Default::default(),
        };
        highlighter.paint(line).runs
    }

    /// Font ligatures need both characters inside one color run.
    #[test]
    fn a_comment_ends_with_its_line() {
        let painted = roles("ls # one\necho two");
        let comments: Vec<_> = painted
            .iter()
            .filter(|(role, _)| *role == Role::Comment)
            .map(|(_, text)| text.as_str())
            .collect();
        assert_eq!(comments, ["# one"]);
        assert!(painted.contains(&(Role::Command, "echo".to_owned())));
    }

    #[test]
    fn ligatures_stay_in_one_run() {
        let lines = [
            ("ls && echo", "&&"),
            ("ls || echo", "||"),
            ("[ a != b ]", "!="),
            ("[ a == b ]", "=="),
            ("echo 'x -> y'", "->"),
            ("echo \"a => b\"", "=>"),
            ("echo \"a >= b\"", ">="),
        ];
        for (line, ligature) in lines {
            let runs = roles(line);
            assert!(
                runs.iter().any(|(_, text)| text.contains(ligature)),
                "{ligature} split in {line:?}: {runs:?}"
            );
        }
    }

    #[test]
    fn aliases_count_as_their_command() {
        let aliases = [
            ("k", "kubectl"),
            ("kgp", "k get pods"),
            ("s", "sudo TERM=x helm"),
            ("x", "x -v"),
        ]
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .into_iter()
        .collect();
        let typed = |list: &[&str]| list.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            with_alias_targets(typed(&["kgp"]), &aliases),
            ["kgp", "k", "kubectl"]
        );
        assert_eq!(with_alias_targets(typed(&["s"]), &aliases), ["s", "helm"]);
        assert_eq!(
            with_alias_targets(typed(&["x", "ls"]), &aliases),
            ["x", "ls"]
        );
    }

    #[test]
    fn records_typed_commands() {
        let highlighter = ShellHighlighter {
            commands: CommandIndex::with_names(&["ls"]),
            cwd: Arc::new(RwLock::new(PathBuf::from("/"))),
            typed: Default::default(),
            theme: Default::default(),
            completion: Default::default(),
        };
        highlighter.highlight("X=1 kubectl get pods | 'grep' x && ! sudo helm", 0);
        let typed = highlighter.typed.read().unwrap().clone();
        assert_eq!(typed, ["kubectl", "grep", "sudo", "helm"]);
    }

    #[test]
    fn keywords_start_commands() {
        let runs = roles("if ls; then nope; fi; for x in a; do echo $x; done");
        let keywords: Vec<&str> = runs
            .iter()
            .filter(|(role, _)| *role == Role::Keyword)
            .map(|(_, text)| text.as_str())
            .collect();
        assert_eq!(keywords, ["if", "then", "fi", "for", "do", "done"]);
        assert!(runs.contains(&(Role::Command, "ls".into())));
        assert!(runs.contains(&(Role::UnknownCommand, "nope".into())));
        assert!(runs.contains(&(Role::Command, "echo".into())));
        // `x` after `for` is a name, not a command.
        assert!(
            !runs
                .iter()
                .any(|(role, text)| text == "x" && *role == Role::UnknownCommand)
        );
        // As an argument, a keyword is a plain word.
        assert!(
            !roles("echo if")
                .iter()
                .any(|(role, _)| *role == Role::Keyword)
        );
    }

    #[test]
    fn commands_known_and_unknown() {
        let runs = roles("ls -la | nope x && echo \"hi $USER\"");
        assert_eq!(runs[0], (Role::Command, "ls".into()));
        assert_eq!(runs[2], (Role::Option, "-la".into()));
        assert!(runs.contains(&(Role::UnknownCommand, "nope".into())));
        assert!(runs.contains(&(Role::Command, "echo".into())));
        assert!(runs.contains(&(Role::Quoted, "\"hi ".into())));
        assert!(runs.contains(&(Role::Variable, "$USER".into())));
    }

    #[test]
    fn assignments_paths_and_comments() {
        let runs = roles("FOO=1 ls /tmp # note");
        assert_eq!(runs[0], (Role::Assignment, "FOO=1".into()));
        assert!(runs.contains(&(Role::Command, "ls".into())));
        assert!(runs.contains(&(Role::Path, "/tmp".into())));
        assert_eq!(runs.last().unwrap(), &(Role::Comment, "# note".into()));
    }

    #[test]
    fn directories_are_valid_commands() {
        assert_eq!(roles("tmp")[0], (Role::Command, "tmp".into()));
    }

    #[test]
    fn abbreviations_only_in_command_position() {
        let highlighter = ShellHighlighter {
            commands: CommandIndex::with_names(&[]),
            cwd: Arc::new(RwLock::new(PathBuf::from("/"))),
            typed: Default::default(),
            theme: Default::default(),
            completion: Default::default(),
        };
        if let Ok(mut state) = highlighter.completion.write() {
            state.abbreviations.insert("gco".into(), false);
            state.abbreviations.insert("L".into(), true);
        }
        let context = AbbrExpandContext::WordAbbreviation;
        assert!(highlighter.should_expand_abbr("gco ", 0, context));
        assert!(highlighter.should_expand_abbr("ls | gco ", 5, context));
        assert!(highlighter.should_expand_abbr("a && gco ", 5, context));
        assert!(highlighter.should_expand_abbr("sudo gco ", 5, context));
        assert!(!highlighter.should_expand_abbr("a; sudo -E gco ", 11, context));
        assert!(!highlighter.should_expand_abbr("echo gco ", 5, context));
        assert!(
            highlighter.should_expand_abbr("cat x L ", 6, context),
            "global"
        );
        assert!(
            !highlighter.should_expand_abbr("gone ", 0, context),
            "erased"
        );
    }

    /// Random lines, each cursor position: nothing may panic.
    #[test]
    fn survives_random_lines_at_every_cursor() {
        const PIECES: &[&str] = &[
            "git ",
            "ls ",
            "cd ",
            "echo ",
            "$",
            "${",
            "}",
            "(",
            ")",
            "[[ ",
            " ]]",
            "'",
            "\"",
            "\\",
            "|",
            "&&",
            ";",
            "~/",
            "/",
            "*",
            "{",
            "é",
            "😀",
            "\t",
            " ",
            "-",
            "--",
            "=",
            "#",
            "<<",
            ">",
            "a",
            "$(",
            "`",
            "if ",
            "then ",
            "fi",
            "C:\\Users",
        ];
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = |n: usize| {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            usize::try_from(seed.wrapping_mul(0x2545_f491_4f6c_dd1d) % n as u64).unwrap_or(0)
        };
        for _ in 0..600 {
            let len = next(12) + 1;
            let line: String = (0..len).map(|_| PIECES[next(PIECES.len())]).collect();
            let cursors = line.char_indices().map(|(i, _)| i).chain([line.len()]);
            for cursor in cursors {
                let highlighter = ShellHighlighter {
                    commands: CommandIndex::with_names(&["ls", "echo", "git"]),
                    cwd: Arc::new(RwLock::new(PathBuf::from("/"))),
                    typed: Default::default(),
                    theme: Default::default(),
                    completion: Default::default(),
                };
                let _ = highlighter.highlight(&line, cursor);
                let _ = matching_pair(&line, cursor);
                let _ = unclosed(&line);
            }
        }
    }
}
