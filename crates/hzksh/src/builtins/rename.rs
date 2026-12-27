//! `rename 's/IMG_/foto-/' *.jpg` and `rename -e` (the names in the
//! editor, one per line): shows each `old → new`, asks, then renames.
//! Two names that would become one, or a new name already taken, stop it
//! before anything moves; every file goes through a temporary name first,
//! so `a→b` with `b→a` works. `undo` gives the old names back.
//!
//! Only the last part of each path changes. Any other use (`rename FROM
//! TO FILE...`, another option) runs the system's `rename` program, and
//! `command -p rename` or its full path always does.

use std::collections::{HashMap, HashSet};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use regex::{Regex, RegexBuilder};

use super::io_error;
use super::trash::absolute;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str =
    "usage: rename [-n] [-y] 's/OLD/NEW/[gi]' FILE... | rename -e [-n] [-y] [FILE...]";

fn usage() -> ShellError {
    ShellError::new("BUILTIN_USAGE", USAGE)
}

/// `s` and a delimiter: what the builtin takes.
fn looks_like_expression(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next() == Some('s')
        && chars
            .next()
            .is_some_and(|c| !c.is_alphanumeric() && !c.is_whitespace() && c != '\\')
}

/// `s/OLD/NEW/flags`: the pattern, the replacement as the regex crate
/// writes it, and whether every match changes.
pub fn substitution(expression: &str) -> Result<(Regex, String, bool), String> {
    let mut chars = expression.chars();
    let (Some('s'), Some(delimiter)) = (chars.next(), chars.next()) else {
        return Err(tr("not an expression like s/OLD/NEW/").into_owned());
    };
    if delimiter.is_alphanumeric() || delimiter == '\\' || delimiter.is_whitespace() {
        return Err(tr("not an expression like s/OLD/NEW/").into_owned());
    }
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut escaped = false;
    for c in chars {
        match (escaped, c) {
            (true, c) if c == delimiter => {
                part.push(c);
                escaped = false;
            }
            (true, c) => {
                part.push('\\');
                part.push(c);
                escaped = false;
            }
            (false, '\\') => escaped = true,
            (false, c) if c == delimiter => parts.push(std::mem::take(&mut part)),
            (false, c) => part.push(c),
        }
    }
    parts.push(part);
    let [pattern, replacement, flags] = parts.as_slice() else {
        return Err(tr("not an expression like s/OLD/NEW/").into_owned());
    };
    let mut global = false;
    let mut insensitive = false;
    for flag in flags.chars() {
        match flag {
            'g' => global = true,
            'i' => insensitive = true,
            other => return Err(tr(&format!("unknown flag {other}")).into_owned()),
        }
    }
    let regex = RegexBuilder::new(pattern)
        .case_insensitive(insensitive)
        .build()
        .map_err(|error| error.to_string())?;
    Ok((regex, replacement_text(replacement), global))
}

/// `\1` and `&` as sed writes them, `$1` as Perl does; any other `$` is
/// itself.
fn replacement_text(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(digit) if digit.is_ascii_digit() => out.push_str(&format!("${{{digit}}}")),
                Some('$') => out.push_str("$$"),
                Some(other) => out.push(other),
                None => out.push('\\'),
            },
            '&' => out.push_str("${0}"),
            '$' => match chars.peek() {
                Some(next) if next.is_ascii_digit() || *next == '{' => out.push('$'),
                _ => out.push_str("$$"),
            },
            other => out.push(other),
        }
    }
    out
}

/// Why `name` cannot be a file name, `None` when it can.
fn bad_name(name: &str) -> Option<String> {
    match name {
        "" => Some(tr("an empty name").into_owned()),
        "." | ".." => Some(name.to_owned()),
        _ if name.contains('/') || name.contains('\0') => {
            Some(tr(&format!("{name} holds a /")).into_owned())
        }
        _ => None,
    }
}

