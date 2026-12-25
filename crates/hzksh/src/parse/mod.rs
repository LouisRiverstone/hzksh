//! Command-line parser: tokens → [`ast::Program`], with alias expansion.

pub mod arith;
pub mod ast;
mod cond;
pub mod expand;
pub mod lexer;
pub mod pattern;
pub mod print;
pub mod qualifier;

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use ast::{
    AndOr, Assignment, CaseArm, CaseEnd, Command, Compound, Connector, ListItem, Pipeline, Program,
    Redirect, SimpleCommand, Word, unquoted_text,
};
use lexer::{Op, PARSE_INCOMPLETE, PARSE_UNEXPECTED_TOKEN, Token, tokenize};

use crate::ShellError;

/// Resolves an alias name to its replacement text.
pub type AliasLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

struct Parser<'a> {
    tokens: VecDeque<Token>,
    /// The line of each token, by how many tokens are left when it is
    /// first: tokens only leave from the front, so this needs no upkeep
    /// but for the ones an alias puts there.
    lines: Vec<usize>,
    aliases: AliasLookup<'a>,
    /// Aliases already expanded in the current command. Kept across the
    /// assignments an alias may start with (`alias man='X=1 man'`), so the
    /// name at its end is not expanded again.
    expanded: HashSet<String>,
    /// Commands being parsed inside one another (`if` in `if`...).
    depth: usize,
}

/// How deep commands may nest (`if` inside `while` inside `{ }`...).
const MAX_COMMAND_DEPTH: usize = 128;

fn unexpected(token: &Token) -> ShellError {
    let shown = match token {
        Token::Op(Op::Pipe) => "|",
        Token::Op(Op::And) => "&&",
        Token::Op(Op::Or) => "||",
        Token::Op(Op::Semi) => ";",
        Token::Op(Op::Amp) => "&",
        Token::Op(Op::Newline) => "newline",
        Token::Op(Op::LParen) => "(",
        Token::Op(Op::RParen) => ")",
        Token::Redirect { .. } => "redirection",
        Token::Arith(_) => "((",
        Token::NamedFd(_) => "redirection",
        Token::Cond(_) => "[[",
        Token::Word(word) => {
            return ShellError::new(
                PARSE_UNEXPECTED_TOKEN,
                format!(
                    "parse error near `{}'",
                    unquoted_text(word).unwrap_or("word")
                ),
            );
        }
    };
    ShellError::new(
        PARSE_UNEXPECTED_TOKEN,
        format!("parse error near `{shown}'"),
    )
}

fn incomplete(after: &str) -> ShellError {
    ShellError::new(PARSE_INCOMPLETE, format!("input ended after {after}"))
}

/// The closing word an incomplete input waits for (`fi` in "missing
/// `fi`..."), when that is why it is incomplete.
pub fn missing_closer(error: &ShellError) -> Option<&str> {
    let rest = error.message.strip_prefix("missing `")?;
    rest.split('`').next().filter(|word| !word.is_empty())
}

/// The input ended before the keyword `word` that closes a block.
fn missing(word: &str) -> ShellError {
    let what = match word {
        "fi" => " to close the `if`",
        "then" => " after the `if` condition",
        "done" => " to close the loop",
        "do" => " after the loop's condition",
        "esac" => " to close the `case`",
        "}" => " to close the `{`",
        _ => "",
    };
    ShellError::new(PARSE_INCOMPLETE, format!("missing `{word}`{what}"))
}

/// Words that close a block: never a command name.
const CLOSERS: [&str; 8] = ["then", "elif", "else", "fi", "do", "done", "esac", "}"];

/// Words that start a block in command position.
pub const KEYWORDS: [&str; 20] = [
    "if", "then", "elif", "else", "fi", "for", "in", "do", "done", "while", "until", "case",
    "esac", "function", "{", "}", "[[", "select", "time", "coproc",
];

/// `)` stands for the closing parenthesis of a subshell in a closer list.
const RPAREN: &str = ")";

pub(crate) fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Builtins whose `name=(...)` arguments assign arrays.
const DECLARATIONS: [&str; 5] = ["declare", "typeset", "local", "readonly", "export"];

/// `NAME=value`, `NAME+=value` or `NAME[index]=value` at the start of a
/// command. The name must be unquoted text at the start of the word.
fn as_assignment(word: &Word) -> Option<Assignment> {
    let (ast::Part::Lit(first), rest) = word.split_first()? else {
        return None;
    };
    let name_len = first
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
        .map_or(first.len(), |(i, _)| i);
    let name = &first[..name_len];
    if !is_valid_name(name) {
        return None;
    }
    let after = &first[name_len..];
    if !after.starts_with('[') {
        let (append, value_start) = match after.strip_prefix("+=") {
            Some(value) => (true, value),
            None => (false, after.strip_prefix('=')?),
        };
        let mut value = Word::new();
        if !value_start.is_empty() {
            value.push(ast::Part::Lit(value_start.to_owned()));
        }
        value.extend(rest.iter().cloned());
        return Some(Assignment {
            name: name.to_owned(),
            value,
            append,
            ..Assignment::default()
        });
    }
    // `a[...]=`: the index runs to the `]` followed by `=` or `+=`, maybe
    // across expansions (`a[$i]=x`).
    let mut parts = vec![ast::Part::Lit(after[1..].to_owned())];
    parts.extend(rest.iter().cloned());
    let mut index = Word::new();
    let mut depth = 1usize;
    for (position, part) in parts.iter().enumerate() {
        let ast::Part::Lit(text) = part else {
            index.push(part.clone());
            continue;
        };
        for (offset, c) in text.char_indices() {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => continue,
            }
            if depth > 0 {
                continue;
            }
            let tail = &text[offset + 1..];
            let (append, value_start) = match tail.strip_prefix("+=") {
                Some(value) => (true, value),
                None => (false, tail.strip_prefix('=')?),
            };
            if offset > 0 {
                index.push(ast::Part::Lit(text[..offset].to_owned()));
            }
            let mut value = Word::new();
            if !value_start.is_empty() {
                value.push(ast::Part::Lit(value_start.to_owned()));
            }
            value.extend(parts[position + 1..].iter().cloned());
            return Some(Assignment {
                name: name.to_owned(),
                index: Some(index),
                value,
                append,
                list: None,
            });
        }
        if !text.is_empty() {
            index.push(part.clone());
        }
    }
    None
}

