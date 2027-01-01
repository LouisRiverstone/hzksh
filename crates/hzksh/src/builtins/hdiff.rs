//! `hdiff A B` and `hdiff -u`: differences that read at a glance. Side by
//! side when the screen is wide enough, one above the other when not, with
//! the part of a changed line that changed in emphasis and the theme's
//! colors. `-u` reads a unified diff (`git diff | hdiff -u`); lines that
//! are not part of one (a commit's header) pass through.
//!
//! The comparison is Myers' (the one `diff` and git use), in linear space:
//! the middle of the path is found from both ends, and each half is solved
//! the same way.

use std::io::{BufRead, BufReader, Read, Write};

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: hdiff [--color] [-w COLUMNS] OLD NEW | hdiff -u [--color] [-w COLUMNS]";
/// Lines kept around each change.
const CONTEXT: usize = 3;
/// Side by side needs this many columns at least.
const SIDE_BY_SIDE: usize = 100;
/// Past this many edits in one stretch, the rest of the stretch is shown
/// as removed and added: the search would take too long for what it shows.
const MOST_EDITS: usize = 4000;
/// A file bigger than this is not read: `diff` is the tool for it.
const BIGGEST: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Same,
    Removed,
    Added,
}

/// The edits that turn `old` into `new`, one per element: `Same` takes one
/// of each, `Removed` one of `old`, `Added` one of `new`.
pub fn edits<T: PartialEq>(old: &[T], new: &[T]) -> Vec<Edit> {
    let mut out = Vec::with_capacity(old.len().max(new.len()));
    solve(old, new, &mut out);
    out
}

fn solve<T: PartialEq>(old: &[T], new: &[T], out: &mut Vec<Edit>) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    out.extend(std::iter::repeat_n(Edit::Same, prefix));
    let (old, new) = (&old[prefix..], &new[prefix..]);
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old, new) = (&old[..old.len() - suffix], &new[..new.len() - suffix]);
    match (old.is_empty(), new.is_empty()) {
        (true, _) => out.extend(std::iter::repeat_n(Edit::Added, new.len())),
        (_, true) => out.extend(std::iter::repeat_n(Edit::Removed, old.len())),
        _ => match middle(old, new) {
            Some((x, y, u, v)) if (x, y) != (0, 0) || (u, v) != (old.len(), new.len()) => {
                solve(&old[..x], &new[..y], out);
                out.extend(std::iter::repeat_n(Edit::Same, u - x));
                solve(&old[u..], &new[v..], out);
            }
            _ => {
                out.extend(std::iter::repeat_n(Edit::Removed, old.len()));
                out.extend(std::iter::repeat_n(Edit::Added, new.len()));
            }
        },
    }
    out.extend(std::iter::repeat_n(Edit::Same, suffix));
}

/// The snake in the middle of a shortest path: from `(x, y)` to `(u, v)`,
/// equal elements all along. `None` past [`MOST_EDITS`].
fn middle<T: PartialEq>(old: &[T], new: &[T]) -> Option<(usize, usize, usize, usize)> {
    let (n, m) = (old.len() as isize, new.len() as isize);
    let delta = n - m;
    let odd = delta % 2 != 0;
    let most = ((n + m + 1) / 2).min(MOST_EDITS as isize);
    let offset = most + 1;
    let size = (2 * most + 3) as usize;
    let mut forward = vec![0isize; size];
    let mut backward = vec![0isize; size];
    let at = |k: isize| (k + offset) as usize;
    for d in 0..=most {
        for k in (-d..=d).step_by(2) {
            let mut x = match k == -d || (k != d && forward[at(k - 1)] < forward[at(k + 1)]) {
                true => forward[at(k + 1)],
                false => forward[at(k - 1)] + 1,
            };
            let mut y = x - k;
            let (x0, y0) = (x, y);
            while x < n && y < m && old[x as usize] == new[y as usize] {
                x += 1;
                y += 1;
            }
            forward[at(k)] = x;
            let back = delta - k;
            if odd && back > -d && back < d && x + backward[at(back)] >= n {
                return Some((x0 as usize, y0 as usize, x as usize, y as usize));
            }
        }
        for k in (-d..=d).step_by(2) {
            let mut x = match k == -d || (k != d && backward[at(k - 1)] < backward[at(k + 1)]) {
                true => backward[at(k + 1)],
                false => backward[at(k - 1)] + 1,
            };
            let mut y = x - k;
            let (x0, y0) = (x, y);
            while x < n && y < m && old[(n - x - 1) as usize] == new[(m - y - 1) as usize] {
                x += 1;
                y += 1;
            }
            backward[at(k)] = x;
            let front = delta - k;
            if !odd && front >= -d && front <= d && x + forward[at(front)] >= n {
                return Some((
                    (n - x) as usize,
                    (m - y) as usize,
                    (n - x0) as usize,
                    (m - y0) as usize,
                ));
            }
        }
    }
    None
}

