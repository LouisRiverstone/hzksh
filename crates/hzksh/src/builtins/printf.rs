//! `printf` and `let`.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const PRINTF_USAGE: &str = "PRINTF_USAGE";

/// A `%` conversion: flags, width, precision and the letter.
#[derive(Default)]
struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alternate: bool,
    zero: bool,
    width: Option<usize>,
    precision: Option<usize>,
}

/// Decodes the backslash escapes of a format (or of `%b` and `echo -e`).
/// Returns the text and whether `\c` asked to stop all output.
pub(super) fn escapes(text: &str, in_b: bool) -> (String, bool) {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(next) = chars.next() else {
            out.push('\\');
            break;
        };
        let simple = match next {
            'n' => Some('\n'),
            't' => Some('\t'),
            'r' => Some('\r'),
            'a' => Some('\x07'),
            'b' => Some('\x08'),
            'f' => Some('\x0c'),
            'v' => Some('\x0b'),
            'e' | 'E' => Some('\x1b'),
            '\\' => Some('\\'),
            // Only the format takes these; `%b` and `echo -e` keep them.
            '"' if !in_b => Some('"'),
            '\'' if !in_b => Some('\''),
            _ => None,
        };
        if let Some(simple) = simple {
            out.push(simple);
            continue;
        }
        let (radix, max) = match next {
            'x' => (16, 2),
            'u' => (16, 4),
            'U' => (16, 8),
            // `%b` takes `\0nnn`; the format itself takes `\nnn`.
            '0' if in_b => (8, 3),
            '0'..='7' if !in_b => (8, 2),
            // In the format `\c` is text.
            'c' if in_b => return (out, true),
            _ => (0, 0),
        };
        if radix == 0 {
            out.push('\\');
            out.push(next);
            continue;
        }
        let mut value = match (radix, next) {
            (8, digit) if !in_b => digit.to_digit(8).unwrap_or(0),
            _ => 0,
        };
        let mut digits = 0;
        while digits < max {
            let Some(digit) = chars.peek().and_then(|c| c.to_digit(radix)) else {
                break;
            };
            chars.next();
            value = value * radix + digit;
            digits += 1;
        }
        // `\xHH` and octal escapes are bytes; `\u` and `\U` are characters.
        let decoded = match (next == 'x' || radix == 8, u8::try_from(value)) {
            (true, Ok(byte)) => Some(crate::bytes::raw_char(byte)),
            _ => char::from_u32(value),
        };
        match decoded {
            Some(decoded) if radix == 8 || digits > 0 => out.push(decoded),
            _ => {
                out.push('\\');
                out.push(next);
            }
        }
    }
    (out, false)
}

/// An integer argument as C's `strtoimax` reads it: blanks, a sign, then
/// decimal, `0x` hex or `0` octal digits.
struct Number {
    negative: bool,
    /// Without the sign. Past `u64::MAX` it stays just above it.
    magnitude: u128,
}

/// The number at the start of `arg`, or the code of the character for `'c`.
/// An argument that is not a whole number is an error, but still gives the
/// digits it starts with, as in bash.
fn number(arg: &str, errors: &mut Vec<String>) -> Number {
    let mut number = Number {
        negative: false,
        magnitude: 0,
    };
    let text = arg.trim_start();
    if let Some(quoted) = text.strip_prefix(['\'', '"']) {
        number.magnitude = quoted
            .chars()
            .next()
            .map_or(0, |c| u128::from(u32::from(c)));
        return number;
    }
    // A missing argument is 0.
    if arg.is_empty() {
        return number;
    }
    number.negative = text.starts_with('-');
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let hex = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"));
    let (radix, digits) = match hex {
        Some(hex) => (16, hex),
        None if digits.starts_with('0') => (8, digits),
        None => (10, digits),
    };
    let length = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    let past = u128::from(u64::MAX) + 1;
    number.magnitude = digits[..length]
        .chars()
        .filter_map(|c| c.to_digit(radix))
        .fold(0, |value, digit| {
            past.min(value * u128::from(radix) + u128::from(digit))
        });
    if length == 0 || length < digits.len() {
        let kind = match arg.as_bytes() {
            [b'0', b'x', ..] => "hex ",
            [b'0', second, ..] if second.is_ascii_digit() => "octal ",
            _ => "",
        };
        errors.push(format!("printf: {arg}: invalid {kind}number"));
    }
    number
}

