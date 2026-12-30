//! `cmd | nums`: count, sum, min, max, mean, median, p90, p99 and standard
//! deviation of the numbers of the input, one a line (the first field). At a
//! terminal a histogram follows; into a pipe it is `key<TAB>value`.

use std::io::{BufRead, BufReader, Write};

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: cmd | nums";

/// Columns of the histogram.
const BUCKETS: usize = 20;

/// The number in the first field (split on spaces and tabs) of `line`.
fn number(line: &[u8]) -> Option<f64> {
    let field = line
        .split(|byte| byte.is_ascii_whitespace())
        .find(|field| !field.is_empty())?;
    // `inf`, `nan` and words do not start like a number.
    if !matches!(field[0], b'0'..=b'9' | b'+' | b'-' | b'.') {
        return None;
    }
    let value: f64 = std::str::from_utf8(field).ok()?.parse().ok()?;
    value.is_finite().then_some(value)
}

/// Sorts `values`, which must not be empty, and returns each statistic with
/// its name, in the order they are printed.
fn summary(values: &mut [f64]) -> [(&'static str, f64); 9] {
    values.sort_unstable_by(f64::total_cmp);
    let n = values.len() as f64;
    let sum: f64 = values.iter().sum();
    let mean = sum / n;
    // Of the whole population, as `bench` does.
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
    // Linear between the two closest ranks.
    let percentile = |p: f64| {
        let position = p * (n - 1.0);
        let low = values[position.floor() as usize];
        let high = values[position.ceil() as usize];
        low + (high - low) * position.fract()
    };
    [
        ("count", n),
        ("sum", sum),
        ("min", values[0]),
        ("max", values[values.len() - 1]),
        ("mean", mean),
        ("median", percentile(0.5)),
        ("p90", percentile(0.9)),
        ("p99", percentile(0.99)),
        ("stddev", variance.sqrt()),
    ]
}

/// Up to 3 decimals without trailing zeros; tiny values in `4.2e-5` form.
fn show(value: f64) -> String {
    let trim = |text: &str| match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.').to_owned(),
        false => text.to_owned(),
    };
    if value == 0.0 {
        return "0".to_owned();
    }
    if value.abs() >= 0.001 {
        return trim(&format!("{value:.3}"));
    }
    let text = format!("{value:.2e}");
    match text.split_once('e') {
        Some((mantissa, exponent)) => format!("{}e{exponent}", trim(mantissa)),
        None => text,
    }
}

/// How the `sorted` values spread from the smallest to the largest, one
/// character a bucket; a single full one when they are all equal.
fn histogram(sorted: &[f64], ascii: bool) -> String {
    let levels: Vec<char> = match ascii {
        true => " .:-=+*#%@".chars().collect(),
        false => " ▁▂▃▄▅▆▇█".chars().collect(),
    };
    let top = levels.len() - 1;
    let (min, max) = (sorted[0], sorted[sorted.len() - 1]);
    if min == max {
        return levels[top].to_string();
    }
    let mut counts = [0usize; BUCKETS];
    for value in sorted {
        let bucket = ((value - min) / (max - min) * BUCKETS as f64) as usize;
        counts[bucket.min(BUCKETS - 1)] += 1;
    }
    let largest = counts.iter().copied().max().unwrap_or(1).max(1);
    // Rounded up, so a bucket with anything in it shows.
    counts
        .iter()
        .map(|count| levels[(count * top).div_ceil(largest)])
        .collect()
}

/// With color, the values lined up beside their names and the histogram of
/// `sorted`; without, `name<TAB>value`.
fn render(stats: &[(&str, f64)], sorted: &[f64], colors: &Colors, ascii: bool) -> Vec<u8> {
    if !colors.enabled() {
        let line = |(name, value): &(&str, f64)| format!("{name}\t{}\n", show(*value));
        return stats.iter().map(line).collect::<String>().into_bytes();
    }
    let values: Vec<String> = stats.iter().map(|(_, value)| show(*value)).collect();
    let width = values.iter().map(String::len).max().unwrap_or(0);
    let name = |text: &str| colors.paint(Role::Muted, &format!("{text:<6}"));
    let mut out = String::new();
    for ((label, _), value) in stats.iter().zip(&values) {
        out.push_str(&format!("{}  {value:>width$}\n", name(label)));
    }
    let spread = colors.paint(Role::Accent, &histogram(sorted, ascii));
    out.push_str(&format!("{}  {spread}\n", name("spread")));
    out.into_bytes()
}

