//! `loc [FOLDER] [--json]`: files and lines of code, comment and blank by
//! language. In a git repository the files are the ones git lists (tracked,
//! or new and not ignored), so `.gitignore` is followed as git reads it;
//! elsewhere every file below, hidden folders left out. Files are read in
//! pieces, several at once: none is held whole.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: loc [FOLDER] [--json]";
/// A line longer than this is classified by its start; the rest is read
/// past without being kept.
const LINE_KEPT: usize = 4096;

/// How a language writes comments.
#[derive(Debug, Clone, Copy)]
pub struct Language {
    pub name: &'static str,
    line: &'static [&'static str],
    block: &'static [(&'static str, &'static str)],
}

const C_LIKE: &[(&str, &str)] = &[("/*", "*/")];
const SLASHES: &[&str] = &["//"];
const HASH: &[&str] = &["#"];
const DASHES: &[&str] = &["--"];
const NONE: &[&str] = &[];

const fn language(
    name: &'static str,
    line: &'static [&'static str],
    block: &'static [(&'static str, &'static str)],
) -> Language {
    Language { name, line, block }
}

/// The language of a file, by its extension or its name.
pub fn language_of(path: &Path) -> Option<Language> {
    let name = path.file_name()?.to_str()?;
    let by_name = match name {
        "Makefile" | "makefile" | "GNUmakefile" => Some(language("Makefile", HASH, &[])),
        "Dockerfile" | "Containerfile" => Some(language("Dockerfile", HASH, &[])),
        "CMakeLists.txt" => Some(language("CMake", HASH, &[])),
        "justfile" | "Justfile" => Some(language("just", HASH, &[])),
        _ => None,
    };
    if by_name.is_some() {
        return by_name;
    }
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    let found = match extension.as_str() {
        "rs" => language("Rust", SLASHES, C_LIKE),
        "c" | "h" => language("C", SLASHES, C_LIKE),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => language("C++", SLASHES, C_LIKE),
        "cs" => language("C#", SLASHES, C_LIKE),
        "go" => language("Go", SLASHES, C_LIKE),
        "java" => language("Java", SLASHES, C_LIKE),
        "kt" | "kts" => language("Kotlin", SLASHES, C_LIKE),
        "scala" => language("Scala", SLASHES, C_LIKE),
        "swift" => language("Swift", SLASHES, C_LIKE),
        "dart" => language("Dart", SLASHES, C_LIKE),
        "zig" => language("Zig", SLASHES, &[]),
        "js" | "mjs" | "cjs" | "jsx" => language("JavaScript", SLASHES, C_LIKE),
        "ts" | "mts" | "cts" | "tsx" => language("TypeScript", SLASHES, C_LIKE),
        "vue" => language("Vue", SLASHES, &[("/*", "*/"), ("<!--", "-->")]),
        "svelte" => language("Svelte", SLASHES, &[("/*", "*/"), ("<!--", "-->")]),
        "css" => language("CSS", NONE, C_LIKE),
        "scss" | "sass" | "less" => language("SCSS", SLASHES, C_LIKE),
        "html" | "htm" => language("HTML", NONE, &[("<!--", "-->")]),
        "xml" | "svg" => language("XML", NONE, &[("<!--", "-->")]),
        "md" | "markdown" => language("Markdown", NONE, &[("<!--", "-->")]),
        "php" => language("PHP", &["//", "#"], C_LIKE),
        "py" | "pyi" => language("Python", HASH, &[("\"\"\"", "\"\"\"")]),
        "rb" => language("Ruby", HASH, &[("=begin", "=end")]),
        "pl" | "pm" => language("Perl", HASH, &[]),
        "sh" | "bash" | "ksh" => language("Shell", HASH, &[]),
        "ps1" | "psm1" => language("PowerShell", HASH, &[("<#", "#>")]),
        "lua" => language("Lua", DASHES, &[("--[[", "]]")]),
        "sql" => language("SQL", DASHES, C_LIKE),
        "hs" => language("Haskell", DASHES, &[("{-", "-}")]),
        "elm" => language("Elm", DASHES, &[("{-", "-}")]),
        "ex" | "exs" => language("Elixir", HASH, &[]),
        "erl" | "hrl" => language("Erlang", &["%"], &[]),
        "clj" | "cljs" | "edn" => language("Clojure", &[";"], &[]),
        "ml" | "mli" => language("OCaml", NONE, &[("(*", "*)")]),
        "r" => language("R", HASH, &[]),
        "jl" => language("Julia", HASH, &[("#=", "=#")]),
        "nim" => language("Nim", HASH, &[("#[", "]#")]),
        "cr" => language("Crystal", HASH, &[]),
        "toml" => language("TOML", HASH, &[]),
        "yaml" | "yml" => language("YAML", HASH, &[]),
        "json" => language("JSON", NONE, &[]),
        "ini" | "cfg" => language("INI", &[";", "#"], &[]),
        "tf" | "hcl" => language("HCL", &["#", "//"], C_LIKE),
        "nix" => language("Nix", HASH, C_LIKE),
        "proto" => language("Protobuf", SLASHES, C_LIKE),
        "gradle" | "groovy" => language("Groovy", SLASHES, C_LIKE),
        "vim" => language("Vim script", &["\""], &[]),
        "tex" => language("TeX", &["%"], &[]),
        _ => return None,
    };
    Some(found)
}