/// A line of one side: its number and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Side {
    pub number: usize,
    pub text: String,
}

/// A row of the diff: the same on both sides, or changed, with either side
/// missing for a line only removed or only added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Same(Side, Side),
    Changed(Option<Side>, Option<Side>),
}

/// The rows of `old` against `new`: removed and added lines of one stretch
/// paired in order, so a changed line sits beside what it became.
pub fn rows(old: &[String], new: &[String], first_old: usize, first_new: usize) -> Vec<Row> {
    let mut out = Vec::new();
    let (mut a, mut b) = (0, 0);
    let mut removed: Vec<Side> = Vec::new();
    let mut added: Vec<Side> = Vec::new();
    let flush = |removed: &mut Vec<Side>, added: &mut Vec<Side>, out: &mut Vec<Row>| {
        let pairs = removed.len().max(added.len());
        let mut left = removed.drain(..);
        let mut right = added.drain(..);
        for _ in 0..pairs {
            out.push(Row::Changed(left.next(), right.next()));
        }
    };
    for edit in edits(old, new) {
        match edit {
            Edit::Same => {
                flush(&mut removed, &mut added, &mut out);
                out.push(Row::Same(
                    Side {
                        number: first_old + a,
                        text: old[a].clone(),
                    },
                    Side {
                        number: first_new + b,
                        text: new[b].clone(),
                    },
                ));
                a += 1;
                b += 1;
            }
            Edit::Removed => {
                removed.push(Side {
                    number: first_old + a,
                    text: old[a].clone(),
                });
                a += 1;
            }
            Edit::Added => {
                added.push(Side {
                    number: first_new + b,
                    text: new[b].clone(),
                });
                b += 1;
            }
        }
    }
    flush(&mut removed, &mut added, &mut out);
    out
}

/// The rows worth showing: each change with [`CONTEXT`] lines around it;
/// `None` between stretches that were left out.
pub fn hunks(rows: Vec<Row>) -> Vec<Option<Row>> {
    let changed: Vec<bool> = rows
        .iter()
        .map(|row| matches!(row, Row::Changed(..)))
        .collect();
    let near = |at: usize| {
        let from = at.saturating_sub(CONTEXT);
        let to = (at + CONTEXT + 1).min(changed.len());
        changed[from..to].iter().any(|changed| *changed)
    };
    let mut out = Vec::new();
    let mut skipped = false;
    for (at, row) in rows.into_iter().enumerate() {
        if !near(at) {
            skipped = true;
            continue;
        }
        if skipped && !out.is_empty() {
            out.push(None);
        }
        skipped = false;
        out.push(Some(row));
    }
    out
}

/// What a line shows: tabs as four spaces, other control characters as `?`.
fn visible(text: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' => out.extend([' '; 4]),
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
    }
    out
}

/// Which characters of each side differ from the other; `None` when the
/// two have too little in common for that to help.
fn emphasis(old: &[char], new: &[char]) -> Option<(Vec<bool>, Vec<bool>)> {
    if old.len() + new.len() > 4000 {
        return None;
    }
    let mut left = vec![false; old.len()];
    let mut right = vec![false; new.len()];
    let (mut a, mut b, mut same) = (0, 0, 0);
    for edit in edits(old, new) {
        match edit {
            Edit::Same => {
                a += 1;
                b += 1;
                same += 1;
            }
            Edit::Removed => {
                left[a] = true;
                a += 1;
            }
            Edit::Added => {
                right[b] = true;
                b += 1;
            }
        }
    }
    let longest = old.len().max(new.len()).max(1);
    (same * 2 >= longest).then_some((left, right))
}