/// `[key]=value` inside `a=(...)`: the key and value words.
pub fn keyed_element(word: &Word) -> Option<(Word, Word)> {
    let first = match word.first()? {
        ast::Part::Lit(text) if text.starts_with('[') => text,
        _ => return None,
    };
    let mut probe = vec![ast::Part::Lit(format!("x{first}"))];
    probe.extend(word[1..].iter().cloned());
    let assignment = as_assignment(&probe)?;
    match (assignment.index, assignment.append) {
        (Some(index), false) => Some((index, assignment.value)),
        _ => None,
    }
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.front()
    }

    fn peek_op(&self) -> Option<Op> {
        match self.peek() {
            Some(Token::Op(op)) => Some(*op),
            _ => None,
        }
    }

    fn skip_newlines(&mut self) {
        while self.peek_op() == Some(Op::Newline) {
            self.tokens.pop_front();
        }
    }

    fn program(&mut self) -> Result<Program, ShellError> {
        let program = self.list(&[])?;
        match self.tokens.pop_front() {
            None => Ok(program),
            Some(token) => Err(unexpected(&token)),
        }
    }

    /// Unquoted text of the next token when it is a plain word.
    fn peek_word(&self) -> Option<&str> {
        match self.peek() {
            Some(Token::Word(word)) => unquoted_text(word),
            _ => None,
        }
    }

    fn at_closer(&self, closers: &[&str]) -> bool {
        if self.peek_op() == Some(Op::RParen) {
            return closers.contains(&RPAREN);
        }
        // `;;`, `;&` and `;;&` end a `case` arm.
        if closers.contains(&";;")
            && self.peek_op() == Some(Op::Semi)
            && matches!(self.tokens.get(1), Some(Token::Op(Op::Semi | Op::Amp)))
        {
            return true;
        }
        self.peek_word().is_some_and(|word| closers.contains(&word))
    }

    /// Commands up to one of `closers` (left unconsumed) or the end.
    fn list(&mut self, closers: &[&str]) -> Result<Program, ShellError> {
        let mut program = Program::default();
        loop {
            while matches!(self.peek_op(), Some(Op::Newline | Op::Semi)) && !self.at_closer(closers)
            {
                self.tokens.pop_front();
            }
            if self.peek().is_none() || self.at_closer(closers) {
                return Ok(program);
            }
            let line = self.line();
            let and_or = self.and_or()?;
            let background = match self.peek() {
                None => false,
                Some(Token::Op(Op::Amp)) => {
                    self.tokens.pop_front();
                    true
                }
                Some(Token::Op(Op::Semi)) if self.at_closer(closers) => false,
                Some(Token::Op(Op::Semi | Op::Newline)) => {
                    self.tokens.pop_front();
                    false
                }
                Some(_) if self.at_closer(closers) => false,
                Some(token) => return Err(unexpected(token)),
            };
            program.items.push(ListItem {
                and_or,
                background,
                line,
            });
        }
    }

    /// Consumes the keyword `word`, or fails: incomplete at the end.
    fn expect_word(&mut self, word: &str) -> Result<(), ShellError> {
        match self.tokens.pop_front() {
            Some(Token::Word(found)) if unquoted_text(&found) == Some(word) => Ok(()),
            Some(token) => Err(unexpected(&token)),
            None => Err(missing(word)),
        }
    }

    /// A list that must end at `closer`, which is consumed.
    fn block(&mut self, closer: &str) -> Result<Program, ShellError> {
        let body = self.list(&[closer])?;
        self.expect_word(closer)?;
        Ok(body)
    }

    fn and_or(&mut self) -> Result<AndOr, ShellError> {
        let first = self.pipeline()?;
        let mut rest = Vec::new();
        loop {
            let connector = match self.peek_op() {
                Some(Op::And) => Connector::And,
                Some(Op::Or) => Connector::Or,
                _ => return Ok(AndOr { first, rest }),
            };
            self.tokens.pop_front();
            self.skip_newlines();
            if self.peek().is_none() {
                return Err(incomplete(if connector == Connector::And {
                    "&&"
                } else {
                    "||"
                }));
            }
            rest.push((connector, self.pipeline()?));
        }
    }

    fn pipeline(&mut self) -> Result<Pipeline, ShellError> {
        let timed = self.eat_time();
        let negated = self.eat_bang();
        let mut commands = vec![self.command()?];
        while self.peek_op() == Some(Op::Pipe) {
            self.tokens.pop_front();
            self.skip_newlines();
            if self.peek().is_none() {
                return Err(incomplete("|"));
            }
            commands.push(self.command()?);
        }
        Ok(Pipeline {
            negated,
            commands,
            timed,
        })
    }

    /// `time` and `time -p` before a pipeline. With nothing after it,
    /// `time` stays a plain word.
    fn eat_time(&mut self) -> Option<crate::parse::ast::Timed> {
        let word_at = |parser: &Self, index: usize| match parser.tokens.get(index) {
            Some(Token::Word(word)) => unquoted_text(word).map(str::to_owned),
            _ => None,
        };
        if word_at(self, 0).as_deref() != Some("time") {
            return None;
        }
        let posix = word_at(self, 1).as_deref() == Some("-p");
        let next = usize::from(posix) + 1;
        if !matches!(
            self.tokens.get(next),
            Some(Token::Word(_) | Token::Arith(_) | Token::Cond(_) | Token::Op(Op::LParen))
        ) {
            return None;
        }
        for _ in 0..next {
            self.tokens.pop_front();
        }
        Some(match posix {
            true => crate::parse::ast::Timed::Posix,
            false => crate::parse::ast::Timed::Format,
        })
    }

    fn eat_bang(&mut self) -> bool {
        let is_bang = matches!(self.peek(), Some(Token::Word(w)) if unquoted_text(w) == Some("!"));
        if is_bang {
            self.tokens.pop_front();
        }
        is_bang
    }

    fn command(&mut self) -> Result<Command, ShellError> {
        if self.depth >= MAX_COMMAND_DEPTH {
            return Err(ShellError::new(
                "PARSE_TOO_DEEP",
                format!("commands nested more than {MAX_COMMAND_DEPTH} levels"),
            ));
        }
        self.depth += 1;
        let command = self.nested_command();
        self.depth -= 1;
        command
    }

    fn nested_command(&mut self) -> Result<Command, ShellError> {
        if let Some(name) = self.function_name() {
            return self.function_body(name);
        }
        self.expanded.clear();
        self.expand_alias();
        if let Some(compound) = self.compound()? {
            let redirects = self.redirects()?;
            return Ok(Command::Compound(compound, redirects));
        }
        if let Some(word) = self.peek_word()
            && CLOSERS.contains(&word)
            && let Some(token) = self.tokens.pop_front()
        {
            return Err(unexpected(&token));
        }
        if self.peek_word() == Some("function") {
            self.tokens.pop_front();
            return self.keyword_function();
        }
        self.simple()
    }

    fn simple(&mut self) -> Result<Command, ShellError> {
        let mut simple = SimpleCommand::default();
        loop {
            match self.peek() {
                Some(Token::Word(_)) => self.command_word(&mut simple)?,
                Some(Token::Redirect { .. } | Token::NamedFd(_)) => {
                    let redirect = self.redirect()?;
                    simple.redirects.push(redirect);
                }
                Some(token) if simple.words.is_empty() && simple.assignments.is_empty() => {
                    return Err(unexpected(token));
                }
                _ => break,
            }
        }
        if simple.words.is_empty() && simple.assignments.is_empty() && simple.redirects.is_empty() {
            return Err(incomplete("operator"));
        }
        Ok(Command::Simple(simple))
    }

    /// Redirections after a block: `done < file`, `} > out`.
    fn redirects(&mut self) -> Result<Vec<Redirect>, ShellError> {
        let mut redirects = Vec::new();
        while matches!(
            self.peek(),
            Some(Token::Redirect { .. } | Token::NamedFd(_))
        ) {
            redirects.push(self.redirect()?);
        }
        Ok(redirects)
    }

    fn compound(&mut self) -> Result<Option<Compound>, ShellError> {
        if let Some(Token::Arith(_)) = self.peek()
            && let Some(Token::Arith(expr)) = self.tokens.pop_front()
        {
            return Ok(Some(Compound::Arith(expr)));
        }
        if let Some(Token::Cond(_)) = self.peek()
            && let Some(Token::Cond(tokens)) = self.tokens.pop_front()
        {
            return cond::parse(tokens).map(|expr| Some(Compound::Cond(expr)));
        }
        if self.peek_op() == Some(Op::LParen) {
            self.tokens.pop_front();
            let body = self.list(&[RPAREN])?;
            return match self.tokens.pop_front() {
                Some(Token::Op(Op::RParen)) => Ok(Some(Compound::Subshell(body))),
                Some(token) => Err(unexpected(&token)),
                None => Err(incomplete("(")),
            };
        }
        let Some(keyword) = self.peek_word() else {
            return Ok(None);
        };
        let parse = match keyword {
            "{" => Self::group,
            "if" => Self::if_clause,
            "for" | "select" => Self::for_clause,
            "while" | "until" => Self::while_clause,
            "case" => Self::case_clause,
            "coproc" => Self::coproc,
            _ => return Ok(None),
        };
        parse(self).map(Some)
    }

    /// `coproc command` (named `COPROC`) or `coproc NAME compound`.
    fn coproc(&mut self) -> Result<Compound, ShellError> {
        self.tokens.pop_front();
        let named = match (self.tokens.front(), self.tokens.get(1)) {
            (Some(Token::Word(name)), Some(next)) => {
                let starts_compound = match next {
                    Token::Word(word) => matches!(
                        unquoted_text(word),
                        Some("{" | "if" | "for" | "while" | "until" | "case" | "select")
                    ),
                    Token::Op(Op::LParen) | Token::Arith(_) | Token::Cond(_) => true,
                    _ => false,
                };
                unquoted_text(name)
                    .filter(|name| starts_compound && is_valid_name(name))
                    .map(str::to_owned)
            }
            _ => None,
        };
        if named.is_some() {
            self.tokens.pop_front();
        }
        if self.peek().is_none() {
            return Err(incomplete("coproc"));
        }
        let body = self.command()?;
        Ok(Compound::Coproc {
            name: named.unwrap_or_else(|| "COPROC".to_owned()),
            body: Box::new(body),
        })
    }

    fn group(&mut self) -> Result<Compound, ShellError> {
        self.tokens.pop_front();
        Ok(Compound::Group(self.block("}")?))
    }

    fn if_clause(&mut self) -> Result<Compound, ShellError> {
        self.tokens.pop_front();
        let mut branches = Vec::new();
        loop {
            let condition = self.block("then")?;
            let body = self.list(&["elif", "else", "fi"])?;
            branches.push((condition, body));
            let Some(Token::Word(word)) = self.tokens.pop_front() else {
                return Err(missing("fi"));
            };
            match unquoted_text(&word) {
                Some("elif") => continue,
                Some("else") => {
                    let otherwise = Some(self.block("fi")?);
                    return Ok(Compound::If {
                        branches,
                        otherwise,
                    });
                }
                _ => {
                    return Ok(Compound::If {
                        branches,
                        otherwise: None,
                    });
                }
            }
        }
    }

    /// The rest of `for ((init; condition; step))`: the body.
    fn arith_for(&mut self, header: &str) -> Result<Compound, ShellError> {
        let parts: Vec<&str> = header.split(';').collect();
        let [init, condition, step] = parts.as_slice() else {
            return Err(ShellError::new(
                PARSE_UNEXPECTED_TOKEN,
                format!("for (({header})): expected three expressions separated by `;'"),
            ));
        };
        while matches!(self.peek_op(), Some(Op::Semi | Op::Newline)) {
            self.tokens.pop_front();
        }
        self.expect_word("do")?;
        let body = self.block("done")?;
        Ok(Compound::ArithFor {
            init: init.trim().to_owned(),
            condition: condition.trim().to_owned(),
            step: step.trim().to_owned(),
            body,
        })
    }

    /// `for name [in words]; do list; done`
    /// `for` and `select`, which share their syntax.
    fn for_clause(&mut self) -> Result<Compound, ShellError> {
        let select = self.peek_word() == Some("select");
        self.tokens.pop_front();
        if !select
            && let Some(Token::Arith(_)) = self.peek()
            && let Some(Token::Arith(header)) = self.tokens.pop_front()
        {
            return self.arith_for(&header);
        }
        let var = match self.tokens.pop_front() {
            Some(Token::Word(word)) => match unquoted_text(&word).filter(|n| is_valid_name(n)) {
                Some(name) => name.to_owned(),
                None => return Err(unexpected(&Token::Word(word))),
            },
            Some(token) => return Err(unexpected(&token)),
            None => return Err(incomplete("for")),
        };
        self.skip_newlines();
        let mut words = None;
        if self.peek_word() == Some("in") {
            self.tokens.pop_front();
            let mut list = Vec::new();
            while let Some(Token::Word(_)) = self.peek() {
                if let Some(Token::Word(word)) = self.tokens.pop_front() {
                    list.push(word);
                }
            }
            words = Some(list);
        }
        while matches!(self.peek_op(), Some(Op::Semi | Op::Newline)) {
            self.tokens.pop_front();
        }
        self.expect_word("do")?;
        let body = self.block("done")?;
        match select {
            true => Ok(Compound::Select { var, words, body }),
            false => Ok(Compound::For { var, words, body }),
        }
    }

    fn while_clause(&mut self) -> Result<Compound, ShellError> {
        let until = self.peek_word() == Some("until");
        self.tokens.pop_front();
        let condition = self.block("do")?;
        let body = self.block("done")?;
        Ok(Compound::While {
            condition,
            body,
            until,
        })
    }

    /// `case word in [(]pattern[|pattern]) list ;; ... esac`
    fn case_clause(&mut self) -> Result<Compound, ShellError> {
        self.tokens.pop_front();
        let subject = match self.tokens.pop_front() {
            Some(Token::Word(word)) => word,
            Some(token) => return Err(unexpected(&token)),
            None => return Err(incomplete("case")),
        };
        self.skip_newlines();
        self.expect_word("in")?;
        let mut arms = Vec::new();
        loop {
            self.skip_newlines();
            if self.peek_word() == Some("esac") {
                self.tokens.pop_front();
                return Ok(Compound::Case { subject, arms });
            }
            let patterns = self.case_patterns()?;
            let body = self.list(&[";;", "esac"])?;
            if self.peek_op() == Some(Op::Semi) {
                self.tokens.pop_front();
                let end = match self.tokens.pop_front() {
                    Some(Token::Op(Op::Amp)) => CaseEnd::FallThrough,
                    _ if self.peek_op() == Some(Op::Amp) => {
                        self.tokens.pop_front();
                        CaseEnd::Continue
                    }
                    _ => CaseEnd::Break,
                };
                arms.push(CaseArm {
                    patterns,
                    body,
                    end,
                });
                continue;
            }
            arms.push(CaseArm {
                patterns,
                body,
                end: CaseEnd::Break,
            });
            if self.peek().is_none() {
                return Err(missing("esac"));
            }
        }
    }

    fn case_patterns(&mut self) -> Result<Vec<Word>, ShellError> {
        if self.peek_op() == Some(Op::LParen) {
            self.tokens.pop_front();
        }
        let mut patterns = Vec::new();
        loop {
            match self.tokens.pop_front() {
                Some(Token::Word(word)) => patterns.push(word),
                Some(token) => return Err(unexpected(&token)),
                None => return Err(missing("esac")),
            }
            match self.tokens.pop_front() {
                Some(Token::Op(Op::Pipe)) => continue,
                Some(Token::Op(Op::RParen)) => return Ok(patterns),
                Some(token) => return Err(unexpected(&token)),
                None => return Err(missing("esac")),
            }
        }
    }

    /// `name ()` ahead: the name of a function being defined. Checked before
    /// alias expansion, so an alias can be redefined as a function.
    fn function_name(&mut self) -> Option<String> {
        // Any plain word names a function (`git-root`, `a.b`, `x:y`), but
        // `a=(...)` assigns an array.
        let name = self
            .peek_word()
            .filter(|n| !n.is_empty() && !n.contains('=') && *n != "!")?
            .to_owned();
        let is_definition = matches!(self.tokens.get(1), Some(Token::Op(Op::LParen)))
            && matches!(self.tokens.get(2), Some(Token::Op(Op::RParen)));
        if !is_definition || KEYWORDS.contains(&name.as_str()) {
            return None;
        }
        self.tokens.drain(..3);
        Some(name)
    }

    /// `function name [()] body`
    fn keyword_function(&mut self) -> Result<Command, ShellError> {
        let name = match self.tokens.pop_front() {
            Some(Token::Word(word)) => match unquoted_text(&word) {
                Some(name) => name.to_owned(),
                None => return Err(unexpected(&Token::Word(word))),
            },
            Some(token) => return Err(unexpected(&token)),
            None => return Err(incomplete("function")),
        };
        if self.peek_op() == Some(Op::LParen) {
            self.tokens.pop_front();
            match self.tokens.pop_front() {
                Some(Token::Op(Op::RParen)) => {}
                Some(token) => return Err(unexpected(&token)),
                None => return Err(incomplete("(")),
            }
        }
        self.function_body(name)
    }

    fn function_body(&mut self, name: String) -> Result<Command, ShellError> {
        self.skip_newlines();
        if self.peek().is_none() {
            return Err(incomplete("()"));
        }
        let body = self.command()?;
        Ok(Command::Function {
            name,
            body: Arc::new(body),
        })
    }

    fn command_word(&mut self, simple: &mut SimpleCommand) -> Result<(), ShellError> {
        let Some(Token::Word(word)) = self.tokens.pop_front() else {
            return Ok(());
        };
        let declaration = simple
            .words
            .first()
            .and_then(unquoted_text)
            .is_some_and(|name| DECLARATIONS.contains(&name));
        let assignment = match simple.words.is_empty() || declaration {
            true => as_assignment(&word),
            false => None,
        };
        let Some(mut assignment) = assignment else {
            simple.words.push(word);
            return Ok(());
        };
        let opens_list = assignment.value.is_empty()
            && assignment.index.is_none()
            && self.peek_op() == Some(Op::LParen);
        if opens_list {
            self.tokens.pop_front();
            assignment.list = Some(self.array_words()?);
        }
        if !simple.words.is_empty() {
            // `local a=(x y)`: the builtin gets the name, the array comes
            // after. Other `name=value` arguments stay plain words.
            match assignment.list.is_some() {
                true => {
                    simple
                        .words
                        .push(vec![ast::Part::Lit(assignment.name.clone())]);
                    simple.arrays.push(assignment);
                }
                false => simple.words.push(word),
            }
            return Ok(());
        }
        simple.assignments.push(assignment);
        // An alias may follow assignments: `FOO=1 ll`.
        self.expand_alias();
        Ok(())
    }

    /// The words of `(a b c)` after `name=`, up to `)`; newlines and
    /// comments may separate them.
    fn array_words(&mut self) -> Result<Vec<Word>, ShellError> {
        let mut words = Vec::new();
        loop {
            match self.tokens.pop_front() {
                Some(Token::Word(word)) => words.push(word),
                Some(Token::Op(Op::Newline)) => {}
                Some(Token::Op(Op::RParen)) => return Ok(words),
                Some(token) => return Err(unexpected(&token)),
                None => return Err(incomplete("(")),
            }
        }
    }

    fn redirect(&mut self) -> Result<Redirect, ShellError> {
        let mut var = None;
        if let Some(Token::NamedFd(_)) = self.peek()
            && let Some(Token::NamedFd(name)) = self.tokens.pop_front()
        {
            var = Some(name);
        }
        let Some(Token::Redirect { fd, kind }) = self.tokens.pop_front() else {
            return Err(incomplete("redirection"));
        };
        match self.tokens.pop_front() {
            Some(Token::Word(target)) => Ok(Redirect {
                fd,
                kind,
                target,
                var,
            }),
            Some(token) => Err(unexpected(&token)),
            None => Err(incomplete("redirection")),
        }
    }

    /// The line the next token starts on.
    fn line(&self) -> usize {
        self.lines.get(self.tokens.len()).copied().unwrap_or(0)
    }

    /// Replaces an alias in command position by its tokens. A name already
    /// expanded in this chain is left alone (`alias ls='ls --color'`).
    fn expand_alias(&mut self) {
        loop {
            let Some(Token::Word(word)) = self.peek() else {
                return;
            };
            let Some(name) = unquoted_text(word).map(str::to_owned) else {
                return;
            };
            if self.expanded.contains(&name) {
                return;
            }
            let Some(replacement) = (self.aliases)(&name) else {
                return;
            };
            // An alias whose text does not lex is left as a plain word.
            let Ok(tokens) = tokenize(&replacement) else {
                return;
            };
            let line = self.line();
            let count = tokens.len();
            self.tokens.pop_front();
            for token in tokens.into_iter().rev() {
                self.tokens.push_front(token);
            }
            // The alias's tokens are on the line of its name.
            let left = self.tokens.len();
            if self.lines.len() <= left {
                self.lines.resize(left + 1, line);
            }
            for slot in self.lines.iter_mut().skip(left + 1 - count).take(count) {
                *slot = line;
            }
            self.expanded.insert(name);
        }
    }
}

