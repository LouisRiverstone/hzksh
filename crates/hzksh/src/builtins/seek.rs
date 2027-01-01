//! `seek [-i] PATTERN [FOLDER]`: a regex looked for in the project's files,
//! the ones `loc` counts (what git lists, so `.gitignore` is followed;
//! elsewhere everything but hidden folders), binary files left out. At a
//! terminal the matches go into the picker with the lines around each
//! beside it, and Enter opens the editor on that line; piped, they are
//! printed as `file:line:text`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use regex::bytes::{Regex, RegexBuilder};

use super::{io_error, loc, rx};
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: seek [-i] PATTERN [FOLDER]";
/// Matches given, at most.
const MAX_MATCHES: usize = 2000;
/// A line is searched up to here; the rest is read past without being kept.
const LINE_KEPT: u64 = 64 * 1024;
/// Characters of a line shown in the list and beside it.
const SHOWN: usize = 200;
/// Lines shown beside the list before and after the match.
const BEFORE: usize = 4;
const AFTER: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Options {
    ignore_case: bool,
    pattern: String,
    folder: Option<String>,
}

fn parse_args(args: &[String]) -> Result<Options, ShellError> {
    let usage = || ShellError::new("BUILTIN_USAGE", USAGE);
    let mut ignore_case = false;
    let mut words = Vec::new();
    let mut options = true;
    for arg in args.iter().skip(1) {
        match arg.as_str() {
            "--" if options => options = false,
            "-i" if options => ignore_case = true,
            other if options && other.len() > 1 && other.starts_with('-') => return Err(usage()),
            other => words.push(other.to_owned()),
        }
    }
    if words.is_empty() || words.len() > 2 {
        return Err(usage());
    }
    let mut words = words.into_iter();
    Ok(Options {
        ignore_case,
        pattern: words.next().ok_or_else(usage)?,
        folder: words.next(),
    })
}

/// The pattern compiled, or what to tell about it: the column, with a `^`
/// under it.
fn compile(pattern: &str, ignore_case: bool) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|error| {
            let (column, reason) = rx::error_place(&error.to_string());
            let Some(column) = column else {
                return tr(&format!("seek: {pattern}: not a valid pattern: {reason}")).into_owned();
            };
            let message = tr(&format!(
                "seek: not a valid pattern at column {column}: {reason}"
            ))
            .into_owned();
            format!("{message}\n  {pattern}\n  {}^", " ".repeat(column - 1))
        })
}

