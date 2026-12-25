//! The calculator's units, dates and bases:
//!
//! - `= 5 km in mi`, `= 3 GiB in MB`, `= 2h30m in min`, `= 72 F in C`
//! - `= now + 90d`, `= today + 2w`, `= 2027-03-01 - today`
//! - `= 0x1f + 0b101`, `= 255 in hex` (also `bin`, `oct`, `dec`)
//!
//! Anything else is left to the plain calculator.

use crate::ShellError;

/// What a unit measures; only units of one kind convert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Length,
    Mass,
    Data,
    Time,
    Temperature,
}

/// Units with how many base units (metre, gram, byte, second) each is.
/// Temperatures are handled apart, by their offsets.
const UNITS: &[(&str, Kind, f64)] = &[
    ("mm", Kind::Length, 0.001),
    ("cm", Kind::Length, 0.01),
    ("m", Kind::Length, 1.0),
    ("km", Kind::Length, 1000.0),
    ("inch", Kind::Length, 0.0254),
    ("ft", Kind::Length, 0.3048),
    ("yd", Kind::Length, 0.9144),
    ("mi", Kind::Length, 1609.344),
    ("nmi", Kind::Length, 1852.0),
    ("mg", Kind::Mass, 0.001),
    ("g", Kind::Mass, 1.0),
    ("kg", Kind::Mass, 1000.0),
    ("t", Kind::Mass, 1_000_000.0),
    ("oz", Kind::Mass, 28.349_523_125),
    ("lb", Kind::Mass, 453.592_37),
    ("b", Kind::Data, 1.0),
    ("kb", Kind::Data, 1e3),
    ("mb", Kind::Data, 1e6),
    ("gb", Kind::Data, 1e9),
    ("tb", Kind::Data, 1e12),
    ("kib", Kind::Data, 1024.0),
    ("mib", Kind::Data, 1_048_576.0),
    ("gib", Kind::Data, 1_073_741_824.0),
    ("tib", Kind::Data, 1_099_511_627_776.0),
    ("ms", Kind::Time, 0.001),
    ("s", Kind::Time, 1.0),
    ("min", Kind::Time, 60.0),
    ("h", Kind::Time, 3600.0),
    ("d", Kind::Time, 86_400.0),
    ("w", Kind::Time, 604_800.0),
];

/// Other ways of writing a unit.
fn canonical(word: &str) -> String {
    let lower = word.to_lowercase();
    let same = match lower.as_str() {
        "in" | "inches" => "inch",
        "feet" | "foot" => "ft",
        "miles" | "mile" => "mi",
        "meters" | "metres" | "meter" | "metre" => "m",
        "kilometers" | "kilometres" => "km",
        "lbs" | "pounds" | "pound" => "lb",
        "bytes" | "byte" => "b",
        "sec" | "secs" | "second" | "seconds" => "s",
        "mins" | "minute" | "minutes" => "min",
        "hr" | "hrs" | "hour" | "hours" => "h",
        "day" | "days" => "d",
        "week" | "weeks" => "w",
        "°c" | "celsius" => "c",
        "°f" | "fahrenheit" => "f",
        "kelvin" => "k",
        _ => return lower,
    };
    same.to_owned()
}

/// The unit called `word`; `m` is a minute when the other side is a time.
fn unit(word: &str, time_wanted: bool) -> Option<(Kind, f64)> {
    let word = canonical(word);
    if word == "m" && time_wanted {
        return Some((Kind::Time, 60.0));
    }
    if matches!(word.as_str(), "c" | "f" | "k") {
        return Some((Kind::Temperature, 0.0));
    }
    UNITS
        .iter()
        .find(|(name, _, _)| *name == word)
        .map(|(_, kind, factor)| (*kind, *factor))
}

fn to_kelvin(value: f64, scale: &str) -> f64 {
    match scale {
        "c" => value + 273.15,
        "f" => (value - 32.0) * 5.0 / 9.0 + 273.15,
        _ => value,
    }
}

fn from_kelvin(value: f64, scale: &str) -> f64 {
    match scale {
        "c" => value - 273.15,
        "f" => (value - 273.15) * 9.0 / 5.0 + 32.0,
        _ => value,
    }
}