/// Parses a full command line. `PARSE_INCOMPLETE` means the user has not
/// finished typing (open quote, trailing `|`, ...).
pub fn parse(source: &str, aliases: AliasLookup<'_>) -> Result<Program, ShellError> {
    let (tokens, starts) = lexer::tokenize_with_lines(source)?;
    let mut lines = vec![0; tokens.len() + 1];
    for (index, line) in starts.into_iter().enumerate() {
        lines[tokens.len() - index] = line;
    }
    Parser {
        lines,
        tokens: tokens.into(),
        aliases,
        expanded: HashSet::new(),
        depth: 0,
    }
    .program()
}

#[cfg(test)]
mod tests {
    use super::ast::{Part, literal_text};
    use super::*;

    fn no_alias(_: &str) -> Option<String> {
        None
    }

    fn simple(program: &Program, item: usize) -> &SimpleCommand {
        let Command::Simple(cmd) = &program.items[item].and_or.first.commands[0] else {
            panic!("not a simple command");
        };
        cmd
    }

    fn compound(program: &Program, item: usize) -> &Compound {
        let Command::Compound(compound, _) = &program.items[item].and_or.first.commands[0] else {
            panic!("not a compound command");
        };
        compound
    }

    fn names(cmd: &SimpleCommand) -> Vec<String> {
        cmd.words.iter().filter_map(literal_text).collect()
    }

