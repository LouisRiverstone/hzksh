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
    /// `{name}` right before a redirection: the fd goes in `$name`.
    NamedFd(String),
    /// `(( expr ))` in command position.
    Arith(String),
    /// `[[ ... ]]` in command position, lexed by its own rules.
    Cond(Vec<CondToken>),
}

/// A token inside `[[ ... ]]`. `<` and `>` are words there (comparisons),
/// not redirections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CondToken {
    Word(Word),
    And,
    Or,
    LParen,
    RParen,
}

/// A here-document whose text comes after the end of the line.
struct PendingHereDoc {
    /// Index of the placeholder word token that receives the text.
    token: usize,
    delimiter: String,
    /// `<<-`: leading tabs are removed from each line.
    strip_tabs: bool,
    /// A quoted delimiter (`<<'EOF'`): the text is taken literally.
    literal: bool,
}

/// Words after which a word is in command position (where `[[` opens a
/// conditional).
const COMMAND_STARTERS: [&str; 10] = [
    "if", "then", "elif", "else", "do", "while", "until", "!", "{", "time",
];

fn starts_command(previous: Option<&Token>) -> bool {
    match previous {
        None => true,
        // `)` too: a case pattern (`a) [[ ... ]]`) ends with it.
        Some(Token::Op(_)) => true,
        Some(Token::Word(word)) => match word.as_slice() {
            [Part::Lit(text)] => COMMAND_STARTERS.contains(&text.as_str()),
            _ => false,
        },
        _ => false,
    }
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
        self.tokens_with_lines().map(|(tokens, _)| tokens)
    }

    /// The tokens, and for each one the line it starts on (0 for the
    /// first line of the text).
    fn tokens_with_lines(&mut self) -> Result<(Vec<Token>, Vec<usize>), ShellError> {
        let mut tokens = Vec::new();
        let mut lines = Vec::new();
        let mut heredocs = Vec::new();
        let mut line = 0;
        let mut counted = 0;
        while let Some(c) = self.peek() {
            // Tokens pushed by the last turn started on the line it began on.
            lines.resize(tokens.len(), line);
            line += self.chars[counted..self.pos]
                .iter()
                .filter(|c| **c == '\n')
                .count();
            counted = self.pos;
            if c == '\\' && self.peek_at(1) == Some('\n') {
                self.pos += 2;
                // A `\` ending the text continues the command on a line
                // still to come.
                if self.peek().is_none() {
                    return Err(incomplete("line (it ends with `\\`)"));
                }
                continue;
            }
            if c == '\n' {
                self.pos += 1;
                tokens.push(Token::Op(Op::Newline));
                self.read_heredocs(&mut tokens, &mut heredocs)?;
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
            // `a |& b` is `a 2>&1 | b`.
            if c == '|' && self.peek_at(1) == Some('&') {
                self.pos += 2;
                tokens.push(Token::Redirect {
                    fd: 2,
                    kind: RedirectKind::Duplicate,
                });
                tokens.push(Token::Word(vec![Part::Lit("1".to_owned())]));
                tokens.push(Token::Op(Op::Pipe));
                continue;
            }
            if let Some(name) = self.named_fd() {
                tokens.push(Token::NamedFd(name));
                continue;
            }
            if let Some(token) = self.operator()? {
                self.push_redirect(token, &mut tokens, &mut heredocs)?;
                continue;
            }
            if let Some(token) = self.fd_redirect()? {
                self.push_redirect(token, &mut tokens, &mut heredocs)?;
                continue;
            }
            let word = self.word()?;
            if matches!(word.as_slice(), [Part::Lit(text)] if text == "[[")
                && starts_command(tokens.last())
            {
                tokens.push(Token::Cond(self.conditional()?));
                continue;
            }
            tokens.push(Token::Word(word));
        }
        lines.resize(tokens.len(), line);
        if let Some(pending) = heredocs.first() {
            return Err(incomplete(&format!(
                "here-document (wanted {})",
                pending.delimiter
            )));
        }
        Ok((tokens, lines))
    }

    /// Pushes a token; for `<<`, also reads the delimiter and leaves a
    /// placeholder for the text, filled at the end of the line.
    fn push_redirect(
        &mut self,
        token: Token,
        tokens: &mut Vec<Token>,
        heredocs: &mut Vec<PendingHereDoc>,
    ) -> Result<(), ShellError> {
        let strip_tabs = match &token {
            Token::Redirect {
                kind: RedirectKind::HereDoc,
                ..
            } => self.eat('-'),
            _ => {
                tokens.push(token);
                return Ok(());
            }
        };
        tokens.push(token);
        while self.peek().is_some_and(|c| c == ' ' || c == '\t') {
            self.pos += 1;
        }
        let word = self.word()?;
        let literal = word.iter().any(|part| matches!(part, Part::Quoted(_)));
        let delimiter: Option<String> = word
            .iter()
            .map(|part| match part {
                Part::Lit(text) | Part::Quoted(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let delimiter = delimiter.filter(|d| !d.is_empty()).ok_or_else(|| {
            ShellError::new(
                PARSE_UNEXPECTED_TOKEN,
                "here-document needs a delimiter word",
            )
        })?;
        heredocs.push(PendingHereDoc {
            token: tokens.len(),
            delimiter,
            strip_tabs,
            literal,
        });
        tokens.push(Token::Word(Word::new()));
        Ok(())
    }

    /// After a newline: reads the text of each pending here-document, up to
    /// its delimiter line.
    fn read_heredocs(
        &mut self,
        tokens: &mut [Token],
        heredocs: &mut Vec<PendingHereDoc>,
    ) -> Result<(), ShellError> {
        for pending in heredocs.drain(..) {
            let mut text = String::new();
            loop {
                if self.pos >= self.chars.len() {
                    return Err(incomplete(&format!(
                        "here-document (wanted {})",
                        pending.delimiter
                    )));
                }
                let end = self.chars[self.pos..]
                    .iter()
                    .position(|c| *c == '\n')
                    .map_or(self.chars.len(), |offset| self.pos + offset);
                let mut line: String = self.chars[self.pos..end].iter().collect();
                self.pos = (end + 1).min(self.chars.len());
                if pending.strip_tabs {
                    line = line.trim_start_matches('\t').to_owned();
                }
                if line == pending.delimiter {
                    break;
                }
                text.push_str(&line);
                text.push('\n');
            }
            let word = match pending.literal {
                true => vec![Part::Quoted(text)],
                false => lex_heredoc(&text)?,
            };
            tokens[pending.token] = Token::Word(word);
        }
        Ok(())
    }

    /// The tokens of `[[ ... ]]`, after the `[[`.
    fn conditional(&mut self) -> Result<Vec<CondToken>, ShellError> {
        let mut tokens = Vec::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(incomplete("[["));
            };
            if c.is_whitespace() {
                self.pos += 1;
                continue;
            }
            let after_regex_op = matches!(
                tokens.last(),
                Some(CondToken::Word(w)) if matches!(w.as_slice(), [Part::Lit(op)] if op == "=~")
            );
            if after_regex_op {
                tokens.push(CondToken::Word(self.regex_word()?));
                continue;
            }
            let next = self.peek_at(1);
            let (token, len) = match (c, next) {
                ('&', Some('&')) => (CondToken::And, 2),
                ('|', Some('|')) => (CondToken::Or, 2),
                ('(', _) => (CondToken::LParen, 1),
                (')', _) => (CondToken::RParen, 1),
                ('<' | '>', _) => (CondToken::Word(vec![Part::Lit(c.to_string())]), 1),
                _ => {
                    let word = self.word()?;
                    if word.is_empty() {
                        let message = format!("syntax error near {c} in [[");
                        return Err(ShellError::new(PARSE_UNEXPECTED_TOKEN, message));
                    }
                    if matches!(word.as_slice(), [Part::Lit(text)] if text == "]]") {
                        return Ok(tokens);
                    }
                    tokens.push(CondToken::Word(word));
                    continue;
                }
            };
            self.pos += len;
            tokens.push(token);
        }
    }

    /// The operand of `=~`: `(`, `)` and `|` are part of it, up to a space
    /// outside parentheses.
    fn regex_word(&mut self) -> Result<Word, ShellError> {
        let mut word = Word::new();
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            if c.is_whitespace() && depth == 0 {
                break;
            }
            self.pos += 1;
            match c {
                '\\' => self.escaped(&mut word)?,
                '\'' => self.single_quoted(&mut word)?,
                '"' => self.double_quoted(&mut word)?,
                '$' => self.dollar(&mut word, false)?,
                '(' => {
                    depth += 1;
                    push_text(&mut word, c, false);
                }
                ')' => {
                    depth = depth.saturating_sub(1);
                    push_text(&mut word, c, false);
                }
                _ => push_text(&mut word, c, false),
            }
        }
        Ok(word)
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
            // `<(cmd)` and `>(cmd)` are words, not redirections.
            ('<' | '>', Some('(')) => return Ok(None),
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

    /// `{name}` glued to a redirection operator (`{fd}>file`).
    fn named_fd(&mut self) -> Option<String> {
        if self.peek() != Some('{') {
            return None;
        }
        let rest = &self.chars[self.pos + 1..];
        let length = rest
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
            .count();
        let starts_ok = rest
            .first()
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_');
        if !starts_ok || rest.get(length) != Some(&'}') {
            return None;
        }
        let after = rest.get(length + 1).copied();
        let operator = matches!(after, Some('<' | '>')) && rest.get(length + 2) != Some(&'(');
        if !operator {
            return None;
        }
        let name: String = rest[..length].iter().collect();
        self.pos += length + 2;
        Some(name)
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
        if c == '<' && self.eat('&') {
            return Ok(Token::Redirect {
                fd: fd.unwrap_or(0),
                kind: RedirectKind::Duplicate,
            });
        }
        if c == '<' && self.eat('>') {
            return Ok(Token::Redirect {
                fd: fd.unwrap_or(0),
                kind: RedirectKind::ReadWrite,
            });
        }
        if c == '<' {
            let kind = match (self.eat('<'), self.eat('<')) {
                (true, true) => RedirectKind::HereString,
                (true, false) => RedirectKind::HereDoc,
                _ => RedirectKind::Read,
            };
            return Ok(Token::Redirect {
                fd: fd.unwrap_or(0),
                kind,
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
            if matches!(c, '<' | '>') && self.peek_at(1) == Some('(') {
                self.pos += 2;
                let source = self.until_substitution_end("process substitution")?;
                word.push(Part::ProcSub {
                    source,
                    output: c == '>',
                });
                continue;
            }
            if matches!(c, '?' | '*' | '+' | '@' | '!')
                && self.peek_at(1) == Some('(')
                && self.extended_group(&mut word, c)
            {
                continue;
            }
            if c == '(' && self.glob_filters(&mut word) {
                continue;
            }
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

    /// `@(a|b)`, `!(x)` and the other extended patterns are part of the
    /// word, kept as written for the pattern matcher. False (nothing
    /// consumed) when the `)` is missing.
    fn extended_group(&mut self, word: &mut Word, kind: char) -> bool {
        let start = self.pos;
        self.pos += 2;
        let Ok(inner) = self.until_closing('(', ')', "pattern") else {
            self.pos = start;
            return false;
        };
        push_text(word, kind, false);
        push_text(word, '(', false);
        for c in inner.chars() {
            push_text(word, c, false);
        }
        push_text(word, ')', false);
        true
    }

    /// `*.log(.)`, `src/*(om[1,3])`: filters closing a glob are part of
    /// the word. Only after an unquoted wildcard and when the whole group
    /// reads as filters, so `f()` and `(a)` keep their meaning.
    fn glob_filters(&mut self, word: &mut Word) -> bool {
        let has_wildcard = word
            .iter()
            .any(|part| matches!(part, Part::Lit(text) if text.contains(['*', '?', '['])));
        if !has_wildcard {
            return false;
        }
        let close = self.chars[self.pos..].iter().position(|c| *c == ')');
        let Some(close) = close.map(|offset| self.pos + offset) else {
            return false;
        };
        let group: String = self.chars[self.pos..=close].iter().collect();
        if super::qualifier::split(&format!("*{group}")).is_none() {
            return false;
        }
        for c in group.chars() {
            push_text(word, c, false);
        }
        self.pos = close + 1;
        true
    }

    fn escaped(&mut self, word: &mut Word) -> Result<(), ShellError> {
        let Some(c) = self.bump() else {
            return Err(incomplete("escape"));
        };
        if c == '\n' {
            if self.peek().is_none() {
                return Err(incomplete("line (it ends with `\\`)"));
            }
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

    /// `$'...'`: single quotes where backslash escapes (`\n`, `\t`, `\x41`,
    /// `\u00e9`, `\033`, `\'`) are decoded.
    fn ansi_quoted(&mut self, word: &mut Word) -> Result<(), ShellError> {
        let mut text = String::new();
        loop {
            match self.bump() {
                None => return Err(incomplete("single quote")),
                Some('\'') => break,
                Some('\\') => {
                    let Some(c) = self.bump() else {
                        return Err(incomplete("single quote"));
                    };
                    self.ansi_escape(c, &mut text);
                }
                Some(c) => text.push(c),
            }
        }
        // `\0` ends the text, as in bash: no word can hold a NUL.
        if let Some(at) = text.find('\0') {
            text.truncate(at);
        }
        word.push(Part::Quoted(text));
        Ok(())
    }

    /// Up to `max` hex (or octal) digits as a number.
    fn digits(&mut self, radix: u32, max: usize) -> Option<u32> {
        let mut value: Option<u32> = None;
        for _ in 0..max {
            let Some(digit) = self.peek().and_then(|c| c.to_digit(radix)) else {
                break;
            };
            self.pos += 1;
            value = Some(value.unwrap_or(0) * radix + digit);
        }
        value
    }

    /// The control character of `\cX`, as bash has it: `\c?` is DEL and
    /// `\c\\` takes both backslashes. Nothing at the end, before the
    /// closing quote or before a character that is not ASCII.
    fn control(&mut self) -> Option<char> {
        let next = self.peek().filter(|c| c.is_ascii() && *c != '\'')?;
        if next != '\\' {
            self.pos += 1;
        } else {
            // A `\'` after `\c` is still an escaped quote.
            match self.chars.get(self.pos + 1) {
                Some('\\') => self.pos += 2,
                Some('\'') => {}
                _ => self.pos += 1,
            }
        }
        Some(match next {
            '?' => '\x7f',
            other => char::from(other.to_ascii_uppercase() as u8 & 0x1f),
        })
    }

    fn ansi_escape(&mut self, c: char, text: &mut String) {
        let simple = match c {
            'n' => Some('\n'),
            't' => Some('\t'),
            'r' => Some('\r'),
            'a' => Some('\x07'),
            'b' => Some('\x08'),
            'f' => Some('\x0c'),
            'v' => Some('\x0b'),
            'e' | 'E' => Some('\x1b'),
            '\\' | '\'' | '"' | '?' => Some(c),
            _ => None,
        };
        if let Some(simple) = simple {
            text.push(simple);
            return;
        }
        if c == 'c'
            && let Some(control) = self.control()
        {
            text.push(control);
            return;
        }
        let code = match c {
            'x' => self.digits(16, 2),
            'u' => self.digits(16, 4),
            'U' => self.digits(16, 8),
            '0'..='7' => {
                self.pos -= 1;
                self.digits(8, 3)
            }
            _ => None,
        };
        // `\xHH` and `\NNN` are bytes; `\u` and `\U` are characters.
        let byte = c == 'x' || c.is_digit(8);
        let decoded = code.and_then(|code| match (byte, u8::try_from(code)) {
            (true, Ok(value)) => Some(crate::bytes::raw_char(value)),
            _ => char::from_u32(code),
        });
        match decoded {
            Some(decoded) => text.push(decoded),
            // Unknown escapes stay as written.
            None => {
                text.push('\\');
                text.push(c);
            }
        }
    }

    fn double_quoted(&mut self, word: &mut Word) -> Result<(), ShellError> {
        // An empty "" still produces an (empty) argument.
        let marker = word.len();
        word.push(Part::Quoted(String::new()));
        loop {
            let Some(c) = self.bump() else {
                return Err(incomplete("double quote"));
            };
            match c {
                '"' => {
                    // With an expansion inside, the marker would turn an
                    // empty `"$@"` into one empty argument.
                    let empty = matches!(&word[marker], Part::Quoted(text) if text.is_empty());
                    if empty && word.len() > marker + 1 {
                        word.remove(marker);
                    }
                    return Ok(());
                }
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
        if !quoted && self.eat('\'') {
            return self.ansi_quoted(word);
        }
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
                let source = self.until_substitution_end("command substitution")?;
                word.push(Part::Cmd { source, quoted });
            }
            Some('(') => {
                self.pos += 1;
                let source = self.until_substitution_end("command substitution")?;
                word.push(Part::Cmd { source, quoted });
            }
            // `$[expr]`: the old form of `$((expr))`.
            Some('[') => {
                self.pos += 1;
                let expr = self.until_closing('[', ']', "arithmetic expansion")?;
                word.push(Part::Arith(expr));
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
                // `\$`, `\\` and `` \` `` lose the backslash here; `\"` too
                // inside double quotes.
                Some('\\')
                    if self
                        .peek()
                        .is_some_and(|c| matches!(c, '`' | '$' | '\\') || (quoted && c == '"')) =>
                {
                    source.extend(self.bump());
                }
                Some(c) => source.push(c),
            }
        }
        word.push(Part::Cmd { source, quoted });
        Ok(())
    }

    /// Reads the commands of a `$(...)` or `<(...)` up to its `)`. A `)`
    /// that ends a `case` pattern or sits in a comment does not close it.
    fn until_substitution_end(&mut self, what: &str) -> Result<String, ShellError> {
        let start = self.pos;
        let mut depth = 1;
        // The open `case`s, each with the parenthesis depth it started at.
        let mut cases: Vec<(usize, CaseState)> = Vec::new();
        let mut word_start = true;
        let mut command_position = true;
        // Here-documents opened on this line: their text is not commands.
        let mut heredocs: Vec<(String, bool)> = Vec::new();
        // The depth an `((` was opened at: its `<<` is a shift.
        let mut arithmetic = None;
        while let Some(c) = self.bump() {
            let at_word_start = std::mem::replace(&mut word_start, false);
            let case = cases.last().copied();
            let in_pattern = case == Some((depth, CaseState::Pattern));
            match c {
                '\\' => {
                    // A line continuation leaves the next word where it was.
                    if self.bump() == Some('\n') {
                        word_start = at_word_start;
                    }
                }
                '\'' => self.skip_until('\'', what)?,
                '"' => self.skip_double(what)?,
                '#' if at_word_start => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.pos += 1;
                    }
                }
                ' ' | '\t' => word_start = true,
                // `(a)` as a pattern; `@(a|b)` nests like any parenthesis.
                '(' => {
                    let extended = self.pos >= 2
                        && matches!(self.chars[self.pos - 2], '?' | '*' | '+' | '@' | '!');
                    if !in_pattern || extended {
                        if self.peek() == Some('(') && arithmetic.is_none() {
                            arithmetic = Some(depth);
                        }
                        depth += 1;
                    }
                    word_start = true;
                    command_position = !in_pattern;
                }
                ')' => {
                    word_start = true;
                    command_position = true;
                    if in_pattern {
                        cases.pop();
                        cases.push((depth, CaseState::Body));
                        continue;
                    }
                    depth -= 1;
                    if depth == 0 {
                        return Ok(self.chars[start..self.pos - 1].iter().collect());
                    }
                    if arithmetic == Some(depth) {
                        arithmetic = None;
                    }
                }
                ';' => {
                    word_start = true;
                    command_position = true;
                    // `;;`, `;&` and `;;&` lead to the next pattern.
                    if case == Some((depth, CaseState::Body))
                        && matches!(self.peek(), Some(';' | '&'))
                    {
                        self.pos += 1;
                        self.eat('&');
                        cases.pop();
                        cases.push((depth, CaseState::Pattern));
                    }
                }
                '\n' | '&' | '|' => {
                    word_start = true;
                    command_position = c == '\n' || !in_pattern;
                    if c == '\n' {
                        for (delimiter, strip_tabs) in heredocs.drain(..) {
                            self.skip_heredoc(&delimiter, strip_tabs);
                        }
                    }
                }
                '<' if arithmetic.is_none() && self.peek() == Some('<') => {
                    self.pos += 1;
                    word_start = true;
                    // `<<<` takes a word, not lines.
                    if !self.eat('<') {
                        let strip_tabs = self.eat('-');
                        heredocs.extend(self.heredoc_delimiter().map(|d| (d, strip_tabs)));
                    }
                }
                '<' | '>' => word_start = true,
                _ if at_word_start => {
                    let mut word = String::from(c);
                    while let Some(next) = self.peek().filter(|c| !ends_keyword(*c)) {
                        word.push(next);
                        self.pos += 1;
                    }
                    // Quoted or expanded text right after: not a keyword.
                    if self
                        .peek()
                        .is_some_and(|c| matches!(c, '\'' | '"' | '\\' | '$' | '`'))
                    {
                        command_position = false;
                        continue;
                    }
                    let starts_command = std::mem::replace(
                        &mut command_position,
                        matches!(
                            word.as_str(),
                            "then" | "do" | "else" | "elif" | "if" | "while" | "until" | "!" | "{"
                        ),
                    );
                    match (word.as_str(), case) {
                        ("in", Some((level, CaseState::Subject))) => {
                            cases.pop();
                            cases.push((level, CaseState::Pattern));
                            command_position = true;
                        }
                        ("esac", Some((_, CaseState::Pattern | CaseState::Body)))
                            if starts_command =>
                        {
                            cases.pop();
                        }
                        ("case", _) if starts_command && !in_pattern => {
                            cases.push((depth, CaseState::Subject));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Err(incomplete(what))
    }

    /// The word after `<<`, without its quotes.
    fn heredoc_delimiter(&mut self) -> Option<String> {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.pos += 1;
        }
        let mut delimiter = String::new();
        while let Some(c) = self.peek() {
            if c.is_whitespace() || ";&|<>()".contains(c) {
                break;
            }
            self.pos += 1;
            if !matches!(c, '\'' | '"' | '\\') {
                delimiter.push(c);
            }
        }
        (!delimiter.is_empty()).then_some(delimiter)
    }

    /// Moves past a here-document's text and its delimiter line. Without
    /// that line nothing is skipped (`EOF)` closes both).
    fn skip_heredoc(&mut self, delimiter: &str, strip_tabs: bool) {
        let mut pos = self.pos;
        for line in self.chars[self.pos..].split(|c| *c == '\n') {
            let text: String = line.iter().collect();
            let text = match strip_tabs {
                true => text.trim_start_matches('\t'),
                false => &text,
            };
            pos += line.len() + 1;
            if text == delimiter {
                self.pos = pos.min(self.chars.len());
                return;
            }
        }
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

/// Where the scan of a substitution is inside a `case`.
#[derive(Clone, Copy, PartialEq)]
enum CaseState {
    /// Between `case` and `in`.
    Subject,
    Pattern,
    /// The commands after a pattern's `)`.
    Body,
}

fn ends_keyword(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>' | '\'' | '"' | '\\' | '$' | '`'
    )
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
        Some('~') => VarOp::ToggleCase {
            all: after.starts_with('~'),
        },
        Some('@') => match after.chars().collect::<Vec<char>>().as_slice() {
            [c @ ('Q' | 'E' | 'P' | 'U' | 'u' | 'L' | 'A' | 'a')] => VarOp::Transform(*c),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    Ok(Some(op))
}

/// Body of `${...}`: a name or special parameter, optionally preceded by
/// `#` (length) or `!` (indirection), and followed by an operator.
/// Length of the name at the start of `text`, with its `[subscript]`
/// (brackets may nest: `a[${b[0]}]`).
fn name_len(text: &str) -> usize {
    let len = text
        .char_indices()
        .find(|(_, c)| !is_name_char(*c))
        .map_or(text.len(), |(i, _)| i);
    if len == 0 || !text[len..].starts_with('[') {
        return len;
    }
    let mut depth = 0usize;
    for (index, c) in text[len..].char_indices() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return len + index + 1;
                }
            }
            _ => {}
        }
    }
    len
}

fn braced_var(body: &str, quoted: bool) -> Result<Part, ShellError> {
    let bad = || {
        ShellError::new(
            PARSE_UNEXPECTED_TOKEN,
            format!("bad substitution: ${{{body}}}"),
        )
    };
    let is_name = |text: &str| !text.is_empty() && name_len(text) == text.len();
    // Only the whole body: `${#-x}` and `${##x}` are `$#` with an operator.
    if let Some(name) = body
        .strip_prefix('#')
        .filter(|n| is_name(n) || matches!(*n, "@" | "*" | "#" | "?" | "$" | "!" | "-"))
    {
        return Ok(Part::Var {
            name: name.to_owned(),
            op: Some(VarOp::Length),
            quoted,
        });
    }
    if let Some(rest) = body.strip_prefix('!')
        && let Some(at) = rest
            .strip_suffix('@')
            .map(|_| true)
            .or_else(|| rest.strip_suffix('*').map(|_| false))
        && is_name(&rest[..rest.len() - 1])
    {
        return Ok(Part::Var {
            name: rest[..rest.len() - 1].to_owned(),
            op: Some(VarOp::Names { at }),
            quoted,
        });
    }
    // `${!#}`: the last argument; `${!1}` and the like work through names.
    if let Some(name) = body
        .strip_prefix('!')
        .filter(|n| is_name(n) || matches!(*n, "#" | "?" | "$" | "-"))
    {
        return Ok(Part::Var {
            name: name.to_owned(),
            op: Some(VarOp::Indirect),
            quoted,
        });
    }
    let name_len = match (name_len(body), body.chars().next()) {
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

/// `text` with backslash escapes decoded as in `$'...'` (`${X@E}`).
pub fn decode_escapes(text: &str) -> String {
    let mut lexer = Lexer {
        chars: text.chars().collect(),
        pos: 0,
    };
    let mut out = String::with_capacity(text.len());
    while let Some(c) = lexer.bump() {
        match (c, lexer.bump()) {
            ('\\', Some(next)) => lexer.ansi_escape(next, &mut out),
            ('\\', None) => out.push('\\'),
            (c, next) => {
                out.push(c);
                if next.is_some() {
                    lexer.pos -= 1;
                }
            }
        }
    }
    if let Some(at) = out.find('\0') {
        out.truncate(at);
    }
    out
}

/// How deep `${a:-${b:-...}}` and similar words may nest.
const MAX_WORD_DEPTH: usize = 64;

thread_local! {
    static WORD_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts one level of word nesting while alive.
struct WordDepth;

impl WordDepth {
    fn enter() -> Result<WordDepth, ShellError> {
        let depth = WORD_DEPTH.with(std::cell::Cell::get);
        if depth >= MAX_WORD_DEPTH {
            return Err(ShellError::new(
                "PARSE_TOO_DEEP",
                format!("word nested more than {MAX_WORD_DEPTH} levels"),
            ));
        }
        WORD_DEPTH.with(|d| d.set(depth + 1));
        Ok(WordDepth)
    }
}

impl Drop for WordDepth {
    fn drop(&mut self) {
        WORD_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// Lexes `text` as the inside of one word (used for `${X:-word}` operands
/// and arithmetic expressions).
pub fn lex_word(text: &str, quoted: bool) -> Result<Word, ShellError> {
    let _depth = WordDepth::enter()?;
    let mut lexer = Lexer {
        chars: text.chars().collect(),
        pos: 0,
    };
    let mut word = Word::new();
    while let Some(c) = lexer.bump() {
        match c {
            '\\' => lexer.escaped(&mut word)?,
            '\'' if !quoted => lexer.single_quoted(&mut word)?,
            // `"${x:-"a b"}"`: the inner quotes are removed too.
            '"' => lexer.double_quoted(&mut word)?,
            '$' => lexer.dollar(&mut word, quoted)?,
            '`' => lexer.backtick(&mut word, quoted)?,
            _ => push_text(&mut word, c, quoted),
        }
    }
    Ok(word)
}

/// The text of an unquoted here-document: `$` expansions and backquotes
/// work, and `\\` escapes only `$`, `` ` ``, `\\` and a newline. Quotes are
/// plain text.
fn lex_heredoc(text: &str) -> Result<Word, ShellError> {
    let mut lexer = Lexer {
        chars: text.chars().collect(),
        pos: 0,
    };
    let mut word = vec![Part::Quoted(String::new())];
    while let Some(c) = lexer.bump() {
        match c {
            '\\' => match lexer.peek() {
                Some('\n') => lexer.pos += 1,
                Some(next @ ('$' | '`' | '\\')) => {
                    lexer.pos += 1;
                    push_text(&mut word, next, true);
                }
                _ => push_text(&mut word, '\\', true),
            },
            '$' => lexer.dollar(&mut word, true)?,
            '`' => lexer.backtick(&mut word, true)?,
            _ => push_text(&mut word, c, true),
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

/// [`tokenize`], with the line (from 0) each token starts on.
pub fn tokenize_with_lines(source: &str) -> Result<(Vec<Token>, Vec<usize>), ShellError> {
    Lexer {
        chars: source.chars().collect(),
        pos: 0,
    }
    .tokens_with_lines()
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
    fn length_of_special_parameters() {
        let part = |source: &str| match words(source)[0].as_slice() {
            [Part::Var { name, op, .. }] => (name.clone(), op.clone()),
            other => panic!("{source}: {other:?}"),
        };
        for name in ["#", "?", "$", "!", "-", "@", "*", "0", "10"] {
            let found = part(&format!("${{#{name}}}"));
            assert_eq!(found, (name.to_owned(), Some(VarOp::Length)), "{name}");
        }
        // Anything after the second character makes it `$#` with an operator.
        for source in ["${#-x}", "${#?x}", "${#:-x}", "${##3}", "${###}", "${#%3}"] {
            let (name, op) = part(source);
            assert_eq!(name, "#", "{source}");
            assert_ne!(op, Some(VarOp::Length), "{source}");
        }
        assert!(tokenize("${#!-x}").is_err());
        assert!(tokenize("${#x?}").is_err());
    }

    #[test]
    fn control_escapes() {
        for (source, expected) in [
            (r"a\cAb\c[z", "a\x01b\x1bz"),
            (r"\ca\c?", "\x01\x7f"),
            (r"x\c\\y", "x\x1cy"),
            (r"x\c", r"x\c"),
            (r"\cé", r"\cé"),
            (r"a\c@x", "a"),
        ] {
            assert_eq!(decode_escapes(source), expected, "{source}");
        }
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
