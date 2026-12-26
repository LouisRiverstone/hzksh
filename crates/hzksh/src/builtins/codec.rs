//! `codec`, `jwt` and `ts`: encoding and decoding text without another
//! program.
//!
//! - `codec b64|b64url|hex|url [TEXT]` encodes, `codec -d FORMAT [TEXT]`
//!   decodes; with no text, standard input.
//! - `jwt TOKEN` shows a token's header and payload, its times in the
//!   local zone and how far they are from now. The signature is never
//!   checked, and every output says so.
//! - `ts [EPOCH|now|DATE]` converts between seconds (or milliseconds) since
//!   1970 and dates, local and UTC.

use std::io::{Read, Write};

use hzksh_api::ui::{Colors, Role};
use serde_json::Value;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const CODEC_USAGE: &str = "usage: codec [-d] b64|b64url|hex|url [TEXT...]";
const JWT_USAGE: &str = "usage: jwt [TOKEN]";
const TS_USAGE: &str = "usage: ts [SECONDS|MILLISECONDS|now|'YYYY-MM-DD [HH:MM[:SS]]']";

fn usage(text: &'static str) -> ShellError {
    ShellError::new("BUILTIN_USAGE", text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Base64,
    Base64Url,
    Hex,
    Url,
}

impl Format {
    fn named(name: &str) -> Option<Format> {
        match name {
            "b64" | "base64" => Some(Format::Base64),
            "b64url" | "base64url" => Some(Format::Base64Url),
            "hex" => Some(Format::Hex),
            "url" => Some(Format::Url),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Format::Base64 | Format::Base64Url => "base64",
            Format::Hex => "hex",
            Format::Url => "url",
        }
    }
}

pub fn encode(format: Format, bytes: &[u8]) -> String {
    match format {
        Format::Base64 => hzksh_plugin_encode64::encode(bytes),
        Format::Base64Url => hzksh_plugin_encode64::encode(bytes)
            .trim_end_matches('=')
            .replace('+', "-")
            .replace('/', "_"),
        Format::Hex => bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        Format::Url => bytes
            .iter()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    char::from(*byte).to_string()
                }
                _ => format!("%{byte:02X}"),
            })
            .collect(),
    }
}

/// `None` when `text` is not of that format. Both base64 alphabets are
/// read either way, padded or not.
pub fn decode(format: Format, text: &[u8]) -> Option<Vec<u8>> {
    match format {
        Format::Base64 | Format::Base64Url => {
            hzksh_plugin_encode64::decode(std::str::from_utf8(text).ok()?)
        }
        Format::Hex => {
            let digits: Vec<u8> = text
                .iter()
                .copied()
                .filter(|byte| !byte.is_ascii_whitespace())
                .collect();
            let digits = digits
                .strip_prefix(b"0x")
                .or_else(|| digits.strip_prefix(b"0X"))
                .unwrap_or(&digits);
            if digits.len() % 2 == 1 {
                return None;
            }
            digits
                .chunks(2)
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
                .collect()
        }
        Format::Url => Some(percent_decode(text)),
    }
}