    #[test]
    fn process_substitution_select_and_case_ends() {
        let program = parse("diff <(a) >(b) < <(c)", &no_alias).unwrap();
        let cmd = simple(&program, 0);
        assert_eq!(
            cmd.words[1],
            [Part::ProcSub {
                source: "a".into(),
                output: false
            }]
        );
        assert_eq!(
            cmd.words[2],
            [Part::ProcSub {
                source: "b".into(),
                output: true
            }]
        );
        assert_eq!(
            cmd.redirects[0].target,
            [Part::ProcSub {
                source: "c".into(),
                output: false
            }]
        );
        let select = parse("select x in a b; do break; done", &no_alias).unwrap();
        let Command::Compound(ast::Compound::Select { var, words, .. }, _) =
            &select.items[0].and_or.first.commands[0]
        else {
            panic!("not a select");
        };
        assert_eq!((var.as_str(), words.as_ref().map(Vec::len)), ("x", Some(2)));
        let case = parse("case x in a) :;& b) :;;& c) :;; d) :\nesac", &no_alias).unwrap();
        let Command::Compound(ast::Compound::Case { arms, .. }, _) =
            &case.items[0].and_or.first.commands[0]
        else {
            panic!("not a case");
        };
        let ends: Vec<_> = arms.iter().map(|arm| arm.end).collect();
        assert_eq!(
            ends,
            [
                CaseEnd::FallThrough,
                CaseEnd::Continue,
                CaseEnd::Break,
                CaseEnd::Break
            ]
        );
    }

