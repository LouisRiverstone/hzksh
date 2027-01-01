//! `chars [FILE...]` / `cmd | chars`: what does not show in a text and
//! breaks scripts and configs: `\r`, a byte order mark, no-break and zero
//! width spaces, direction marks, controls, bytes that are not UTF-8 and
//! the curly quotes and dashes that come from documents. Nothing is changed.

use std::io::{BufRead, BufReader, Read, Write};

use hzksh_api::ui::{Colors, Role};

use super::dupes::on_screen;
use super::io_error;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: chars [FILE...] or cmd | chars";

/// Lines with something shown for each file at a terminal.
const MAX_SHOWN: usize = 200;

/// Characters of a line shown at a terminal, around the first finding.
const LINE_SHOWN: usize = 200;

/// A longer line is not read: memory stays bounded.
const LINE_KEPT: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Cr,
    Bom,
    Nbsp,
    Invisible(char),
    Control(char),
    InvalidUtf8(u8),
    Lookalike(char),
    TrailingSpace,
}

#[derive(Debug, PartialEq, Eq)]
struct Finding {
    /// From 1, in characters; a byte that is not UTF-8 counts as one.
    column: usize,
    kind: Kind,
}

/// The characters of `line`, a byte that is not UTF-8 as U+FFFD with the
/// byte at the same place in the second list.
fn decode(line: &[u8]) -> (Vec<char>, Vec<(usize, u8)>) {
    let (mut chars, mut invalid) = (Vec::new(), Vec::new());
    for chunk in line.utf8_chunks() {
        chars.extend(chunk.valid().chars());
        for byte in chunk.invalid() {
            invalid.push((chars.len(), *byte));
            chars.push('\u{fffd}');
        }
    }
    (chars, invalid)
}

/// What is suspect in one line, given without its `\n`, in column order.
fn scan_line(line: &[u8], number: usize) -> Vec<Finding> {
    let (chars, invalid) = decode(line);
    let text: String = chars.iter().collect();
    let hidden = crate::guard::hidden_characters(&text);
    let mut hidden = hidden.iter().map(|(at, _)| *at).peekable();
    let mut invalid = invalid.into_iter().peekable();
    // The `\r` of a CRLF ending does not hide the spaces before it.
    let end = chars.len() - usize::from(chars.last() == Some(&'\r'));
    let trailing = chars[..end]
        .iter()
        .rposition(|c| !matches!(c, ' ' | '\t'))
        .map_or(0, |at| at + 1);
    let mut found = Vec::new();
    for (at, &c) in chars.iter().enumerate() {
        let is_hidden = hidden.next_if_eq(&at).is_some();
        let kind = match c {
            _ if invalid.peek().is_some_and(|(place, _)| *place == at) => {
                invalid.next().map(|(_, byte)| Kind::InvalidUtf8(byte))
            }
            '\r' => Some(Kind::Cr),
            '\u{feff}' if number == 1 && at == 0 => Some(Kind::Bom),
            '\u{a0}' => Some(Kind::Nbsp),
            '\u{2013}' | '\u{2014}' | '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}' => {
                Some(Kind::Lookalike(c))
            }
            _ if !is_hidden => None,
            _ if c.is_control() => Some(Kind::Control(c)),
            // The letters of another alphabet inside a Latin word.
            _ if c.is_alphabetic() => Some(Kind::Lookalike(c)),
            _ => Some(Kind::Invisible(c)),
        };
        if at == trailing && trailing < end {
            found.push(Finding {
                column: at + 1,
                kind: Kind::TrailingSpace,
            });
        }
        if let Some(kind) = kind {
            found.push(Finding {
                column: at + 1,
                kind,
            });
        }
    }
    found
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Summary {
    lf: usize,
    crlf: usize,
    /// A `\r` that does not end a line.
    cr: usize,
    bom: bool,
    nbsp: usize,
    invisible: usize,
    control: usize,
    invalid: usize,
    lookalike: usize,
    trailing_lines: usize,
    no_final_newline: bool,
}

impl Summary {
    /// Counts a line: its findings and whether a `\n` ended it.
    fn add(&mut self, line: &[u8], found: &[Finding], ended: bool) {
        let crlf = ended && line.ends_with(b"\r");
        self.crlf += usize::from(crlf);
        self.lf += usize::from(ended && !crlf);
        self.no_final_newline |= !ended;
        let mut crs = 0;
        for finding in found {
            match finding.kind {
                Kind::Cr => crs += 1,
                Kind::Bom => self.bom = true,
                Kind::Nbsp => self.nbsp += 1,
                Kind::Invisible(_) => self.invisible += 1,
                Kind::Control(_) => self.control += 1,
                Kind::InvalidUtf8(_) => self.invalid += 1,
                Kind::Lookalike(_) => self.lookalike += 1,
                Kind::TrailingSpace => self.trailing_lines += 1,
            }
        }
        self.cr += crs - usize::from(crlf);
    }

    /// Something that breaks a script or a config.
    fn suspect(&self) -> bool {
        self.crlf + self.cr + self.nbsp + self.invisible + self.control > 0
            || self.bom
            || self.invalid + self.lookalike > 0
    }

    fn text(&self) -> String {
        let endings: Vec<String> = [(self.crlf, "CRLF"), (self.lf, "LF"), (self.cr, "CR")]
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, name)| format!("{count} {name}"))
            .collect();
        let mut parts = Vec::new();
        if !endings.is_empty() {
            let line = format!("line endings: {}", endings.join(", "));
            parts.push(tr(&line).into_owned());
        }
        if self.bom {
            parts.push("BOM".to_owned());
        }
        for (count, one, many) in [
            (self.nbsp, "1 no-break space", "no-break spaces"),
            (
                self.invisible,
                "1 invisible character",
                "invisible characters",
            ),
            (self.control, "1 control character", "control characters"),
            (
                self.invalid,
                "1 byte that is not UTF-8",
                "bytes that are not UTF-8",
            ),
            (
                self.lookalike,
                "1 lookalike character",
                "lookalike characters",
            ),
        ] {
            match count {
                0 => {}
                1 => parts.push(tr(one).into_owned()),
                _ => parts.push(tr(&format!("{count} {many}")).into_owned()),
            }
        }
        match self.trailing_lines {
            0 => {}
            1 => parts.push(tr("trailing spaces on 1 line").into_owned()),
            count => {
                let line = format!("trailing spaces on {count} lines");
                parts.push(tr(&line).into_owned());
            }
        }
        if self.no_final_newline {
            parts.push(tr("no newline at the end").into_owned());
        }
        parts.join(" · ")
    }
}

