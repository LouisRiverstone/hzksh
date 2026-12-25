//! The calculator line: `= 2^10 / 3` shows the result instead of running a
//! command, and copies it.

use crate::parse::arith::{self, ArithVars};
use crate::shell::Shell;

/// The expression of a calculator line: what follows a leading `=`.
pub fn expression(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('=')?;
    // `==` is not a calculation, and neither is `=` alone.
    if rest.starts_with('=') || rest.trim().is_empty() {
        return None;
    }
    Some(rest.trim())
}

/// Reads variables, never sets them: `= x = 5` changes nothing.
struct ReadOnly<'a>(&'a dyn Fn(&str) -> Option<String>);

impl ArithVars for ReadOnly<'_> {
    fn get(&mut self, name: &str) -> Option<String> {
        (self.0)(name)
    }
    fn set(&mut self, _: &str, _: &str) {}
}

/// The value shown while the line is typed: only for numbers alone, since
/// the editor cannot see the shell's variables.
pub fn preview(line: &str) -> Option<String> {
    let expression = expression(line)?;
    // Units, dates and bases need no variables.
    if let Some(result) =
        crate::quantity::evaluate(expression, now(), &|text| plain(text, &|_| None))
    {
        return result.ok();
    }
    let names = expression
        .replace("0x", "")
        .replace("0X", "")
        .chars()
        .any(|c| c.is_alphabetic() || c == '$');
    if names {
        return None;
    }
    evaluate_with(expression, &|_| None).ok()
}

/// The value of `expression` as on paper: `^` is a power, `×` a product
/// and `7 / 2` is 3.5. Operators that need whole numbers (`%`, `<<`, `&`)
/// get them.
pub fn evaluate(shell: &Shell, expression: &str) -> Result<String, crate::ShellError> {
    evaluate_with(expression, &|name| shell.var(name))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

fn evaluate_with(
    expression: &str,
    var: &dyn Fn(&str) -> Option<String>,
) -> Result<String, crate::ShellError> {
    if let Some(result) = crate::quantity::evaluate(expression, now(), &|text| plain(text, var)) {
        return result;
    }
    plain(expression, var)
}

/// The plain calculator, without variables (for the units tests).
#[cfg(test)]
pub fn evaluate_plain(expression: &str) -> Result<String, crate::ShellError> {
    plain(expression, &|_| None)
}

fn plain(
    expression: &str,
    var: &dyn Fn(&str) -> Option<String>,
) -> Result<String, crate::ShellError> {
    let text = expression.replace('^', "**").replace('×', "*");
    if let Some(value) = exact(&text) {
        return Ok(value.to_string());
    }
    let value = match arith::evaluate(&decimals(&text), &mut ReadOnly(var)) {
        Ok(value) => value,
        Err(_) => arith::evaluate(&text, &mut ReadOnly(var))?,
    };
    let shown = value.to_string();
    Ok(shown.strip_suffix(".0").map(str::to_owned).unwrap_or(shown))
}

/// Whole numbers with `+ - * / % **` and parentheses, exact: `None` for
/// anything else, a result that is not whole or does not fit `i128`.
fn exact(text: &str) -> Option<i128> {
    let mut rest = text;
    let value = sum(&mut rest, 0)?;
    rest.trim_start().is_empty().then_some(value)
}

fn eat(rest: &mut &str, op: &str) -> bool {
    let Some(after) = rest.trim_start().strip_prefix(op) else {
        return false;
    };
    *rest = after;
    true
}

fn sum(rest: &mut &str, depth: u8) -> Option<i128> {
    let mut value = product(rest, depth)?;
    loop {
        value = match () {
            () if eat(rest, "+") => value.checked_add(product(rest, depth)?)?,
            () if eat(rest, "-") => value.checked_sub(product(rest, depth)?)?,
            () => return Some(value),
        };
    }
}

fn product(rest: &mut &str, depth: u8) -> Option<i128> {
    let mut value = power(rest, depth)?;
    loop {
        value = match () {
            () if eat(rest, "*") => value.checked_mul(power(rest, depth)?)?,
            () if eat(rest, "/") => {
                let by = power(rest, depth)?;
                value.checked_rem(by).filter(|left| *left == 0)?;
                value.checked_div(by)?
            }
            () if eat(rest, "%") => value.checked_rem(power(rest, depth)?)?,
            () => return Some(value),
        };
    }
}

/// `**` binds looser than a sign, as in the arithmetic, and groups right.
fn power(rest: &mut &str, depth: u8) -> Option<i128> {
    let value = operand(rest, depth)?;
    if !eat(rest, "**") {
        return Some(value);
    }
    let exponent = u32::try_from(power(rest, depth.checked_add(1)?)?).ok()?;
    value.checked_pow(exponent)
}

fn operand(rest: &mut &str, depth: u8) -> Option<i128> {
    let depth = depth.checked_add(1).filter(|depth| *depth < 100)?;
    if eat(rest, "-") {
        return operand(rest, depth)?.checked_neg();
    }
    if eat(rest, "+") {
        return operand(rest, depth);
    }
    if eat(rest, "(") {
        let value = sum(rest, depth)?;
        return eat(rest, ")").then_some(value);
    }
    let text = rest.trim_start();
    let end = text
        .find(|c: char| !(c.is_alphanumeric() || "_.#".contains(c)))
        .unwrap_or(text.len());
    let (number, after) = text.split_at(end);
    // A leading zero is another base.
    let decimal = number.bytes().all(|b| b.is_ascii_digit())
        && !(number.len() > 1 && number.starts_with('0'));
    *rest = after;
    decimal.then(|| number.parse().ok()).flatten()
}

/// `7 / 2` → `7.0 / 2.0`: whole numbers written as decimals, leaving
/// names (`x1`), bases (`0x1f`, `2#101`) and decimals alone.
fn decimals(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        let starts_number = c.is_ascii_digit()
            && !at.checked_sub(1).is_some_and(|before| {
                chars[before].is_alphanumeric() || "_.#".contains(chars[before])
            });
        if !starts_number {
            out.push(c);
            at += 1;
            continue;
        }
        let start = at;
        while at < chars.len() && (chars[at].is_alphanumeric() || "_.#".contains(chars[at])) {
            at += 1;
        }
        let number: String = chars[start..at].iter().collect();
        out.push_str(&number);
        if number.chars().all(|c| c.is_ascii_digit())
            && !(number.len() > 1 && number.starts_with('0'))
        {
            out.push_str(".0");
        }
    }
    out
}