/// `%XX` back to bytes and `+` to a space; a `%` without two hex digits stays.
fn percent_decode(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .filter(|pair| pair.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                at += 1;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

/// The words joined by spaces, or standard input when there are none: text
/// loses its last newline, binary input stays whole.
fn input(words: &[String], io: &mut StdIo) -> Result<Vec<u8>, ShellError> {
    if !words.is_empty() {
        return Ok(words.join(" ").into_bytes());
    }
    let mut bytes = Vec::new();
    io.stdin.read_to_end(&mut bytes).map_err(io_error)?;
    if bytes.ends_with(b"\n") && std::str::from_utf8(&bytes).is_ok() {
        bytes.pop();
        if bytes.ends_with(b"\r") {
            bytes.pop();
        }
    }
    Ok(bytes)
}

pub fn codec(_: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut decoding = false;
    let mut format = None;
    let mut words = Vec::new();
    for word in &args[1..] {
        match (word.as_str(), format) {
            ("-d" | "--decode", _) if words.is_empty() => decoding = true,
            (name, None) => format = Some(Format::named(name).ok_or_else(|| usage(CODEC_USAGE))?),
            _ => words.push(word.clone()),
        }
    }
    let format = format.ok_or_else(|| usage(CODEC_USAGE))?;
    let bytes = input(&words, io)?;
    if !decoding {
        return writeln!(io.stdout, "{}", encode(format, &bytes))
            .map(|()| 0)
            .map_err(io_error);
    }
    let Some(plain) = decode(format, &bytes) else {
        let why = tr(&format!("codec: not {}", format.name())).into_owned();
        writeln!(io.stderr, "{why}").map_err(io_error)?;
        return Ok(1);
    };
    io.stdout.write_all(&plain).map_err(io_error)?;
    io.stdout.flush().map_err(io_error)?;
    Ok(0)
}

/// `45 s`, `12 min`, `3 h`, `5 d`, `4 mo`, `2 y`.
pub fn span(seconds: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    match seconds {
        s if s < MINUTE => format!("{s} s"),
        s if s < HOUR => format!("{} min", s / MINUTE),
        s if s < 2 * DAY => format!("{} h", s / HOUR),
        s if s < 60 * DAY => format!("{} d", s / DAY),
        s if s < 730 * DAY => format!("{} mo", s / (30 * DAY)),
        s => format!("{} y", s / (365 * DAY)),
    }
}

/// `3 h ago` or `in 3 h`, from `now`.
pub fn relative(when: i64, now: i64) -> String {
    let distance = span(when.abs_diff(now));
    match () {
        () if when == now => tr("now").into_owned(),
        () if when < now => tr(&format!("{distance} ago")).into_owned(),
        () => tr(&format!("in {distance}")).into_owned(),
    }
}

fn zone(shell: &Shell) -> jiff::tz::TimeZone {
    shell
        .var("TZ")
        .filter(|name| !name.is_empty())
        .and_then(|name| {
            jiff::tz::TimeZone::get(name.trim_start_matches(':'))
                .or_else(|_| jiff::tz::TimeZone::posix(&name))
                .ok()
        })
        .unwrap_or_else(jiff::tz::TimeZone::system)
}

/// `2026-12-26 10:00:00 -03`, in `zone`.
fn local(seconds: i64, zone: &jiff::tz::TimeZone) -> Option<String> {
    let stamp = jiff::Timestamp::from_second(seconds).ok()?;
    Some(
        stamp
            .to_zoned(zone.clone())
            .strftime("%Y-%m-%d %H:%M:%S %Z")
            .to_string(),
    )
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// A JSON object in base64url, as JWT parts are.
fn part(text: &str) -> Option<Value> {
    let bytes = hzksh_plugin_encode64::decode(text)?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(Value::is_object)
}

/// The token's header and payload; `None` when it is not a JWT.
pub fn token(text: &str) -> Option<(Value, Value)> {
    let text = text.trim();
    let text = text
        .strip_prefix("Bearer ")
        .or_else(|| text.strip_prefix("bearer "))
        .unwrap_or(text)
        .trim();
    let parts: Vec<&str> = text.split('.').collect();
    let [header, payload, _signature] = parts.as_slice() else {
        return None;
    };
    Some((part(header)?, part(payload)?))
}

/// One line for each of `exp`, `iat` and `nbf` the payload has.
pub fn times(payload: &Value, zone: &jiff::tz::TimeZone, now: i64) -> Vec<(String, String)> {
    ["exp", "iat", "nbf"]
        .iter()
        .filter_map(|claim| {
            let seconds = payload.get(*claim)?.as_f64()?;
            // Whole seconds; a float past i64 is not a date.
            let seconds =
                (seconds.is_finite() && seconds.abs() < 1e15).then_some(seconds as i64)?;
            let date = local(seconds, zone)?;
            let distance = span(seconds.abs_diff(now));
            let note = match (*claim, seconds <= now) {
                ("exp", true) => tr(&format!("expired {distance} ago")).into_owned(),
                ("exp", false) => tr(&format!("expires in {distance}")).into_owned(),
                ("nbf", false) => tr(&format!("not valid for another {distance}")).into_owned(),
                _ => relative(seconds, now),
            };
            Some(((*claim).to_owned(), format!("{date}  ({note})")))
        })
        .collect()
}

pub fn jwt(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    // `jwt decode TOKEN`, as other tools spell it, reads the same.
    let words: Vec<String> = match args.get(1).map(String::as_str) {
        Some("decode") => args[2..].to_vec(),
        _ => args[1..].to_vec(),
    };
    if words.len() > 1 || words.first().is_some_and(|word| word.starts_with('-')) {
        return Err(usage(JWT_USAGE));
    }
    let text = String::from_utf8_lossy(&input(&words, io)?).into_owned();
    let Some((header, payload)) = token(&text) else {
        let why = tr("jwt: not a JSON Web Token (three base64url parts joined by dots)");
        writeln!(io.stderr, "{why}").map_err(io_error)?;
        return Ok(1);
    };
    let colors = Colors::new(&*shell, io.tty() && crate::error::no_color_unset());
    let mut out = String::new();
    for (title, value) in [("header", &header), ("payload", &payload)] {
        let body = hzksh_plugin_jsontools::pretty(&value.to_string(), &colors).unwrap_or_default();
        out.push_str(&colors.strong(None, &tr(title)));
        out.push('\n');
        out.push_str(&body);
    }
    let now = now();
    let expired = payload
        .get("exp")
        .and_then(Value::as_f64)
        .is_some_and(|exp| exp <= now as f64);
    let lines = times(&payload, &zone(shell), now);
    if !lines.is_empty() {
        out.push('\n');
    }
    for (claim, line) in lines {
        let role = match claim == "exp" && expired {
            true => Role::Error,
            false => Role::Muted,
        };
        out.push_str(&format!(
            "{}  {}\n",
            colors.paint(Role::Option, &claim),
            colors.paint(role, &line)
        ));
    }
    out.push('\n');
    out.push_str(&colors.paint(
        Role::Muted,
        &tr("the signature was not verified: anyone can write a token that reads like this"),
    ));
    out.push('\n');
    io.stdout.write_all(out.as_bytes()).map_err(io_error)?;
    Ok(0)
}

/// Seconds since 1970 that `text` names: a number of seconds, or of
/// milliseconds when it has 12 digits or more; `now`; a date with an
/// offset (`2026-12-26T10:00:00Z`) or a local one (`2026-12-26 10:00`,
/// `2026-12-26`) read in `zone`; or a time of today (`10:00`).
pub fn instant(text: &str, zone: &jiff::tz::TimeZone, now: i64) -> Option<i64> {
    let text = text.trim();
    if text == "now" {
        return Some(now);
    }
    let digits = text.strip_prefix('-').unwrap_or(text);
    if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        let number: i64 = text.parse().ok()?;
        return match digits.len() >= 12 {
            true => Some(number.div_euclid(1000)),
            false => Some(number),
        };
    }
    if let Ok(stamp) = text.parse::<jiff::Timestamp>() {
        return Some(stamp.as_second());
    }
    let civil = text
        .parse::<jiff::civil::DateTime>()
        .ok()
        .or_else(|| {
            text.parse::<jiff::civil::Date>()
                .ok()
                .map(|date| date.to_datetime(jiff::civil::Time::midnight()))
        })
        .or_else(|| {
            let time = text.parse::<jiff::civil::Time>().ok()?;
            let today = jiff::Timestamp::from_second(now)
                .ok()?
                .to_zoned(zone.clone())
                .date();
            Some(today.to_datetime(time))
        })?;
    Some(civil.to_zoned(zone.clone()).ok()?.timestamp().as_second())
}

pub fn ts(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    // Piped with no argument, or given options of its own (`ts -s`), an
    // installed `ts` (prefixing lines with the time) does what was meant.
    let option = args.get(1).is_some_and(|word| {
        word.starts_with('-') && !word[1..].bytes().all(|byte| byte.is_ascii_digit())
    });
    if (args.len() == 1 && !io.stdin_tty()) || option {
        let path = shell.var("PATH").unwrap_or_default();
        if let Some(program) = crate::exec::path_hash::search_all("ts", &path)
            .into_iter()
            .next()
        {
            let line: Vec<String> = std::iter::once(crate::bytes::from_os(program.as_os_str()))
                .chain(args[1..].iter().cloned())
                .map(|word| super::quote(&word))
                .collect();
            return Ok(crate::exec::run_line_with(
                shell,
                &line.join(" "),
                &io.streams,
            ));
        }
    }
    if option {
        return Err(usage(TS_USAGE));
    }
    let text = match &args[1..] {
        [] => "now".to_owned(),
        words => words.join(" "),
    };
    let zone = zone(shell);
    let now = now();
    let Some(seconds) = instant(&text, &zone, now) else {
        let why = tr(&format!("ts: not a time: {text}")).into_owned();
        writeln!(io.stderr, "{why}").map_err(io_error)?;
        return Ok(1);
    };
    let (Some(here), Some(utc)) = (
        local(seconds, &zone),
        local(seconds, &jiff::tz::TimeZone::UTC),
    ) else {
        let why = tr(&format!("ts: not a time: {text}")).into_owned();
        writeln!(io.stderr, "{why}").map_err(io_error)?;
        return Ok(1);
    };
    let colors = Colors::new(&*shell, io.tty() && crate::error::no_color_unset());
    let rows = [
        (tr("seconds").into_owned(), seconds.to_string()),
        (
            tr("milliseconds").into_owned(),
            seconds.saturating_mul(1000).to_string(),
        ),
        (tr("local").into_owned(), here),
        ("UTC".to_owned(), utc),
        (String::new(), relative(seconds, now)),
    ];
    let width = rows
        .iter()
        .map(|(label, _)| unicode_width::UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (label, value) in rows {
        let pad = width - unicode_width::UnicodeWidthStr::width(label.as_str());
        out.push_str(&format!(
            "{}{}  {value}\n",
            colors.paint(Role::Muted, &label),
            " ".repeat(pad)
        ));
    }
    io.stdout.write_all(out.as_bytes()).map_err(io_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_goes_there_and_back() {
        let samples: [&[u8]; 4] = [b"", b"a", b"hello world?&=", &[0, 255, 254, 10, 13]];
        for format in [Format::Base64, Format::Base64Url, Format::Hex, Format::Url] {
            for sample in samples {
                let encoded = encode(format, sample);
                assert_eq!(decode(format, encoded.as_bytes()).unwrap(), sample);
            }
        }
        assert_eq!(encode(Format::Base64, b"\xfb\xff"), "+/8=");
        assert_eq!(encode(Format::Base64Url, b"\xfb\xff"), "-_8");
        assert_eq!(encode(Format::Hex, b"hi"), "6869");
        assert_eq!(encode(Format::Url, "a b/ç".as_bytes()), "a%20b%2F%C3%A7");
    }

    #[test]
    fn decoding_says_none_for_what_is_not_of_the_format() {
        assert_eq!(decode(Format::Hex, b"abc"), None);
        assert_eq!(decode(Format::Hex, b"zz"), None);
        assert_eq!(decode(Format::Hex, b"0x6869\n").unwrap(), b"hi");
        assert_eq!(decode(Format::Base64, b"a"), None);
        assert_eq!(decode(Format::Base64, b"a!b="), None);
        assert_eq!(decode(Format::Url, b"a+b%2"), Some(b"a b%2".to_vec()));
    }

    #[test]
    fn spans_read_short() {
        assert_eq!(span(5), "5 s");
        assert_eq!(span(600), "10 min");
        assert_eq!(span(3 * 3600 + 5), "3 h");
        assert_eq!(span(5 * 86400), "5 d");
        assert_eq!(span(120 * 86400), "4 mo");
        assert_eq!(span(3 * 365 * 86400), "3 y");
        assert_eq!(relative(100, 100), "now");
        assert_eq!(relative(0, 7200), "2 h ago");
        assert_eq!(relative(7200, 0), "in 2 h");
    }

    fn jwt_of(payload: &str) -> String {
        let header = encode(Format::Base64Url, br#"{"alg":"HS256","typ":"JWT"}"#);
        let payload = encode(Format::Base64Url, payload.as_bytes());
        format!("{header}.{payload}.c2lnbmF0dXJl")
    }

    #[test]
    fn a_token_shows_its_parts_and_times() {
        let text = jwt_of(r#"{"sub":"42","exp":1000,"iat":-7200,"nbf":20000}"#);
        let (header, payload) = token(&format!("Bearer {text}\n")).unwrap();
        assert_eq!(header["alg"], "HS256");
        assert_eq!(payload["sub"], "42");
        let lines = times(&payload, &jiff::tz::TimeZone::UTC, 1000 + 3 * 3600);
        assert_eq!(
            lines,
            [
                (
                    "exp".to_owned(),
                    "1970-01-01 00:16:40 UTC  (expired 3 h ago)".to_owned()
                ),
                (
                    "iat".to_owned(),
                    "1969-12-31 22:00:00 UTC  (5 h ago)".to_owned()
                ),
                (
                    "nbf".to_owned(),
                    "1970-01-01 05:33:20 UTC  (not valid for another 2 h)".to_owned()
                ),
            ]
        );
        let later = times(&payload, &jiff::tz::TimeZone::UTC, 0);
        assert!(later[0].1.ends_with("(expires in 16 min)"));
    }

    #[test]
    fn what_is_not_a_token_is_refused() {
        assert!(token("abc").is_none());
        assert!(token("a.b.c").is_none());
        assert!(token(&jwt_of("[1, 2]")).is_none());
        assert!(token(&format!("{}.x", jwt_of("{}"))).is_none());
    }

    #[test]
    fn instants_are_read_from_numbers_and_dates() {
        let utc = jiff::tz::TimeZone::UTC;
        let now = 1_767_000_000;
        assert_eq!(instant("1767000000", &utc, 0), Some(now));
        assert_eq!(instant("1767000000123", &utc, 0), Some(now));
        assert_eq!(instant("-60", &utc, 0), Some(-60));
        assert_eq!(instant("now", &utc, now), Some(now));
        assert_eq!(instant("2025-12-29T09:20:00Z", &utc, 0), Some(now));
        assert_eq!(instant("2025-12-29 09:20", &utc, 0), Some(now));
        assert_eq!(
            instant("2025-12-29", &utc, 0),
            Some(now - 9 * 3600 - 20 * 60)
        );
        assert_eq!(instant("09:20", &utc, now + 3600), Some(now));
        let brasilia = jiff::tz::TimeZone::posix("<-03>3").unwrap();
        assert_eq!(instant("2025-12-29 06:20", &brasilia, 0), Some(now));
        assert_eq!(instant("tomorrow", &utc, 0), None);
        assert_eq!(instant("", &utc, 0), None);
    }
}