/// `file:line:column: kind` for each finding; the kinds are not translated.
fn render_pipe(out: &mut Vec<u8>, name: &str, number: usize, found: &[Finding]) {
    for Finding { column, kind } in found {
        let kind = match kind {
            Kind::Cr => "cr".to_owned(),
            Kind::Bom => "bom".to_owned(),
            Kind::Nbsp => "nbsp".to_owned(),
            Kind::Invisible(c) => format!("invisible U+{:04X}", *c as u32),
            Kind::Control(c) => format!("control 0x{:02X}", *c as u32),
            Kind::InvalidUtf8(byte) => format!("invalid-utf8 0x{byte:02X}"),
            Kind::Lookalike(c) => format!("lookalike U+{:04X}", *c as u32),
            Kind::TrailingSpace => "trailing-space".to_owned(),
        };
        let line = format!("{name}:{number}:{column}: {kind}\n");
        out.extend_from_slice(line.as_bytes());
    }
}

/// The line with each finding made visible.
fn render_line(
    out: &mut Vec<u8>,
    line: &[u8],
    number: usize,
    found: &[Finding],
    colors: &Colors,
    ascii: bool,
) {
    let (chars, _) = decode(line);
    let mut marks = found
        .iter()
        .filter(|f| f.kind != Kind::TrailingSpace)
        .peekable();
    let trailing = found
        .iter()
        .find(|f| f.kind == Kind::TrailingSpace)
        .map(|f| f.column - 1);
    let first = found.first().map_or(0, |f| f.column - 1);
    let from = first.saturating_sub(LINE_SHOWN / 2);
    let to = chars.len().min(from + LINE_SHOWN);
    let mut text = colors.paint(Role::Muted, &format!("{number:>6}  "));
    if from > 0 {
        text.push('…');
    }
    while marks.next_if(|f| f.column <= from).is_some() {}
    for (at, &c) in chars.iter().enumerate().take(to).skip(from) {
        let space = trailing.is_some_and(|start| at >= start);
        let mark = marks.next_if(|f| f.column == at + 1).map(|f| match f.kind {
            Kind::Cr if ascii => "<CR>".to_owned(),
            Kind::Cr => "␍".to_owned(),
            Kind::Bom => "<BOM>".to_owned(),
            Kind::Nbsp => "<NBSP>".to_owned(),
            Kind::Control(c) if c.is_ascii() => format!("^{}", (c as u8 ^ 0x40) as char),
            Kind::Control(c) | Kind::Invisible(c) => format!("<U+{:04X}>", c as u32),
            Kind::InvalidUtf8(byte) => format!("<\\x{byte:02X}>"),
            Kind::Lookalike(c) => c.to_string(),
            Kind::TrailingSpace => String::new(),
        });
        match (mark, c) {
            (Some(mark), _) => text.push_str(&colors.paint(Role::Error, &mark)),
            (None, ' ') if space => {
                let dot = if ascii { "." } else { "·" };
                text.push_str(&colors.paint(Role::Error, dot));
            }
            (None, '\t') => {
                let role = if space { Role::Error } else { Role::Muted };
                text.push_str(&colors.paint(role, if ascii { ">" } else { "→" }));
            }
            (None, c) => text.push(c),
        }
    }
    if to < chars.len() {
        text.push('…');
    }
    text.push('\n');
    out.extend_from_slice(text.as_bytes());
}

