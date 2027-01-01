//! `replace [-i] [-F] [-n] [-y] PATTERN REPLACEMENT [PATH...]`: the other
//! half of `seek`. A regex swapped in every file of the project, shown first
//! as a diff and asked about, with copies kept for `undo`. Away from a
//! terminal nothing is written without `-y`.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use hzksh_api::ui::{Colors, Role};
use regex::bytes::{Regex, RegexBuilder};

use super::hdiff::{self, Look, Row};
use super::{ask, dupes, io_error, rx, seek, undo};
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: replace [-i] [-F] [-n] [-y] PATTERN REPLACEMENT [PATH...]";
/// Files changed at once, at most.
const MAX_FILES: usize = 2000;
/// A bigger file is left alone.
const BIGGEST: u64 = 10 * 1024 * 1024;
/// Old and new contents held at once, at most.
const MAX_HELD: usize = 256 * 1024 * 1024;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Options {
    ignore_case: bool,
    literal: bool,
    dry_run: bool,
    yes: bool,
    pattern: String,
    replacement: String,
    paths: Vec<String>,
}

fn parse(args: &[String]) -> Result<Options, ShellError> {
    let usage = || ShellError::new("BUILTIN_USAGE", USAGE);
    let mut options = Options::default();
    let mut words = Vec::new();
    let mut flags = true;
    for arg in args.iter().skip(1) {
        match arg.as_str() {
            "--" if flags => flags = false,
            other if flags && other.len() > 1 && other.starts_with('-') => {
                for flag in other.chars().skip(1) {
                    match flag {
                        'i' => options.ignore_case = true,
                        'F' => options.literal = true,
                        'n' => options.dry_run = true,
                        'y' => options.yes = true,
                        _ => return Err(usage()),
                    }
                }
            }
            other => words.push(other.to_owned()),
        }
    }
    let mut words = words.into_iter();
    options.pattern = words.next().ok_or_else(usage)?;
    options.replacement = words.next().ok_or_else(usage)?;
    options.paths = words.collect();
    Ok(options)
}

/// The pattern compiled, or what to tell about it. `^` and `$` are the ends
/// of each line, `\r\n` included.
fn compile(options: &Options) -> Result<Regex, String> {
    let pattern = &options.pattern;
    let source = match options.literal {
        true => regex::escape(pattern),
        false => pattern.clone(),
    };
    RegexBuilder::new(&source)
        .case_insensitive(options.ignore_case)
        .multi_line(true)
        .crlf(true)
        .build()
        .map_err(|error| {
            let (column, reason) = rx::error_place(&error.to_string());
            let Some(column) = column else {
                return tr(&format!(
                    "replace: {pattern}: not a valid pattern: {reason}"
                ))
                .into_owned();
            };
            let message = tr(&format!(
                "replace: not a valid pattern at column {column}: {reason}"
            ))
            .into_owned();
            format!("{message}\n  {pattern}\n  {}^", " ".repeat(column - 1))
        })
}

/// `old` with every match swapped, and how many there were.
fn swap(regex: &Regex, replacement: &[u8], literal: bool, old: &[u8]) -> (Vec<u8>, usize) {
    let mut new = Vec::with_capacity(old.len());
    let (mut last, mut count) = (0, 0);
    for found in regex.captures_iter(old) {
        let Some(whole) = found.get(0) else { continue };
        // `^` and `$` also match past the final newline, where there is no
        // line.
        let past_the_end = whole.is_empty()
            && whole.start() == old.len()
            && (old.is_empty() || old.ends_with(b"\n"));
        if past_the_end {
            continue;
        }
        new.extend_from_slice(&old[last..whole.start()]);
        match literal {
            true => new.extend_from_slice(replacement),
            false => found.expand(replacement, &mut new),
        }
        last = whole.end();
        count += 1;
    }
    new.extend_from_slice(&old[last..]);
    (new, count)
}

/// A file that is going to change.
#[derive(Debug)]
struct Change {
    /// Where it is.
    path: PathBuf,
    /// As it is shown: below the folder as it was typed.
    name: PathBuf,
    old: Vec<u8>,
    new: Vec<u8>,
    count: usize,
}

#[derive(Debug, Default)]
struct Plan {
    changes: Vec<Change>,
    too_big: usize,
    /// There were more files than one run takes.
    stopped: bool,
}

