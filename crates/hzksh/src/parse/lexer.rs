//! Turns a command line into words, operators and redirections.

use super::ast::{Part, RedirectKind, ReplaceMode, VarOp, Word};
use crate::ShellError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Pipe,
    And,
    Or,
    Semi,
    Amp,
    Newline,
    LParen,
    RParen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Word(Word),
    Op(Op),
    Redirect {
        fd: i32,
        kind: RedirectKind,
    },
    /// `(( expr ))` in command position.
    Arith(String),
}

/// Input ended in the middle of a construct: the editor should ask for more.
pub const PARSE_INCOMPLETE: &str = "PARSE_INCOMPLETE";
pub const PARSE_UNEXPECTED_TOKEN: &str = "PARSE_UNEXPECTED_TOKEN";
pub const PARSE_UNSUPPORTED: &str = "PARSE_UNSUPPORTED";

fn incomplete(what: &str) -> ShellError {
    ShellError::new(PARSE_INCOMPLETE, format!("unterminated {what}"))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_word_end(c: char) -> bool {
    c.is_whitespace() || matches!(c, '|' | '&' | ';' | '<' | '>' | '(' | ')')
}

struct Lexer {
    chars: Vec<char>,
    pos: usize,
}

/// Pushes text onto the last part when it has the same kind, to keep words
/// compact (`Lit("ab")` rather than `Lit("a"), Lit("b")`).
fn push_text(word: &mut Word, text: char, quoted: bool) {
    match (word.last_mut(), quoted) {
        (Some(Part::Lit(last)), false) | (Some(Part::Quoted(last)), true) => last.push(text),
        (_, false) => word.push(Part::Lit(text.to_string())),
        (_, true) => word.push(Part::Quoted(text.to_string())),
    }
}

impl Lexer {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() != Some(expected) {
            return false;
        }
        self.pos += 1;
        true
    }

    fn tokens(&mut self) -> Result<Vec<Token>, ShellError> {
        let mut tokens = Vec::new();
        while let Some(c) = self.peek() {
            if c == '\\' && self.peek_at(1) == Some('\n') {
                self.pos += 2;
                continue;
            }
            if c == '\n' {
                self.pos += 1;
                tokens.push(Token::Op(Op::Newline));
                continue;
            }
            if c.is_whitespace() {
                self.pos += 1;
                continue;
            }
            if c == '#' {
                self.skip_comment();
                continue;
            }
            if let Some(token) = self.operator()? {
                tokens.push(token);
                continue;
            }
            if let Some(token) = self.fd_redirect()? {
                tokens.push(token);
                continue;
            }
            tokens.push(Token::Word(self.word()?));
        }
        Ok(tokens)
    }

    fn skip_comment(&mut self) {
        while self.peek().is_some_and(|c| c != '\n') {
            self.pos += 1;
        }
    }

    fn operator(&mut self) -> Result<Option<Token>, ShellError> {
        let Some(c) = self.peek() else {
            return Ok(None);
        };
        let next = self.peek_at(1);
        let (op, len) = match (c, next) {
            ('|', Some('|')) => (Op::Or, 2),
            ('|', _) => (Op::Pipe, 1),
            ('&', Some('&')) => (Op::And, 2),
            ('&', Some('>')) => return self.redirect_both().map(Some),
            ('&', _) => (Op::Amp, 1),
            (';', _) => (Op::Semi, 1),
            ('(', Some('(')) => return self.arith_command(),
            ('(', _) => (Op::LParen, 1),
            (')', _) => (Op::RParen, 1),
            ('<' | '>', _) => return self.redirect(None).map(Some),
            _ => return Ok(None),
        };
        self.pos += len;
        Ok(Some(Token::Op(op)))
    }

    /// `(( expr ))`. `((a); b)` (a subshell inside a subshell) is told
    /// apart by the missing second `)`.
    fn arith_command(&mut self) -> Result<Option<Token>, ShellError> {
        let start = self.pos;
        self.pos += 2;
        let expr = self.until_closing('(', ')', "arithmetic command")?;
        if self.eat(')') {
            return Ok(Some(Token::Arith(expr)));
        }
        self.pos = start + 1;
        Ok(Some(Token::Op(Op::LParen)))
    }

    /// `&>` and `&>>`
    fn redirect_both(&mut self) -> Result<Token, ShellError> {
        self.pos += 2;
        let kind = match self.eat('>') {
            true => RedirectKind::AppendBoth,
            false => RedirectKind::WriteBoth,
        };
        Ok(Token::Redirect { fd: 1, kind })
    }

    /// `2>file`, `2>&1`: digits glued to a redirection operator.
    fn fd_redirect(&mut self) -> Result<Option<Token>, ShellError> {
        let digits = self.chars[self.pos..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if digits == 0 || !matches!(self.peek_at(digits), Some('<' | '>')) {
            return Ok(None);
        }
        let text: String = self.chars[self.pos..self.pos + digits].iter().collect();
        let fd = text
            .parse::<i32>()
            .map_err(|_| ShellError::new(PARSE_UNEXPECTED_TOKEN, format!("bad fd {text}")))?;
        self.pos += digits;
        self.redirect(Some(fd)).map(Some)
    }

    fn redirect(&mut self, fd: Option<i32>) -> Result<Token, ShellError> {
        let Some(c) = self.bump() else {
            return Err(incomplete("redirection"));
        };
        if c == '<' {
            if self.peek() == Some('<') {
                return Err(ShellError::new(
                    PARSE_UNSUPPORTED,
                    "here-documents are not supported yet",
                ));
            }
            return Ok(Token::Redirect {
                fd: fd.unwrap_or(0),
                kind: RedirectKind::Read,
            });
        }
        let fd = fd.unwrap_or(1);
        if self.eat('>') {
            return Ok(Token::Redirect {
                fd,
                kind: RedirectKind::Append,
            });
        }
        if self.eat('&') {
            return Ok(Token::Redirect {
                fd,
                kind: RedirectKind::Duplicate,
            });
        }
        let kind = match self.eat('|') {
            true => RedirectKind::Clobber,
            false => RedirectKind::Write,
        };
        Ok(Token::Redirect { fd, kind })
    }

    fn word(&mut self) -> Result<Word, ShellError> {
        let mut word = Word::new();
        while let Some(c) = self.peek() {
            if is_word_end(c) {
                break;
            }
            self.pos += 1;
            match c {
                '\\' => self.escaped(&mut word)?,
                '\'' => self.single_quoted(&mut word)?,
                '"' => self.double_quoted(&mut word)?,
                '$' => self.dollar(&mut word, false)?,
                '`' => self.backtick(&mut word, false)?,
                _ => push_text(&mut word, c, false),
            }
        }
        Ok(word)
    }

    fn escaped(&mut self, word: &mut Word) -> Result<(), ShellError> {
        let Some(c) = self.bump() else {
            return Err(incomplete("escape"));
        };
        if c == '\n' {
            return Ok(());
        }
        push_text(word, c, true);
        Ok(())
    }

    fn single_quoted(&mut self, word: &mut Word) -> Result<(), ShellError> {
        let mut text = String::new();
        loop {
            match self.bump() {
                None => return Err(incomplete("single quote")),
                Some('\'') => break,
                Some(c) => text.push(c),
            }
        }
        word.push(Part::Quoted(text));
        Ok(())
    }

    fn double_quoted(&mut self, word: &mut Word) -> Result<(), ShellError> {
        // An empty "" still produces an (empty) argument.
        word.push(Part::Quoted(String::new()));
        loop {
            let Some(c) = self.bump() else {
                return Err(incomplete("double quote"));
            };
            match c {
                '"' => return Ok(()),
                '\\' => self.escaped_in_double(word)?,
                '$' => self.dollar(word, true)?,
                '`' => self.backtick(word, true)?,
                _ => push_text(word, c, true),
            }
        }
    }

    fn escaped_in_double(&mut self, word: &mut Word) -> Result<(), ShellError> {
        let Some(c) = self.bump() else {
            return Err(incomplete("double quote"));
        };
        if c == '\n' {
            return Ok(());
        }
        if !matches!(c, '$' | '`' | '"' | '\\') {
            push_text(word, '\\', true);
        }
        push_text(word, c, true);
        Ok(())
    }

    fn dollar(&mut self, word: &mut Word, quoted: bool) -> Result<(), ShellError> {
        match self.peek() {
            Some('(') if self.peek_at(1) == Some('(') => {
                let start = self.pos;
                self.pos += 2;
                let expr = self.until_closing('(', ')', "arithmetic expansion")?;
                if self.eat(')') {
                    word.push(Part::Arith(expr));
                    return Ok(());
                }
                // `$((cmd) | x)`: a command substitution starting with `(`.
                self.pos = start + 1;
                let source = self.until_closing('(', ')', "command substitution")?;
                word.push(Part::Cmd { source, quoted });
            }
            Some('(') => {
                self.pos += 1;
                let source = self.until_closing('(', ')', "command substitution")?;
                word.push(Part::Cmd { source, quoted });
            }
            Some('{') => {
                self.pos += 1;
                let body = self.until_closing('{', '}', "parameter expansion")?;
                word.push(braced_var(&body, quoted)?);
            }
            Some(c)
                if matches!(c, '?' | '$' | '#' | '@' | '*' | '!' | '-') || c.is_ascii_digit() =>
            {
                self.pos += 1;
                word.push(Part::Var {
                    name: c.to_string(),
                    op: None,
                    quoted,
                });
            }
            Some(c) if is_name_char(c) => {
                let mut name = String::new();
                while let Some(c) = self.peek().filter(|c| is_name_char(*c)) {
                    name.push(c);
                    self.pos += 1;
                }
                word.push(Part::Var {
                    name,
                    op: None,
                    quoted,
                });
            }
            _ => push_text(word, '$', quoted),
        }
        Ok(())
    }

    fn backtick(&mut self, word: &mut Word, quoted: bool) -> Result<(), ShellError> {
        let mut source = String::new();
        loop {
            match self.bump() {
                None => return Err(incomplete("backquote")),
                Some('`') => break,
                Some('\\') if self.peek() == Some('`') => {
                    self.pos += 1;
                    source.push('`');
                }
                Some(c) => source.push(c),
            }
        }
        word.push(Part::Cmd { source, quoted });
        Ok(())
    }

    /// Reads up to the matching `close`, honoring nesting and quotes, and
    /// returns the text in between.
    fn until_closing(&mut self, open: char, close: char, what: &str) -> Result<String, ShellError> {
        let start = self.pos;
        let mut depth = 1;
        while let Some(c) = self.bump() {
            match c {
                '\\' => {
                    self.bump();
                }
                '\'' => self.skip_until('\'', what)?,
                '"' => self.skip_double(what)?,
                c if c == open => depth += 1,
                c if c == close => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(self.chars[start..self.pos - 1].iter().collect());
                    }
                }
                _ => {}
            }
        }
        Err(incomplete(what))
    }

    fn skip_until(&mut self, end: char, what: &str) -> Result<(), ShellError> {
        loop {
            match self.bump() {
                None => return Err(incomplete(what)),
                Some(c) if c == end => return Ok(()),
                Some(_) => {}
            }
        }
    }

    fn skip_double(&mut self, what: &str) -> Result<(), ShellError> {
        loop {
            match self.bump() {
                None => return Err(incomplete(what)),
                Some('\\') => {
                    self.bump();
                }
                Some('"') => return Ok(()),
                Some(_) => {}
            }
        }
    }
}