/// A number as people write it: at most six decimals, no trailing zeros.
pub fn number(value: f64) -> String {
    if value.is_nan() || value.is_infinite() {
        return value.to_string();
    }
    if value != 0.0 && (value.abs() >= 1e15 || value.abs() < 1e-6) {
        return format!("{value:e}");
    }
    let text = format!("{value:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    match text {
        "-0" => "0".to_owned(),
        text => text.to_owned(),
    }
}

/// `2h30m`, `1d12h`, `90s`: (seconds) when the whole text is parts like
/// that, at least one.
pub fn duration(text: &str) -> Option<f64> {
    let text = text.trim();
    let mut total = 0.0;
    let mut rest = text;
    let mut parts = 0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if digits == 0 {
            return None;
        }
        let value: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let letters = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let (_, factor) = unit(&rest[..letters], true).filter(|(kind, _)| *kind == Kind::Time)?;
        total += value * factor;
        rest = rest[letters..].trim_start();
        parts += 1;
    }
    (parts > 0).then_some(total)
}

/// `5 km` → ("5", "km"): the trailing word is the unit.
fn quantity(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphabetic() || *c == '°')
        .last()
        .map(|(at, _)| at)?;
    let (amount, unit) = text.split_at(start);
    (!amount.trim().is_empty()).then(|| (amount.trim(), unit))
}

fn error(message: String) -> ShellError {
    ShellError::new("CALC_UNIT", crate::i18n::tr(&message).into_owned())
}

/// `LEFT in TARGET`.
fn convert(
    left: &str,
    target: &str,
    arith: &dyn Fn(&str) -> Result<String, ShellError>,
) -> Result<String, ShellError> {
    let whole = |text: &str| -> Result<(&'static str, u128), ShellError> {
        let shown = arith(&bases(text))?;
        let value = match shown.parse::<i128>() {
            Ok(value) => value,
            Err(_) => {
                let value: f64 = shown
                    .parse()
                    .map_err(|_| error(format!("{text} is not a number")))?;
                if value.fract() != 0.0 {
                    return Err(error(format!("{text} is not a whole number")));
                }
                // Beyond 2^53 a decimal no longer holds every whole number.
                if value.abs() > 9_007_199_254_740_992.0 {
                    return Err(error(format!("{text} is too large")));
                }
                value as i128
            }
        };
        Ok((if value < 0 { "-" } else { "" }, value.unsigned_abs()))
    };
    match target.to_lowercase().as_str() {
        "hex" => return whole(left).map(|(sign, n)| format!("{sign}0x{n:x}")),
        "bin" => return whole(left).map(|(sign, n)| format!("{sign}0b{n:b}")),
        "oct" => return whole(left).map(|(sign, n)| format!("{sign}0o{n:o}")),
        "dec" => return whole(left).map(|(sign, n)| format!("{sign}{n}")),
        _ => {}
    }
    let target_word = canonical(target);
    let Some((target_kind, target_factor)) = unit(target, false) else {
        return Err(error(format!("unknown unit {}", target)));
    };
    let wants_time = target_kind == Kind::Time;
    if wants_time && let Some(seconds) = duration(left) {
        return Ok(format!("{} {target}", number(seconds / target_factor)));
    }
    let Some((amount, from)) = quantity(left) else {
        return Err(error(format!("{} has no unit", left)));
    };
    let Some((from_kind, from_factor)) = unit(from, wants_time) else {
        return Err(error(format!("unknown unit {}", from)));
    };
    if from_kind != target_kind {
        return Err(error(format!("{from} does not convert to {target}")));
    }
    let value: f64 = arith(&bases(amount))?
        .parse()
        .map_err(|_| error(format!("{} is not a number", amount)))?;
    let converted = match target_kind {
        Kind::Temperature => from_kelvin(to_kelvin(value, &canonical(from)), &target_word),
        _ => value * from_factor / target_factor,
    };
    Ok(format!("{} {target}", number(converted)))
}

/// `0b101` and `0o17` as the arithmetic writes them (`2#101`, `8#17`).
pub fn bases(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        let starts = chars[at] == '0'
            && matches!(chars.get(at + 1), Some('b' | 'B' | 'o' | 'O'))
            && chars.get(at + 2).is_some_and(char::is_ascii_digit)
            && !at
                .checked_sub(1)
                .is_some_and(|before| chars[before].is_alphanumeric());
        if !starts {
            out.push(chars[at]);
            at += 1;
            continue;
        }
        out.push_str(match chars[at + 1] {
            'b' | 'B' => "2#",
            _ => "8#",
        });
        at += 2;
    }
    out
}