/// The lines of one file, or of a language's files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lines {
    pub files: u64,
    pub code: u64,
    pub comment: u64,
    pub blank: u64,
}

impl Lines {
    fn add(&mut self, other: Lines) {
        self.files += other.files;
        self.code += other.code;
        self.comment += other.comment;
        self.blank += other.blank;
    }
}

/// Reads one line into `kept` (at most [`LINE_KEPT`] bytes of it); `false`
/// at the end.
fn next_line(reader: &mut impl BufRead, kept: &mut Vec<u8>) -> std::io::Result<bool> {
    kept.clear();
    let mut any = false;
    loop {
        let buffer = match reader.fill_buf() {
            Ok(buffer) => buffer,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if buffer.is_empty() {
            return Ok(any);
        }
        any = true;
        let (piece, used, done) = match buffer.iter().position(|byte| *byte == b'\n') {
            Some(at) => (&buffer[..at], at + 1, true),
            None => (buffer, buffer.len(), false),
        };
        let room = LINE_KEPT.saturating_sub(kept.len());
        kept.extend_from_slice(&piece[..piece.len().min(room)]);
        reader.consume(used);
        if done {
            return Ok(true);
        }
    }
}

/// One line: whether it has code and whether it has a comment, with the
/// block comment it leaves open (an index into `language.block`).
fn classify(line: &[u8], language: &Language, open: &mut Option<usize>) -> (bool, bool) {
    let mut code = false;
    let mut comment = false;
    let mut quoted = false;
    let mut at = 0;
    while at < line.len() {
        let rest = &line[at..];
        if let Some(block) = *open {
            comment = true;
            let end = language.block[block].1.as_bytes();
            match rest.starts_with(end) {
                true => {
                    *open = None;
                    at += end.len();
                }
                false => at += 1,
            }
            continue;
        }
        let byte = line[at];
        if quoted {
            code = true;
            match byte {
                b'\\' => at += 2,
                b'"' => {
                    quoted = false;
                    at += 1;
                }
                _ => at += 1,
            }
            continue;
        }
        if byte.is_ascii_whitespace() {
            at += 1;
            continue;
        }
        if language
            .line
            .iter()
            .any(|start| rest.starts_with(start.as_bytes()))
        {
            // A block start that is longer wins over a line comment
            // (`--[[` over `--`).
            let longer = language
                .block
                .iter()
                .position(|(start, _)| rest.starts_with(start.as_bytes()) && start.len() > 2);
            match longer {
                Some(block) => {
                    *open = Some(block);
                    comment = true;
                    at += language.block[block].0.len();
                    continue;
                }
                None => return (code, true),
            }
        }
        if let Some(block) = language
            .block
            .iter()
            .position(|(start, _)| rest.starts_with(start.as_bytes()))
        {
            *open = Some(block);
            comment = true;
            at += language.block[block].0.len();
            continue;
        }
        code = true;
        if byte == b'"'
            && !language
                .block
                .iter()
                .any(|(start, _)| start.starts_with('"'))
        {
            quoted = true;
        }
        at += 1;
    }
    (code, comment)
}

/// The lines of what `reader` gives; `None` for a binary file (a zero
/// byte in its first piece).
pub fn count(reader: impl Read, language: &Language) -> std::io::Result<Option<Lines>> {
    let mut reader = BufReader::with_capacity(64 * 1024, reader);
    if reader.fill_buf()?.contains(&0) {
        return Ok(None);
    }
    let mut lines = Lines {
        files: 1,
        ..Lines::default()
    };
    let mut kept = Vec::with_capacity(256);
    let mut open = None;
    while next_line(&mut reader, &mut kept)? {
        let inside = open.is_some();
        let text = kept.strip_suffix(b"\r").unwrap_or(&kept);
        if !inside && text.iter().all(u8::is_ascii_whitespace) {
            lines.blank += 1;
            continue;
        }
        match classify(text, language, &mut open) {
            (true, _) => lines.code += 1,
            (false, true) => lines.comment += 1,
            (false, false) if inside => lines.comment += 1,
            (false, false) => lines.blank += 1,
        }
    }
    Ok(Some(lines))
}

/// The files git lists under `root` (tracked, or new and not ignored);
/// `None` outside a repository or without git.
pub(super) fn git_files(root: &Path) -> Option<Vec<PathBuf>> {
    let output = std::process::Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(|name| root.join(std::ffi::OsStr::from_bytes(name)))
            .collect(),
    )
}