fn out_of_range(arg: &str, errors: &mut Vec<String>) {
    // One warning for an argument: what is not a number comes first.
    let said = format!("printf: {arg}: invalid ");
    if !errors.last().is_some_and(|last| last.starts_with(&said)) {
        errors.push(format!("printf: {arg}: Numerical result out of range"));
    }
}

/// For `%d`, `%i` and `%(...)T`: held at the limits of `i64`.
fn integer(arg: &str, errors: &mut Vec<String>) -> i64 {
    let number = number(arg, errors);
    let magnitude = i128::try_from(number.magnitude).unwrap_or(i128::MAX);
    let value = if number.negative {
        -magnitude
    } else {
        magnitude
    };
    i64::try_from(value).unwrap_or_else(|_| {
        out_of_range(arg, errors);
        if number.negative { i64::MIN } else { i64::MAX }
    })
}

/// For `%u`, `%o`, `%x` and `%X`: up to `u64::MAX`, a negative one wrapped
/// around.
fn unsigned(arg: &str, errors: &mut Vec<String>) -> u64 {
    let number = number(arg, errors);
    let Ok(value) = u64::try_from(number.magnitude) else {
        out_of_range(arg, errors);
        return u64::MAX;
    };
    if number.negative {
        value.wrapping_neg()
    } else {
        value
    }
}

fn float(arg: &str, errors: &mut Vec<String>) -> f64 {
    let text = arg.trim();
    if text.is_empty() {
        return 0.0;
    }
    if let Some(quoted) = text.strip_prefix(['\'', '"']) {
        return quoted.chars().next().map_or(0.0, |c| f64::from(c as u32));
    }
    text.parse().unwrap_or_else(|_| {
        errors.push(format!("printf: {arg}: invalid number"));
        0.0
    })
}

/// `1.5e2` as `1.500000e+02`: sign and at least two exponent digits.
fn exponent(value: f64, precision: usize, upper: bool) -> String {
    let text = format!("{value:.0$e}", precision.min(EXACT_DIGITS));
    let (mantissa, power) = text.split_once('e').unwrap_or((&text, "0"));
    let zeros = match value.is_finite() {
        true => "0".repeat(precision.saturating_sub(EXACT_DIGITS)),
        false => String::new(),
    };
    let power: i32 = power.parse().unwrap_or(0);
    let sign = if power < 0 { '-' } else { '+' };
    let letter = if upper { 'E' } else { 'e' };
    format!("{mantissa}{zeros}{letter}{sign}{:02}", power.abs())
}

/// `%g`: the shorter of `%e` and `%f`, without trailing zeros.
fn general(value: f64, precision: usize, alternate: bool, upper: bool) -> String {
    let precision = precision.max(1);
    if value == 0.0 {
        return "0".to_owned();
    }
    let power = value.abs().log10().floor() as i32;
    let text = if power < -4 || i64::from(power) >= precision as i64 {
        exponent(value, precision - 1, upper)
    } else {
        let decimals = (precision as i64 - 1 - i64::from(power)).max(0) as usize;
        fixed(value, decimals)
    };
    if alternate {
        return text;
    }
    let (number, suffix) = match text.find(['e', 'E']) {
        Some(at) => text.split_at(at),
        None => (text.as_str(), ""),
    };
    let number = match number.contains('.') {
        true => number.trim_end_matches('0').trim_end_matches('.'),
        false => number,
    };
    format!("{number}{suffix}")
}

/// Pads `body` (a sign or `0x` prefix first) to the spec's width.
fn pad(spec: &Spec, prefix: &str, body: &str, numeric: bool) -> String {
    let length = prefix.chars().count() + body.chars().count();
    let fill = spec.width.unwrap_or(0).saturating_sub(length);
    if spec.left {
        return format!("{prefix}{body}{}", " ".repeat(fill));
    }
    if spec.zero && numeric {
        return format!("{prefix}{}{body}", "0".repeat(fill));
    }
    format!("{}{prefix}{body}", " ".repeat(fill))
}

fn sign(spec: &Spec, negative: bool) -> &'static str {
    match (negative, spec.plus, spec.space) {
        (true, _, _) => "-",
        (false, true, _) => "+",
        (false, false, true) => " ",
        _ => "",
    }
}