    #[test]
    fn array_and_indexed_assignments() {
        let program = parse("a=(x 'y z' [3]=w) b[$i+1]=v c+=d e+=(f)", &no_alias).unwrap();
        let cmd = simple(&program, 0);
        let names: Vec<_> = cmd
            .assignments
            .iter()
            .map(|a| (a.name.as_str(), a.append))
            .collect();
        assert_eq!(
            names,
            [("a", false), ("b", false), ("c", true), ("e", true)]
        );
        assert_eq!(cmd.assignments[0].list.as_ref().map(Vec::len), Some(3));
        assert_eq!(
            cmd.assignments[1].index,
            Some(vec![
                Part::Var {
                    name: "i".into(),
                    op: None,
                    quoted: false
                },
                Part::Lit("+1".into()),
            ])
        );
        let local = parse("local -a l=(1 2) x=y", &no_alias).unwrap();
        let cmd = simple(&local, 0);
        let words: Vec<_> = cmd.words.iter().filter_map(literal_text).collect();
        assert_eq!(words, ["local", "-a", "l", "x=y"]);
        assert_eq!(cmd.arrays.len(), 1);
        assert!(parse("echo a=(1)", &no_alias).is_err());
        assert_eq!(
            parse("a=(1\n2", &no_alias).unwrap_err().code,
            PARSE_INCOMPLETE
        );
    }