/// Splits `text` at the first `separator` not escaped with `\\`.
fn split_unescaped(text: &str, separator: char) -> (&str, Option<&str>) {
    let mut escaped = false;
    for (index, c) in text.char_indices() {
        match c {
            '\\' if !escaped => escaped = true,
            c if c == separator && !escaped => {
                return (&text[..index], Some(&text[index + c.len_utf8()..]));
            }
            _ => escaped = false,
        }
    }
    (text, None)
}

/// The operator after the name in `${NAME...}`, with its operands.
fn var_op(rest: &str, quoted: bool) -> Result<Option<VarOp>, ShellError> {
    // Patterns are patterns even inside double quotes.
    let pattern = |text: &str| lex_word(text, false);
    let operand = |text: &str| lex_word(text, quoted);
    let colon_op = rest
        .strip_prefix(':')
        .filter(|r| r.starts_with(['-', '=', '+', '?']));
    let (colon, tail) = match colon_op {
        Some(tail) => (true, tail),
        None => (false, rest),
    };
    let mut chars = tail.chars();
    let first = chars.next();
    let after = chars.as_str();
    let op = match first {
        Some('-') => VarOp::Default {
            word: operand(after)?,
            colon,
        },
        Some('=') => VarOp::Assign {
            word: operand(after)?,
            colon,
        },
        Some('+') => VarOp::Alternative {
            word: operand(after)?,
            colon,
        },
        Some('?') => VarOp::Error {
            word: operand(after)?,
            colon,
        },
        Some(':') => {
            let (offset, length) = split_unescaped(after, ':');
            VarOp::Slice {
                offset: offset.to_owned(),
                length: length.map(str::to_owned),
            }
        }
        Some('#') => match after.strip_prefix('#') {
            Some(longest) => VarOp::TrimPrefix {
                pattern: pattern(longest)?,
                longest: true,
            },
            None => VarOp::TrimPrefix {
                pattern: pattern(after)?,
                longest: false,
            },
        },
        Some('%') => match after.strip_prefix('%') {
            Some(longest) => VarOp::TrimSuffix {
                pattern: pattern(longest)?,
                longest: true,
            },
            None => VarOp::TrimSuffix {
                pattern: pattern(after)?,
                longest: false,
            },
        },
        Some('/') => {
            let (mode, body) = match after.chars().next() {
                Some('/') => (ReplaceMode::All, &after[1..]),
                Some('#') => (ReplaceMode::Prefix, &after[1..]),
                Some('%') => (ReplaceMode::Suffix, &after[1..]),
                _ => (ReplaceMode::First, after),
            };
            let (find, with) = split_unescaped(body, '/');
            VarOp::Replace {
                pattern: pattern(find)?,
                with: operand(with.unwrap_or_default())?,
                mode,
            }
        }
        Some('^') => VarOp::Case {
            upper: true,
            all: after.starts_with('^'),
        },
        Some(',') => VarOp::Case {
            upper: false,
            all: after.starts_with(','),
        },
        _ => return Ok(None),
    };
    Ok(Some(op))
}

