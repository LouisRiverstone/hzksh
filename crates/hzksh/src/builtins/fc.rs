//! `fc`: lists, edits and re-runs commands from the history.

use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

use super::io_error;
use crate::ShellError;
use crate::exec::jobs::{self, STATUS_STOPPED};
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const FC_NO_HISTORY: &str = "FC_NO_HISTORY";
const FC_NOT_FOUND: &str = "FC_NOT_FOUND";
const FC_EDITOR_FAILED: &str = "FC_EDITOR_FAILED";

/// How far back `fc` looks. Entries are numbered from the oldest of these.
const WINDOW: usize = 10_000;
/// What `fc -l` lists without a range.
const LISTED: usize = 16;

/// The history, oldest first, without the `fc` line being run.
fn history(shell: &Shell) -> Result<Vec<String>, ShellError> {
    let reader = shell
        .history
        .as_ref()
        .ok_or_else(|| ShellError::new(FC_NO_HISTORY, "fc: no history in this shell"))?;
    let mut entries = reader.commands(WINDOW, None);
    if entries
        .first()
        .is_some_and(|newest| newest.split_whitespace().next() == Some("fc"))
    {
        entries.remove(0);
    }
    entries.reverse();
    Ok(entries)
}

/// Index of an entry named by number (`12`; `-2` counts back from the
/// newest) or by the start of the command (`git`).
fn find(entries: &[String], spec: &str) -> Result<usize, ShellError> {
    let not_found = || {
        ShellError::new(
            FC_NOT_FOUND,
            format!("fc: {spec}: no such command in history"),
        )
    };
    if let Ok(number) = spec.parse::<i64>() {
        let len = entries.len() as i64;
        let index = match number {
            n if n < 0 => len + n,
            0 => len - 1,
            n => n - 1,
        };
        return usize::try_from(index.clamp(0, len - 1)).map_err(|_| not_found());
    }
    entries
        .iter()
        .rposition(|entry| entry.starts_with(spec))
        .ok_or_else(not_found)
}

/// The range `first..=last` (either order), defaulting to the newest entry.
fn range(
    entries: &[String],
    first: Option<&String>,
    last: Option<&String>,
) -> Result<(usize, usize), ShellError> {
    if entries.is_empty() {
        return Err(ShellError::new(FC_NOT_FOUND, "fc: history is empty"));
    }
    let start = first.map_or(Ok(entries.len() - 1), |spec| find(entries, spec))?;
    let end = last.map_or(Ok(start), |spec| find(entries, spec))?;
    Ok((start.min(end), start.max(end)))
}

/// Runs `source` as a command line with the builtin's streams, after
/// showing it on stderr.
fn rerun(shell: &mut Shell, source: &str, io: &mut StdIo) -> Result<i32, ShellError> {
    writeln!(io.stderr, "{source}").map_err(io_error)?;
    let aliases = &shell.aliases;
    let program = crate::parse::parse(source, &|n: &str| aliases.get(n).cloned())?;
    io.stdout.flush().map_err(io_error)?;
    Ok(crate::exec::run_program(shell, &program, &io.streams))
}

/// A new folder only the user can enter, under a name nobody can guess:
/// what is saved in it is run.
fn private_dir() -> std::io::Result<PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    let dir = std::env::temp_dir().join(format!("hzksh-fc-{random:016x}"));
    // Fails when the name is taken, by a link too.
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