/// The renames that really change a name, or why none can happen. `given`
/// are the paths as typed, `names` their new last parts.
pub fn plan(
    cwd: &Path,
    given: &[String],
    names: &[String],
) -> Result<Vec<(PathBuf, PathBuf)>, Vec<String>> {
    let mut problems = Vec::new();
    let mut pairs = Vec::new();
    let mut seen = HashSet::new();
    for (typed, new) in given.iter().zip(names) {
        let from = absolute(cwd, typed.trim_end_matches('/'));
        if from.symlink_metadata().is_err() {
            problems.push(format!("{typed}: {}", tr("No such file or directory")));
            continue;
        }
        let Some(parent) = from.parent() else {
            continue;
        };
        let old = from
            .file_name()
            .map(crate::bytes::from_os)
            .unwrap_or_default();
        if *new == old || !seen.insert(from.clone()) {
            continue;
        }
        if let Some(why) = bad_name(new) {
            problems.push(format!("{typed}: {why}"));
            continue;
        }
        pairs.push((from.clone(), parent.join(crate::bytes::path(new))));
    }
    let sources: HashSet<&PathBuf> = pairs.iter().map(|(from, _)| from).collect();
    let mut targets: HashMap<&PathBuf, &PathBuf> = HashMap::new();
    for (from, to) in &pairs {
        if let Some(other) = targets.insert(to, from) {
            problems.push(
                tr(&format!(
                    "{} and {} would both be {}",
                    show(cwd, other),
                    show(cwd, from),
                    show(cwd, to)
                ))
                .into_owned(),
            );
            continue;
        }
        // A new name that is taken, unless that file moves away too or it is
        // the same file in another case (a disk that ignores case).
        if to.symlink_metadata().is_ok() && !sources.contains(to) && !same_file(from, to) {
            problems.push(tr(&format!("{} exists already", show(cwd, to))).into_owned());
        }
    }
    match problems.is_empty() {
        true => Ok(pairs),
        false => Err(problems),
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (a.symlink_metadata(), b.symlink_metadata()) {
        (Ok(a), Ok(b)) => (a.ino(), a.dev()) == (b.ino(), b.dev()),
        _ => false,
    }
}

/// `path` as typed relative to the cwd when it is under it.
fn show(cwd: &Path, path: &Path) -> String {
    let shown = path.strip_prefix(cwd).unwrap_or(path);
    crate::bytes::from_os(shown.as_os_str())
}

fn temporary(from: &Path, at: usize) -> PathBuf {
    let parent = from.parent().unwrap_or(Path::new("/"));
    parent.join(format!(".hzksh-rename-{}-{at}", std::process::id()))
}

/// Renames every pair through a temporary name, so the order and cycles
/// do not matter. A failure puts back what moved.
pub fn move_all(pairs: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let failed = |path: &Path, error: std::io::Error| {
        format!(
            "{}: {}",
            crate::bytes::from_os(path.as_os_str()),
            tr(&error.to_string())
        )
    };
    let mut parked = Vec::new();
    for (at, (from, _)) in pairs.iter().enumerate() {
        let parking = temporary(from, at);
        if let Err(error) = std::fs::rename(from, &parking) {
            for (back, parking) in parked.iter().rev() {
                let _ = std::fs::rename(parking, back);
            }
            return Err(failed(from, error));
        }
        parked.push((from.clone(), parking));
    }
    for (at, (_, to)) in pairs.iter().enumerate() {
        let parking = &parked[at].1;
        let taken = to.symlink_metadata().is_ok();
        let moved = match taken {
            true => Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)),
            false => std::fs::rename(parking, to),
        };
        if let Err(error) = moved {
            for (done, (_, to)) in pairs.iter().enumerate().take(at) {
                let _ = std::fs::rename(to, &parked[done].1);
            }
            for (back, parking) in &parked {
                let _ = std::fs::rename(parking, back);
            }
            return Err(failed(to, error));
        }
    }
    Ok(())
}

/// The new names typed in the editor, one per line, for `names`.
fn edited_names(shell: &mut Shell, names: &[String]) -> Result<Vec<String>, String> {
    if let Some(name) = names.iter().find(|name| name.contains('\n')) {
        return Err(tr(&format!("{name} holds a line break; use an expression")).into_owned());
    }
    let dir = crate::fsx::private_temp_dir("hzksh-rename").map_err(|error| error.to_string())?;
    let file = dir.join("names.txt");
    let mut text = names.join("\n");
    text.push('\n');
    let result = std::fs::write(&file, text)
        .map_err(|error| error.to_string())
        .and_then(|()| run_editor(shell, &file))
        .and_then(|()| std::fs::read_to_string(&file).map_err(|error| error.to_string()));
    let _ = std::fs::remove_dir_all(&dir);
    let edited: Vec<String> = result?.lines().map(str::to_owned).collect();
    if edited.len() != names.len() {
        return Err(tr(&format!(
            "{} lines for {} names; nothing renamed",
            edited.len(),
            names.len()
        ))
        .into_owned());
    }
    Ok(edited)
}

fn run_editor(shell: &mut Shell, file: &Path) -> Result<(), String> {
    let editor = shell
        .var("VISUAL")
        .or_else(|| shell.var("EDITOR"))
        .filter(|editor| !editor.trim().is_empty())
        .unwrap_or_else(|| "vi".to_owned());
    let mut words = editor.split_whitespace();
    let program = words.next().unwrap_or("vi");
    let mut command = std::process::Command::new(program);
    command
        .args(words)
        .arg(file)
        .env_clear()
        .envs(shell.vars.exported())
        .current_dir(&shell.cwd);
    let shown = format!("{editor} {}", file.display());
    match crate::exec::jobs::run_foreground(shell, command, &shown) {
        Ok(Some(0)) => Ok(()),
        Ok(_) => Err(tr("the editor did not finish well; nothing renamed").into_owned()),
        Err(error) => Err(format!("{program}: {error}")),
    }
}