/// Formats one conversion. `None` when `letter` is not a conversion.
fn convert(
    spec: &Spec,
    letter: char,
    arg: &str,
    errors: &mut Vec<String>,
) -> Option<(String, bool)> {
    let text = match letter {
        's' => {
            let shown: String = match spec.precision {
                Some(limit) => arg.chars().take(limit).collect(),
                None => arg.to_owned(),
            };
            pad(spec, "", &shown, false)
        }
        'b' => {
            let (decoded, stop) = escapes(arg, true);
            return Some((pad(spec, "", &decoded, false), stop));
        }
        'q' => pad(spec, "", &backslash_quote(arg), false),
        'c' => pad(
            spec,
            "",
            &arg.chars().next().map(String::from).unwrap_or_default(),
            false,
        ),
        'd' | 'i' => {
            let value = integer(arg, errors);
            let mut digits = value.unsigned_abs().to_string();
            if let Some(precision) = spec.precision {
                digits = zero_extend(&digits, precision);
            }
            let zero_ok = spec.precision.is_none();
            let spec_zero = Spec {
                zero: spec.zero && zero_ok,
                ..Spec { ..*spec }
            };
            pad(&spec_zero, sign(spec, value < 0), &digits, true)
        }
        'u' | 'o' | 'x' | 'X' => {
            let value = unsigned(arg, errors);
            let mut digits = match letter {
                'o' => format!("{value:o}"),
                'x' => format!("{value:x}"),
                'X' => format!("{value:X}"),
                _ => value.to_string(),
            };
            if let Some(precision) = spec.precision {
                digits = zero_extend(&digits, precision);
            }
            let prefix = match (spec.alternate && value != 0, letter) {
                (true, 'x') => "0x",
                (true, 'X') => "0X",
                (true, 'o') if !digits.starts_with('0') => "0",
                _ => "",
            };
            pad(spec, prefix, &digits, true)
        }
        'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
            let value = float(arg, errors);
            let precision = spec.precision.unwrap_or(6);
            let magnitude = value.abs();
            let body = match letter {
                'f' | 'F' => fixed(magnitude, precision),
                'e' | 'E' => exponent(magnitude, precision, letter == 'E'),
                _ => general(magnitude, precision, spec.alternate, letter == 'G'),
            };
            pad(
                spec,
                sign(spec, value.is_sign_negative() && value != 0.0),
                &body,
                true,
            )
        }
        _ => return None,
    };
    Some((text, false))
}

/// Reads a number (or `*`, taken from the arguments) at `chars[*index]`.
/// A negative `*` stays negative. A literal past `i32::MAX` is an error, as
/// C's `printf` has it; such an argument is only warned about and ignored.
fn number_at(
    chars: &[char],
    index: &mut usize,
    args: &[String],
    next: &mut usize,
    errors: &mut Vec<String>,
) -> Result<Option<i64>, ShellError> {
    if chars.get(*index) == Some(&'*') {
        *index += 1;
        let given = args.get(*next);
        *next += 1;
        let Some(arg) = given else {
            return Ok(Some(0));
        };
        if arg.is_empty() {
            errors.push("printf: : invalid number".to_owned());
        }
        let number = number(arg, errors);
        let Ok(value) = i32::try_from(number.magnitude) else {
            out_of_range(arg, errors);
            return Ok(None);
        };
        let value = i64::from(value);
        return Ok(Some(if number.negative { -value } else { value }));
    }
    let start = *index;
    while chars.get(*index).is_some_and(char::is_ascii_digit) {
        *index += 1;
    }
    let digits: String = chars[start..*index].iter().collect();
    if digits.is_empty() {
        return Ok(None);
    }
    let too_large = |_| ShellError::new(PRINTF_USAGE, "printf: Numerical result out of range");
    let value = digits.parse::<i32>().map_err(too_large)?;
    Ok(Some(i64::from(value)))
}

/// Digits past which every `f64` is zeros; Rust's `format!` also refuses a
/// precision above `u16::MAX`, so the rest is appended by hand.
const EXACT_DIGITS: usize = 1100;