pub fn nums(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    // Nothing piped in: say how to use it instead of waiting for typing.
    if args.len() > 1 || io.stdin_tty() {
        writeln!(io.stderr, "{}", tr(USAGE)).map_err(io_error)?;
        return Ok(2);
    }
    let mut values = Vec::new();
    let mut skipped = 0u64;
    let mut input = BufReader::new(&mut io.stdin);
    let mut line = Vec::new();
    loop {
        if jobs::interrupted() {
            return Ok(jobs::STATUS_INTERRUPTED);
        }
        // Not cleared on `Interrupted`: the part already read stays.
        match input.read_until(b'\n', &mut line) {
            Ok(0) if line.is_empty() => break,
            Ok(_) => match number(&line) {
                Some(value) => values.push(value),
                None => skipped += 1,
            },
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error(error)),
        }
        line.clear();
    }
    if skipped > 0 {
        let warning = format!("nums: lines without a number, skipped: {skipped}");
        writeln!(io.stderr, "{}", tr(&warning)).map_err(io_error)?;
    }
    if values.is_empty() {
        return Ok(1);
    }
    let stats = summary(&mut values);
    let color = io.tty() && crate::error::no_color_unset();
    let colors = Colors::new(&*shell, color);
    let ascii = crate::theme::current_icons().mode == crate::theme::IconMode::Ascii;
    let out = render(&stats, &values, &colors, ascii);
    match io.stdout.write_all(&out).and_then(|()| io.stdout.flush()) {
        Ok(()) => Ok(0),
        // The reader went away (`| head`): done.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(0),
        Err(error) => Err(io_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted() -> Colors {
        Colors::from_roles(|role| match role {
            Role::Accent => "35".into(),
            _ => "90".into(),
        })
    }

    fn plain(out: &[u8]) -> String {
        regex::Regex::new("\x1b\\[[0-9;]*m")
            .unwrap()
            .replace_all(std::str::from_utf8(out).unwrap(), "")
            .into_owned()
    }

    #[test]
    fn the_first_field_when_it_is_a_finite_number() {
        for (line, value) in [
            ("-3\n", -3.0),
            ("+2", 2.0),
            ("1.5\r\n", 1.5),
            (".5", 0.5),
            ("1e3", 1000.0),
            ("  12\tdir\n", 12.0),
        ] {
            assert_eq!(number(line.as_bytes()), Some(value), "{line:?}");
        }
        for bad in [
            "", "\n", "x", "x 1", "inf", "nan", "+inf", "-nan", "1e999", "1,5", "12ms",
        ] {
            assert_eq!(number(bad.as_bytes()), None, "{bad:?}");
        }
    }

    #[test]
    fn one_to_ten() {
        let mut values: Vec<f64> = (1..=10).rev().map(f64::from).collect();
        let shown = summary(&mut values).map(|(name, value)| format!("{name}={}", show(value)));
        assert_eq!(
            shown.join(" "),
            "count=10 sum=55 min=1 max=10 mean=5.5 median=5.5 p90=9.1 p99=9.91 stddev=2.872"
        );
    }

    #[test]
    fn one_value_is_every_statistic() {
        let mut values = [7.0];
        for (name, value) in summary(&mut values) {
            let expected = match name {
                "count" => 1.0,
                "stddev" => 0.0,
                _ => 7.0,
            };
            assert_eq!(value, expected, "{name}");
        }
    }

    #[test]
    fn numbers_are_short() {
        for (value, text) in [
            (42.0, "42"),
            (100.0, "100"),
            (2.5, "2.5"),
            (1.0 / 3.0, "0.333"),
            (1.9999999, "2"),
            (-0.0, "0"),
            (4.2e-5, "4.2e-5"),
            (-1e-4, "-1e-4"),
        ] {
            assert_eq!(show(value), text);
        }
    }

    #[test]
    fn plain_output_is_name_tab_value() {
        let mut values = [3.0, 1.0, 2.0];
        let stats = summary(&mut values);
        let out = render(&stats, &values, &Colors::default(), false);
        assert_eq!(
            out,
            b"count\t3\nsum\t6\nmin\t1\nmax\t3\nmean\t2\nmedian\t2\np90\t2.8\np99\t2.98\nstddev\t0.816\n"
        );
    }

    #[test]
    fn painted_values_line_up_and_the_spread_follows() {
        let mut values = [0.0, 0.0, 100.0];
        let stats = summary(&mut values);
        let out = render(&stats, &values, &painted(), false);
        let text = plain(&out);
        assert!(
            text.starts_with("count        3\nsum        100\n"),
            "{text}"
        );
        let spread = format!("█{}▄", " ".repeat(18));
        assert!(text.ends_with(&format!("spread  {spread}\n")), "{text}");
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains(&format!("\x1b[35m{spread}\x1b[0m"))
        );
    }

    #[test]
    fn ascii_and_equal_values() {
        assert_eq!(histogram(&[5.0, 5.0], false), "█");
        assert_eq!(histogram(&[5.0], true), "@");
        assert!(histogram(&[1.0, 2.0, 2.0], true).is_ascii());
    }
}
