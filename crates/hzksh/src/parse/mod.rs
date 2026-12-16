//! Command-line parser: tokens → [`ast::Program`], with alias expansion.

pub mod ast;
pub mod expand;
pub mod lexer;

use std::collections::{HashSet, VecDeque};

use ast::{
    AndOr, Assignment, Command, Connector, ListItem, Pipeline, Program, Redirect, SimpleCommand,
    Word, unquoted_text,
};
use lexer::{Op, PARSE_INCOMPLETE, PARSE_UNEXPECTED_TOKEN, Token, tokenize};

use crate::ShellError;

/// Resolves an alias name to its replacement text.
pub type AliasLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

struct Parser<'a> {
    tokens: VecDeque<Token>,
    aliases: AliasLookup<'a>,
}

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
        Token::Word(_) => "word",
    };
    ShellError::new(
        PARSE_UNEXPECTED_TOKEN,
        format!("parse error near `{shown}'"),
    )
}

fn incomplete(after: &str) -> ShellError {
    ShellError::new(PARSE_INCOMPLETE, format!("input ended after {after}"))
}

fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `NAME=value` at the start of a command. Only the first part may hold the
/// `=`, and it must be unquoted.
fn as_assignment(word: &Word) -> Option<Assignment> {
    let (ast::Part::Lit(first), rest) = word.split_first()? else {
        return None;
    };
    let (name, value_start) = first.split_once('=')?;
    if !is_valid_name(name) {
        return None;
    }
    let mut value = Word::new();
    if !value_start.is_empty() {
        value.push(ast::Part::Lit(value_start.to_owned()));
    }
    value.extend(rest.iter().cloned());
    Some(Assignment {
        name: name.to_owned(),
        value,
    })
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
        let mut program = Program::default();
        loop {
            while matches!(self.peek_op(), Some(Op::Newline | Op::Semi)) {
                self.tokens.pop_front();
            }
            if self.peek().is_none() {
                return Ok(program);
            }
            let and_or = self.and_or()?;
            let background = match self.tokens.pop_front() {
                None => {
                    program.items.push(ListItem {
                        and_or,
                        background: false,
                    });
                    return Ok(program);
                }
                Some(Token::Op(Op::Amp)) => true,
                Some(Token::Op(Op::Semi | Op::Newline)) => false,
                Some(token) => return Err(unexpected(&token)),
            };
            program.items.push(ListItem { and_or, background });
        }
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
        Ok(Pipeline { negated, commands })
    }

    fn eat_bang(&mut self) -> bool {
        let is_bang = matches!(self.peek(), Some(Token::Word(w)) if unquoted_text(w) == Some("!"));
        if is_bang {
            self.tokens.pop_front();
        }
        is_bang
    }

    fn command(&mut self) -> Result<Command, ShellError> {
        self.expand_alias();
        let mut simple = SimpleCommand::default();
        loop {
            match self.peek() {
                Some(Token::Word(_)) => self.command_word(&mut simple),
                Some(Token::Redirect { .. }) => {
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

    fn command_word(&mut self, simple: &mut SimpleCommand) {
        let Some(Token::Word(word)) = self.tokens.pop_front() else {
            return;
        };
        if simple.words.is_empty()
            && let Some(assignment) = as_assignment(&word)
        {
            simple.assignments.push(assignment);
            // An alias may follow assignments: `FOO=1 ll`.
            self.expand_alias();
            return;
        }
        simple.words.push(word);
    }

    fn redirect(&mut self) -> Result<Redirect, ShellError> {
        let Some(Token::Redirect { fd, kind }) = self.tokens.pop_front() else {
            return Err(incomplete("redirection"));
        };
        match self.tokens.pop_front() {
            Some(Token::Word(target)) => Ok(Redirect { fd, kind, target }),
            Some(token) => Err(unexpected(&token)),
            None => Err(incomplete("redirection")),
        }
    }

    /// Replaces an alias in command position by its tokens. A name already
    /// expanded in this chain is left alone (`alias ls='ls --color'`).
    fn expand_alias(&mut self) {
        let mut seen = HashSet::new();
        loop {
            let Some(Token::Word(word)) = self.peek() else {
                return;
            };
            let Some(name) = unquoted_text(word).map(str::to_owned) else {
                return;
            };
            if seen.contains(&name) {
                return;
            }
            let Some(replacement) = (self.aliases)(&name) else {
                return;
            };
            // An alias whose text does not lex is left as a plain word.
            let Ok(tokens) = tokenize(&replacement) else {
                return;
            };
            self.tokens.pop_front();
            for token in tokens.into_iter().rev() {
                self.tokens.push_front(token);
            }
            seen.insert(name);
        }
    }
}

/// Parses a full command line. `PARSE_INCOMPLETE` means the user has not
/// finished typing (open quote, trailing `|`, ...).
pub fn parse(source: &str, aliases: AliasLookup<'_>) -> Result<Program, ShellError> {
    let tokens = tokenize(source)?;
    Parser {
        tokens: tokens.into(),
        aliases,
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
        let Command::Simple(cmd) = &program.items[item].and_or.first.commands[0];
        cmd
    }

    fn names(cmd: &SimpleCommand) -> Vec<String> {
        cmd.words.iter().filter_map(literal_text).collect()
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
        let Command::Simple(left) = &first[0];
        assert_eq!(names(left), ["ls", "--color", "-lh", "ll"]);
        let Command::Simple(right) = &first[1];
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