/// `value` with `precision` decimals.
fn fixed(value: f64, precision: usize) -> String {
    let mut text = format!("{value:.0$}", precision.min(EXACT_DIGITS));
    if value.is_finite() {
        text.push_str(&"0".repeat(precision.saturating_sub(EXACT_DIGITS)));
    }
    text
}

/// `digits` with zeros in front up to `precision`.
fn zero_extend(digits: &str, precision: usize) -> String {
    "0".repeat(precision.saturating_sub(digits.len())) + digits
}

/// The zone named by `$TZ`, the system's when unset or unknown.
pub(crate) fn zone(tz: Option<&str>) -> jiff::tz::TimeZone {
    tz.filter(|name| !name.is_empty())
        .and_then(|name| {
            jiff::tz::TimeZone::get(name.trim_start_matches(':'))
                .or_else(|_| jiff::tz::TimeZone::posix(name))
                .ok()
        })
        .unwrap_or_else(jiff::tz::TimeZone::system)
}

/// `strftime` of `seconds` since 1970, in the zone named by `$TZ` (the
/// system's when unset or unknown).
fn local_time(format: &str, seconds: i64, tz: Option<&str>) -> String {
    let zone = zone(tz);
    let Ok(stamp) = jiff::Timestamp::from_second(seconds) else {
        return String::new();
    };
    jiff::fmt::strtime::format(format, &stamp.to_zoned(zone)).unwrap_or_default()
}

/// Seconds since 1970: now, and when the shell started.
#[derive(Clone, Copy)]
struct Clock<'a> {
    now: i64,
    started: i64,
    tz: Option<&'a str>,
}

/// The `%(format)T` directive: `arg` is seconds since 1970, `-1` (or empty)
/// now and `-2` when the shell started.
fn time_directive(
    spec: &Spec,
    format: &str,
    arg: &str,
    clock: Clock<'_>,
    errors: &mut Vec<String>,
) -> String {
    let seconds = match arg.trim() {
        "" | "-1" => clock.now,
        "-2" => clock.started,
        other => integer(other, errors),
    };
    let text = local_time(format, seconds, clock.tz);
    let shown: String = match spec.precision {
        Some(limit) => text.chars().take(limit).collect(),
        None => text,
    };
    pad(spec, "", &shown, false)
}

/// One pass over the format. Returns whether output must stop (`\c`).
fn render(
    format: &[char],
    args: &[String],
    next: &mut usize,
    out: &mut String,
    errors: &mut Vec<String>,
    clock: Clock<'_>,
) -> Result<bool, ShellError> {
    let mut index = 0;
    let mut literal = String::new();
    while let Some(&c) = format.get(index) {
        index += 1;
        if c != '%' {
            literal.push(c);
            continue;
        }
        if format.get(index) == Some(&'%') {
            index += 1;
            literal.push('%');
            continue;
        }
        out.push_str(&escapes(&std::mem::take(&mut literal), false).0);
        let mut spec = Spec::default();
        while let Some(&flag) = format.get(index) {
            match flag {
                '-' => spec.left = true,
                '+' => spec.plus = true,
                ' ' => spec.space = true,
                '#' => spec.alternate = true,
                '0' => spec.zero = true,
                _ => break,
            }
            index += 1;
        }
        if let Some(width) = number_at(format, &mut index, args, next, errors)? {
            spec.left |= width < 0;
            spec.width = Some(width.unsigned_abs() as usize);
        }
        if format.get(index) == Some(&'.') {
            index += 1;
            // A bare `.` is 0; a negative or ignored `*` is no precision.
            let star = format.get(index) == Some(&'*');
            let precision = number_at(format, &mut index, args, next, errors)?;
            let bare = (!star).then_some(0);
            spec.precision = precision.or(bare).and_then(|n| usize::try_from(n).ok());
        }
        if format.get(index) == Some(&'(') {
            let Some(close) = format[index..].iter().position(|c| *c == ')') else {
                return Err(ShellError::new(PRINTF_USAGE, "printf: %(: missing )"));
            };
            let time_format: String = format[index + 1..index + close].iter().collect();
            index += close + 1;
            if format.get(index) != Some(&'T') {
                return Err(ShellError::new(PRINTF_USAGE, "printf: %(...): missing T"));
            }
            index += 1;
            let arg = args.get(*next).map_or("", String::as_str);
            *next += 1;
            out.push_str(&time_directive(&spec, &time_format, arg, clock, errors));
            continue;
        }
        let Some(&letter) = format.get(index) else {
            return Err(ShellError::new(
                PRINTF_USAGE,
                "printf: missing format character",
            ));
        };
        index += 1;
        let given = args.get(*next);
        *next += 1;
        // An empty number is warned about; a missing one is just 0.
        if "diouxXeEfFgGaA".contains(letter) && given.is_some_and(String::is_empty) {
            errors.push("printf: : invalid number".to_owned());
        }
        let arg = given.map_or("", String::as_str);
        let Some((text, stop)) = convert(&spec, letter, arg, errors) else {
            let message = format!("printf: %{letter}: invalid directive");
            return Err(ShellError::new(PRINTF_USAGE, message));
        };
        out.push_str(&text);
        if stop {
            return Ok(true);
        }
    }
    out.push_str(&escapes(&literal, false).0);
    Ok(false)
}