/// `text` in `width` columns at most (a `…` where it was cut), painted in
/// `sgr` with the marked characters in reverse; also the columns used.
fn paint(
    text: &[char],
    marks: Option<&[bool]>,
    width: usize,
    sgr: &str,
    colors: &Colors,
) -> (String, usize) {
    use unicode_width::UnicodeWidthChar;
    let whole: usize = text.iter().map(|c| c.width().unwrap_or(0)).sum();
    // Room for the `…` when the text does not fit.
    let room = match whole > width {
        true => width.saturating_sub(1),
        false => width,
    };
    let on = colors.enabled() && !sgr.is_empty();
    let mut out = String::new();
    if on {
        out.push_str(&format!("\x1b[{sgr}m"));
    }
    let mut used = 0;
    let mut marked = false;
    for (at, c) in text.iter().enumerate() {
        let wide = c.width().unwrap_or(0);
        if used + wide > room {
            break;
        }
        let mark = marks.is_some_and(|marks| marks[at]);
        if on && mark != marked {
            out.push_str(match mark {
                true => "\x1b[7m",
                false => "\x1b[27m",
            });
            marked = mark;
        }
        out.push(*c);
        used += wide;
    }
    if whole > width && width > 0 {
        if on && marked {
            out.push_str("\x1b[27m");
        }
        out.push('…');
        used += 1;
    }
    if on {
        out.push_str("\x1b[0m");
    }
    (out, used)
}

/// How the diff is drawn.
pub struct Look<'a> {
    pub colors: &'a Colors,
    pub columns: usize,
}

