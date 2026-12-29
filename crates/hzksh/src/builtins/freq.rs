//! `cmd | freq [-n N]`: how many times each line of the input appears, the
//! most frequent first and ties in the order the lines came. At a terminal
//! each row has a bar against the largest count and its share of the total;
//! into a pipe it is `count<TAB>line`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: cmd | freq [-n N]";

/// The times each distinct line was seen; empty lines do not count.
#[derive(Default)]
struct Tally {
    /// Line to (order of first appearance, times seen).
    seen: HashMap<Vec<u8>, (usize, u64)>,
    total: u64,
}

impl Tally {
    fn add(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            return;
        }
        self.total += 1;
        if let Some((_, count)) = self.seen.get_mut(line) {
            *count += 1;
            return;
        }
        let order = self.seen.len();
        self.seen.insert(line.to_vec(), (order, 1));
    }

    /// The most frequent first, ties in the order the lines came.
    fn rows(self) -> Vec<(u64, Vec<u8>)> {
        let mut rows: Vec<_> = self.seen.into_iter().collect();
        rows.sort_unstable_by_key(|(_, (order, count))| (std::cmp::Reverse(*count), *order));
        rows.into_iter()
            .map(|(line, (_, count))| (count, line))
            .collect()
    }
}

/// `rows`, most frequent first: with color, the count, a bar against the
/// first one, the share of `total` and the line; without, `count<TAB>line`.
fn render(rows: &[(u64, Vec<u8>)], total: u64, colors: &Colors, ascii: bool) -> Vec<u8> {
    let largest = rows.first().map_or(1, |row| row.0);
    let width = largest.to_string().len();
    let mut out = Vec::new();
    for (count, line) in rows {
        if !colors.enabled() {
            out.extend_from_slice(format!("{count}\t").as_bytes());
            out.extend_from_slice(line);
            out.push(b'\n');
            continue;
        }
        let (full, empty) = super::disks::bar(count * 100 / largest, ascii);
        let share = (count * 100 + total / 2) / total;
        out.extend_from_slice(
            format!(
                "{count:>width$}  {}{}  {}  {}\n",
                colors.paint(Role::Accent, &full),
                colors.paint(Role::Muted, &empty),
                colors.paint(Role::Muted, &format!("{share:>3}%")),
                String::from_utf8_lossy(line),
            )
            .as_bytes(),
        );
    }
    out
}

/// The `N` of `-n N`, or every row.
fn parse(args: &[String]) -> Option<usize> {
    match args {
        [] => Some(usize::MAX),
        [flag, number] if flag == "-n" => number.parse().ok().filter(|number| *number > 0),
        _ => None,
    }
}

pub fn freq(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let limit = match parse(&args[1..]) {
        // Nothing piped in: say how to use it instead of waiting for typing.
        Some(limit) if !io.stdin_tty() => limit,
        _ => {
            writeln!(io.stderr, "{}", tr(USAGE)).map_err(io_error)?;
            return Ok(2);
        }
    };
    let mut tally = Tally::default();
    let mut input = BufReader::new(&mut io.stdin);
    let mut line = Vec::new();
    loop {
        if jobs::interrupted() {
            return Ok(jobs::STATUS_INTERRUPTED);
        }
        // Not cleared on `Interrupted`: the part already read stays.
        match input.read_until(b'\n', &mut line) {
            Ok(0) if line.is_empty() => break,
            Ok(_) => tally.add(&line),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error(error)),
        }
        line.clear();
    }
    let total = tally.total;
    if total == 0 {
        return Ok(1);
    }
    let mut rows = tally.rows();
    rows.truncate(limit);
    let color = io.tty() && crate::error::no_color_unset();
    let colors = Colors::new(&*shell, color);
    let ascii = crate::theme::current_icons().mode == crate::theme::IconMode::Ascii;
    let out = render(&rows, total, &colors, ascii);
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

    fn count(lines: &[&str]) -> (Vec<(u64, Vec<u8>)>, u64) {
        let mut tally = Tally::default();
        for line in lines {
            tally.add(line.as_bytes());
        }
        let total = tally.total;
        (tally.rows(), total)
    }

    fn row(count: u64, line: &str) -> (u64, Vec<u8>) {
        (count, line.as_bytes().to_vec())
    }

    #[test]
    fn ties_keep_the_order_and_empty_lines_do_not_count() {
        let (rows, total) = count(&["b\n", "a\r\n", "\n", "a\n", "b\n", "c", "\r\n"]);
        assert_eq!(rows, [row(2, "b"), row(2, "a"), row(1, "c")]);
        assert_eq!(total, 5);
    }

    #[test]
    fn plain_rows_are_count_tab_line() {
        let (rows, total) = count(&["a", "b", "a", "a"]);
        let colors = Colors::default();
        assert_eq!(render(&rows, total, &colors, false), b"3\ta\n1\tb\n");
    }

    #[test]
    fn painted_rows_line_up_and_the_largest_bar_is_full() {
        let colors = Colors::from_roles(|role| match role {
            Role::Accent => "35".into(),
            _ => "90".into(),
        });
        let lines = [["a"; 10].as_slice(), &["b"]].concat();
        let (rows, total) = count(&lines);
        let out = String::from_utf8(render(&rows, total, &colors, true)).unwrap();
        let plain = regex::Regex::new("\x1b\\[[0-9;]*m")
            .unwrap()
            .replace_all(&out, "")
            .into_owned();
        let (full, _) = super::super::disks::bar(100, true);
        let (some, free) = super::super::disks::bar(10, true);
        assert_eq!(
            plain,
            format!("10  {full}   91%  a\n 1  {some}{free}    9%  b\n")
        );
        assert!(out.contains(&format!("\x1b[35m{full}\x1b[0m")));
    }

    #[test]
    fn only_a_positive_number_after_n() {
        let args = |words: &[&str]| parse(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert_eq!(args(&[]), Some(usize::MAX));
        assert_eq!(args(&["-n", "1"]), Some(1));
        for bad in [&["-n", "0"][..], &["-n", "x"], &["-n"], &["-x"], &["file"]] {
            assert_eq!(args(bad), None, "{bad:?}");
        }
    }
}