/// The contents of a text file within the size taken; `Err(true)` when it
/// is too big.
fn contents(path: &Path) -> Result<Vec<u8>, bool> {
    let mut reader = seek::text_file(path).ok_or(false)?;
    if path.symlink_metadata().map_err(|_| false)?.len() > BIGGEST {
        return Err(true);
    }
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).map_err(|_| false)?;
    // `text_file` only looked at the first piece.
    match bytes.contains(&0) {
        true => Err(false),
        false => Ok(bytes),
    }
}

/// What would change in `files` (`(where, shown as)`).
fn plan(regex: &Regex, options: &Options, files: &[(PathBuf, PathBuf)]) -> Plan {
    let mut plan = Plan::default();
    let mut held = 0;
    for (path, name) in files {
        if jobs::interrupted() {
            break;
        }
        let old = match contents(path) {
            Ok(old) => old,
            Err(too_big) => {
                plan.too_big += usize::from(too_big);
                continue;
            }
        };
        let (new, count) = swap(regex, options.replacement.as_bytes(), options.literal, &old);
        if new == old {
            continue;
        }
        held += old.len() + new.len();
        if plan.changes.len() == MAX_FILES || held > MAX_HELD {
            plan.stopped = true;
            break;
        }
        plan.changes.push(Change {
            path: path.clone(),
            name: name.clone(),
            old,
            new,
            count,
        });
    }
    plan
}

/// The lines of a file, each with its line end.
fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|byte| *byte == b'\n').collect()
}

fn without_end(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// `file:line:new text` for each line that changes; a line that only goes
/// away is given with its old number and no text.
fn listing(changes: &[Change]) -> Vec<u8> {
    let mut out = Vec::new();
    for change in changes {
        let mut put = |number: usize, text: &[u8]| {
            out.extend_from_slice(change.name.as_os_str().as_encoded_bytes());
            out.extend_from_slice(format!(":{number}:").as_bytes());
            out.extend_from_slice(text);
            out.push(b'\n');
        };
        let (old, new) = (lines(&change.old), lines(&change.new));
        let (mut a, mut b) = (0, 0);
        // The first line removed in this stretch, while nothing was added.
        let mut gone = None;
        for edit in hdiff::edits(&old, &new) {
            match edit {
                hdiff::Edit::Same => {
                    if let Some(number) = gone.take() {
                        put(number, b"");
                    }
                    a += 1;
                    b += 1;
                }
                hdiff::Edit::Removed => {
                    a += 1;
                    gone.get_or_insert(a);
                }
                hdiff::Edit::Added => {
                    gone = None;
                    put(b + 1, without_end(new[b]));
                    b += 1;
                }
            }
        }
        if let Some(number) = gone {
            put(number, b"");
        }
    }
    out
}

/// The rows without their line ends. A `\r` only one side has stays, so a
/// change of line ends still shows.
fn trimmed(mut row: Row) -> Row {
    let strip = |text: &mut String, carriage: bool| {
        if text.ends_with('\n') {
            text.pop();
        }
        if carriage && text.ends_with('\r') {
            text.pop();
        }
    };
    match &mut row {
        Row::Same(a, b) => {
            strip(&mut a.text, true);
            strip(&mut b.text, true);
        }
        Row::Changed(a, b) => {
            let ends = |text: &str| text.trim_end_matches('\n').ends_with('\r');
            let carriage = match (a.as_ref(), b.as_ref()) {
                (Some(a), Some(b)) => ends(&a.text) == ends(&b.text),
                _ => true,
            };
            for side in [a, b].into_iter().flatten() {
                strip(&mut side.text, carriage);
            }
        }
    }
    row
}

/// Each file's changed lines, as `hdiff` draws them.
fn preview(changes: &[Change], look: &Look<'_>) -> String {
    let text = |bytes: &[u8]| -> Vec<String> {
        lines(bytes)
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect()
    };
    let mut out = String::new();
    for change in changes {
        let name = dupes::on_screen(&change.name);
        out.push_str(&look.title(&name, &name));
        let rows = hdiff::rows(&text(&change.old), &text(&change.new), 1, 1);
        let shown: Vec<Option<Row>> = hdiff::hunks(rows)
            .into_iter()
            .map(|row| row.map(trimmed))
            .collect();
        out.push_str(&look.draw(&shown));
    }
    out
}

/// Writes the changes whose file is still as it was read; the number of
/// files and matches written, whether `undo` has them, and what to say
/// about the others.
fn apply(shell: &mut Shell, line: &str, changes: &[Change]) -> (usize, usize, bool, Vec<String>) {
    let mut said = Vec::new();
    let unchanged: Vec<&Change> = changes
        .iter()
        .filter(|change| {
            let same = change
                .path
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file() && meta.len() == change.old.len() as u64)
                && std::fs::read(&change.path).is_ok_and(|now| now == change.old);
            if !same {
                let name = dupes::on_screen(&change.name);
                let why = format!("replace: {name} changed meanwhile, left as it is");
                said.push(tr(&why).into_owned());
            }
            same
        })
        .collect();
    let paths: Vec<PathBuf> = unchanged.iter().map(|change| change.path.clone()).collect();
    let kept = undo::note_rewrites(shell, line, &paths);
    let (mut files, mut matches) = (0, 0);
    for change in unchanged {
        match crate::fsx::write_atomic(&change.path, &change.new) {
            Ok(()) => {
                files += 1;
                matches += change.count;
            }
            Err(error) => {
                let name = dupes::on_screen(&change.name);
                let error = tr(&error.to_string()).into_owned();
                said.push(format!("replace: {name}: {error}"));
            }
        }
    }
    (files, matches, kept, said)
}