/// Days since 1970-01-01 of a calendar date.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let of_year = (153 * month_index + 2) / 5 + day - 1;
    let of_era_days = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    era * 146_097 + of_era_days - 719_468
}

/// The calendar date of a day since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days - era * 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// The local clock's offset from UTC at `when`, in seconds.
fn local_offset(when: i64) -> i64 {
    let mut tm: nix::libc::tm = unsafe { std::mem::zeroed() };
    let time: nix::libc::time_t = when;
    // SAFETY: localtime_r fills the tm it is given and keeps nothing.
    let done = unsafe { nix::libc::localtime_r(&time, &mut tm) };
    match done.is_null() {
        true => 0,
        false => tm.tm_gmtoff,
    }
}

/// A point in time: seconds since 1970 (UTC), and whether it is a whole day.
#[derive(Debug, Clone, Copy)]
struct Moment {
    at: i64,
    day: bool,
}

fn moment(word: &str, now: i64) -> Option<Moment> {
    let word = word.trim();
    match word {
        "now" => {
            return Some(Moment {
                at: now,
                day: false,
            });
        }
        "today" => {
            let local = now + local_offset(now);
            let midnight = local.div_euclid(86_400) * 86_400;
            return Some(Moment {
                at: midnight - local_offset(now),
                day: true,
            });
        }
        _ => {}
    }
    let mut fields = word.splitn(3, '-');
    let year: i64 = fields.next()?.parse().ok()?;
    let month: i64 = fields.next()?.parse().ok()?;
    let day: i64 = fields.next()?.parse().ok()?;
    if word.len() != 10 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let midnight = days_from_civil(year, month, day) * 86_400;
    Some(Moment {
        at: midnight - local_offset(midnight),
        day: true,
    })
}

fn show_moment(moment: Moment) -> String {
    let local = moment.at + local_offset(moment.at);
    let days = local.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = crate::i18n::tr(WEEKDAYS[(days + 4).rem_euclid(7) as usize]).into_owned();
    let date = format!("{year:04}-{month:02}-{day:02}");
    match moment.day && local.rem_euclid(86_400) == 0 {
        true => format!("{date}, {weekday}"),
        false => {
            let seconds = local.rem_euclid(86_400);
            format!(
                "{date} {:02}:{:02}, {weekday}",
                seconds / 3600,
                seconds % 3600 / 60
            )
        }
    }
}

/// `3d 4h 5m`; whole days alone as `90 days`.
fn show_span(seconds: i64) -> String {
    let sign = if seconds < 0 { "-" } else { "" };
    let seconds = seconds.unsigned_abs();
    if seconds.is_multiple_of(86_400) {
        let days = format!("{sign}{}", seconds / 86_400);
        return crate::i18n::tr(&format!("{days} days")).into_owned();
    }
    let (days, hours, minutes) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
    );
    let parts: Vec<String> = [(days, "d"), (hours, "h"), (minutes, "m")]
        .iter()
        .filter(|(value, _)| *value > 0)
        .map(|(value, unit)| format!("{value}{unit}"))
        .collect();
    match parts.is_empty() {
        true => format!("{sign}{}s", seconds % 60),
        false => format!("{sign}{}", parts.join(" ")),
    }
}

/// `now + 90d`, `2027-03-01 - today`, `today`.
fn dates(text: &str, now: i64) -> Option<Result<String, ShellError>> {
    let text = text.trim();
    if let Some(alone) = moment(text, now) {
        return Some(Ok(show_moment(alone)));
    }
    // The operator is the last `+` or ` - ` (a date has dashes of its own).
    let (left, operator, right) = match (text.rfind('+'), text.rfind(" - ")) {
        (Some(plus), minus) if minus.is_none_or(|minus| plus > minus) => {
            (&text[..plus], '+', &text[plus + 1..])
        }
        (_, Some(minus)) => (&text[..minus], '-', &text[minus + 3..]),
        _ => return None,
    };
    let start = moment(left, now)?;
    if operator == '-'
        && let Some(other) = moment(right, now)
    {
        return Some(Ok(show_span(start.at - other.at)));
    }
    // `as` saturates; anything that far is out of range below.
    let span = duration(right)? as i64;
    let at = match operator {
        '+' => start.at.checked_add(span),
        _ => start.at.checked_sub(span),
    };
    // The years 0 to 9999.
    let Some(at) = at.filter(|at| (-62_167_219_200..253_402_300_800).contains(at)) else {
        return Some(Err(error(format!("{text} is out of range"))));
    };
    Some(Ok(show_moment(Moment {
        at,
        day: start.day && span % 86_400 == 0,
    })))
}