/// Opens `text` in the editor and returns what was saved. `Err` holds the
/// status when nothing is to run: the editor failed, or Ctrl+Z stopped it.
fn edit(
    shell: &mut Shell,
    editor: Option<&str>,
    text: &str,
) -> Result<Result<String, i32>, ShellError> {
    let failed = |error: std::io::Error| ShellError::new(FC_EDITOR_FAILED, format!("fc: {error}"));
    let editor = editor
        .map(str::to_owned)
        .or_else(|| shell.var("FCEDIT"))
        .or_else(|| shell.var("VISUAL"))
        .or_else(|| shell.var("EDITOR"))
        .unwrap_or_else(|| "vi".to_owned());
    let dir = private_dir().map_err(failed)?;
    let file = dir.join("command.sh");
    std::fs::write(&file, format!("{text}\n")).map_err(failed)?;
    let mut words = editor.split_whitespace();
    let program = words.next().unwrap_or("vi");
    let mut command = std::process::Command::new(program);
    command
        .args(words)
        .arg(&file)
        .env_clear()
        .envs(shell.vars.exported())
        .current_dir(&shell.cwd);
    let status = jobs::run_foreground(shell, command, &format!("{editor} {}", file.display()));
    // A stopped editor still has the file open: it stays.
    let Some(status) = status.map_err(failed)? else {
        eprintln!(
            "{}",
            crate::i18n::tr("fc: the editor is suspended; what it saves is not run")
        );
        return Ok(Err(STATUS_STOPPED));
    };
    let edited = std::fs::read_to_string(&file).map_err(failed);
    let _ = std::fs::remove_dir_all(&dir);
    if status != 0 {
        return Ok(Err(1));
    }
    Ok(Ok(edited?))
}

/// `fc -l [-nr] [first [last]]` lists history; `fc -s [old=new] [cmd]`
/// runs a command again with `old` replaced; `fc [-e editor] [first
/// [last]]` edits commands in `$FCEDIT`/`$EDITOR` and runs the result.
pub fn fc(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let (mut list, mut numbers, mut reverse, mut again) = (false, true, false, false);
    let mut editor = None;
    let mut rest = &args[1..];
    while let Some(arg) = rest
        .first()
        .filter(|a| a.len() > 1 && a.starts_with('-') && a.parse::<i64>().is_err())
    {
        rest = &rest[1..];
        if arg == "-e" {
            editor = rest.first().cloned();
            rest = rest.get(1..).unwrap_or_default();
            continue;
        }
        for flag in arg[1..].chars() {
            match flag {
                'l' => list = true,
                'n' => numbers = false,
                'r' => reverse = true,
                's' => again = true,
                other => {
                    return Err(ShellError::new(
                        "BUILTIN_USAGE",
                        format!("fc: -{other}: unknown option"),
                    ));
                }
            }
        }
    }
    let entries = history(shell)?;
    if again {
        let (replace, spec) = match rest.first().and_then(|first| first.split_once('=')) {
            Some((old, new)) => (Some((old.to_owned(), new.to_owned())), rest.get(1)),
            None => (None, rest.first()),
        };
        let (index, _) = range(&entries, spec, None)?;
        let command = match replace {
            Some((old, new)) => entries[index].replace(&old, &new),
            None => entries[index].clone(),
        };
        return rerun(shell, &command, io);
    }
    if list {
        let (start, end) = match rest.first() {
            None => (
                entries.len().saturating_sub(LISTED),
                entries.len().saturating_sub(1),
            ),
            // `fc -l -3`: from there to the newest entry.
            Some(_) => {
                let newest = (entries.len().max(1)).to_string();
                range(&entries, rest.first(), rest.get(1).or(Some(&newest)))?
            }
        };
        let mut indexes: Vec<usize> = (start..=end).filter(|i| *i < entries.len()).collect();
        if reverse {
            indexes.reverse();
        }
        for index in indexes {
            match numbers {
                true => writeln!(io.stdout, "{:>5}  {}", index + 1, entries[index]),
                false => writeln!(io.stdout, "\t{}", entries[index]),
            }
            .map_err(io_error)?;
        }
        return Ok(0);
    }
    let (start, end) = range(&entries, rest.first(), rest.get(1))?;
    let text = entries[start..=end].join("\n");
    let edited = match edit(shell, editor.as_deref(), &text)? {
        Ok(edited) => edited,
        Err(status) => return Ok(status),
    };
    if edited.trim().is_empty() {
        return Ok(0);
    }
    rerun(shell, edited.trim_end(), io)
}