/// The next line of `reader` into `line`, without its end; `false` at the
/// end of the input.
fn next_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> std::io::Result<bool> {
    line.clear();
    if reader.by_ref().take(LINE_KEPT).read_until(b'\n', line)? == 0 {
        return Ok(false);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    } else {
        reader.skip_until(b'\n')?;
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(true)
}

/// A reader of a regular file that is not binary (no zero byte in its
/// first piece).
pub(super) fn text_file(path: &Path) -> Option<BufReader<std::fs::File>> {
    // Links are left out, and a pipe would wait for a writer.
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut reader = BufReader::with_capacity(64 * 1024, std::fs::File::open(path).ok()?);
    if reader.fill_buf().ok()?.contains(&0) {
        return None;
    }
    Some(reader)
}

/// The files under `root`, in the order of their names.
pub(super) fn files(root: &Path) -> Vec<PathBuf> {
    let mut files = loc::git_files(root).unwrap_or_else(|| loc::walk(root));
    files.sort();
    // git lists a file in conflict once for each side.
    files.dedup();
    files
}

/// Gives `found` each matching line of `files`, named below `folder` as it
/// was typed, until it says to stop or Ctrl+C.
fn search(
    files: &[PathBuf],
    root: &Path,
    folder: Option<&str>,
    regex: &Regex,
    mut found: impl FnMut(&Path, usize, &[u8]) -> Result<bool, ShellError>,
) -> Result<(), ShellError> {
    let mut line = Vec::new();
    for path in files {
        if jobs::interrupted() {
            return Ok(());
        }
        let Some(mut reader) = text_file(path) else {
            continue;
        };
        let below = path.strip_prefix(root).unwrap_or(path);
        let name = folder.map_or_else(|| below.to_path_buf(), |f| Path::new(f).join(below));
        let mut number = 0;
        while next_line(&mut reader, &mut line).unwrap_or(false) {
            number += 1;
            if regex.is_match(&line) && !found(&name, number, &line)? {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// A line as the list shows it: cut, and with nothing a terminal would obey.
fn shown(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .take(SHOWN)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The lines around line `at` of `path`, that one marked with `+` (green in
/// the picker); the others indented, so none reads as a diff.
fn around(path: &Path, at: usize) -> Vec<String> {
    let Some(mut reader) = text_file(path) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    let mut line = Vec::new();
    let mut number = 0;
    while number < at + AFTER && next_line(&mut reader, &mut line).unwrap_or(false) {
        number += 1;
        if number + BEFORE < at {
            continue;
        }
        let mark = if number == at { '+' } else { ' ' };
        lines.push(format!("{mark} {number:>4}  {}", shown(&line)));
    }
    lines
}

/// The command that opens `file` at `line` with `editor`.
fn editor_line(editor: &str, file: &str, line: usize) -> String {
    let program = editor
        .split_whitespace()
        .next()
        .and_then(|word| word.rsplit('/').next())
        .unwrap_or_default();
    let file = match file.starts_with('-') {
        true => format!("./{file}"),
        false => file.to_owned(),
    };
    match program {
        "code" | "codium" | "code-insiders" | "cursor" => {
            format!("{editor} -g {}", super::quote(&format!("{file}:{line}")))
        }
        _ => format!("{editor} +{line} {}", super::quote(&file)),
    }
}

fn stopped_note(io: &mut StdIo) -> Result<(), ShellError> {
    let note = tr(&format!("seek: stopped at the first {MAX_MATCHES} matches")).into_owned();
    writeln!(io.stderr, "{note}").map_err(io_error)
}

fn print(
    io: &mut StdIo,
    files: &[PathBuf],
    root: &Path,
    folder: Option<&str>,
    regex: &Regex,
) -> Result<i32, ShellError> {
    let mut count = 0;
    let mut more = false;
    search(files, root, folder, regex, |name, number, line| {
        if count == MAX_MATCHES {
            more = true;
            return Ok(false);
        }
        count += 1;
        let mut out = name.as_os_str().as_encoded_bytes().to_vec();
        out.extend_from_slice(format!(":{number}:").as_bytes());
        out.extend_from_slice(line);
        out.push(b'\n');
        match io.stdout.write_all(&out) {
            Ok(()) => Ok(true),
            // The reader went away (`| head`): done, as `grep` would be.
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
            Err(error) => Err(io_error(error)),
        }
    })?;
    if more {
        stopped_note(io)?;
    }
    Ok(if count == 0 { 1 } else { 0 })
}

pub fn seek(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let options = parse_args(args)?;
    let regex = match compile(&options.pattern, options.ignore_case) {
        Ok(regex) => regex,
        Err(message) => {
            writeln!(io.stderr, "{message}").map_err(io_error)?;
            return Ok(2);
        }
    };
    let folder = options.folder.as_deref();
    let root = super::trash::absolute(&shell.cwd, folder.unwrap_or("."));
    if !root.is_dir() {
        let name = folder.unwrap_or(".");
        let why = tr(&format!("seek: {name} is not a folder")).into_owned();
        writeln!(io.stderr, "{why}").map_err(io_error)?;
        return Ok(2);
    }
    let files = files(&root);
    if !crate::picker::at_terminal(io) {
        let status = print(io, &files, &root, folder, &regex)?;
        return Ok(match jobs::interrupted() {
            true => jobs::STATUS_INTERRUPTED,
            false => status,
        });
    }
    let mut items = Vec::new();
    let mut places: HashMap<String, (String, usize)> = HashMap::new();
    let mut more = false;
    search(&files, &root, folder, &regex, |name, number, line| {
        if items.len() == MAX_MATCHES {
            more = true;
            return Ok(false);
        }
        let name = name.to_string_lossy().into_owned();
        let value = format!(
            "{}:{number}: {}",
            shown(name.as_bytes()),
            shown(line).trim()
        );
        places.insert(value.clone(), (name, number));
        items.push(hzksh_api::PickItem::new(value));
        Ok(true)
    })?;
    if jobs::interrupted() {
        return Ok(jobs::STATUS_INTERRUPTED);
    }
    if items.is_empty() {
        let none = tr("seek: no match").into_owned();
        writeln!(io.stderr, "{none}").map_err(io_error)?;
        return Ok(1);
    }
    if more {
        stopped_note(io)?;
    }
    let pick = hzksh_api::Pick {
        title: "seek".to_owned(),
        items,
        ..hzksh_api::Pick::default()
    };
    let cwd = shell.cwd.clone();
    let preview = |value: &str| {
        places
            .get(value)
            .map(|(file, line)| around(&cwd.join(file), *line))
            .unwrap_or_default()
    };
    let chosen = crate::picker::run_with_preview(pick, &cwd, &preview);
    let Some((file, line)) = chosen
        .and_then(|values| values.into_iter().next())
        .and_then(|value| places.get(&value))
    else {
        return Ok(1);
    };
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|name| hzksh_api::Shell::var(shell, name))
        .find(|editor| !editor.trim().is_empty())
        .unwrap_or_else(|| "vi".to_owned());
    let command = editor_line(&editor, file, *line);
    io.stdout.flush().map_err(io_error)?;
    Ok(crate::exec::run_line(shell, &command))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn options_and_the_end_of_them() {
        let options = parse_args(&args(&["seek", "-i", "--", "-x", "src"])).unwrap();
        assert!(options.ignore_case);
        assert_eq!(options.pattern, "-x");
        assert_eq!(options.folder.as_deref(), Some("src"));
        for bad in [
            &["seek"][..],
            &["seek", "-z", "a"],
            &["seek", "a", "b", "c"],
        ] {
            assert!(parse_args(&args(bad)).is_err());
        }
    }

    #[test]
    fn a_bad_pattern_says_its_column() {
        let message = compile("ab(", false).unwrap_err();
        assert!(message.contains("column 3"), "{message}");
        assert!(message.ends_with("\n  ab(\n    ^"), "{message}");
    }

    #[test]
    fn matches_are_named_as_typed_and_binaries_left_out() {
        let dir = crate::fsx::private_temp_dir("seek").unwrap();
        std::fs::create_dir_all(dir.join("src/.hidden")).unwrap();
        std::fs::write(dir.join("src/b.rs"), "one\r\nTwo\n").unwrap();
        std::fs::write(dir.join("src/a.rs"), "two").unwrap();
        std::fs::write(dir.join("src/.hidden/c"), "two").unwrap();
        std::fs::write(dir.join("src/bin"), b"two\0").unwrap();
        let root = dir.join("src");
        let regex = compile("^two$", true).unwrap();
        let mut found = Vec::new();
        search(
            &files(&root),
            &root,
            Some("src"),
            &regex,
            |name, at, line| {
                found.push(format!("{}:{at}:{}", name.display(), shown(line)));
                Ok(true)
            },
        )
        .unwrap();
        assert_eq!(found, ["src/a.rs:1:two", "src/b.rs:2:Two"]);
        assert_eq!(
            around(&root.join("b.rs"), 2),
            ["     1  one", "+    2  Two"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_long_line_is_cut_and_the_next_one_still_counted() {
        let mut text = vec![b'a'; LINE_KEPT as usize + 10];
        text.extend_from_slice(b"\nnext\n");
        let mut reader = BufReader::new(&text[..]);
        let mut line = Vec::new();
        assert!(next_line(&mut reader, &mut line).unwrap());
        assert_eq!(line.len(), LINE_KEPT as usize);
        assert!(next_line(&mut reader, &mut line).unwrap());
        assert_eq!(line, b"next");
        assert!(!next_line(&mut reader, &mut line).unwrap());
    }

    #[test]
    fn each_editor_gets_the_line_its_way() {
        assert_eq!(editor_line("vim", "a.rs", 3), "vim +3 a.rs");
        assert_eq!(
            editor_line("/usr/bin/code -w", "a b", 3),
            "/usr/bin/code -w -g 'a b:3'"
        );
        assert_eq!(editor_line("nano", "-x", 1), "nano +1 ./-x");
    }
}