impl Look<'_> {
    fn side_by_side(&self) -> bool {
        self.columns >= SIDE_BY_SIDE
    }

    /// The rows of one file, as lines to print.
    pub fn draw(&self, shown: &[Option<Row>]) -> String {
        let digits = shown
            .iter()
            .flatten()
            .flat_map(|row| match row {
                Row::Same(a, b) => [Some(a.number), Some(b.number)],
                Row::Changed(a, b) => [a.as_ref().map(|a| a.number), b.as_ref().map(|b| b.number)],
            })
            .flatten()
            .max()
            .unwrap_or(1)
            .to_string()
            .len();
        let mut out = String::new();
        for row in shown {
            let Some(row) = row else {
                out.push_str(&self.colors.paint(Role::Muted, "⋯"));
                out.push('\n');
                continue;
            };
            match self.side_by_side() {
                true => self.draw_beside(row, digits, &mut out),
                false => self.draw_stacked(row, digits, &mut out),
            }
        }
        out
    }

    fn number(&self, side: Option<&Side>, digits: usize) -> String {
        let text = match side {
            Some(side) => format!("{:>digits$}", side.number),
            None => " ".repeat(digits),
        };
        self.colors.paint(Role::Muted, &text)
    }

    fn draw_beside(&self, row: &Row, digits: usize, out: &mut String) {
        // `12 text │ 12 text`: each half the same width.
        let half = (self.columns.saturating_sub(3)) / 2;
        let text_width = half.saturating_sub(digits + 1);
        let (left, right, marks, sgr) = match row {
            Row::Same(a, b) => (Some(a), Some(b), None, ("", "")),
            Row::Changed(a, b) => {
                let old = a.as_ref().map(|a| visible(&a.text)).unwrap_or_default();
                let new = b.as_ref().map(|b| visible(&b.text)).unwrap_or_default();
                let marks = match (a, b) {
                    (Some(_), Some(_)) => emphasis(&old, &new),
                    _ => None,
                };
                (
                    a.as_ref(),
                    b.as_ref(),
                    marks,
                    (self.colors.sgr(Role::Error), self.colors.sgr(Role::Ok)),
                )
            }
        };
        let cell = |side: Option<&Side>, marks: Option<&[bool]>, sgr: &str| match side {
            Some(side) => paint(&visible(&side.text), marks, text_width, sgr, self.colors),
            None => (String::new(), 0),
        };
        let (left_text, used) = cell(left, marks.as_ref().map(|m| m.0.as_slice()), sgr.0);
        let (right_text, _) = cell(right, marks.as_ref().map(|m| m.1.as_slice()), sgr.1);
        out.push_str(&format!(
            "{} {left_text}{} {} {} {right_text}",
            self.number(left, digits),
            " ".repeat(text_width - used.min(text_width)),
            self.colors.paint(Role::Muted, "│"),
            self.number(right, digits),
        ));
        out.push('\n');
    }

    fn draw_stacked(&self, row: &Row, digits: usize, out: &mut String) {
        // `12 14   text`, `12    - text`, `   15 + text`.
        let text_width = self.columns.saturating_sub(2 * digits + 4).max(10);
        let line = |old: Option<&Side>,
                    new: Option<&Side>,
                    sign: &str,
                    text: &[char],
                    marks: Option<&[bool]>,
                    role: Option<Role>| {
            let sgr = role.map_or("", |role| self.colors.sgr(role));
            let (body, _) = paint(text, marks, text_width, sgr, self.colors);
            let sign = match role {
                Some(role) => self.colors.paint(role, sign),
                None => sign.to_owned(),
            };
            format!(
                "{} {} {sign} {body}\n",
                self.number(old, digits),
                self.number(new, digits)
            )
        };
        match row {
            Row::Same(a, b) => {
                out.push_str(&line(Some(a), Some(b), " ", &visible(&a.text), None, None))
            }
            Row::Changed(a, b) => {
                let old = a.as_ref().map(|a| visible(&a.text)).unwrap_or_default();
                let new = b.as_ref().map(|b| visible(&b.text)).unwrap_or_default();
                let marks = match (a, b) {
                    (Some(_), Some(_)) => emphasis(&old, &new),
                    _ => None,
                };
                if let Some(a) = a {
                    let marks = marks.as_ref().map(|m| m.0.as_slice());
                    out.push_str(&line(Some(a), None, "-", &old, marks, Some(Role::Error)));
                }
                if let Some(b) = b {
                    let marks = marks.as_ref().map(|m| m.1.as_slice());
                    out.push_str(&line(None, Some(b), "+", &new, marks, Some(Role::Ok)));
                }
            }
        }
    }

    /// The line naming the two files.
    pub fn title(&self, old: &str, new: &str) -> String {
        let text = match old == new {
            true => old.to_owned(),
            false => format!("{old} → {new}"),
        };
        format!("{}\n", self.colors.strong(Some(Role::Accent), &text))
    }
}

/// The lines of a file, without their line ends; `Err` with what to say,
/// empty for a binary file.
fn read_lines(path: &std::path::Path, name: &str) -> Result<Vec<String>, String> {
    let failed = |error: std::io::Error| format!("hdiff: {name}: {}", tr(&error.to_string()));
    let meta = std::fs::metadata(path).map_err(failed)?;
    if meta.is_dir() {
        return Err(tr(&format!("hdiff: {name} is a folder")).into_owned());
    }
    if meta.len() > BIGGEST {
        return Err(tr(&format!(
            "hdiff: {name} is too big to compare here; diff can"
        ))
        .into_owned());
    }
    let bytes = std::fs::read(path).map_err(failed)?;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return Err(String::new());
    }
    Ok(split_lines(&bytes))
}

fn split_lines(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    text.lines().map(str::to_owned).collect()
}

