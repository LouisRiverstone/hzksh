//! Parses the tokens of `[[ ... ]]` into a [`CondExpr`].
//!
//! Precedence, lowest first: `||`, `&&`, `!`, then `( )` and the tests.

use super::ast::{CondExpr, Part, Word, unquoted_text};
use super::lexer::{CondToken, PARSE_UNEXPECTED_TOKEN};
use crate::ShellError;

/// Operators that take one operand: file tests, `-z`, `-n`, `-v`, `-R`, `-t`.
const UNARY: [&str; 26] = [
    "-e", "-f", "-d", "-L", "-h", "-s", "-p", "-S", "-r", "-w", "-x", "-u", "-g", "-b", "-c", "-z",
    "-n", "-v", "-t", "-a", "-o", "-k", "-O", "-G", "-N", "-R",
];

/// Operators between two operands.
const BINARY: [&str; 15] = [
    "=", "==", "!=", "=~", "<", ">", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot", "-ef",
];

fn error(message: impl Into<String>) -> ShellError {
    ShellError::new(PARSE_UNEXPECTED_TOKEN, format!("[[: {}", message.into()))
}

struct CondParser {
    tokens: Vec<CondToken>,
    pos: usize,
}

impl CondParser {
    fn peek(&self) -> Option<&CondToken> {
        self.tokens.get(self.pos)
    }

    fn peek_text(&self) -> Option<&str> {
        match self.peek() {
            Some(CondToken::Word(word)) => unquoted_text(word),
            _ => None,
        }
    }

    fn word(&mut self) -> Result<Word, ShellError> {
        match self.tokens.get(self.pos) {
            Some(CondToken::Word(word)) => {
                self.pos += 1;
                Ok(word.clone())
            }
            _ => Err(error("expected a word")),
        }
    }

    fn or(&mut self) -> Result<CondExpr, ShellError> {
        let mut left = self.and()?;
        while self.peek() == Some(&CondToken::Or) {
            self.pos += 1;
            left = CondExpr::Or(Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<CondExpr, ShellError> {
        let mut left = self.not()?;
        while self.peek() == Some(&CondToken::And) {
            self.pos += 1;
            left = CondExpr::And(Box::new(left), Box::new(self.not()?));
        }
        Ok(left)
    }

    fn not(&mut self) -> Result<CondExpr, ShellError> {
        // `! x` negates; a lone `!` (or `! ==`) is a word.
        let next_is_operand = !matches!(
            self.tokens.get(self.pos + 1),
            None | Some(CondToken::And | CondToken::Or | CondToken::RParen)
        );
        if self.peek_text() == Some("!") && next_is_operand {
            self.pos += 1;
            return Ok(CondExpr::Not(Box::new(self.not()?)));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<CondExpr, ShellError> {
        if self.peek() == Some(&CondToken::LParen) {
            self.pos += 1;
            let inner = self.or()?;
            if self.peek() != Some(&CondToken::RParen) {
                return Err(error("missing )"));
            }
            self.pos += 1;
            return Ok(inner);
        }
        if let Some(op) = self
            .peek_text()
            .filter(|op| UNARY.contains(op))
            .map(str::to_owned)
            && matches!(self.tokens.get(self.pos + 1), Some(CondToken::Word(_)))
            && !self.binary_follows()
        {
            self.pos += 1;
            return Ok(CondExpr::Unary(op, self.word()?));
        }
        let left = self.word()?;
        let Some(op) = self
            .peek_text()
            .filter(|op| BINARY.contains(op))
            .map(str::to_owned)
        else {
            return Ok(CondExpr::Word(left));
        };
        self.pos += 1;
        let right = self.word()?;
        Ok(CondExpr::Binary(left, op, right))
    }

    /// Whether a binary operator follows the current word, as in
    /// `[[ -n == x ]]` where `-n` is an operand.
    fn binary_follows(&self) -> bool {
        let Some(CondToken::Word(word)) = self.tokens.get(self.pos + 1) else {
            return false;
        };
        matches!(word.as_slice(), [Part::Lit(op)] if BINARY.contains(&op.as_str()))
    }
}

/// The expression of `[[ tokens ]]`.
pub fn parse(tokens: Vec<CondToken>) -> Result<CondExpr, ShellError> {
    if tokens.is_empty() {
        return Err(error("empty expression"));
    }
    let mut parser = CondParser { tokens, pos: 0 };
    let expr = parser.or()?;
    if parser.pos < parser.tokens.len() {
        return Err(error("unexpected word"));
    }
    Ok(expr)
}