    #[test]
    fn here_document_text_comes_after_the_line() {
        let program = parse("cat <<EOF; echo after\nline $x\nEOF\n", &no_alias).unwrap();
        let cat = simple(&program, 0);
        assert_eq!(cat.redirects[0].kind, ast::RedirectKind::HereDoc);
        assert_eq!(
            cat.redirects[0].target,
            [
                Part::Quoted("line ".into()),
                Part::Var {
                    name: "x".into(),
                    op: None,
                    quoted: true
                },
                Part::Quoted("\n".into()),
            ]
        );
        assert_eq!(
            literal_text(&simple(&program, 1).words[1]).as_deref(),
            Some("after")
        );
        let error = parse("cat <<EOF\nno end", &no_alias).unwrap_err();
        assert_eq!(error.code, PARSE_INCOMPLETE);
    }

    #[test]
    fn conditional_expression_precedence() {
        use ast::CondExpr;
        let program = parse("[[ ! a || b && c =~ (x|y) ]]", &no_alias).unwrap();
        let Command::Compound(ast::Compound::Cond(expr), _) =
            &program.items[0].and_or.first.commands[0]
        else {
            panic!("not a conditional");
        };
        let CondExpr::Or(left, right) = expr else {
            panic!("|| binds loosest: {expr:?}");
        };
        assert!(matches!(**left, CondExpr::Not(_)));
        let CondExpr::And(_, regex) = &**right else {
            panic!("&& inside ||");
        };
        assert!(
            matches!(&**regex, CondExpr::Binary(_, op, word) if op == "=~" && literal_text(word).as_deref() == Some("(x|y)"))
        );
        assert_eq!(parse("[[ a", &no_alias).unwrap_err().code, PARSE_INCOMPLETE);
        assert!(parse("[[ ]]", &no_alias).is_err());
    }

