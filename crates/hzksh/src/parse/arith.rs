//! Integer arithmetic of `$(( ))` and `(( ))`, with C precedence.
//!
//! The text reaching [`evaluate`] is already expanded (`$x`, `$(cmd)`), so
//! only bare variable names are left to resolve here.

use crate::ShellError;

pub const ARITH_ERROR: &str = "ARITH_ERROR";

/// Variables an expression reads and assigns.
pub trait ArithVars {
    /// `&mut`: reading `a[i]` evaluates the subscript.
    fn get(&mut self, name: &str) -> Option<String>;
    fn set(&mut self, name: &str, value: i64);
}

fn error(message: impl Into<String>) -> ShellError {
    ShellError::new(ARITH_ERROR, message)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Num(i64),
    Name(String),
    Op(&'static str),
}

/// Longest first, so `**=` wins over `**` and `*`.
const OPERATORS: [&str; 38] = [
    "**=", "<<=", ">>=", "**", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "++", "--", "+=",
    "-=", "*=", "/=", "%=", "&=", "|=", "^=", "+", "-", "*", "/", "%", "<", ">", "=", "!", "~",
    "&", "|", "^", "?", ":", ",",
];

/// `digits` in `base` (2 to 64): `0-9`, then `a-z`, `A-Z`, `@` and `_`.
/// Up to base 36, letters of either case are the same digit.
fn in_base(digits: &str, base: u32) -> Option<i64> {
    if digits.is_empty() {
        return None;
    }
    let mut value: i64 = 0;
    for c in digits.chars() {
        let digit = match c {
            '0'..='9' => c as u32 - '0' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 10,
            'A'..='Z' if base <= 36 => c as u32 - 'A' as u32 + 10,
            'A'..='Z' => c as u32 - 'A' as u32 + 36,
            '@' => 62,
            '_' => 63,
            _ => return None,
        };
        if digit >= base {
            return None;
        }
        value = value
            .wrapping_mul(i64::from(base))
            .wrapping_add(i64::from(digit));
    }
    Some(value)
}

/// A number literal: decimal, `0x1f` (hex), `017` (octal) or `base#digits`
/// (`2#101`, `16#ff`, `10#08`).
fn number(text: &str) -> Result<i64, ShellError> {
    let bad = || error(format!("bad number: {text}"));
    if let Some((base, digits)) = text.split_once('#') {
        let base = base
            .parse::<u32>()
            .ok()
            .filter(|base| (2..=64).contains(base))
            .ok_or_else(bad)?;
        return in_base(digits, base).ok_or_else(bad);
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return in_base(hex, 16).ok_or_else(bad);
    }
    if text.len() > 1 && text.starts_with('0') {
        return in_base(&text[1..], 8).ok_or_else(bad);
    }
    text.parse().map_err(|_| bad())
}

/// Length of `[...]` at the start of `text`, nested brackets included.
fn subscript_len(text: &str) -> Result<usize, ShellError> {
    let mut depth = 0usize;
    for (index, c) in text.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(index + 1);
                }
            }
            _ => {}
        }
    }
    Err(error("bad math expression: missing `]'"))
}

fn tokenize(expr: &str) -> Result<Vec<Token>, ShellError> {
    let mut tokens = Vec::new();
    let mut rest = expr.trim_start();
    while let Some(c) = rest.chars().next() {
        let len = if c.is_ascii_digit() {
            let len = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '#' | '@' | '_')))
                .unwrap_or(rest.len());
            tokens.push(Token::Num(number(&rest[..len])?));
            len
        } else if c.is_ascii_alphabetic() || c == '_' {
            let mut len = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            // `a[i + 1]`: the subscript is part of the name.
            if rest[len..].starts_with('[') {
                len += subscript_len(&rest[len..])?;
            }
            tokens.push(Token::Name(rest[..len].to_owned()));
            len
        } else if c == '(' || c == ')' {
            tokens.push(Token::Op(if c == '(' { "(" } else { ")" }));
            1
        } else {
            let op = OPERATORS
                .iter()
                .find(|op| rest.starts_with(**op))
                .ok_or_else(|| error(format!("bad math expression: unexpected `{c}'")))?;
            tokens.push(Token::Op(op));
            op.len()
        };
        rest = rest[len..].trim_start();
    }
    Ok(tokens)
}