/// Body of `${...}`: a name or special parameter, optionally preceded by
/// `#` (length) or `!` (indirection), and followed by an operator.
fn braced_var(body: &str, quoted: bool) -> Result<Part, ShellError> {
    let bad = || {
        ShellError::new(
            PARSE_UNEXPECTED_TOKEN,
            format!("bad substitution: ${{{body}}}"),
        )
    };
    let is_name = |text: &str| !text.is_empty() && text.chars().all(is_name_char);
    if let Some(name) = body
        .strip_prefix('#')
        .filter(|n| is_name(n) || matches!(*n, "@" | "*"))
    {
        return Ok(Part::Var {
            name: name.to_owned(),
            op: Some(VarOp::Length),
            quoted,
        });
    }
    if let Some(name) = body.strip_prefix('!').filter(|n| is_name(n)) {
        return Ok(Part::Var {
            name: name.to_owned(),
            op: Some(VarOp::Indirect),
            quoted,
        });
    }
    let name_len = body
        .char_indices()
        .find(|(_, c)| !is_name_char(*c))
        .map_or(body.len(), |(i, _)| i);
    let name_len = match (name_len, body.chars().next()) {
        (0, Some('?' | '$' | '#' | '@' | '*' | '!' | '-')) => 1,
        (len, _) => len,
    };
    if name_len == 0 {
        return Err(bad());
    }
    let (name, rest) = body.split_at(name_len);
    let op = match rest.is_empty() {
        true => None,
        false => Some(var_op(rest, quoted)?.ok_or_else(bad)?),
    };
    Ok(Part::Var {
        name: name.to_owned(),
        op,
        quoted,
    })
}