    #[test]
    fn lists_and_pipelines() {
        let program = parse("a | b | c && d || e; f &\ng", &no_alias).unwrap();
        assert_eq!(program.items.len(), 3);
        let first = &program.items[0].and_or;
        assert_eq!(first.first.commands.len(), 3);
        assert_eq!(first.rest.len(), 2);
        assert_eq!(first.rest[0].0, Connector::And);
        assert!(program.items[1].background);
        assert!(!program.items[2].background);
    }

    #[test]
    fn assignments_only_before_command() {
        let program = parse("A=1 B=\"x y\" env C=2", &no_alias).unwrap();
        let cmd = simple(&program, 0);
        assert_eq!(cmd.assignments.len(), 2);
        assert_eq!(cmd.assignments[1].value, vec![Part::Quoted("x y".into())]);
        assert_eq!(names(cmd), ["env", "C=2"]);
    }

    #[test]
    fn redirects_anywhere() {
        let program = parse(">out cmd arg 2>&1", &no_alias).unwrap();
        let cmd = simple(&program, 0);
        assert_eq!(names(cmd), ["cmd", "arg"]);
        assert_eq!(cmd.redirects.len(), 2);
    }

    #[test]
    fn negation() {
        let program = parse("! false", &no_alias).unwrap();
        assert!(program.items[0].and_or.first.negated);
    }

    #[test]
    fn an_alias_starting_with_assignments_ends_at_its_own_name() {
        let aliases = |name: &str| match name {
            "man" => Some("PAGER=less GROFF_NO_SGR=1 man".to_owned()),
            "help" => Some("man".to_owned()),
            _ => None,
        };
        for line in ["man ls", "help ls"] {
            let program = parse(line, &aliases).unwrap();
            let command = simple(&program, 0);
            assert_eq!(names(command), ["man", "ls"], "{line}");
            assert_eq!(command.assignments.len(), 2, "{line}");
        }
        // Each command of a line expands its aliases afresh.
        let program = parse("man a; man b", &aliases).unwrap();
        assert_eq!(names(simple(&program, 1)), ["man", "b"]);
        assert_eq!(simple(&program, 1).assignments.len(), 2);
    }

    #[test]
    fn aliases_expand_in_command_position_only() {
        let aliases = |name: &str| match name {
            "ll" => Some("ls -lh".to_owned()),
            "ls" => Some("ls --color".to_owned()),
            "g" => Some("git".to_owned()),
            "gst" => Some("g status".to_owned()),
            _ => None,
        };
        let program = parse("ll ll | gst; X=1 ll; 'll'", &aliases).unwrap();
        let first = &program.items[0].and_or.first.commands;
        let Command::Simple(left) = &first[0] else {
            panic!()
        };
        assert_eq!(names(left), ["ls", "--color", "-lh", "ll"]);
        let Command::Simple(right) = &first[1] else {
            panic!()
        };
        assert_eq!(names(right), ["git", "status"]);
        assert_eq!(names(simple(&program, 1)), ["ls", "--color", "-lh"]);
        assert_eq!(names(simple(&program, 2)), ["ll"]);
    }