/// The value of a units, date or base expression; `None` when it is none
/// of them, so the plain calculator takes it.
pub fn evaluate(
    text: &str,
    now: i64,
    arith: &dyn Fn(&str) -> Result<String, ShellError>,
) -> Option<Result<String, ShellError>> {
    if let Some((left, target)) = text.rsplit_once(" in ") {
        return Some(convert(left, target.trim(), arith));
    }
    if let Some(shown) = dates(text, now) {
        return Some(shown);
    }
    let based = bases(text);
    (based != text).then(|| arith(&based))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calc(text: &str) -> Result<String, ShellError> {
        let arith = |text: &str| crate::calc::evaluate_plain(text);
        evaluate(text, 0, &arith).unwrap()
    }

    #[test]
    fn units_convert_within_their_kind() {
        assert_eq!(calc("5 km in mi").unwrap(), "3.106856 mi");
        assert_eq!(calc("3 GiB in MB").unwrap(), "3221.225472 MB");
        assert_eq!(calc("2h30m in min").unwrap(), "150 min");
        assert_eq!(calc("90 m in h").unwrap(), "1.5 h");
        assert_eq!(calc("72 F in C").unwrap(), "22.222222 C");
        assert_eq!(calc("100 c in f").unwrap(), "212 f");
        assert_eq!(calc("(2 + 3) kg in lb").unwrap(), "11.023113 lb");
        assert_eq!(calc("1.5 km in m").unwrap(), "1500 m");
        assert!(calc("5 km in kg").is_err());
        assert!(calc("5 parsecs in km").is_err());
    }

    #[test]
    fn bases_read_and_write() {
        assert_eq!(calc("0x1f + 0b101").unwrap(), "36");
        assert_eq!(calc("255 in hex").unwrap(), "0xff");
        assert_eq!(calc("0o17 in bin").unwrap(), "0b1111");
        assert_eq!(calc("0xff in dec").unwrap(), "255");
        assert!(calc("2.5 in hex").is_err());
        assert_eq!(bases("x0b1 + 0b1"), "x0b1 + 2#1");
    }

    #[test]
    fn dates_move_and_subtract() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2027, 3, 1), 20_878);
        assert_eq!(civil_from_days(20_878), (2027, 3, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(duration("1d12h"), Some(129_600.0));
        assert_eq!(duration("km"), None);
        assert_eq!(show_span(90 * 86_400), "90 days");
        assert_eq!(show_span(3 * 86_400 + 4 * 3600 + 5 * 60), "3d 4h 5m");
        // Whole days between two dates, whatever the time zone.
        let between = dates("2027-03-01 - 2026-12-01", 0).unwrap().unwrap();
        assert_eq!(between, "90 days");
        let later = dates("2027-03-01 + 2w", 0).unwrap().unwrap();
        assert!(later.starts_with("2027-03-15, "), "{later}");
        assert!(dates("1 - 2", 0).is_none());
    }

    #[test]
    fn huge_values_are_shown_or_refused() {
        assert_eq!(calc("2^64 in hex").unwrap(), "0x10000000000000000");
        assert_eq!(calc("-1 in hex").unwrap(), "-0x1");
        assert_eq!(calc("-5 in bin").unwrap(), "-0b101");
        assert!(calc("2^200 in hex").is_err());
        let arith = |text: &str| crate::calc::evaluate_plain(text);
        for text in [
            "now + 99999999999999999999d",
            "today - 99999999999999999999d",
            "2027-01-01 + 9999999999999w",
        ] {
            assert!(
                evaluate(text, 1_700_000_000, &arith).unwrap().is_err(),
                "{text}"
            );
        }
    }
}
