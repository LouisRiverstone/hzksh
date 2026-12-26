//! `cal`: the month with today in the theme's colors, the week starting on
//! the day the locale (`LC_TIME`) starts it.
//!
//! - `cal` this month, `cal -3` the one before, this one and the next.
//! - `cal 2027` (or `cal -y`) a whole year, `cal 3 2027` one month.
//! - `-m` starts the week on Monday, `-s` on Sunday.
//!
//! Options it does not take (`-j`, `-w`, `-n 6`...) and years before the
//! Gregorian calendar reached most of the world (1753) go to the system's
//! `cal` program when there is one.

use std::io::Write;

use hzksh_api::ui::{Colors, Role};
use jiff::civil::Date;
use unicode_width::UnicodeWidthStr;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: cal [-1|-3|-y] [-m|-s] [--color[=WHEN]] [[MONTH] YEAR]";

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// From Sunday.
const DAYS: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];

/// The width of one month: seven cells of two columns and the spaces
/// between them.
const WIDTH: usize = 20;

/// The regions whose week starts on Sunday, Saturday or Friday (CLDR's
/// week data); every other one starts on Monday.
const SUNDAY: &[&str] = &[
    "AG", "AS", "BD", "BR", "BS", "BT", "BW", "BZ", "CA", "CN", "CO", "DM", "DO", "ET", "GT", "GU",
    "HK", "HN", "ID", "IL", "IN", "JM", "JP", "KE", "KH", "KR", "LA", "MH", "MM", "MO", "MT", "MX",
    "MZ", "NI", "NP", "PA", "PE", "PH", "PK", "PR", "PT", "PY", "SA", "SG", "SV", "TH", "TT", "TW",
    "UM", "US", "VE", "VI", "WS", "YE", "ZA", "ZW",
];
const SATURDAY: &[&str] = &[
    "AE", "AF", "BH", "DJ", "DZ", "EG", "IQ", "IR", "JO", "KW", "LY", "OM", "QA", "SD", "SY",
];

/// The day the week starts on (0 is Sunday) for a locale such as
/// `de_DE.UTF-8`. Without a region (`C`, `POSIX`, `en`) it is Sunday, as
/// the system's `cal` does.
pub fn first_weekday(locale: &str) -> u8 {
    let base = locale.split(['.', '@']).next().unwrap_or_default();
    let Some((_, region)) = base.split_once('_') else {
        return 0;
    };
    let region = region.to_ascii_uppercase();
    if region == "MV" {
        return 5;
    }
    if SATURDAY.contains(&region.as_str()) {
        return 6;
    }
    if SUNDAY.contains(&region.as_str()) {
        return 0;
    }
    1
}

/// What to show.
#[derive(Debug, PartialEq, Eq)]
enum View {
    /// `(year, month)` side by side.
    Months(Vec<(i16, i8)>),
    Year(i16),
}

#[derive(Debug, PartialEq, Eq)]
struct Request {
    view: View,
    /// Monday or Sunday when `-m` or `-s` says so.
    first: Option<u8>,
    /// `--color`: `Some(true)` always, `Some(false)` never.
    color: Option<bool>,
}

/// The months around `(year, month)`: the one before and the one after.
fn around(year: i16, month: i8) -> Vec<(i16, i8)> {
    let index = i32::from(year) * 12 + i32::from(month) - 1;
    (index - 1..=index + 1)
        .filter_map(|at| {
            let year = i16::try_from(at.div_euclid(12)).ok()?;
            let month = i8::try_from(at.rem_euclid(12) + 1).ok()?;
            (1..=9999).contains(&year).then_some((year, month))
        })
        .collect()
}

/// The request in `args`, or `None` when it is something only the
/// system's `cal` knows.
fn parse_args(args: &[String], today: Date) -> Option<Result<Request, ShellError>> {
    let mut three = false;
    let mut whole_year = false;
    let mut first = None;
    let mut color = None;
    let mut numbers = Vec::new();
    for arg in &args[1..] {
        match arg.as_str() {
            "-1" => three = false,
            "-3" => three = true,
            "-y" => whole_year = true,
            "-m" => first = Some(1),
            "-s" => first = Some(0),
            "--color" | "--color=always" => color = Some(true),
            "--color=never" => color = Some(false),
            "--color=auto" => color = None,
            number if number.bytes().all(|byte| byte.is_ascii_digit()) && !number.is_empty() => {
                numbers.push(number.parse::<u32>().unwrap_or(u32::MAX));
            }
            _ => return None,
        }
    }
    let bad = || Some(Err(ShellError::new("BUILTIN_USAGE", USAGE)));
    let year_of = |number: u32| {
        i16::try_from(number)
            .ok()
            .filter(|year| (1..=9999).contains(year))
    };
    let (year, month) = match numbers.as_slice() {
        [] => (today.year(), Some(today.month())),
        [year] => {
            let Some(year) = year_of(*year) else {
                return bad();
            };
            (year, None)
        }
        [month, year] => {
            let Some(year) = year_of(*year) else {
                return bad();
            };
            let Some(month) = i8::try_from(*month).ok().filter(|m| (1..=12).contains(m)) else {
                return bad();
            };
            (year, Some(month))
        }
        _ => return None,
    };
    if year < 1753 {
        return None;
    }
    let view = match (month, whole_year, three) {
        (None, _, _) | (_, true, _) => View::Year(year),
        (Some(month), false, true) => View::Months(around(year, month)),
        (Some(month), false, false) => View::Months(vec![(year, month)]),
    };
    Some(Ok(Request { view, first, color }))
}

