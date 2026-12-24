//! `hzksh fmt`: reindents a script by its blocks, two spaces a level, and
//! puts `then` and `do` on the line of their `if`, `while` or `for`.
//!
//! It works line by line, so comments, blank lines, here-documents and
//! strings that span lines stay as written. The result is parsed again and
//! must give the same syntax tree as the original; when it does not, the
//! script is left alone.

use crate::ShellError;

pub const FMT_CHANGED: &str = "FMT_CHANGED";

const INDENT: &str = "  ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    If,
    Loop,
    /// `case`: arm bodies sit one level deeper than their patterns.
    Case {
        in_arm: bool,
    },
    Brace,
    /// `( ... )` and `name=( ... )`.
    Paren,
    /// `$( ... )`: its text is part of the syntax tree, so the lines
    /// inside stay as written.
    Subst,
}

impl Frame {
    fn levels(self) -> usize {
        match self {
            Frame::Case { in_arm: true } => 2,
            _ => 1,
        }
    }
}

#[derive(Default)]
struct Scan {
    frames: Vec<Frame>,
    /// The quote still open at the end of the last line.
    quote: Option<char>,
    /// `$(` opened inside double quotes, which ends before the quote does.
    quoted_subst: usize,
    /// Here-documents whose bodies start after the current line.
    pending: Vec<(String, bool)>,
    /// Bodies being read: the delimiter and whether tabs are stripped.
    bodies: Vec<(String, bool)>,
    /// The last line ended with `\`.
    continued: bool,
    command_position: bool,
    after_function: bool,
}

/// One output line, and whether `; then` can be put after it.
struct Out {
    text: String,
    joinable: bool,
}

/// The script reindented, or the reason it was left alone.
pub fn format(source: &str) -> Result<String, ShellError> {
    let before = crate::parse::parse(source, &|_: &str| None)?;
    let formatted = reindent(source);
    let after = crate::parse::parse(&formatted, &|_: &str| None).map_err(|error| {
        ShellError::new(
            FMT_CHANGED,
            format!("left as is: the reindented text does not parse ({error})"),
        )
    })?;
    if without_lines(&format!("{before:?}")) != without_lines(&format!("{after:?}")) {
        return Err(ShellError::new(
            FMT_CHANGED,
            "left as is: reindenting it would change what it does",
        ));
    }
    Ok(formatted)
}

