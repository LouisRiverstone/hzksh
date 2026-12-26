//! `recent [QUERY]`: the files that were arguments of recent commands run
//! in this folder (`vim src/main.rs`, `cat .env`) and still exist, newest
//! first, the start of each beside the list. Enter opens one in the
//! editor; Alt+R at the prompt picks one and puts it in the line.

use std::io::Write;
use std::path::Path;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const USAGE: &str = "usage: recent [QUERY]";
/// History lines looked at.
const HISTORY: usize = 5000;
/// Files listed, at most.
const MAX_FILES: usize = 200;

/// The words of a command line as the command gets them: quotes and
/// backslashes taken off; `;`, `|`, `&`, redirections and parentheses end
/// a word and are left out.
pub fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('"'), '\\') => match chars.next() {
                Some(next) if "\"\\$`".contains(next) => word.push(next),
                Some(next) => {
                    word.push('\\');
                    word.push(next);
                }
                None => word.push('\\'),
            },
            (Some(_), _) => word.push(c),
            (None, '\\') => {
                started = true;
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            (None, '\'' | '"') => {
                started = true;
                quote = Some(c);
            }
            (None, c) if c.is_whitespace() || ";|&<>()".contains(c) => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (None, c) => {
                started = true;
                word.push(c);
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// The words of `line` that name a file in `cwd`, in their order: not the
/// command, not options, not assignments. `~/` is `home`.
pub fn files_in(line: &str, cwd: &Path, home: Option<&Path>) -> Vec<String> {
    words(line)
        .into_iter()
        .skip(1)
        .filter(|word| !word.is_empty() && !word.starts_with('-'))
        .filter(|word| {
            !word
                .split_once('=')
                .is_some_and(|(name, _)| !name.contains('/'))
        })
        .filter(|word| {
            let path = match (word.strip_prefix("~/"), home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ => cwd.join(word),
            };
            path.is_file()
        })
        .collect()
}

/// The files of `commands` (newest first) run in `cwd`, once each, newest
/// first: `(file, the command that used it last)`.
pub fn recent_files(
    commands: &[(String, Option<String>)],
    cwd: &Path,
    home: Option<&Path>,
) -> Vec<(String, String)> {
    let here = cwd.to_string_lossy();
    let mut found: Vec<(String, String)> = Vec::new();
    for (command, dir) in commands {
        if dir.as_deref() != Some(here.as_ref()) {
            continue;
        }
        for file in files_in(command, cwd, home) {
            let clean = file.strip_prefix("./").unwrap_or(&file).to_owned();
            if !found.iter().any(|(known, _)| *known == clean) {
                found.push((clean, command.clone()));
            }
        }
        if found.len() >= MAX_FILES {
            break;
        }
    }
    found
}

fn found(shell: &Shell) -> Vec<(String, String)> {
    let commands: Vec<(String, Option<String>)> = shell
        .history
        .as_ref()
        .map(|history| history.detailed(HISTORY))
        .unwrap_or_default()
        .into_iter()
        .map(|entry| (entry.command, entry.cwd))
        .collect();
    let home = hzksh_api::Shell::var(shell, "HOME").map(std::path::PathBuf::from);
    recent_files(&commands, &shell.cwd, home.as_deref())
}

/// The list, for `recent` and Alt+R: the chosen file, as typed.
pub fn pick(shell: &Shell, query: &str) -> Option<String> {
    let files = found(shell);
    let items = files
        .iter()
        .map(|(file, command)| hzksh_api::PickItem {
            value: file.clone(),
            detail: command.clone(),
            tags: 0,
        })
        .collect();
    let pick = hzksh_api::Pick {
        title: "recent".to_owned(),
        query: query.to_owned(),
        items,
        preview: true,
        ..hzksh_api::Pick::default()
    };
    crate::picker::run(pick, &shell.cwd)?.into_iter().next()
}

pub fn recent(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.get(1).is_some_and(|arg| arg.starts_with('-')) {
        return Err(ShellError::new("BUILTIN_USAGE", USAGE));
    }
    if !crate::picker::at_terminal(io) {
        for (file, _) in found(shell) {
            writeln!(io.stdout, "{file}").map_err(io_error)?;
        }
        return Ok(0);
    }
    if found(shell).is_empty() {
        return Err(ShellError::new(
            "RECENT_NONE",
            crate::i18n::tr("recent: no command run here named a file that still exists")
                .into_owned(),
        ));
    }
    let Some(file) = pick(shell, &args[1..].join(" ")) else {
        return Ok(1);
    };
    io.stdout.flush().map_err(io_error)?;
    let line = format!("${{VISUAL:-${{EDITOR:-vi}}}} -- {}", super::quote(&file));
    Ok(crate::exec::run_line(shell, &line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_lose_their_quotes_and_operators_split_them() {
        assert_eq!(
            words(r#"vim "my file.rs" b\ c 'd'>out; cat x|wc"#),
            ["vim", "my file.rs", "b c", "d", "out", "cat", "x", "wc"]
        );
        assert_eq!(words(r#"echo "a\"b" ''"#), ["echo", "a\"b", ""]);
    }

    #[test]
    fn only_files_that_exist_here_are_kept_newest_first() {
        let dir = crate::fsx::private_temp_dir("recent").unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        for file in ["src/main.rs", ".env", "notes.md"] {
            std::fs::write(dir.join(file), "x").unwrap();
        }
        let here = Some(dir.to_string_lossy().into_owned());
        let commands: Vec<(String, Option<String>)> = [
            ("cat .env", here.clone()),
            ("vim -p src/main.rs gone.rs src", here.clone()),
            ("cat notes.md", Some("/elsewhere".to_owned())),
            ("git add ./.env FOO=1", here.clone()),
            ("make", here.clone()),
        ]
        .into_iter()
        .map(|(command, dir)| (command.to_owned(), dir))
        .collect();
        let found = recent_files(&commands, &dir, None);
        assert_eq!(
            found,
            [
                (".env".to_owned(), "cat .env".to_owned()),
                (
                    "src/main.rs".to_owned(),
                    "vim -p src/main.rs gone.rs src".to_owned()
                ),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