/// Reads a unified diff and draws each hunk; other lines pass through.
pub fn from_unified(
    input: impl Read,
    look: &Look<'_>,
    out: &mut dyn Write,
) -> std::io::Result<bool> {
    let mut reader = BufReader::new(input);
    let mut raw = Vec::new();
    let mut hunk: Option<Hunk> = None;
    let mut old_name = String::new();
    let mut any = false;
    // A hunk was drawn for the file being read.
    let mut in_file = false;
    loop {
        raw.clear();
        if reader.read_until(b'\n', &mut raw)? == 0 {
            break;
        }
        let line = strip_escapes(&String::from_utf8_lossy(&raw));
        let line = line.strip_suffix('\n').unwrap_or(&line);
        let line = line.strip_suffix('\r').unwrap_or(line).to_owned();
        if let Some(open) = &mut hunk {
            if open.take(&line) {
                continue;
            }
            let done = hunk.take().map(|hunk| hunk.draw(look)).unwrap_or_default();
            out.write_all(done.as_bytes())?;
        }
        if let Some(mut start) = Hunk::start(&line) {
            any = true;
            start.after_another = in_file;
            in_file = true;
            hunk = Some(start);
            continue;
        }
        if let Some(name) = line.strip_prefix("--- ") {
            old_name = file_name(name);
            continue;
        }
        if let Some(name) = line.strip_prefix("+++ ") {
            in_file = false;
            let new_name = file_name(name);
            let shown = match new_name.as_str() {
                "/dev/null" => old_name.clone(),
                _ => new_name,
            };
            out.write_all(look.title(&shown, &shown).as_bytes())?;
            continue;
        }
        if line.starts_with("diff --git ") || line.starts_with("index ") {
            continue;
        }
        out.write_all(line.as_bytes())?;
        out.write_all(b"\n")?;
    }
    if let Some(open) = hunk {
        out.write_all(open.draw(look).as_bytes())?;
    }
    Ok(any)
}

/// `a/src/x.rs` → `src/x.rs`; the tab and date some diffs add go too.
fn file_name(text: &str) -> String {
    let name = text.split('\t').next().unwrap_or(text).trim_end();
    name.strip_prefix("a/")
        .or_else(|| name.strip_prefix("b/"))
        .unwrap_or(name)
        .to_owned()
}

/// `text` without terminal color sequences (`git diff --color`).
fn strip_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

/// One `@@ -a,b +c,d @@` hunk being read.
struct Hunk {
    old_start: usize,
    new_start: usize,
    old_left: usize,
    new_left: usize,
    /// Each line with its mark: ` `, `-` or `+`.
    lines: Vec<(char, String)>,
    /// Another hunk of the same file came before: a `⋯` goes between.
    after_another: bool,
}

impl Hunk {
    fn start(line: &str) -> Option<Hunk> {
        let rest = line.strip_prefix("@@ -")?;
        let (ranges, _) = rest.split_once(" @@")?;
        let (old, new) = ranges.split_once(" +")?;
        let range = |text: &str| -> Option<(usize, usize)> {
            match text.split_once(',') {
                Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
                None => Some((text.parse().ok()?, 1)),
            }
        };
        let (old_start, old_left) = range(old)?;
        let (new_start, new_left) = range(new)?;
        Some(Hunk {
            old_start,
            new_start,
            old_left,
            new_left,
            lines: Vec::new(),
            after_another: false,
        })
    }

    /// Takes a line of the hunk; `false` when the hunk is over and `line`
    /// belongs to what follows.
    fn take(&mut self, line: &str) -> bool {
        if self.old_left == 0 && self.new_left == 0 {
            return line.starts_with('\\');
        }
        let (kind, text) = match line.chars().next() {
            Some(kind @ (' ' | '-' | '+')) => (kind, &line[1..]),
            Some('\\') => return true,
            // An empty line is a context line whose space was trimmed.
            None => (' ', ""),
            Some(_) => return false,
        };
        match kind {
            ' ' if self.old_left > 0 && self.new_left > 0 => {
                self.old_left -= 1;
                self.new_left -= 1;
            }
            '-' if self.old_left > 0 => self.old_left -= 1,
            '+' if self.new_left > 0 => self.new_left -= 1,
            _ => return false,
        }
        self.lines.push((kind, text.to_owned()));
        true
    }