fn say(io: &mut StdIo, message: &str) -> Result<(), ShellError> {
    writeln!(io.stderr, "{}", tr(message)).map_err(io_error)
}

/// The files of the operands, `(where, shown as)`, each once; `Err` for one
/// that does not exist.
fn targets(
    shell: &Shell,
    paths: &[String],
    left_out: &mut Vec<String>,
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let here = [String::new()];
    let given = match paths.is_empty() {
        true => &here[..],
        false => paths,
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for typed in given {
        let root = super::trash::absolute(&shell.cwd, typed);
        let Ok(meta) = std::fs::metadata(&root) else {
            return Err(typed.clone());
        };
        let found: Vec<(PathBuf, PathBuf)> = match meta.is_dir() {
            true => seek::files(&root)
                .into_iter()
                .map(|path| {
                    let below = path.strip_prefix(&root).unwrap_or(&path);
                    let name = Path::new(typed).join(below);
                    (path, name)
                })
                .collect(),
            false => {
                if contents(&root).is_err() {
                    left_out.push(typed.clone());
                }
                vec![(root.clone(), PathBuf::from(typed))]
            }
        };
        let inside = root.canonicalize().unwrap_or_else(|_| root.clone());
        for (path, name) in found {
            let real = path.canonicalize().unwrap_or_else(|_| path.clone());
            // A link is not followed, so it must not hide the file it
            // leads to.
            let link = path.symlink_metadata().is_ok_and(|meta| meta.is_symlink());
            // git still lists what is under a folder that became a link to
            // somewhere else: nothing outside what was asked is written.
            if !link && real.starts_with(&inside) && seen.insert(real) {
                out.push((path, name));
            }
        }
    }
    Ok(out)
}

pub fn replace(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let options = match parse(args) {
        Ok(options) => options,
        // 1 is "nothing matched": wrong use has to tell itself apart.
        Err(error) => {
            say(io, &error.message)?;
            return Ok(2);
        }
    };
    let regex = match compile(&options) {
        Ok(regex) => regex,
        Err(message) => {
            writeln!(io.stderr, "{message}").map_err(io_error)?;
            return Ok(2);
        }
    };
    let mut left_out = Vec::new();
    let files = match targets(shell, &options.paths, &mut left_out) {
        Ok(files) => files,
        Err(path) => {
            say(io, &format!("replace: {path} does not exist"))?;
            return Ok(2);
        }
    };
    for path in left_out {
        say(
            io,
            &format!("replace: {path} is left out: binary, a link or over 10 MiB"),
        )?;
    }
    let plan = plan(&regex, &options, &files);
    if jobs::interrupted() {
        return Ok(jobs::STATUS_INTERRUPTED);
    }
    if plan.too_big > 0 {
        let count = plan.too_big;
        say(io, &format!("replace: {count} files over 10 MiB left out"))?;
    }
    let terminal = crate::picker::at_terminal(io);
    if plan.stopped {
        let count = plan.changes.len();
        say(
            io,
            &format!("replace: too much at once, only the first {count} files are taken"),
        )?;
    }
    if plan.changes.is_empty() {
        if terminal {
            say(io, "replace: no match")?;
        }
        return Ok(1);
    }
    let color = terminal && crate::error::no_color_unset();
    let colors = Colors::new(&*shell, color);
    let found: usize = plan.changes.iter().map(|change| change.count).sum();
    let count = plan.changes.len();
    let shown = match terminal {
        true => {
            // Without color only the one-above-the-other form says which
            // line is which.
            let columns = match color {
                true => hdiff::columns(shell, None),
                false => hdiff::columns(shell, None).min(80),
            };
            let look = Look {
                colors: &colors,
                columns,
            };
            let summary = tr(&format!("{found} matches in {count} files")).into_owned();
            let text = preview(&plan.changes, &look);
            format!("{text}{}\n", colors.paint(Role::Muted, &summary)).into_bytes()
        }
        false => listing(&plan.changes),
    };
    match io.stdout.write_all(&shown).and_then(|()| io.stdout.flush()) {
        Ok(()) => {}
        // `| head` has what it wanted; `-y` still does its work.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {}
        Err(error) => return Err(io_error(error)),
    }
    if options.dry_run {
        return Ok(0);
    }
    if !options.yes && !terminal {
        say(io, "replace: nothing changed: -y replaces without asking")?;
        return Ok(0);
    }
    let size: u64 = plan.changes.iter().map(|c| c.old.len() as u64).sum();
    let too_big = undo::rewrites_limit(shell).is_some_and(|limit| size > limit);
    if too_big {
        say(io, "replace: too big for undo")?;
    }
    if !options.yes {
        let question = tr(&format!("Replace {found} matches in {count} files?")).into_owned();
        let yes = ask::agrees(io, &question)?;
        if jobs::interrupted() {
            return Ok(jobs::STATUS_INTERRUPTED);
        }
        if !yes {
            return Ok(1);
        }
    }
    let line: Vec<String> = args.iter().map(|arg| super::quote(arg)).collect();
    let (files, matches, kept, said) = apply(shell, &line.join(" "), &plan.changes);
    for message in said {
        writeln!(io.stderr, "{message}").map_err(io_error)?;
    }
    if terminal && files > 0 {
        let done = match kept {
            true => format!("{matches} matches replaced in {files} files; undo puts them back"),
            false => format!("{matches} matches replaced in {files} files"),
        };
        let mark = colors.paint(Role::Ok, "✓");
        writeln!(io.stdout, "{mark} {}", tr(&done)).map_err(io_error)?;
    }
    Ok(i32::from(files < count))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(words: &[&str]) -> Options {
        let args: Vec<String> = std::iter::once("replace")
            .chain(words.iter().copied())
            .map(str::to_owned)
            .collect();
        parse(&args).unwrap()
    }

    fn swapped(words: &[&str], old: &[u8]) -> (Vec<u8>, usize) {
        let options = options(words);
        let regex = compile(&options).unwrap();
        swap(&regex, options.replacement.as_bytes(), options.literal, old)
    }

    fn change(name: &str, old: &str, new: &str) -> Change {
        Change {
            path: PathBuf::from(name),
            name: PathBuf::from(name),
            old: old.into(),
            new: new.into(),
            count: 1,
        }
    }

    #[test]
    fn options_paths_and_bad_ones() {
        let parsed = options(&["-iF", "-n", "--", "-a", "-b", "src", "x"]);
        assert!(parsed.ignore_case && parsed.literal && parsed.dry_run && !parsed.yes);
        assert_eq!(
            (parsed.pattern.as_str(), parsed.replacement.as_str()),
            ("-a", "-b")
        );
        assert_eq!(parsed.paths, ["src", "x"]);
        for bad in [
            &["replace"][..],
            &["replace", "a"],
            &["replace", "-z", "a", "b"],
        ] {
            let args: Vec<String> = bad.iter().map(|word| (*word).to_owned()).collect();
            assert!(parse(&args).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn matches_are_swapped_and_the_rest_is_untouched() {
        assert_eq!(
            swapped(&["foo", "bar"], b"foo foo\n"),
            (b"bar bar\n".to_vec(), 2)
        );
        assert_eq!(
            swapped(&[r"(\w+)=(?<v>\w+)", "${v}=$1 $$"], b"a=b\n").0,
            b"b=a $\n"
        );
        assert_eq!(swapped(&["-F", "a.(", "$1"], b"a.( axx\n").0, b"$1 axx\n");
        assert_eq!(swapped(&["-i", "foo", "x"], b"FoO").0, b"x");
        assert_eq!(swapped(&["^", "# "], b"a\nb\n").0, b"# a\n# b\n");
        // CRLF stays, `$` sits before it, and other bytes are not touched.
        assert_eq!(
            swapped(&["a$", "b"], b"a\r\n\xffa\r\n").0,
            b"b\r\n\xffb\r\n"
        );
        assert_eq!(swapped(&["$", ";"], b"a\r\n").0, b"a;\r\n");
        assert_eq!(swapped(&["^", "x"], b"").1, 0);
    }

    #[test]
    fn listing_gives_each_new_line_byte_for_byte() {
        let changes = [
            change("a", "one\ntwo\nthree\n", "one\n2\r\nthree\n"),
            change("b", "x\ngone\ny\n", "x\ny\n"),
        ];
        assert_eq!(listing(&changes), b"a:2:2\nb:2:\n");
    }

    #[test]
    fn preview_shows_the_lines_without_their_ends() {
        let colors = Colors::fallback();
        let look = Look {
            colors: &colors,
            columns: 60,
        };
        let text = preview(&[change("f", "a\r\n", "b\r\n")], &look);
        assert!(
            text.contains('a') && text.contains('b') && !text.contains('?'),
            "{text:?}"
        );
    }

    fn shell_at(dir: &Path) -> Shell {
        let mut shell = Shell::new(crate::shell::Vars::from_env(), dir.to_path_buf());
        crate::builtins::install(&mut shell);
        shell
    }

    #[test]
    fn binary_links_and_big_files_are_left_alone() {
        let dir = crate::fsx::private_temp_dir("replace").unwrap();
        std::fs::write(dir.join("text"), "foo\n").unwrap();
        std::fs::write(dir.join("binary"), "foo\0").unwrap();
        std::fs::write(dir.join("big"), "foo\n".repeat(3 * 1024 * 1024)).unwrap();
        std::os::unix::fs::symlink("text", dir.join("link")).unwrap();
        let shell = shell_at(&dir);
        let files = targets(&shell, &[], &mut Vec::new()).unwrap();
        let options = options(&["foo", "bar"]);
        let planned = plan(&compile(&options).unwrap(), &options, &files);
        let names: Vec<_> = planned.changes.iter().map(|c| c.name.clone()).collect();
        assert_eq!(names, [PathBuf::from("text")]);
        assert_eq!(planned.too_big, 1);
        let mut left_out = Vec::new();
        let named = ["link".to_owned(), "text".to_owned()];
        let files = targets(&shell, &named, &mut left_out).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(left_out, ["link"]);
        assert!(targets(&shell, &["nope".to_owned()], &mut Vec::new()).is_err());
        // A listed folder that became a link elsewhere is not written into.
        std::fs::create_dir_all(dir.join("repo")).unwrap();
        std::fs::create_dir_all(dir.join("repo/sub")).unwrap();
        std::fs::write(dir.join("repo/sub/text"), "foo\n").unwrap();
        let git = |args: &[&str]| {
            let mut command = std::process::Command::new("git");
            command.arg("-C").arg(dir.join("repo")).args(args);
            assert!(command.status().unwrap().success());
        };
        git(&["init", "-q"]);
        git(&["add", "sub/text"]);
        std::fs::remove_dir_all(dir.join("repo/sub")).unwrap();
        std::os::unix::fs::symlink(&dir, dir.join("repo/sub")).unwrap();
        let files = targets(&shell, &["repo".to_owned()], &mut Vec::new()).unwrap();
        assert!(files.is_empty(), "{files:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_changed_after_the_preview_stays_and_undo_puts_the_rest_back() {
        let dir = crate::fsx::private_temp_dir("replace").unwrap();
        std::fs::write(dir.join("a"), "foo\n").unwrap();
        std::fs::write(dir.join("b"), "foo\n").unwrap();
        let mut shell = shell_at(&dir);
        shell
            .vars
            .set("HZKSH_DATA_HOME", &dir.join("data").to_string_lossy());
        shell.undo.forced = true;
        let options = options(&["foo", "bar"]);
        let files = [
            (dir.join("a"), PathBuf::from("a")),
            (dir.join("b"), PathBuf::from("b")),
        ];
        let planned = plan(&compile(&options).unwrap(), &options, &files);
        std::fs::write(dir.join("b"), "mine\n").unwrap();
        let (written, _, kept, said) = apply(&mut shell, "replace foo bar", &planned.changes);
        assert_eq!((written, kept, said.len()), (1, true, 1), "{said:?}");
        undo::after(&mut shell);
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"bar\n");
        let status = crate::exec::run_line(&mut shell, "undo >/dev/null");
        assert_eq!(status, 0);
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"foo\n");
        assert_eq!(std::fs::read(dir.join("b")).unwrap(), b"mine\n");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