/// `text` centered in `width` columns.
fn center(text: &str, width: usize) -> (usize, usize) {
    let room = width.saturating_sub(text.width());
    (room / 2, room - room / 2)
}

/// One month as eight lines of `WIDTH` columns: the title, the days of the
/// week and six weeks, today painted.
fn month_lines(
    (year, month): (i16, i8),
    title_year: bool,
    first: u8,
    today: Option<Date>,
    colors: &Colors,
) -> Vec<String> {
    let name = tr(MONTHS[month as usize - 1]);
    let title = match title_year {
        true => format!("{name} {year}"),
        false => name.into_owned(),
    };
    let (left, right) = center(&title, WIDTH);
    let mut lines = vec![format!(
        "{}{}{}",
        " ".repeat(left),
        colors.paint(Role::Keyword, &title),
        " ".repeat(right)
    )];
    let header: Vec<String> = (0..7)
        .map(|at| {
            let day = tr(DAYS[(usize::from(first) + at) % 7]);
            let pad = 2usize.saturating_sub(day.width());
            format!("{}{}", " ".repeat(pad), colors.paint(Role::Muted, &day))
        })
        .collect();
    lines.push(header.join(" "));
    let Ok(start) = Date::new(year, month, 1) else {
        return lines;
    };
    let lead = (start.weekday().to_sunday_zero_offset() as usize + 7 - usize::from(first)) % 7;
    let days = start.days_in_month() as usize;
    for week in 0..6 {
        let cells: Vec<String> = (0..7)
            .map(|at| {
                let slot = week * 7 + at;
                if slot < lead || slot - lead >= days {
                    return "  ".to_owned();
                }
                let day = slot - lead + 1;
                let text = format!("{day:>2}");
                let is_today = today.is_some_and(|today| {
                    today.year() == year && today.month() == month && today.day() as usize == day
                });
                match is_today && colors.enabled() {
                    true => format!("\x1b[{};7m{text}\x1b[0m", colors.sgr(Role::Accent)),
                    false => text,
                }
            })
            .collect();
        lines.push(cells.join(" "));
    }
    lines
}

/// Months side by side, two spaces apart, trailing spaces left out.
fn side_by_side(blocks: &[Vec<String>]) -> String {
    let rows = blocks.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = String::new();
    for row in 0..rows {
        let line: Vec<&str> = blocks
            .iter()
            .map(|block| block.get(row).map_or("", String::as_str))
            .collect();
        out.push_str(line.join("  ").trim_end());
        out.push('\n');
    }
    out
}

fn render(request: &Request, first: u8, today: Option<Date>, colors: &Colors) -> String {
    match &request.view {
        View::Months(months) => {
            let blocks: Vec<Vec<String>> = months
                .iter()
                .map(|month| month_lines(*month, true, first, today, colors))
                .collect();
            side_by_side(&blocks)
        }
        View::Year(year) => {
            let title = year.to_string();
            let (left, _) = center(&title, WIDTH * 3 + 4);
            let mut out = format!(
                "{}{}\n\n",
                " ".repeat(left),
                colors.paint(Role::Keyword, &title)
            );
            let quarters: Vec<String> = (0..4)
                .map(|row| {
                    let blocks: Vec<Vec<String>> = (1..=3)
                        .map(|at| month_lines((*year, row * 3 + at), false, first, today, colors))
                        .collect();
                    side_by_side(&blocks)
                })
                .collect();
            out.push_str(&quarters.join("\n"));
            out
        }
    }
}

/// The system's `cal`, for what this one does not take.
fn external(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let path = shell.var("PATH").unwrap_or_default();
    let Some(program) = crate::exec::path_hash::search_all("cal", &path)
        .into_iter()
        .next()
    else {
        return Err(ShellError::new(
            "BUILTIN_USAGE",
            format!(
                "cal: {}: only the system's cal takes this, and there is none\n{USAGE}",
                args[1..].join(" ")
            ),
        ));
    };
    let mut line = super::quote(&program.to_string_lossy());
    for arg in &args[1..] {
        line.push(' ');
        line.push_str(&super::quote(arg));
    }
    let aliases = &shell.aliases;
    let program = crate::parse::parse(&line, &|name: &str| aliases.get(name).cloned())?;
    io.stdout.flush().map_err(io_error)?;
    Ok(crate::exec::run_program(shell, &program, &io.streams))
}