/// A syntax tree's debug text without the line numbers, which reindenting
/// may change.
fn without_lines(debug: &str) -> String {
    let mut out = String::with_capacity(debug.len());
    let mut rest = debug;
    while let Some(at) = rest.find("line: ") {
        out.push_str(&rest[..at]);
        rest = rest[at + 6..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    out.push_str(rest);
    out
}

fn reindent(source: &str) -> String {
    let mut scan = Scan {
        command_position: true,
        ..Scan::default()
    };
    let mut out: Vec<Out> = Vec::new();
    for line in source.lines() {
        if let Some((delimiter, strip)) = scan.bodies.first().cloned() {
            let end = match strip {
                true => line.trim_start_matches('\t'),
                false => line,
            };
            if end == delimiter {
                scan.bodies.remove(0);
            }
            out.push(Out {
                text: line.to_owned(),
                joinable: false,
            });
            continue;
        }
        if scan.quote.is_some() || scan.frames.contains(&Frame::Subst) {
            // Inside a string: every character counts, the indent too.
            scan.line(line);
            out.push(Out {
                text: line.to_owned(),
                joinable: false,
            });
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            scan.continued = false;
            out.push(Out {
                text: String::new(),
                joinable: false,
            });
            continue;
        }
        let levels = scan.indent_for(trimmed);
        let joined = matches!(trimmed, "then" | "do") && join_keyword(&mut out, trimmed);
        let joinable = scan.line(trimmed);
        if joined {
            continue;
        }
        let text = match scan.quote {
            // A string that goes on keeps its trailing spaces.
            Some(_) => format!("{}{}", INDENT.repeat(levels), line.trim_start()),
            None => format!("{}{trimmed}", INDENT.repeat(levels)),
        };
        out.push(Out { text, joinable });
    }
    let mut text: Vec<String> = out.into_iter().map(|line| line.text).collect();
    while text.last().is_some_and(String::is_empty) {
        text.pop();
    }
    let mut joined = text.join("\n");
    joined.push('\n');
    joined
}

/// Puts a `then` or `do` that stands alone at the end of the line before.
fn join_keyword(out: &mut [Out], keyword: &str) -> bool {
    let Some(previous) = out.iter_mut().rev().find(|line| !line.text.is_empty()) else {
        return false;
    };
    if !previous.joinable {
        return false;
    }
    previous.text.push_str("; ");
    previous.text.push_str(keyword);
    true
}

const CLOSERS: [&str; 7] = ["fi", "done", "}", "then", "else", "elif", "do"];

impl Scan {
    fn levels(&self) -> usize {
        self.frames.iter().map(|frame| frame.levels()).sum()
    }

    /// The indent of a line that starts with `trimmed`.
    fn indent_for(&self, trimmed: &str) -> usize {
        let levels = self.levels();
        if self.continued {
            return levels + 1;
        }
        let first = trimmed
            .split(|c: char| c.is_whitespace() || c == ';')
            .next()
            .unwrap_or_default();
        let top = self.frames.last().copied();
        if first == "esac" && matches!(top, Some(Frame::Case { .. })) {
            return levels - top.map_or(0, Frame::levels);
        }
        if CLOSERS.contains(&first) && top.is_some() {
            return levels - 1;
        }
        if trimmed.starts_with(')') && top == Some(Frame::Paren) {
            return levels - 1;
        }
        levels
    }

    /// Reads one line and updates the blocks; returns whether it ends in
    /// plain code, so `; then` can follow it.
    fn line(&mut self, line: &str) -> bool {
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        let mut word_start = true;
        self.continued = false;
        let mut comment = false;
        while i < chars.len() {
            let c = chars[i];
            if let Some(quote) = self.quote {
                i = self.in_quote(&chars, i, quote);
                word_start = false;
                continue;
            }
            match c {
                ' ' | '\t' => {
                    word_start = true;
                    i += 1;
                }
                '#' if word_start => {
                    comment = true;
                    break;
                }
                '\\' => {
                    if i + 1 >= chars.len() {
                        self.continued = true;
                    }
                    i += 2;
                    word_start = false;
                    self.command_position = false;
                }
                '\'' | '"' | '`' => {
                    self.quote = Some(c);
                    i += 1;
                    word_start = false;
                    self.command_position = false;
                }
                '$' => {
                    i = self.dollar(&chars, i);
                    word_start = false;
                }
                ';' => {
                    let case_end = chars.get(i + 1) == Some(&';') || chars.get(i + 1) == Some(&'&');
                    if case_end && let Some(Frame::Case { in_arm }) = self.frames.last_mut() {
                        *in_arm = false;
                    }
                    i += if case_end { 2 } else { 1 };
                    if chars.get(i) == Some(&'&') {
                        i += 1;
                    }
                    self.command_position = true;
                    word_start = true;
                }
                '&' | '|' => {
                    i += 1;
                    self.command_position = true;
                    word_start = true;
                }
                '(' => {
                    i = self.open_paren(&chars, i);
                    word_start = true;
                }
                ')' => {
                    match self.frames.last_mut() {
                        Some(Frame::Case { in_arm }) if !*in_arm => *in_arm = true,
                        Some(Frame::Paren | Frame::Subst) => {
                            self.frames.pop();
                        }
                        _ => {}
                    }
                    i += 1;
                    self.command_position = true;
                    word_start = true;
                }
                '<' => {
                    i = self.redirect(&chars, i);
                    word_start = true;
                }
                '>' => {
                    i += 1;
                    word_start = true;
                }
                _ => {
                    i = self.word(&chars, i);
                    word_start = false;
                }
            }
        }
        self.bodies.append(&mut self.pending);
        if !self.continued {
            // A newline ends the command: a keyword may come next.
            self.command_position = true;
        }
        let ends_open = self.continued || self.quote.is_some() || !self.bodies.is_empty();
        let last = line.trim_end().chars().last();
        let ends_in_operator = matches!(last, Some(';' | '&' | '|' | '(' | '{'));
        !comment && !ends_open && !ends_in_operator
    }

    /// Inside a quote: returns the index after what was read.
    fn in_quote(&mut self, chars: &[char], i: usize, quote: char) -> usize {
        let c = chars[i];
        match (quote, c) {
            ('\'', '\'') | ('`', '`') => {
                self.quote = None;
                i + 1
            }
            ('"', '"') if self.quoted_subst == 0 => {
                self.quote = None;
                i + 1
            }
            ('"' | '`', '\\') => i + 2,
            ('"', '$') if chars.get(i + 1) == Some(&'(') => {
                self.quoted_subst += 1;
                i + 2
            }
            ('"', ')') if self.quoted_subst > 0 => {
                self.quoted_subst -= 1;
                i + 1
            }
            _ => i + 1,
        }
    }

    fn dollar(&mut self, chars: &[char], i: usize) -> usize {
        self.command_position = false;
        match (chars.get(i + 1), chars.get(i + 2)) {
            (Some('('), Some('(')) => skip_arithmetic(chars, i + 1),
            (Some('('), _) => {
                self.frames.push(Frame::Subst);
                self.command_position = true;
                i + 2
            }
            (Some('{'), _) => {
                // `${...}` on one line, braces counted.
                let mut depth = 0;
                let mut j = i + 1;
                while j < chars.len() {
                    match chars[j] {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                return j + 1;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                j
            }
            (Some('\''), _) => {
                // `$'...'`: a quote whose `\'` does not end it.
                let mut j = i + 2;
                while j < chars.len() {
                    match chars[j] {
                        '\\' => j += 2,
                        '\'' => return j + 1,
                        _ => j += 1,
                    }
                }
                self.quote = Some('\'');
                j
            }
            _ => i + 1,
        }
    }

    fn open_paren(&mut self, chars: &[char], i: usize) -> usize {
        if chars.get(i + 1) == Some(&'(') && self.command_position {
            return skip_arithmetic(chars, i);
        }
        if let Some(Frame::Case { in_arm: false }) = self.frames.last() {
            // The optional `(` before a pattern.
            return i + 1;
        }
        if chars.get(i + 1) == Some(&')') {
            // `name()`: a function follows.
            self.command_position = true;
            return i + 2;
        }
        self.frames.push(Frame::Paren);
        self.command_position = true;
        i + 1
    }

    /// `<<DELIM`, `<<-DELIM`, `<<<word` and plain `<`.
    fn redirect(&mut self, chars: &[char], i: usize) -> usize {
        if chars.get(i + 1) != Some(&'<') {
            return i + 1;
        }
        if chars.get(i + 2) == Some(&'<') {
            return i + 3;
        }
        let mut j = i + 2;
        let strip = chars.get(j) == Some(&'-');
        if strip {
            j += 1;
        }
        while chars.get(j).is_some_and(|c| *c == ' ' || *c == '\t') {
            j += 1;
        }
        let mut delimiter = String::new();
        while let Some(&c) = chars.get(j) {
            if c.is_whitespace() || ";&|()<>".contains(c) {
                break;
            }
            if !matches!(c, '\'' | '"' | '\\') {
                delimiter.push(c);
            }
            j += 1;
        }
        if !delimiter.is_empty() {
            self.pending.push((delimiter, strip));
        }
        j
    }

    /// A word: a keyword when it stands alone in command position.
    fn word(&mut self, chars: &[char], i: usize) -> usize {
        let mut j = i;
        while let Some(&c) = chars.get(j) {
            if c.is_whitespace() || ";&|()<>'\"`$\\".contains(c) {
                break;
            }
            j += 1;
        }
        let text: String = chars[i..j].iter().collect();
        let alone = chars
            .get(j)
            .is_none_or(|c| c.is_whitespace() || ";&|)".contains(*c));
        if text.ends_with('=') && chars.get(j) == Some(&'(') {
            // `name=( ... )`: an array, maybe over several lines.
            self.frames.push(Frame::Paren);
            self.command_position = false;
            return j + 1;
        }
        let in_patterns = matches!(self.frames.last(), Some(Frame::Case { in_arm: false }));
        if in_patterns {
            if text == "esac" && alone {
                self.frames.pop();
                self.command_position = false;
            }
            return j;
        }
        if text == "[[" && self.command_position {
            return skip_condition(chars, j);
        }
        if !self.command_position || !alone {
            if self.after_function {
                self.after_function = false;
                self.command_position = true;
                return j;
            }
            self.command_position = assignment(&text) && self.command_position;
            return j;
        }
        self.command_position = true;
        match text.as_str() {
            "if" => self.frames.push(Frame::If),
            "while" | "until" => self.frames.push(Frame::Loop),
            "for" | "select" => {
                self.frames.push(Frame::Loop);
                self.command_position = false;
            }
            "case" => {
                self.frames.push(Frame::Case { in_arm: false });
                self.command_position = false;
            }
            "{" => self.frames.push(Frame::Brace),
            "fi" => self.pop(Frame::If),
            "done" => self.pop(Frame::Loop),
            "}" => self.pop(Frame::Brace),
            "esac" => {
                if matches!(self.frames.last(), Some(Frame::Case { .. })) {
                    self.frames.pop();
                }
            }
            "function" => {
                self.after_function = true;
                self.command_position = false;
            }
            "then" | "else" | "elif" | "do" | "!" | "time" => {}
            other => self.command_position = assignment(other),
        }
        j
    }

    fn pop(&mut self, frame: Frame) {
        if self.frames.last() == Some(&frame) {
            self.frames.pop();
        }
    }
}

/// `NAME=value` and `NAME+=value`: a command still follows.
fn assignment(text: &str) -> bool {
    let Some((name, _)) = text.split_once('=') else {
        return false;
    };
    let name = name.strip_suffix('+').unwrap_or(name);
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// From the first `(` of `((`: the index after the matching `))`.
fn skip_arithmetic(chars: &[char], i: usize) -> usize {
    let mut depth = 0;
    let mut j = i;
    while j < chars.len() {
        match chars[j] {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return j + 1;
                }
            }
            _ => {}
        }
        j += 1;
    }
    j
}

/// After `[[`: the index after `]]`, quotes skipped.
fn skip_condition(chars: &[char], i: usize) -> usize {
    let mut j = i;
    while j < chars.len() {
        match chars[j] {
            '\\' => j += 1,
            '\'' | '"' => {
                let quote = chars[j];
                j += 1;
                while j < chars.len() && chars[j] != quote {
                    j += 1;
                }
            }
            ']' if chars.get(j + 1) == Some(&']') => return j + 2,
            _ => {}
        }
        j += 1;
    }
    j
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_indented_two_spaces_a_level() {
        let source = "if true\nthen\necho a\n    for x in 1 2\n  do\n echo $x\ndone\nelse\nf() {\necho b\n}\nfi\n";
        let want = "if true; then\n  echo a\n  for x in 1 2; do\n    echo $x\n  done\nelse\n  f() {\n    echo b\n  }\nfi\n";
        assert_eq!(format(source).unwrap(), want);
    }

    #[test]
    fn case_arms_sit_under_their_patterns() {
        let source = "case $1 in\na|b)\necho ab\n;;\n(*)\necho other;;\nesac\n";
        let want = "case $1 in\n  a|b)\n    echo ab\n    ;;\n  (*)\n    echo other;;\nesac\n";
        assert_eq!(format(source).unwrap(), want);
    }

    #[test]
    fn comments_heredocs_and_strings_stay_as_written() {
        let source = "if true; then\n# a note\ncat <<EOF\n   kept\nEOF\nx='two\n   lines'\n  echo \"$x\" # why\nfi\n";
        let want = "if true; then\n  # a note\n  cat <<EOF\n   kept\nEOF\n  x='two\n   lines'\n  echo \"$x\" # why\nfi\n";
        assert_eq!(format(source).unwrap(), want);
    }

    #[test]
    fn substitutions_arrays_and_continuations_indent() {
        let source = "if true; then\nx=$(\nls\n)\nfi\narr=(\na\nb\n)\nls -l \\\n-a\n";
        let want = "if true; then\n  x=$(\nls\n)\nfi\narr=(\n  a\n  b\n)\nls -l \\\n  -a\n";
        assert_eq!(format(source).unwrap(), want);
    }

    #[test]
    fn a_then_after_a_comment_is_not_joined() {
        let source = "if true # yes\nthen\necho a\nfi\n";
        let want = "if true # yes\nthen\n  echo a\nfi\n";
        assert_eq!(format(source).unwrap(), want);
    }

    #[test]
    fn a_syntax_error_is_reported() {
        assert!(format("if true; then\n").is_err());
    }

    #[test]
    fn formatting_twice_changes_nothing() {
        let source = "while read -r l; do\ncase $l in\n*x*) echo \"$l\" ;;\nesac\ndone < f\n";
        let once = format(source).unwrap();
        assert_eq!(format(&once).unwrap(), once);
    }
}