    fn draw(self, look: &Look<'_>) -> String {
        let mut rows = Vec::new();
        let (mut a, mut b) = (self.old_start.max(1), self.new_start.max(1));
        let mut removed: Vec<Side> = Vec::new();
        let mut added: Vec<Side> = Vec::new();
        let flush =
            |removed: &mut Vec<Side>, added: &mut Vec<Side>, rows: &mut Vec<Option<Row>>| {
                let pairs = removed.len().max(added.len());
                let mut left = removed.drain(..);
                let mut right = added.drain(..);
                for _ in 0..pairs {
                    rows.push(Some(Row::Changed(left.next(), right.next())));
                }
            };
        for (kind, text) in self.lines {
            match kind {
                '-' => {
                    removed.push(Side { number: a, text });
                    a += 1;
                }
                '+' => {
                    added.push(Side { number: b, text });
                    b += 1;
                }
                _ => {
                    flush(&mut removed, &mut added, &mut rows);
                    rows.push(Some(Row::Same(
                        Side {
                            number: a,
                            text: text.clone(),
                        },
                        Side { number: b, text },
                    )));
                    a += 1;
                    b += 1;
                }
            }
        }
        flush(&mut removed, &mut added, &mut rows);
        let mut out = String::new();
        if self.after_another {
            out.push_str(&look.colors.paint(Role::Muted, "⋯"));
            out.push('\n');
        }
        out.push_str(&look.draw(&rows));
        out
    }
}

/// The columns to draw in: `-w`, else `$COLUMNS` (git sets it for its
/// pager), else the terminal's, else 80.
pub(super) fn columns(shell: &Shell, given: Option<usize>) -> usize {
    given
        .or_else(|| shell.var("COLUMNS").and_then(|text| text.parse().ok()))
        .filter(|columns| *columns > 0)
        .or_else(|| {
            crossterm::terminal::size()
                .ok()
                .map(|(columns, _)| usize::from(columns))
        })
        .unwrap_or(80)
}

pub fn hdiff(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new("BUILTIN_USAGE", USAGE);
    let mut unified = false;
    let mut forced = false;
    let mut width = None;
    let mut names = Vec::new();
    let mut words = args[1..].iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-u" | "--unified" => unified = true,
            "--color" => forced = true,
            "-w" => {
                width = Some(
                    words
                        .next()
                        .and_then(|n| n.parse().ok())
                        .ok_or_else(usage)?,
                )
            }
            option if option.starts_with('-') && option != "-" => return Err(usage()),
            name => names.push(name.to_owned()),
        }
    }
    let color = forced || (io.tty() && crate::error::no_color_unset());
    let colors = Colors::new(&*shell, color);
    let look = Look {
        colors: &colors,
        columns: columns(shell, width),
    };
    if unified {
        if !names.is_empty() {
            return Err(usage());
        }
        let result = from_unified(&mut io.stdin, &look, &mut io.stdout);
        return match result {
            Ok(_) => Ok(0),
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(0),
            Err(error) => Err(io_error(error)),
        };
    }
    let [old_name, new_name] = names.as_slice() else {
        return Err(usage());
    };
    let read = |name: &str| read_lines(&super::trash::absolute(&shell.cwd, name), name);
    let (old, new) = match (read(old_name), read(new_name)) {
        (Ok(old), Ok(new)) => (old, new),
        (Err(why), _) | (_, Err(why)) if why.is_empty() => {
            let same = std::fs::read(super::trash::absolute(&shell.cwd, old_name)).ok()
                == std::fs::read(super::trash::absolute(&shell.cwd, new_name)).ok();
            if same {
                return Ok(0);
            }
            let text = tr(&format!("binary files {old_name} and {new_name} differ")).into_owned();
            writeln!(io.stdout, "{text}").map_err(io_error)?;
            return Ok(1);
        }
        (Err(why), _) | (_, Err(why)) => {
            writeln!(io.stderr, "{why}").map_err(io_error)?;
            return Ok(2);
        }
    };
    if old == new {
        return Ok(0);
    }
    let shown = hunks(rows(&old, &new, 1, 1));
    let text = format!("{}{}", look.title(old_name, new_name), look.draw(&shown));
    match io.stdout.write_all(text.as_bytes()) {
        Ok(()) => Ok(1),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(1),
        Err(error) => Err(io_error(error)),
    }
}