struct Look {
    /// `None` into a pipe.
    colors: Option<Colors>,
    ascii: bool,
}

/// Why a source was not read to the end.
enum Stop {
    Read(std::io::Error),
    Write(std::io::Error),
    Binary,
    LongLine,
    Interrupted,
}

/// Reads `input` line by line, writing what it finds.
fn check(
    input: &mut impl BufRead,
    name: &str,
    look: &Look,
    out: &mut dyn Write,
) -> Result<Summary, Stop> {
    if input.fill_buf().map_err(Stop::Read)?.contains(&0) {
        return Err(Stop::Binary);
    }
    let mut summary = Summary::default();
    let (mut line, mut text) = (Vec::new(), Vec::new());
    let (mut number, mut shown, mut more) = (0, 0, 0);
    loop {
        if jobs::interrupted() {
            return Err(Stop::Interrupted);
        }
        // Not cleared on `Interrupted`: the part already read stays.
        match input.by_ref().take(LINE_KEPT).read_until(b'\n', &mut line) {
            Ok(0) if line.is_empty() => break,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Stop::Read(error)),
        }
        let ended = line.last() == Some(&b'\n');
        if ended {
            line.pop();
        } else if line.len() as u64 >= LINE_KEPT {
            return Err(Stop::LongLine);
        }
        number += 1;
        let found = scan_line(&line, number);
        summary.add(&line, &found, ended);
        if !found.is_empty() {
            match &look.colors {
                None => render_pipe(&mut text, name, number, &found),
                Some(colors) if shown < MAX_SHOWN => {
                    if shown == 0 {
                        let title = format!("{}\n", colors.paint(Role::Accent, name));
                        text.extend_from_slice(title.as_bytes());
                    }
                    shown += 1;
                    render_line(&mut text, &line, number, &found, colors, look.ascii);
                }
                Some(_) => more += 1,
            }
            out.write_all(&text).map_err(Stop::Write)?;
            text.clear();
        }
        line.clear();
    }
    if let Some(colors) = &look.colors {
        if shown == 0 {
            let title = format!("{}\n", colors.paint(Role::Accent, name));
            text.extend_from_slice(title.as_bytes());
        }
        if more > 0 {
            let line = format!("… {more} more lines");
            let line = format!("{}\n", colors.paint(Role::Muted, &tr(&line)));
            text.extend_from_slice(line.as_bytes());
        }
        let total = summary.text();
        if !total.is_empty() {
            let line = format!("{}\n", colors.paint(Role::Muted, &total));
            text.extend_from_slice(line.as_bytes());
        }
        out.write_all(&text).map_err(Stop::Write)?;
    }
    Ok(summary)
}

/// The files named (`-` is the input); `None` for an unknown option.
fn parse(args: &[String]) -> Option<Vec<&str>> {
    let mut files = Vec::new();
    let mut options = true;
    for arg in args {
        match arg.as_str() {
            "--" if options => options = false,
            "-" => files.push("-"),
            other if options && other.starts_with('-') => return None,
            other => files.push(other),
        }
    }
    Some(files)
}