pub fn cal(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let today = jiff::Timestamp::now()
        .to_zoned(super::printf::zone(shell.var("TZ").as_deref()))
        .date();
    let request = match parse_args(args, today) {
        Some(request) => request?,
        None => return external(shell, args, io),
    };
    let locale = ["LC_ALL", "LC_TIME", "LANG"]
        .iter()
        .find_map(|name| shell.var(name).filter(|value| !value.is_empty()))
        .unwrap_or_default();
    let first = request.first.unwrap_or_else(|| first_weekday(&locale));
    let color = request
        .color
        .unwrap_or_else(|| io.tty() && crate::error::no_color_unset());
    let colors = Colors::new(&*shell, color);
    let out = render(&request, first, Some(today), &colors);
    match io.stdout.write_all(out.as_bytes()) {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(io_error(error)),
        _ => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    fn day(year: i16, month: i8, day: i8) -> Date {
        Date::new(year, month, day).unwrap()
    }

    fn request(text: &str) -> Option<Request> {
        parse_args(&words(text), day(2026, 12, 26)).map(Result::unwrap)
    }

    #[test]
    fn the_forms_it_takes_and_the_ones_it_hands_on() {
        let months = |list: &[(i16, i8)]| View::Months(list.to_vec());
        assert_eq!(request("cal").unwrap().view, months(&[(2026, 12)]));
        assert_eq!(
            request("cal -3").unwrap().view,
            months(&[(2026, 11), (2026, 12), (2027, 1)])
        );
        assert_eq!(request("cal 3 2027").unwrap().view, months(&[(2027, 3)]));
        assert_eq!(request("cal 2027").unwrap().view, View::Year(2027));
        assert_eq!(request("cal -y").unwrap().view, View::Year(2026));
        let monday = request("cal -m --color").unwrap();
        assert_eq!((monday.first, monday.color), (Some(1), Some(true)));
        for other in [
            "cal -j",
            "cal -w",
            "cal 26 12 2026",
            "cal march",
            "cal 9 1752",
        ] {
            assert!(request(other).is_none(), "{other}");
        }
        for bad in ["cal 13 2026", "cal 0", "cal 10000"] {
            assert!(parse_args(&words(bad), day(2026, 12, 26)).unwrap().is_err());
        }
    }

    #[test]
    fn the_week_starts_where_the_locale_starts_it() {
        assert_eq!(first_weekday("pt_BR.UTF-8"), 0);
        assert_eq!(first_weekday("en_US.UTF-8"), 0);
        assert_eq!(first_weekday("de_DE.UTF-8"), 1);
        assert_eq!(first_weekday("en_GB"), 1);
        assert_eq!(first_weekday("ar_EG.UTF-8"), 6);
        assert_eq!(first_weekday("C.UTF-8"), 0);
        assert_eq!(first_weekday(""), 0);
    }

    #[test]
    fn a_month_from_sunday_and_from_monday() {
        let one = Request {
            view: View::Months(vec![(2026, 12)]),
            first: None,
            color: None,
        };
        assert_eq!(
            render(&one, 0, None, &Colors::default()),
            "   December 2026\nSu Mo Tu We Th Fr Sa\n       1  2  3  4  5\n 6  7  8  9 10 11 12\n13 14 15 16 17 18 19\n20 21 22 23 24 25 26\n27 28 29 30 31\n\n"
        );
        assert_eq!(
            render(&one, 1, None, &Colors::default()),
            "   December 2026\nMo Tu We Th Fr Sa Su\n    1  2  3  4  5  6\n 7  8  9 10 11 12 13\n14 15 16 17 18 19 20\n21 22 23 24 25 26 27\n28 29 30 31\n\n"
        );
    }

    #[test]
    fn three_months_and_a_year_line_up() {
        let three = Request {
            view: View::Months(around(2027, 1)),
            first: None,
            color: None,
        };
        let out = render(&three, 0, None, &Colors::default());
        assert_eq!(
            out.lines().next(),
            Some("   December 2026          January 2027         February 2027")
        );
        assert_eq!(
            out.lines().nth(2),
            Some("       1  2  3  4  5                  1  2      1  2  3  4  5  6")
        );
        let year = Request {
            view: View::Year(2027),
            first: None,
            color: None,
        };
        let out = render(&year, 0, None, &Colors::default());
        assert!(out.starts_with("                              2027\n\n      January"));
        assert_eq!(out.lines().filter(|line| line.contains("April")).count(), 1);
    }

    #[test]
    fn today_is_painted() {
        let colors = Colors::from_roles(|role| match role {
            Role::Accent => "35".into(),
            _ => "0".into(),
        });
        let one = Request {
            view: View::Months(vec![(2026, 12)]),
            first: None,
            color: None,
        };
        let out = render(&one, 0, Some(day(2026, 12, 26)), &colors);
        assert!(out.contains("\x1b[35;7m26\x1b[0m"), "{out:?}");
        let other = render(&one, 0, Some(day(2027, 12, 26)), &colors);
        assert!(!other.contains(";7m"));
    }
}