/// Every file below `root`, hidden folders and links left out.
pub(super) fn walk(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let hidden = entry.file_name().as_bytes().starts_with(b".");
            match () {
                () if kind.is_dir() && !hidden => folders.push(entry.path()),
                () if kind.is_file() => files.push(entry.path()),
                () => {}
            }
        }
    }
    files
}

/// Lines by language of `files`, counted on as many threads as there are
/// CPUs.
pub fn tally(files: &[PathBuf]) -> HashMap<&'static str, Lines> {
    let next = AtomicUsize::new(0);
    let totals: Mutex<HashMap<&'static str, Lines>> = Mutex::new(HashMap::new());
    let workers = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(files.len().max(1));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut own: HashMap<&'static str, Lines> = HashMap::new();
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = files.get(at) else {
                        break;
                    };
                    let Some(language) = language_of(path) else {
                        continue;
                    };
                    let Ok(file) = std::fs::File::open(path) else {
                        continue;
                    };
                    if let Ok(Some(lines)) = count(file, &language) {
                        own.entry(language.name).or_default().add(lines);
                    }
                }
                let mut totals = totals
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for (name, lines) in own {
                    totals.entry(name).or_default().add(lines);
                }
            });
        }
    });
    totals
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The languages, most code first, and the sum.
fn sorted(totals: HashMap<&'static str, Lines>) -> (Vec<(&'static str, Lines)>, Lines) {
    let mut rows: Vec<(&'static str, Lines)> = totals.into_iter().collect();
    rows.sort_by(|a, b| b.1.code.cmp(&a.1.code).then(a.0.cmp(b.0)));
    let mut sum = Lines::default();
    for (_, lines) in &rows {
        sum.add(*lines);
    }
    (rows, sum)
}

fn json(rows: &[(&'static str, Lines)], sum: Lines) -> String {
    let entry = |lines: Lines| {
        serde_json::json!({
            "files": lines.files,
            "code": lines.code,
            "comment": lines.comment,
            "blank": lines.blank,
        })
    };
    let languages: Vec<serde_json::Value> = rows
        .iter()
        .map(|(name, lines)| {
            let mut value = entry(*lines);
            value["language"] = serde_json::Value::from(*name);
            value
        })
        .collect();
    serde_json::json!({ "languages": languages, "total": entry(sum) }).to_string()
}

/// The table: a row a language, most code first, and the total.
pub fn table(rows: &[(&'static str, Lines)], sum: Lines, colors: &Colors) -> String {
    let header = [
        tr("language").into_owned(),
        tr("files").into_owned(),
        tr("code").into_owned(),
        tr("comment").into_owned(),
        tr("blank").into_owned(),
    ];
    let total = tr("total").into_owned();
    let mut cells: Vec<[String; 5]> = rows
        .iter()
        .map(|(name, lines)| {
            [
                (*name).to_owned(),
                lines.files.to_string(),
                lines.code.to_string(),
                lines.comment.to_string(),
                lines.blank.to_string(),
            ]
        })
        .collect();
    cells.push([
        total,
        sum.files.to_string(),
        sum.code.to_string(),
        sum.comment.to_string(),
        sum.blank.to_string(),
    ]);
    let width = |text: &str| unicode_width::UnicodeWidthStr::width(text);
    let mut widths = header.clone().map(|text| width(&text));
    for row in &cells {
        for (column, text) in row.iter().enumerate() {
            widths[column] = widths[column].max(width(text));
        }
    }
    let render = |row: &[String; 5]| {
        let mut line = String::new();
        for (column, text) in row.iter().enumerate() {
            let pad = " ".repeat(widths[column] - width(text));
            match column {
                0 => line.push_str(&format!("{text}{pad}")),
                _ => line.push_str(&format!("  {pad}{text}")),
            }
        }
        line
    };
    let mut out = format!("{}\n", colors.paint(Role::Muted, &render(&header)));
    let last = cells.len() - 1;
    for (at, row) in cells.iter().enumerate() {
        let line = render(row);
        match at == last {
            true => out.push_str(&format!("{}\n", colors.strong(None, &line))),
            false => out.push_str(&format!("{line}\n")),
        }
    }
    out
}

pub fn loc(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut as_json = false;
    let mut folder = None;
    for word in &args[1..] {
        match word.as_str() {
            "--json" => as_json = true,
            option if option.starts_with('-') => {
                return Err(ShellError::new("BUILTIN_USAGE", USAGE));
            }
            _ if folder.is_some() => return Err(ShellError::new("BUILTIN_USAGE", USAGE)),
            name => folder = Some(name.to_owned()),
        }
    }
    let name = folder.unwrap_or_else(|| ".".to_owned());
    let root = super::trash::absolute(&shell.cwd, &name);
    if !root.is_dir() {
        let why = tr(&format!("loc: {name} is not a folder")).into_owned();
        writeln!(io.stderr, "{why}").map_err(io_error)?;
        return Ok(1);
    }
    let files = git_files(&root).unwrap_or_else(|| walk(&root));
    let (rows, sum) = sorted(tally(&files));
    if as_json {
        writeln!(io.stdout, "{}", json(&rows, sum)).map_err(io_error)?;
        return Ok(0);
    }
    if rows.is_empty() {
        let why = tr(&format!("loc: no source file in {name}")).into_owned();
        writeln!(io.stderr, "{why}").map_err(io_error)?;
        return Ok(1);
    }
    let colors = Colors::new(&*shell, io.tty() && crate::error::no_color_unset());
    io.stdout
        .write_all(table(&rows, sum, &colors).as_bytes())
        .map_err(io_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines_of(name: &str, text: &str) -> Lines {
        let language = language_of(Path::new(name)).unwrap();
        count(text.as_bytes(), &language).unwrap().unwrap()
    }

    #[test]
    fn code_comments_and_blanks_are_told_apart() {
        let rust = "// top\nfn main() {\n\n    let url = \"http://x/*\"; // trailing\n    /* a\n    block */\n}\n";
        assert_eq!(
            lines_of("a.rs", rust),
            Lines {
                files: 1,
                code: 3,
                comment: 3,
                blank: 1
            }
        );
        let python = "#!/usr/bin/env python\n\"\"\"Doc\nmore\n\"\"\"\nx = 1  # one\n\n";
        assert_eq!(
            lines_of("a.py", python),
            Lines {
                files: 1,
                code: 1,
                comment: 4,
                blank: 1
            }
        );
        let lua = "--[[ long\ncomment ]]\nprint(1) -- hi\n";
        assert_eq!(lines_of("a.lua", lua).comment, 2);
        assert_eq!(lines_of("a.lua", lua).code, 1);
    }

    #[test]
    fn a_long_line_and_a_binary_file_do_not_break_the_count() {
        let long = format!("{}\n// end\n", "x".repeat(LINE_KEPT * 3));
        let lines = lines_of("a.c", &long);
        assert_eq!((lines.code, lines.comment), (1, 1));
        let language = language_of(Path::new("a.c")).unwrap();
        assert_eq!(count(&b"ab\0cd"[..], &language).unwrap(), None);
        assert_eq!(lines_of("a.c", "x").code, 1);
    }

    #[test]
    fn languages_come_from_the_name() {
        assert_eq!(language_of(Path::new("src/x.RS")).unwrap().name, "Rust");
        assert_eq!(language_of(Path::new("Makefile")).unwrap().name, "Makefile");
        assert!(language_of(Path::new("photo.png")).is_none());
        assert!(language_of(Path::new("README")).is_none());
    }

    #[test]
    fn the_table_and_json_have_a_row_per_language_and_the_total() {
        let mut totals = HashMap::new();
        totals.insert(
            "Rust",
            Lines {
                files: 2,
                code: 10,
                comment: 1,
                blank: 2,
            },
        );
        totals.insert(
            "TOML",
            Lines {
                files: 1,
                code: 3,
                comment: 0,
                blank: 0,
            },
        );
        let (rows, sum) = sorted(totals);
        let text = table(&rows, sum, &Colors::default());
        assert_eq!(
            text,
            "language  files  code  comment  blank\n\
             Rust          2    10        1      2\n\
             TOML          1     3        0      0\n\
             total         3    13        1      2\n"
        );
        let value: serde_json::Value = serde_json::from_str(&json(&rows, sum)).unwrap();
        assert_eq!(value["languages"][0]["language"], "Rust");
        assert_eq!(value["total"]["code"], 13);
    }
}