/// The system's `rename`, for the uses the builtin does not take.
fn external(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let path = shell.var("PATH").unwrap_or_default();
    let Some(program) = crate::exec::path_hash::search_all("rename", &path)
        .into_iter()
        .next()
    else {
        return Err(usage());
    };
    let _ = io.stdout.flush();
    let mut command = std::process::Command::new(&program);
    command
        .args(&args[1..])
        .env_clear()
        .envs(shell.vars.exported())
        .current_dir(&shell.cwd);
    let shown = args.join(" ");
    match crate::exec::jobs::run_foreground(shell, command, &shown) {
        Ok(status) => Ok(status.unwrap_or(1)),
        Err(error) => {
            writeln!(io.stderr, "rename: {error}").map_err(io_error)?;
            Ok(126)
        }
    }
}

fn ask(question: &str) -> bool {
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim(), "y" | "Y" | "yes" | "s" | "S" | "sim")
}

pub fn rename(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut dry = false;
    let mut yes = false;
    let mut editor = false;
    let mut at = 1;
    while let Some(flag) = args.get(at) {
        match flag.as_str() {
            "-n" | "--dry-run" => dry = true,
            "-y" | "--yes" => yes = true,
            "-e" | "--edit" => editor = true,
            "--" => {
                at += 1;
                break;
            }
            _ => break,
        }
        at += 1;
    }
    let rest = &args[at..];
    let expression = match editor {
        true => None,
        false => match rest.first().filter(|first| looks_like_expression(first)) {
            Some(first) => match substitution(first) {
                Ok(parsed) => Some(parsed),
                Err(why) => {
                    writeln!(io.stderr, "rename: {first}: {why}").map_err(io_error)?;
                    return Ok(2);
                }
            },
            // `rename FROM TO FILE...` and the like: the program's.
            None => return external(shell, args, io),
        },
    };
    let mut files: Vec<String> = match &expression {
        Some(_) => rest[1..].to_vec(),
        None => rest.to_vec(),
    };
    if files.is_empty() && editor {
        let mut names: Vec<String> = std::fs::read_dir(&shell.cwd)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| crate::bytes::from_os(&entry.file_name()))
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort();
        files = names;
    }
    if files.is_empty() {
        return Err(usage());
    }
    let old: Vec<String> = files
        .iter()
        .map(|file| {
            let trimmed = file.trim_end_matches('/');
            trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned()
        })
        .collect();
    let new: Vec<String> = match &expression {
        Some((regex, replacement, global)) => old
            .iter()
            .map(|name| match global {
                true => regex.replace_all(name, replacement.as_str()).into_owned(),
                false => regex.replace(name, replacement.as_str()).into_owned(),
            })
            .collect(),
        None => match edited_names(shell, &old) {
            Ok(names) => names,
            Err(why) => {
                writeln!(io.stderr, "rename: {why}").map_err(io_error)?;
                return Ok(1);
            }
        },
    };
    let pairs = match plan(&shell.cwd, &files, &new) {
        Ok(pairs) => pairs,
        Err(problems) => {
            for problem in problems {
                writeln!(io.stderr, "rename: {problem}").map_err(io_error)?;
            }
            writeln!(io.stderr, "rename: {}", tr("nothing renamed")).map_err(io_error)?;
            return Ok(1);
        }
    };
    if pairs.is_empty() {
        writeln!(io.stderr, "rename: {}", tr("no name changes")).map_err(io_error)?;
        return Ok(0);
    }
    for (from, to) in &pairs {
        writeln!(
            io.stdout,
            "{} → {}",
            show(&shell.cwd, from),
            show(&shell.cwd, to)
        )
        .map_err(io_error)?;
    }
    if dry {
        return Ok(0);
    }
    let _ = io.stdout.flush();
    if !yes {
        if !std::io::stdin().is_terminal() {
            writeln!(
                io.stderr,
                "rename: {}",
                tr("not a terminal to ask in; -y renames without asking")
            )
            .map_err(io_error)?;
            return Ok(1);
        }
        let question = tr(&format!("rename {} files? [y/N] ", pairs.len())).into_owned();
        if !ask(&question) {
            return Ok(1);
        }
    }
    if let Err(why) = move_all(&pairs) {
        writeln!(io.stderr, "rename: {why}").map_err(io_error)?;
        writeln!(io.stderr, "rename: {}", tr("nothing renamed")).map_err(io_error)?;
        return Ok(1);
    }
    let line: Vec<String> = args.iter().map(|arg| super::quote(arg)).collect();
    super::undo::note_renames(shell, &line.join(" "), &pairs);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{capture, run_line};
    use crate::shell::Vars;

    fn shell(name: &str) -> (Shell, PathBuf, hzksh_testdir::TempDir) {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-rename-{name}-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&root);
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let mut shell = Shell::new(Vars::from_env(), work.clone());
        crate::builtins::install(&mut shell);
        shell
            .vars
            .set("HZKSH_DATA_HOME", &root.join("data").to_string_lossy());
        (shell, work, root)
    }

    fn touch(work: &Path, names: &[&str]) {
        for name in names {
            std::fs::write(work.join(name), name).unwrap();
        }
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn expressions_take_sed_and_perl_replacements() {
        let (regex, replacement, global) = substitution(r"s/IMG_(\d+)/foto-\1/").unwrap();
        assert!(!global);
        assert_eq!(
            regex.replace("IMG_12.jpg", replacement.as_str()),
            "foto-12.jpg"
        );
        let (regex, replacement, global) = substitution("s|a|[&]|g").unwrap();
        assert!(global);
        assert_eq!(
            regex.replace_all("banana", replacement.as_str()),
            "b[a]n[a]n[a]"
        );
        let (regex, replacement, _) = substitution(r"s/(\w+)\.TXT/$1 costs \$5.txt/i").unwrap();
        assert_eq!(
            regex.replace("a.txt", replacement.as_str()),
            "a costs $5.txt"
        );
        assert!(substitution("s/a/b").is_err());
        assert!(substitution("s/a/b/x").is_err());
        assert!(substitution("s/(/b/").is_err());
    }

    #[test]
    fn renames_after_showing_and_undo_gives_names_back() {
        let (mut shell, work, _root) = shell("basic");
        touch(&work, &["IMG_1.jpg", "IMG_2.jpg", "keep.txt"]);
        let shown = capture(&mut shell, "rename -y 's/IMG_/foto-/' IMG_1.jpg IMG_2.jpg").unwrap();
        assert_eq!(shown, "IMG_1.jpg → foto-1.jpg\nIMG_2.jpg → foto-2.jpg\n");
        assert_eq!(read(&work.join("foto-1.jpg")), "IMG_1.jpg");
        assert!(!work.join("IMG_1.jpg").exists());
        assert_eq!(run_line(&mut shell, "undo >/dev/null"), 0);
        assert_eq!(read(&work.join("IMG_2.jpg")), "IMG_2.jpg");
        // `-n` only shows.
        let shown = capture(&mut shell, "rename -n 's/keep/kept/' keep.txt").unwrap();
        assert_eq!(shown, "keep.txt → kept.txt\n");
        assert!(work.join("keep.txt").exists());
        let _ = std::fs::remove_dir_all(work.parent().unwrap());
    }

    #[test]
    fn collisions_stop_it_and_cycles_swap() {
        let (mut shell, work, _root) = shell("collide");
        touch(&work, &["a1", "a2", "b", "x"]);
        assert_eq!(
            run_line(&mut shell, "rename -y 's/a.*/same/' a1 a2 2>/dev/null"),
            1
        );
        assert_eq!(run_line(&mut shell, "rename -y 's/x/b/' x 2>/dev/null"), 1);
        assert!(work.join("a1").exists() && work.join("x").exists());
        // X → b and b → X at once.
        std::fs::rename(work.join("a1"), work.join("X")).unwrap();
        let pairs = plan(
            &work,
            &["X".to_owned(), "b".to_owned()],
            &["b".to_owned(), "X".to_owned()],
        )
        .unwrap();
        move_all(&pairs).unwrap();
        assert_eq!(read(&work.join("b")), "a1");
        assert_eq!(read(&work.join("X")), "b");
        let _ = std::fs::remove_dir_all(work.parent().unwrap());
    }

    #[test]
    fn a_swap_by_the_editor_is_undone_at_once() {
        let (mut shell, work, _root) = shell("editor");
        touch(&work, &["one", "two"]);
        // An "editor" that swaps the two lines.
        let script = work.parent().unwrap().join("swap.sh");
        std::fs::write(&script, "#!/bin/sh\nprintf 'two\\none\\n' > \"$1\"\n").unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        shell.vars.set("VISUAL", &script.to_string_lossy());
        let shown = capture(&mut shell, "rename -e -y").unwrap();
        assert_eq!(shown, "one → two\ntwo → one\n");
        assert_eq!(read(&work.join("one")), "two");
        assert_eq!(read(&work.join("two")), "one");
        assert_eq!(run_line(&mut shell, "undo >/dev/null"), 0);
        assert_eq!(read(&work.join("one")), "one");
        assert_eq!(read(&work.join("two")), "two");
        let _ = std::fs::remove_dir_all(work.parent().unwrap());
    }
}