#[derive(Debug)]
enum Expr {
    Num(i64),
    Var(String),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    /// `name op= value` (`op` is `=` for a plain assignment).
    Assign(&'static str, String, Box<Expr>),
    /// `++x` / `x--`: `delta`, and whether the old value is the result.
    Step {
        name: String,
        delta: i64,
        postfix: bool,
    },
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
}

/// Binary operators by binding power (higher binds tighter).
fn binary_power(op: &str) -> Option<u8> {
    Some(match op {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        "<" | "<=" | ">" | ">=" => 7,
        "<<" | ">>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        "**" => 11,
        _ => return None,
    })
}

const ASSIGN_OPS: [&str; 11] = [
    "=", "+=", "-=", "*=", "/=", "%=", "**=", "<<=", ">>=", "&=", "|=",
];

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// Operators and parentheses seen: a cap on the tree's depth, which
    /// evaluating it recurses through.
    nodes: usize,
}

/// Operators plus parentheses one expression may have.
const MAX_NODES: usize = 1000;

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn peek_op(&self) -> Option<&'static str> {
        match self.peek() {
            Some(Token::Op(op)) => Some(op),
            _ => None,
        }
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned();
        self.pos += 1;
        token
    }

    fn expect(&mut self, op: &str) -> Result<(), ShellError> {
        match self.next() {
            Some(Token::Op(found)) if found == op => Ok(()),
            _ => Err(error(format!("bad math expression: expected `{op}'"))),
        }
    }

    /// Lowest level: `a, b` evaluates both and gives `b`.
    fn comma(&mut self) -> Result<Expr, ShellError> {
        let mut left = self.assignment()?;
        while self.peek_op() == Some(",") {
            self.pos += 1;
            let right = self.assignment()?;
            left = Expr::Binary(",", Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// Assignment, right-associative.
    fn assignment(&mut self) -> Result<Expr, ShellError> {
        if let (Some(Token::Name(name)), Some(Token::Op(op))) =
            (self.tokens.get(self.pos), self.tokens.get(self.pos + 1))
            && ASSIGN_OPS.contains(op)
        {
            let (name, op) = (name.clone(), *op);
            self.pos += 2;
            let value = self.assignment()?;
            return Ok(Expr::Assign(op, name, Box::new(value)));
        }
        self.ternary()
    }

    fn ternary(&mut self) -> Result<Expr, ShellError> {
        let condition = self.binary(1)?;
        if self.peek_op() != Some("?") {
            return Ok(condition);
        }
        self.pos += 1;
        let then = self.assignment()?;
        self.expect(":")?;
        let otherwise = self.assignment()?;
        Ok(Expr::Ternary(
            Box::new(condition),
            Box::new(then),
            Box::new(otherwise),
        ))
    }

    /// Precedence climbing; `**` is right-associative.
    fn binary(&mut self, min_power: u8) -> Result<Expr, ShellError> {
        let mut left = self.unary()?;
        while let Some(op) = self.peek_op() {
            let Some(power) = binary_power(op).filter(|p| *p >= min_power) else {
                break;
            };
            self.pos += 1;
            let next_min = if op == "**" { power } else { power + 1 };
            let right = self.binary(next_min)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// One more operator or parenthesis; an error past [`MAX_NODES`].
    fn count(&mut self) -> Result<(), ShellError> {
        self.nodes += 1;
        match self.nodes > MAX_NODES {
            true => Err(error(format!(
                "bad math expression: more than {MAX_NODES} operators"
            ))),
            false => Ok(()),
        }
    }

    fn unary(&mut self) -> Result<Expr, ShellError> {
        self.count()?;
        match self.peek_op() {
            Some(op @ ("++" | "--")) => {
                self.pos += 1;
                let Some(Token::Name(name)) = self.next() else {
                    return Err(error(format!(
                        "bad math expression: `{op}' needs a variable"
                    )));
                };
                let delta = if op == "++" { 1 } else { -1 };
                Ok(Expr::Step {
                    name,
                    delta,
                    postfix: false,
                })
            }
            Some(op @ ("-" | "+" | "!" | "~")) => {
                self.pos += 1;
                Ok(Expr::Unary(op, Box::new(self.unary()?)))
            }
            _ => self.postfix(),
        }
    }

    fn postfix(&mut self) -> Result<Expr, ShellError> {
        let primary = self.primary()?;
        let Expr::Var(name) = &primary else {
            return Ok(primary);
        };
        let delta = match self.peek_op() {
            Some("++") => 1,
            Some("--") => -1,
            _ => return Ok(primary),
        };
        self.pos += 1;
        Ok(Expr::Step {
            name: name.clone(),
            delta,
            postfix: true,
        })
    }

    fn primary(&mut self) -> Result<Expr, ShellError> {
        match self.next() {
            Some(Token::Num(value)) => Ok(Expr::Num(value)),
            Some(Token::Name(name)) => Ok(Expr::Var(name)),
            Some(Token::Op("(")) => {
                let inner = self.comma()?;
                self.expect(")")?;
                Ok(inner)
            }
            Some(Token::Op(op)) => Err(error(format!("bad math expression: unexpected `{op}'"))),
            None => Err(error("bad math expression: operand expected")),
        }
    }
}

/// How deep a variable holding another expression is followed (`a=b`,
/// `b=1`, `$((a))` is 1).
const MAX_INDIRECTION: u8 = 8;

struct Eval<'a> {
    vars: &'a mut dyn ArithVars,
    depth: u8,
}

impl Eval<'_> {
    fn read(&mut self, name: &str) -> Result<i64, ShellError> {
        let text = self.vars.get(name).unwrap_or_default();
        let text = text.trim();
        if text.is_empty() {
            return Ok(0);
        }
        if let Ok(value) = number(text) {
            return Ok(value);
        }
        if self.depth >= MAX_INDIRECTION {
            return Err(error(format!("{name}: expression recursion too deep")));
        }
        self.depth += 1;
        let value = evaluate_text(text, self);
        self.depth -= 1;
        value
    }

    fn eval(&mut self, expr: &Expr) -> Result<i64, ShellError> {
        match expr {
            Expr::Num(value) => Ok(*value),
            Expr::Var(name) => self.read(name),
            Expr::Unary(op, inner) => {
                let value = self.eval(inner)?;
                Ok(match *op {
                    "-" => value.wrapping_neg(),
                    "!" => i64::from(value == 0),
                    "~" => !value,
                    _ => value,
                })
            }
            Expr::Binary("&&", left, right) => {
                Ok(i64::from(self.eval(left)? != 0 && self.eval(right)? != 0))
            }
            Expr::Binary("||", left, right) => {
                Ok(i64::from(self.eval(left)? != 0 || self.eval(right)? != 0))
            }
            Expr::Binary(op, left, right) => {
                let left = self.eval(left)?;
                let right = self.eval(right)?;
                apply(op, left, right)
            }
            Expr::Assign(op, name, value) => {
                let value = self.eval(value)?;
                let result = match op.strip_suffix('=').filter(|base| !base.is_empty()) {
                    Some(base) => apply(base, self.read(name)?, value)?,
                    None => value,
                };
                self.vars.set(name, result);
                Ok(result)
            }
            Expr::Step {
                name,
                delta,
                postfix,
            } => {
                let old = self.read(name)?;
                let new = old.wrapping_add(*delta);
                self.vars.set(name, new);
                Ok(if *postfix { old } else { new })
            }
            Expr::Ternary(condition, then, otherwise) => match self.eval(condition)? {
                0 => self.eval(otherwise),
                _ => self.eval(then),
            },
        }
    }
}

fn apply(op: &str, left: i64, right: i64) -> Result<i64, ShellError> {
    let divisor = || match right {
        0 => Err(error("division by zero")),
        _ => Ok(right),
    };
    Ok(match op {
        "," => right,
        "+" => left.wrapping_add(right),
        "-" => left.wrapping_sub(right),
        "*" => left.wrapping_mul(right),
        "/" => left.wrapping_div(divisor()?),
        "%" => left.wrapping_rem(divisor()?),
        "**" => match u32::try_from(right) {
            Ok(exponent) => left.wrapping_pow(exponent),
            Err(_) => return Err(error("negative exponent")),
        },
        "<<" => left.wrapping_shl(u32::try_from(right).unwrap_or(0)),
        ">>" => left.wrapping_shr(u32::try_from(right).unwrap_or(0)),
        "&" => left & right,
        "|" => left | right,
        "^" => left ^ right,
        "==" => i64::from(left == right),
        "!=" => i64::from(left != right),
        "<" => i64::from(left < right),
        "<=" => i64::from(left <= right),
        ">" => i64::from(left > right),
        ">=" => i64::from(left >= right),
        _ => return Err(error(format!("bad math expression: `{op}'"))),
    })
}

fn evaluate_text(text: &str, eval: &mut Eval<'_>) -> Result<i64, ShellError> {
    let tokens = tokenize(text)?;
    if tokens.is_empty() {
        return Ok(0);
    }
    let mut parser = Parser {
        tokens,
        pos: 0,
        nodes: 0,
    };
    let expr = parser.comma()?;
    if let Some(token) = parser.peek() {
        return Err(error(format!("bad math expression: unexpected {token:?}")));
    }
    eval.eval(&expr)
}

/// Evaluates an (already expanded) expression. Empty text is 0.
pub fn evaluate(text: &str, vars: &mut dyn ArithVars) -> Result<i64, ShellError> {
    evaluate_text(text, &mut Eval { vars, depth: 0 })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct Vars(HashMap<String, String>);

    impl ArithVars for Vars {
        fn get(&mut self, name: &str) -> Option<String> {
            self.0.get(name).cloned()
        }
        fn set(&mut self, name: &str, value: i64) {
            self.0.insert(name.into(), value.to_string());
        }
    }

    fn eval(text: &str, vars: &mut Vars) -> i64 {
        evaluate(text, vars).unwrap()
    }

    #[test]
    fn precedence_and_associativity() {
        let mut vars = Vars::default();
        assert_eq!(eval("1 + 2 * 3", &mut vars), 7);
        assert_eq!(eval("(1 + 2) * 3", &mut vars), 9);
        assert_eq!(eval("2 ** 3 ** 2", &mut vars), 512);
        assert_eq!(eval("10 - 4 - 3", &mut vars), 3);
        assert_eq!(eval("-2 * -3", &mut vars), 6);
        assert_eq!(eval("7 / 2 + 7 % 2", &mut vars), 4);
        assert_eq!(eval("1 < 2 && 3 >= 3 || 0", &mut vars), 1);
        assert_eq!(eval("!0 + ~0", &mut vars), 0);
        assert_eq!(eval("0x10 | 1 << 2", &mut vars), 20);
        assert_eq!(eval("5 > 3 ? 10 : 20", &mut vars), 10);
        assert_eq!(eval("", &mut vars), 0);
    }

    #[test]
    fn number_bases() {
        let mut vars = Vars::default();
        assert_eq!(eval("16#ff + 2#101", &mut vars), 260);
        assert_eq!(eval("017", &mut vars), 15);
        assert_eq!(eval("10#08", &mut vars), 8);
        assert_eq!(eval("36#Z + 36#z", &mut vars), 70);
        assert_eq!(eval("64#@ + 64#_", &mut vars), 125);
        assert_eq!(eval("0", &mut vars), 0);
        assert!(evaluate("08", &mut vars).is_err());
        assert!(evaluate("2#102", &mut vars).is_err());
        assert!(evaluate("65#1", &mut vars).is_err());
        vars.0.insert("m".into(), "010".into());
        assert_eq!(eval("m + 0", &mut vars), 8);
    }

    #[test]
    fn variables_and_assignment() {
        let mut vars = Vars::default();
        vars.set("i", 5);
        assert_eq!(eval("i * 2", &mut vars), 10);
        assert_eq!(eval("unset_var + 1", &mut vars), 1);
        assert_eq!(eval("i += 3", &mut vars), 8);
        assert_eq!(eval("i++", &mut vars), 8);
        assert_eq!(eval("++i", &mut vars), 10);
        assert_eq!(eval("x = y = 4", &mut vars), 4);
        assert_eq!(vars.get("y").as_deref(), Some("4"));
        vars.0.insert("expr".into(), "i + 1".into());
        assert_eq!(eval("expr * 2", &mut vars), 22);
    }

    #[test]
    fn short_circuit_skips_side_effects() {
        let mut vars = Vars::default();
        assert_eq!(eval("0 && (n = 1)", &mut vars), 0);
        assert_eq!(eval("1 || (n = 1)", &mut vars), 1);
        assert_eq!(eval("1 ? 2 : (n = 1)", &mut vars), 2);
        assert!(vars.get("n").is_none());
    }

    #[test]
    fn errors() {
        let mut vars = Vars::default();
        for text in ["1 / 0", "5 % 0", "1 +", "(1", "2 ** -1", "1 $ 2", "3 4"] {
            assert_eq!(
                evaluate(text, &mut vars).unwrap_err().code,
                ARITH_ERROR,
                "{text}"
            );
        }
        vars.0.insert("loop".into(), "loop".into());
        assert_eq!(evaluate("loop", &mut vars).unwrap_err().code, ARITH_ERROR);
    }
}