    #[test]
    fn incomplete_input() {
        for source in ["ls |", "a &&", "b ||\n", "cat >"] {
            let error = parse(source, &no_alias).unwrap_err();
            assert_eq!(error.code, PARSE_INCOMPLETE, "{source}");
        }
    }

    #[test]
    fn syntax_errors() {
        for source in ["| a", "a && ; b", "a ) b"] {
            let error = parse(source, &no_alias).unwrap_err();
            assert_eq!(error.code, PARSE_UNEXPECTED_TOKEN, "{source}");
        }
    }

    #[test]
    fn if_elif_else() {
        let program = parse(
            "if a; then b; elif c\nthen d; e; else f; fi > out; g",
            &no_alias,
        )
        .unwrap();
        assert_eq!(program.items.len(), 2);
        let Command::Compound(
            Compound::If {
                branches,
                otherwise,
            },
            redirects,
        ) = &program.items[0].and_or.first.commands[0]
        else {
            panic!()
        };
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[1].1.items.len(), 2);
        assert!(otherwise.is_some());
        assert_eq!(redirects.len(), 1);
    }

    #[test]
    fn loops() {
        let program = parse("for x in a 'b c'; do echo $x; done | cat", &no_alias).unwrap();
        assert_eq!(program.items[0].and_or.first.commands.len(), 2);
        let Compound::For { var, words, body } = compound(&program, 0) else {
            panic!()
        };
        assert_eq!(var, "x");
        assert_eq!(words.as_ref().map(Vec::len), Some(2));
        assert_eq!(body.items.len(), 1);

        let program = parse("for arg\ndo\n  echo\ndone", &no_alias).unwrap();
        assert!(matches!(
            compound(&program, 0),
            Compound::For { words: None, .. }
        ));

        let program = parse("until false; do :; done < in", &no_alias).unwrap();
        assert!(matches!(
            compound(&program, 0),
            Compound::While { until: true, .. }
        ));
    }

    #[test]
    fn functions_groups_and_subshells() {
        let aliases = |name: &str| (name == "ll").then(|| "ls -l".to_owned());
        let program = parse(
            "ll() { echo hi; }\nfunction g { :; }; function h() (cd /); { a; b; } && (c)",
            &aliases,
        )
        .unwrap();
        let names: Vec<&str> = program.items[..3]
            .iter()
            .map(|item| match &item.and_or.first.commands[0] {
                Command::Function { name, .. } => name.as_str(),
                _ => panic!(),
            })
            .collect();
        assert_eq!(names, ["ll", "g", "h"]);
        assert!(matches!(compound(&program, 3), Compound::Group(_)));
        assert!(matches!(
            program.items[3].and_or.rest[0].1.commands[0],
            Command::Compound(Compound::Subshell(_), _)
        ));
    }

    #[test]
    fn case_arms() {
        let program = parse(
            "case $1 in\n  a|b) one;;\n  (*.rs) two; three ;;\n  *) ;;\nesac",
            &no_alias,
        )
        .unwrap();
        let Compound::Case { arms, .. } = compound(&program, 0) else {
            panic!()
        };
        assert_eq!(arms.len(), 3);
        assert_eq!(arms[0].patterns.len(), 2);
        assert_eq!(arms[1].body.items.len(), 2);
        assert!(arms[2].body.items.is_empty());
        let last = parse("case x in x) y; esac", &no_alias).unwrap();
        assert!(matches!(compound(&last, 0), Compound::Case { .. }));
    }

    #[test]
    fn arithmetic_command() {
        let program = parse("(( i++ )) && ((a); b)", &no_alias).unwrap();
        assert_eq!(compound(&program, 0), &Compound::Arith(" i++ ".into()));
        assert!(matches!(
            program.items[0].and_or.rest[0].1.commands[0],
            Command::Compound(Compound::Subshell(_), _)
        ));
    }

    #[test]
    fn unfinished_blocks_ask_for_more() {
        for source in [
            "if true; then",
            "if a; then b; else",
            "for x in a b; do echo",
            "while true",
            "f() {",
            "f()",
            "{ echo",
            "(echo",
            "case x in",
            "case x in a) b;;",
        ] {
            let error = parse(source, &no_alias).unwrap_err();
            assert_eq!(error.code, PARSE_INCOMPLETE, "{source}");
        }
    }

    #[test]
    fn misplaced_keywords() {
        for source in [
            "fi",
            "then echo",
            "echo a; done",
            "if a; fi",
            "for 1 in x; do :; done",
        ] {
            let error = parse(source, &no_alias).unwrap_err();
            assert_eq!(error.code, PARSE_UNEXPECTED_TOKEN, "{source}");
        }
        // As arguments, keywords are plain words.
        assert_eq!(
            names(simple(&parse("echo if then fi }", &no_alias).unwrap(), 0)),
            ["echo", "if", "then", "fi", "}"]
        );
    }

    #[test]
    fn empty_and_comment_only() {
        assert!(parse("", &no_alias).unwrap().items.is_empty());
        assert!(
            parse("  # just a comment\n", &no_alias)
                .unwrap()
                .items
                .is_empty()
        );
    }
}