/// Copies `text` through the clipboard plugin's `clipcopy`, when it is on.
pub fn copy(shell: &mut Shell, text: &str) -> bool {
    let args = ["clipcopy".to_owned(), text.to_owned()];
    crate::plugin_host::run_captured(shell, &args).is_some_and(|(status, _)| status == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_leading_equals_is_a_calculation() {
        assert_eq!(expression("= 2^10 / 3"), Some("2^10 / 3"));
        assert_eq!(expression("  =1+1"), Some("1+1"));
        assert_eq!(expression("=="), None);
        assert_eq!(expression("="), None);
        assert_eq!(expression("x=1"), None);
    }

    #[test]
    fn powers_and_decimals() {
        let shell = Shell::new(crate::shell::Vars::default(), std::env::temp_dir());
        assert_eq!(evaluate(&shell, "2^10").unwrap(), "1024");
        assert_eq!(evaluate(&shell, "2^10 / 4").unwrap(), "256");
        assert_eq!(evaluate(&shell, "7 / 2").unwrap(), "3.5");
        assert_eq!(evaluate(&shell, "2^10 / 3").unwrap(), "341.333333333333");
        assert_eq!(evaluate(&shell, "7 % 3 + (1 << 4)").unwrap(), "17");
        assert_eq!(evaluate(&shell, "0x10 + 1").unwrap(), "17");
        assert_eq!(evaluate(&shell, "0.1 + 0.2").unwrap(), "0.3");
        assert_eq!(evaluate(&shell, "3 × 4").unwrap(), "12");
        assert!(evaluate(&shell, "1 +").is_err());
        assert_eq!(preview("= 2^10").as_deref(), Some("1024"));
        assert_eq!(preview("= x * 2"), None);
        assert_eq!(preview("= 1 +"), None);
    }

    #[test]
    fn whole_numbers_stay_exact() {
        let eval = |text: &str| evaluate_plain(text).unwrap();
        assert_eq!(eval("9007199254740993"), "9007199254740993");
        assert_eq!(eval("2^63 + 1"), "9223372036854775809");
        assert_eq!(eval("(9007199254740993 - 1) / 2"), "4503599627370496");
        assert_eq!(eval("9007199254740993 % 10"), "3");
        assert_eq!(eval("-2^2"), "4");
        assert_eq!(eval("2^-1"), "0.5");
        assert_eq!(eval("7 / 2"), "3.5");
    }
}