/// With `[diff] git_pager = true`, the variables that make git page
/// `git diff` and `git show` through `hdiff -u` (then `less` when there is
/// one): git reads config from `GIT_CONFIG_COUNT`/`KEY_n`/`VALUE_n`, so
/// `~/.gitconfig` stays as it is. Entries already in those variables keep
/// their places.
pub fn git_pager_vars(count: Option<&str>, binary: &str, less: bool) -> Vec<(String, String)> {
    let first: usize = count.and_then(|count| count.parse().ok()).unwrap_or(0);
    let mut pager = format!("{} -c 'hdiff -u --color'", super::quote(binary));
    if less {
        pager.push_str(" | less -FRX");
    }
    let mut vars = Vec::new();
    for (at, key) in ["pager.diff", "pager.show"].iter().enumerate() {
        vars.push((format!("GIT_CONFIG_KEY_{}", first + at), (*key).to_owned()));
        vars.push((format!("GIT_CONFIG_VALUE_{}", first + at), pager.clone()));
    }
    vars.push(("GIT_CONFIG_COUNT".to_owned(), (first + 2).to_string()));
    vars
}

/// Exports [`git_pager_vars`] when the config asks for it.
pub fn apply_git_pager(shell: &mut Shell) {
    let wanted = shell
        .config
        .section("diff")
        .and_then(|diff| diff.get("git_pager"))
        .and_then(toml::Value::as_bool)
        == Some(true);
    if !wanted {
        return;
    }
    let Ok(binary) = super::current_binary() else {
        return;
    };
    let path = shell.var("PATH").unwrap_or_default();
    let less = !crate::exec::path_hash::search_all("less", &path).is_empty();
    let count = shell.var("GIT_CONFIG_COUNT");
    for (name, value) in git_pager_vars(
        count.as_deref(),
        &crate::bytes::from_os(binary.as_os_str()),
        less,
    ) {
        shell.vars.export(&name, Some(&value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    /// Both sides rebuilt from the edits, and how many were not `Same`.
    fn check(old: &[char], new: &[char]) -> usize {
        let script = edits(old, new);
        let (mut a, mut b) = (0, 0);
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for edit in &script {
            match edit {
                Edit::Same => {
                    assert_eq!(old[a], new[b]);
                    left.push(old[a]);
                    right.push(new[b]);
                    a += 1;
                    b += 1;
                }
                Edit::Removed => {
                    left.push(old[a]);
                    a += 1;
                }
                Edit::Added => {
                    right.push(new[b]);
                    b += 1;
                }
            }
        }
        assert_eq!(left, old);
        assert_eq!(right, new);
        script.iter().filter(|edit| **edit != Edit::Same).count()
    }

    #[test]
    fn the_edits_are_a_shortest_script() {
        let chars = |text: &str| text.chars().collect::<Vec<char>>();
        // Myers' own example: ABCABBA to CBABAC takes 5 edits.
        assert_eq!(check(&chars("ABCABBA"), &chars("CBABAC")), 5);
        assert_eq!(check(&chars(""), &chars("abc")), 3);
        assert_eq!(check(&chars("abc"), &chars("")), 3);
        assert_eq!(check(&chars("same"), &chars("same")), 0);
        assert_eq!(check(&chars("kitten"), &chars("sitting")), 5);
        // Every pair of short strings over a small alphabet.
        let words: Vec<Vec<char>> = (0..81)
            .map(|n: u32| {
                (0..4)
                    .map(|at| ['a', 'b', 'c'][(n / 3u32.pow(at) % 3) as usize])
                    .collect()
            })
            .collect();
        for old in &words {
            for new in words.iter().step_by(7) {
                check(old, new);
            }
        }
    }

    #[test]
    fn a_changed_line_sits_beside_what_it_became() {
        let old = lines("a\nb\nc\nd");
        let new = lines("a\nB\nc\nd\ne");
        let rows = rows(&old, &new, 1, 1);
        assert_eq!(rows.len(), 5);
        assert!(
            matches!(&rows[1], Row::Changed(Some(a), Some(b)) if a.text == "b" && b.text == "B")
        );
        assert!(matches!(&rows[4], Row::Changed(None, Some(b)) if b.number == 5));
    }

    #[test]
    fn far_from_a_change_lines_are_left_out() {
        let old: Vec<String> = (1..=20).map(|n| n.to_string()).collect();
        let mut new = old.clone();
        new[1] = "two".to_owned();
        new[17] = "eighteen".to_owned();
        let shown = hunks(rows(&old, &new, 1, 1));
        // Lines 1-5 (change at 2), a gap, then 15-20 (change at 18).
        assert_eq!(shown.iter().filter(|row| row.is_none()).count(), 1);
        assert_eq!(shown.len(), 5 + 1 + 6);
    }

    #[test]
    fn narrow_screens_get_one_line_above_the_other() {
        let colors = Colors::default();
        let look = Look {
            colors: &colors,
            columns: 60,
        };
        let shown = hunks(rows(&lines("one\ntwo"), &lines("one\nthree"), 1, 1));
        assert_eq!(look.draw(&shown), "1 1   one\n2   - two\n  2 + three\n");
        let wide = Look {
            colors: &colors,
            columns: 101,
        };
        let drawn = wide.draw(&shown);
        let first = drawn.lines().next().unwrap();
        assert!(first.starts_with("1 one "), "{drawn}");
        assert!(first.contains(" │ 1 one"), "{drawn}");
        assert!(
            drawn.lines().nth(1).unwrap().ends_with("│ 2 three"),
            "{drawn}"
        );
    }

    #[test]
    fn the_part_that_changed_is_marked() {
        let old: Vec<char> = "let x = 1;".chars().collect();
        let new: Vec<char> = "let x = 2;".chars().collect();
        let (left, right) = emphasis(&old, &new).unwrap();
        assert_eq!(left.iter().position(|mark| *mark), Some(8));
        assert_eq!(right.iter().filter(|mark| **mark).count(), 1);
        let other: Vec<char> = "fn main() {}".chars().collect();
        assert!(emphasis(&old, &other).is_none());
        let colors = Colors::fallback();
        let (painted, used) = paint(&new, Some(&right), 40, "31", &colors);
        assert_eq!(used, 10);
        assert_eq!(painted, "\x1b[31mlet x = \x1b[7m2\x1b[27m;\x1b[0m");
        let (cut, used) = paint(&new, None, 5, "", &Colors::default());
        assert_eq!((cut.as_str(), used), ("let …", 5));
    }

    #[test]
    fn a_unified_diff_is_drawn_and_the_rest_passes_through() {
        let diff = "commit abc\n\
            diff --git a/x.txt b/x.txt\n\
            index 1..2 100644\n\
            \x1b[1m--- a/x.txt\x1b[m\n\
            +++ b/x.txt\n\
            @@ -1,3 +1,3 @@\n \
            one\n\
            -two\n\
            +TWO\n \
            three\n\
            \\ No newline at end of file\n\
            after\n";
        let colors = Colors::default();
        let look = Look {
            colors: &colors,
            columns: 60,
        };
        let mut out = Vec::new();
        assert!(from_unified(diff.as_bytes(), &look, &mut out).unwrap());
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "commit abc\nx.txt\n1 1   one\n2   - two\n  2 + TWO\n3 3   three\nafter\n"
        );
    }

    #[test]
    fn a_dot_line_only_goes_between_two_hunks_of_one_file() {
        let diff = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+A\n@@ -9 +9 @@\n-b\n+B\n\
                    --- a/y\n+++ b/y\n@@ -1 +1 @@\n-c\n+C\n";
        let colors = Colors::default();
        let look = Look {
            colors: &colors,
            columns: 60,
        };
        let mut out = Vec::new();
        assert!(from_unified(diff.as_bytes(), &look, &mut out).unwrap());
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "x\n1   - a\n  1 + A\n⋯\n9   - b\n  9 + B\ny\n1   - c\n  1 + C\n"
        );
    }

    #[test]
    fn git_pages_through_hdiff_after_entries_already_there() {
        let vars = git_pager_vars(Some("1"), "/opt/hz ksh", true);
        assert_eq!(
            vars[0],
            ("GIT_CONFIG_KEY_1".to_owned(), "pager.diff".to_owned())
        );
        assert_eq!(vars[1].1, "'/opt/hz ksh' -c 'hdiff -u --color' | less -FRX");
        assert_eq!(vars[2].0, "GIT_CONFIG_KEY_2");
        assert_eq!(vars[4], ("GIT_CONFIG_COUNT".to_owned(), "3".to_owned()));
        assert_eq!(
            git_pager_vars(None, "hzksh", false)[1].1,
            "hzksh -c 'hdiff -u --color'"
        );
    }
}