/// `printf [-v name] format [args...]`. The format repeats while arguments
/// are left; missing ones are empty (or 0). `-v` stores the text in `name`.
pub fn printf(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut rest = &args[1..];
    let mut target = None;
    if rest.first().is_some_and(|arg| arg == "-v") {
        let Some(name) = rest.get(1) else {
            return Err(ShellError::new(
                PRINTF_USAGE,
                "printf: -v: needs a variable name",
            ));
        };
        target = Some(name.clone());
        rest = &rest[2..];
    }
    if rest.first().is_some_and(|arg| arg == "--") {
        rest = &rest[1..];
    }
    let Some(format) = rest.first() else {
        return Err(ShellError::new(
            PRINTF_USAGE,
            "usage: printf [-v name] format [arguments]",
        ));
    };
    let format: Vec<char> = format.chars().collect();
    let values = &rest[1..];
    let mut out = String::new();
    let mut errors = Vec::new();
    let mut next = 0;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    let tz = shell.var("TZ");
    let clock = Clock {
        now,
        started: now - shell.started.elapsed().as_secs() as i64,
        tz: tz.as_deref(),
    };
    loop {
        let before = next;
        if render(&format, values, &mut next, &mut out, &mut errors, clock)? {
            break;
        }
        // Repeats only while it uses arguments and some are left.
        if next == before || next >= values.len() {
            break;
        }
    }
    for error in &errors {
        let line = crate::error::line(error, false);
        io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
    }
    match target {
        // A variable cannot hold a NUL (a program would refuse it in its
        // arguments or environment): the value ends there.
        Some(name) => crate::exec::assign(shell, &name, out.split('\0').next().unwrap_or(""))?,
        None => io.stdout.write_all(out.as_bytes()).map_err(io_error)?,
    }
    Ok(i32::from(!errors.is_empty()))
}

/// `let expr...`: evaluates each argument as arithmetic. The status is 0
/// when the last value is not 0.
pub fn let_(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    if args.len() < 2 {
        return Err(ShellError::new(PRINTF_USAGE, "let: expression expected"));
    }
    let mut last = 0;
    for expr in &args[1..] {
        last = crate::exec::arithmetic(shell, expr)?;
    }
    Ok(i32::from(last == 0))
}