pub fn chars(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut files = parse(&args[1..]).unwrap_or_default();
    let unknown = parse(&args[1..]).is_none();
    if files.is_empty() && !unknown {
        files.push("-");
    }
    // Nothing piped in: say how to use it instead of waiting for typing.
    if unknown || (io.stdin_tty() && files.contains(&"-")) {
        writeln!(io.stderr, "{}", tr(USAGE)).map_err(io_error)?;
        return Ok(2);
    }
    let color = io.tty() && crate::error::no_color_unset();
    let look = Look {
        colors: color.then(|| Colors::new(&*shell, true)),
        ascii: crate::theme::current_icons().mode == crate::theme::IconMode::Ascii,
    };
    let (mut suspect, mut failed) = (false, false);
    for given in files {
        let name = on_screen(&crate::bytes::path(given));
        let mut out = std::io::BufWriter::new(&mut io.stdout);
        let checked = match given {
            "-" => check(&mut BufReader::new(&mut io.stdin), &name, &look, &mut out),
            _ => match std::fs::File::open(shell.cwd.join(crate::bytes::path(given))) {
                Ok(file) => check(&mut BufReader::new(file), &name, &look, &mut out),
                Err(error) => Err(Stop::Read(error)),
            },
        };
        let checked = match out.flush() {
            Ok(()) => checked,
            Err(error) => Err(Stop::Write(error)),
        };
        drop(out);
        let why = match checked {
            Ok(summary) => {
                suspect |= summary.suspect();
                continue;
            }
            // The reader went away (`| head`): it only stops once something
            // was found.
            Err(Stop::Write(error)) if error.kind() == std::io::ErrorKind::BrokenPipe => {
                return Ok(1);
            }
            Err(Stop::Write(error)) => return Err(io_error(error)),
            Err(Stop::Interrupted) => return Ok(jobs::STATUS_INTERRUPTED),
            Err(Stop::Binary) => format!("chars: {name} looks binary, skipped"),
            Err(Stop::LongLine) => {
                failed = true;
                format!("chars: {name}: line too long, not read further")
            }
            Err(Stop::Read(error)) => {
                failed = true;
                format!("chars: {name}: {error}")
            }
        };
        writeln!(io.stderr, "{}", tr(&why)).map_err(io_error)?;
    }
    Ok(match (failed, suspect) {
        (true, _) => 2,
        (false, true) => 1,
        _ => 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(line: &[u8], number: usize) -> Vec<(usize, Kind)> {
        scan_line(line, number)
            .into_iter()
            .map(|f| (f.column, f.kind))
            .collect()
    }

    fn checked(input: &[u8], colors: Option<Colors>) -> (String, Summary) {
        let look = Look {
            colors,
            ascii: false,
        };
        let mut out = Vec::new();
        let Ok(summary) = check(&mut &input[..], "f", &look, &mut out) else {
            panic!("not read");
        };
        (String::from_utf8(out).unwrap(), summary)
    }

    #[test]
    fn each_kind_with_its_column() {
        assert_eq!(
            kinds("\u{feff}é\u{a0}\u{200b}\u{7}\u{201c}\u{2014}".as_bytes(), 1),
            [
                (1, Kind::Bom),
                (3, Kind::Nbsp),
                (4, Kind::Invisible('\u{200b}')),
                (5, Kind::Control('\u{7}')),
                (6, Kind::Lookalike('\u{201c}')),
                (7, Kind::Lookalike('\u{2014}')),
            ]
        );
        assert_eq!(
            kinds("\u{feff}".as_bytes(), 2),
            [(1, Kind::Invisible('\u{feff}'))]
        );
        assert_eq!(
            kinds(b"a\xffb  \r", 1),
            [
                (2, Kind::InvalidUtf8(0xff)),
                (4, Kind::TrailingSpace),
                (6, Kind::Cr)
            ]
        );
        assert_eq!(
            kinds("p\u{430}y".as_bytes(), 1),
            [(2, Kind::Lookalike('\u{430}'))]
        );
        assert_eq!(kinds("\tplain é €".as_bytes(), 1), []);
    }

    #[test]
    fn pipe_lines_endings_and_what_is_suspect() {
        let (out, summary) = checked(b"a\r\nb\rc\nd \ne", None);
        assert_eq!(out, "f:1:2: cr\nf:2:2: cr\nf:3:2: trailing-space\n");
        assert_eq!(
            (summary.crlf, summary.lf, summary.cr, summary.trailing_lines),
            (1, 2, 1, 1)
        );
        assert!(summary.no_final_newline && summary.suspect());
        assert_eq!(
            summary.text(),
            "line endings: 1 CRLF, 2 LF, 1 CR · trailing spaces on 1 line · no newline at the end"
        );
        let (out, summary) = checked(b"clean \nfile", None);
        assert_eq!(out, "f:1:6: trailing-space\n");
        assert!(!summary.suspect());
        assert_eq!(checked(b"ok\n", None).0, "");
    }

    #[test]
    fn a_terminal_shows_the_marks_and_stops_at_the_limit() {
        let colors = Colors::fallback();
        let (out, _) = checked(b"x\t \r\n", Some(colors.clone()));
        assert!(
            out.contains(&colors.paint(Role::Error, "␍").to_string()),
            "{out}"
        );
        assert!(out.contains(&colors.paint(Role::Error, "·").to_string()));
        let many = "\r\n".repeat(MAX_SHOWN + 3);
        let (out, _) = checked(many.as_bytes(), Some(colors));
        assert!(out.contains("… 3 more lines"), "{out}");
        assert_eq!(out.lines().count(), MAX_SHOWN + 3);
    }

    #[test]
    fn files_and_no_options() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse(&args(&["a", "-", "--", "-x"])),
            Some(vec!["a", "-", "-x"])
        );
        assert_eq!(parse(&args(&["-x"])), None);
    }
}