/// Lexes `text` as the inside of one word (used for `${X:-word}` operands
/// and arithmetic expressions).
pub fn lex_word(text: &str, quoted: bool) -> Result<Word, ShellError> {
    let mut lexer = Lexer {
        chars: text.chars().collect(),
        pos: 0,
    };
    let mut word = Word::new();
    while let Some(c) = lexer.bump() {
        match c {
            '\\' => lexer.escaped(&mut word)?,
            '\'' if !quoted => lexer.single_quoted(&mut word)?,
            '"' if !quoted => lexer.double_quoted(&mut word)?,
            '$' => lexer.dollar(&mut word, quoted)?,
            '`' => lexer.backtick(&mut word, quoted)?,
            _ => push_text(&mut word, c, quoted),
        }
    }
    Ok(word)
}

pub fn tokenize(source: &str) -> Result<Vec<Token>, ShellError> {
    Lexer {
        chars: source.chars().collect(),
        pos: 0,
    }
    .tokens()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(text: &str) -> Part {
        Part::Lit(text.into())
    }

    fn words(source: &str) -> Vec<Word> {
        tokenize(source)
            .unwrap()
            .into_iter()
            .filter_map(|t| match t {
                Token::Word(w) => Some(w),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn splits_words_and_operators() {
        let tokens = tokenize("ls -la | grep x && echo ok; true &").unwrap();
        let ops: Vec<_> = tokens
            .iter()
            .filter_map(|t| match t {
                Token::Op(op) => Some(*op),
                _ => None,
            })
            .collect();
        assert_eq!(ops, [Op::Pipe, Op::And, Op::Semi, Op::Amp]);
        assert_eq!(words("ls -la")[1], vec![lit("-la")]);
    }

    #[test]
    fn quotes_and_escapes() {
        assert_eq!(
            words(r#"'a b' "c $X" d\ e"#),
            vec![
                vec![Part::Quoted("a b".into())],
                vec![
                    Part::Quoted("c ".into()),
                    Part::Var {
                        name: "X".into(),
                        op: None,
                        quoted: true
                    }
                ],
                vec![lit("d"), Part::Quoted(" ".into()), lit("e")],
            ]
        );
        assert_eq!(words(r#""""#), vec![vec![Part::Quoted(String::new())]]);
    }

    #[test]
    fn substitutions() {
        let w = words("$(echo $(pwd)) `date` ${HOME:-/tmp} ${#PATH} $?");
        assert_eq!(
            w[0],
            vec![Part::Cmd {
                source: "echo $(pwd)".into(),
                quoted: false
            }]
        );
        assert_eq!(
            w[1],
            vec![Part::Cmd {
                source: "date".into(),
                quoted: false
            }]
        );
        assert_eq!(
            w[2],
            vec![Part::Var {
                name: "HOME".into(),
                op: Some(VarOp::Default {
                    word: vec![lit("/tmp")],
                    colon: true,
                }),
                quoted: false
            }]
        );
        assert!(matches!(
            &w[3][0],
            Part::Var {
                op: Some(VarOp::Length),
                ..
            }
        ));
        assert!(matches!(&w[4][0], Part::Var { name, .. } if name == "?"));
    }

    #[test]
    fn redirections() {
        let tokens = tokenize("cmd >out 2>&1 &>both >>log <in").unwrap();
        let kinds: Vec<_> = tokens
            .iter()
            .filter_map(|t| match t {
                Token::Redirect { fd, kind } => Some((*fd, *kind)),
                _ => None,
            })
            .collect();
        assert_eq!(
            kinds,
            [
                (1, RedirectKind::Write),
                (2, RedirectKind::Duplicate),
                (1, RedirectKind::WriteBoth),
                (1, RedirectKind::Append),
                (0, RedirectKind::Read),
            ]
        );
    }

    #[test]
    fn comments_and_continuations() {
        assert_eq!(words("echo a # ignored").len(), 2);
        assert_eq!(words("echo \\\n a").len(), 2);
    }

    #[test]
    fn unterminated_input_is_incomplete() {
        for source in ["echo 'a", "echo \"a", "echo $(ls", "echo ${A", "echo `a"] {
            let error = tokenize(source).unwrap_err();
            assert_eq!(error.code, PARSE_INCOMPLETE, "{source}");
        }
    }
}