/// `%q` as bash writes it, so script output compares: `a\ b\$c`, `''`,
/// and `$'...'` when a control character or a raw byte is inside.
fn backslash_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_owned();
    }
    let raw = |c: char| crate::bytes::raw_byte(c);
    if value.chars().any(|c| raw(c).is_some() || c.is_control()) {
        let mut out = String::from("$'");
        for c in value.chars() {
            match (raw(c), c) {
                (Some(byte), _) => out.push_str(&format!("\\{byte:03o}")),
                (None, '\u{7}') => out.push_str("\\a"),
                (None, '\u{8}') => out.push_str("\\b"),
                (None, '\u{1b}') => out.push_str("\\E"),
                (None, '\u{c}') => out.push_str("\\f"),
                (None, '\n') => out.push_str("\\n"),
                (None, '\r') => out.push_str("\\r"),
                (None, '\t') => out.push_str("\\t"),
                (None, '\u{b}') => out.push_str("\\v"),
                (None, '\\' | '\'') => {
                    out.push('\\');
                    out.push(c);
                }
                (None, c) if c.is_control() => {
                    let mut buffer = [0u8; 4];
                    for byte in c.encode_utf8(&mut buffer).bytes() {
                        out.push_str(&format!("\\{byte:03o}"));
                    }
                }
                (None, c) => out.push(c),
            }
        }
        out.push('\'');
        return out;
    }
    let mut out = String::with_capacity(value.len() + 4);
    let mut previous = None;
    for c in value.chars() {
        let escape = match c {
            ' ' | '\'' | '"' | '\\' | '|' | '&' | ';' | '(' | ')' | '<' | '>' | '!' | '{' | '}'
            | '*' | '[' | '?' | ']' | '^' | '$' | '`' | ',' => true,
            '~' => matches!(previous, None | Some('=' | ':')),
            '#' => previous.is_none(),
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(c);
        previous = Some(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(format: &str, args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let format: Vec<char> = format.chars().collect();
        let (mut out, mut errors, mut next) = (String::new(), Vec::new(), 0);
        loop {
            let before = next;
            let clock = Clock {
                now: 0,
                started: 0,
                tz: Some("UTC"),
            };
            if render(&format, &args, &mut next, &mut out, &mut errors, clock).unwrap() {
                break;
            }
            if next == before || next >= args.len() {
                break;
            }
        }
        out
    }

    #[test]
    fn strings_and_integers() {
        assert_eq!(run("%s-%s\\n", &["a", "b", "c"]), "a-b\nc-\n");
        assert_eq!(
            run("[%5s][%-5s][%.2s]", &["ab", "cd", "xyz"]),
            "[   ab][cd   ][xy]"
        );
        assert_eq!(
            run("%03d %+d % d %d", &["7", "5", "5", "-3"]),
            "007 +5  5 -3"
        );
        assert_eq!(
            run("%x %X %#x %o %#o", &["255", "255", "255", "8", "8"]),
            "ff FF 0xff 10 010"
        );
        assert_eq!(run("%d %d %d", &["0x10", "010", "'A"]), "16 8 65");
        assert_eq!(run("%5.3d|%-4d|", &["7", "1"]), "  007|1   |");
        assert_eq!(run("%*d|%.*s", &["4", "1", "2", "abc"]), "   1|ab");
        assert_eq!(run("100%%\\n", &[]), "100%\n");
        assert_eq!(run("%c%c", &["hello", "w"]), "hw");
    }

    /// The text and the warnings for one argument.
    fn one(format: &str, arg: &str) -> (String, Vec<String>) {
        let args = [arg.to_owned()];
        let format: Vec<char> = format.chars().collect();
        let (mut out, mut errors, mut next) = (String::new(), Vec::new(), 0);
        let clock = Clock {
            now: 0,
            started: 0,
            tz: Some("UTC"),
        };
        render(&format, &args, &mut next, &mut out, &mut errors, clock).unwrap();
        (out, errors)
    }

    #[test]
    fn integers_at_and_past_the_limits() {
        for (format, arg, shown) in [
            ("%d", "-0x8000000000000000", "-9223372036854775808"),
            ("%d", "0x7fffffffffffffff", "9223372036854775807"),
            ("%u", "18446744073709551615", "18446744073709551615"),
            ("%u", "-18446744073709551615", "1"),
            ("%u", "-1", "18446744073709551615"),
            ("%x", "-1", "ffffffffffffffff"),
            ("%d", " -0x10", "-16"),
            ("%d", "-5", "-5"),
            ("%d", "077", "63"),
            ("%d", "'a", "97"),
        ] {
            assert_eq!(one(format, arg), (shown.to_owned(), vec![]), "{arg}");
        }
        for (format, arg, shown) in [
            ("%d", "99999999999999999999", "9223372036854775807"),
            ("%d", "-99999999999999999999", "-9223372036854775808"),
            ("%d", "9223372036854775808", "9223372036854775807"),
            ("%u", "18446744073709551616", "18446744073709551615"),
            ("%u", "-18446744073709551616", "18446744073709551615"),
            ("%x", "99999999999999999999", "ffffffffffffffff"),
            ("%o", "-99999999999999999999", "1777777777777777777777"),
            (
                "%u",
                "999999999999999999999999999999999999999999",
                "18446744073709551615",
            ),
            ("%5.3d|", "99999999999999999999", "9223372036854775807|"),
            ("%(%Y)T", "99999999999999999999", ""),
        ] {
            let message = format!("printf: {arg}: Numerical result out of range");
            let (out, errors) = one(format, arg);
            assert_eq!(errors, [message], "{arg}");
            // A time that far has no date here.
            if !shown.is_empty() {
                assert_eq!(out, shown, "{arg}");
            }
        }
    }

    #[test]
    fn integers_followed_by_something_else() {
        for (format, arg, shown, kind) in [
            ("%d", "12abc", "12", ""),
            ("%x", "12abc", "c", ""),
            ("%d", "1.5", "1", ""),
            ("%d", "7 ", "7", ""),
            ("%d", "  ", "0", ""),
            ("%d", "-", "0", ""),
            ("%d", "+-5", "0", ""),
            ("%d", "abc", "0", ""),
            ("%d", "-08", "0", ""),
            ("%d", "-0x", "0", ""),
            ("%u", "08", "0", "octal "),
            ("%d", "012a", "10", "octal "),
            ("%d", "0x", "0", "hex "),
            ("%d", "0x12g", "18", "hex "),
            ("%d", "99999999999999999999g", "9223372036854775807", ""),
        ] {
            let message = format!("printf: {arg}: invalid {kind}number");
            assert_eq!(one(format, arg), (shown.to_owned(), vec![message]), "{arg}");
        }
    }

    #[test]
    fn floats() {
        assert_eq!(run("%.2f", &["3.14159"]), "3.14");
        assert_eq!(run("%8.3f|", &["-2.5"]), "  -2.500|");
        assert_eq!(run("%e", &["1500"]), "1.500000e+03");
        assert_eq!(run("%.1E", &["0.00012"]), "1.2E-04");
        assert_eq!(
            run("%g %g %g", &["100000", "1000000", "0.0001"]),
            "100000 1e+06 0.0001"
        );
        assert_eq!(run("%g", &["3.50"]), "3.5");
    }

    #[test]
    fn escapes_and_b() {
        assert_eq!(run("a\\tb\\x41\\101\\u00e9", &[]), "a\tbAAé");
        assert_eq!(run("%b|", &["x\\ny\\0101"]), "x\nyA|");
        assert_eq!(run("%b%s", &["stop\\chere", "never"]), "stop");
        assert_eq!(run("%q", &["a b"]), "a\\ b");
    }

    #[test]
    fn star_width_and_precision() {
        assert_eq!(run("[%*d]", &["-5", "3"]), "[3    ]");
        assert_eq!(run("[%-*d]", &["-3", "7"]), "[7  ]");
        assert_eq!(run("[%.*s]", &["-1", "abc"]), "[abc]");
        let warned = |format: &str, args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            let format: Vec<char> = format.chars().collect();
            let (mut out, mut errors, mut next) = (String::new(), Vec::new(), 0);
            let clock = Clock {
                now: 0,
                started: 0,
                tz: Some("UTC"),
            };
            render(&format, &args, &mut next, &mut out, &mut errors, clock).unwrap();
            (out, errors)
        };
        assert_eq!(
            warned("[%*s]", &["abc", "x"]),
            ("[x]".into(), vec!["printf: abc: invalid number".into()])
        );
        assert_eq!(
            warned("[%*d]", &["3000000000", "5"]),
            (
                "[5]".into(),
                vec!["printf: 3000000000: Numerical result out of range".into()]
            )
        );
    }

    #[test]
    fn empty_numbers_are_warned_about() {
        let message = "printf: : invalid number".to_owned();
        for format in ["%d", "%i", "%u", "%o", "%x", "%X"] {
            assert_eq!(one(format, ""), ("0".into(), vec![message.clone()]));
        }
        assert_eq!(one("%f", ""), ("0.000000".into(), vec![message]));
        for format in ["%s", "%c", "%b"] {
            assert_eq!(one(format, ""), (String::new(), vec![]));
        }
        assert_eq!(run("[%d]", &[]), "[0]");
    }

    #[test]
    fn backslash_c_is_text_in_the_format() {
        assert_eq!(run("a\\cb|", &[]), "a\\cb|");
        assert_eq!(run("a\\c%s", &["x"]), "a\\cx");
        assert_eq!(run("%b|", &["a\\cb"]), "a");
    }
}
