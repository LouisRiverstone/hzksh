//! `abbr --suggest` (`hzksh suggest`): the long command lines the history
//! repeats, each with an abbreviation that names nothing yet. In a
//! terminal they open in a picker and the ones chosen are added to
//! `~/.hzkshrc`; anywhere else they are printed as `abbr` lines and
//! nothing is written.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const USAGE: &str = "usage: abbr --suggest [--min N] [--top N]";
/// A line shorter than this is not worth an abbreviation.
const MIN_CHARS: usize = 12;
/// The words of a line the name takes a letter from.
const NAME_WORDS: usize = 6;

/// A line the history repeats, and the abbreviation proposed for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub name: String,
    pub expansion: String,
    pub count: usize,
}

/// The first letter of each word, past the dashes of an option:
/// `docker compose logs -f api` gives `dclfa`.
pub fn initials(line: &str) -> String {
    let mut name: String = line
        .split_whitespace()
        .filter_map(|word| word.trim_start_matches('-').chars().next())
        .filter(char::is_ascii_alphanumeric)
        .take(NAME_WORDS)
        .map(|letter| letter.to_ascii_lowercase())
        .collect();
    // One letter names too much: take the second of the first word too.
    if name.len() == 1
        && let Some(second) = line.chars().nth(1).filter(char::is_ascii_alphanumeric)
    {
        name.push(second.to_ascii_lowercase());
    }
    name
}

/// Whether a line is one to suggest at all: one line, two words or more,
/// long enough, and not a secret.
fn worth_it(line: &str, secrets: &crate::secrets::Secrets) -> bool {
    !line.contains('\n')
        && line.chars().count() >= MIN_CHARS
        && line.split_whitespace().nth(1).is_some()
        && !secrets.found_in(line)
}

/// The lines run at least `min` times, most repeated first (then the
/// longest), with a name `taken` refuses for none of them. Lines that
/// already are an abbreviation or an alias are left out.
pub fn suggestions(
    lines: &[String],
    min: usize,
    top: usize,
    known: &HashSet<&str>,
    worth: &dyn Fn(&str) -> bool,
    taken: &mut dyn FnMut(&str) -> bool,
) -> Vec<Suggestion> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for line in lines {
        let line = line.trim();
        if worth(line) && !known.contains(line) {
            *counts.entry(line).or_default() += 1;
        }
    }
    let mut repeated: Vec<(&str, usize)> = counts
        .into_iter()
        .filter(|(_, count)| *count >= min.max(2))
        .collect();
    repeated.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then(b.0.len().cmp(&a.0.len()))
            .then(a.0.cmp(b.0))
    });
    let mut names: HashSet<String> = HashSet::new();
    let mut found = Vec::new();
    for (line, count) in repeated {
        if found.len() >= top {
            break;
        }
        let base = initials(line);
        if base.len() < 2 {
            continue;
        }
        let name = std::iter::once(base.clone())
            .chain((2..10).map(|n| format!("{base}{n}")))
            .find(|name| !names.contains(name) && !taken(name));
        let Some(name) = name else {
            continue;
        };
        names.insert(name.clone());
        found.push(Suggestion {
            name,
            expansion: line.to_owned(),
            count,
        });
    }
    found
}

/// The line that defines it, as `abbr` takes it.
pub fn abbr_line(suggestion: &Suggestion) -> String {
    format!(
        "abbr {} {}",
        suggestion.name,
        super::quote(&suggestion.expansion)
    )
}

/// Adds `lines` at the end of `file`, on a line of their own.
fn append(file: &Path, lines: &[String]) -> std::io::Result<()> {
    let mut handle = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(file)?;
    let mut text = String::new();
    let length = handle.metadata()?.len();
    if length > 0 {
        let mut last = [0u8; 1];
        handle.seek(SeekFrom::Start(length - 1))?;
        handle.read_exact(&mut last)?;
        if last[0] != b'\n' {
            text.push('\n');
        }
    }
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    handle.write_all(text.as_bytes())
}

fn number(args: &[String], at: usize) -> Result<usize, ShellError> {
    args.get(at + 1)
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| ShellError::new("BUILTIN_USAGE", USAGE))
}

/// `abbr --suggest [--min N] [--top N]`; `args` start after `--suggest`.
pub fn suggest(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut min = 5;
    let mut top = 10;
    let mut at = 0;
    while at < args.len() {
        match args[at].as_str() {
            "--min" => min = number(args, at)?,
            "--top" => top = number(args, at)?,
            _ => return Err(ShellError::new("BUILTIN_USAGE", USAGE)),
        }
        at += 2;
    }
    // Plugins' abbreviations count as taken names.
    crate::startup::load_deferred_plugins(shell);
    let lines: Vec<String> = crate::cli::stats::read(None, None)?
        .into_iter()
        .map(|run| run.command)
        .collect();
    let known: HashSet<String> = shell
        .abbreviations
        .values()
        .chain(shell.aliases.values())
        .map(|value| value.trim().to_owned())
        .collect();
    let known: HashSet<&str> = known.iter().map(String::as_str).collect();
    let secrets = shell.secrets.clone();
    let worth = |line: &str| worth_it(line, &secrets);
    let found = suggestions(&lines, min, top, &known, &worth, &mut |name| {
        shell.abbreviations.contains_key(name) || !super::core::kinds(shell, name, false).is_empty()
    });
    if found.is_empty() {
        writeln!(
            io.stdout,
            "{}",
            crate::i18n::tr(&format!(
                "no command line repeated {min} times or more is long enough for an abbreviation"
            ))
        )
        .map_err(io_error)?;
        return Ok(0);
    }
    if !crate::picker::at_terminal(io) {
        for suggestion in &found {
            writeln!(
                io.stdout,
                "{}  # {}",
                abbr_line(suggestion),
                crate::i18n::tr(&format!("run {} times", suggestion.count))
            )
            .map_err(io_error)?;
        }
        return Ok(0);
    }
    let items = found
        .iter()
        .map(|suggestion| hzksh_api::PickItem {
            value: suggestion.name.clone(),
            detail: format!(
                "{}  {}",
                crate::i18n::tr(&format!("run {} times", suggestion.count)),
                suggestion.expansion
            ),
            tags: 0,
        })
        .collect();
    let pick = hzksh_api::Pick {
        title: crate::i18n::tr("abbreviation").into_owned(),
        items,
        multi: true,
        ..hzksh_api::Pick::default()
    };
    let cwd = shell.cwd.clone();
    let Some(chosen) = crate::picker::run(pick, &cwd) else {
        writeln!(io.stdout, "{}", crate::i18n::tr("nothing saved")).map_err(io_error)?;
        return Ok(1);
    };
    let chosen: Vec<&Suggestion> = found
        .iter()
        .filter(|suggestion| chosen.contains(&suggestion.name))
        .collect();
    let Some(rc) = rc_file(shell) else {
        return Err(ShellError::new(
            "SUGGEST_NO_HOME",
            crate::i18n::tr("abbr: HOME is not set").into_owned(),
        ));
    };
    let lines: Vec<String> = chosen
        .iter()
        .map(|suggestion| abbr_line(suggestion))
        .collect();
    append(&rc, &lines).map_err(io_error)?;
    for suggestion in chosen {
        shell.global_abbreviations.remove(&suggestion.name);
        shell
            .abbreviations
            .insert(suggestion.name.clone(), suggestion.expansion.clone());
        writeln!(
            io.stdout,
            "{}",
            crate::i18n::tr(&format!(
                "saved {} = {} in ~/.hzkshrc",
                suggestion.name, suggestion.expansion
            ))
        )
        .map_err(io_error)?;
    }
    Ok(0)
}

fn rc_file(shell: &Shell) -> Option<PathBuf> {
    hzksh_api::Shell::var(shell, "HOME")
        .filter(|home| !home.is_empty())
        .map(|home| Path::new(&home).join(".hzkshrc"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(spec: &[(&str, usize)]) -> Vec<String> {
        spec.iter()
            .flat_map(|(line, times)| std::iter::repeat_n((*line).to_owned(), *times))
            .collect()
    }

    fn worth(line: &str) -> bool {
        worth_it(line, &crate::secrets::Secrets::default())
    }

    #[test]
    fn the_name_takes_the_first_letter_of_each_word() {
        assert_eq!(initials("docker compose logs -f api"), "dclfa");
        assert_eq!(initials("git push --force-with-lease"), "gpf");
        assert_eq!(initials("kubectl get pods | less"), "kgpl");
        assert_eq!(initials("make"), "ma");
    }

    #[test]
    fn repeated_long_lines_come_most_repeated_first_with_free_names() {
        let history = lines(&[
            ("docker compose logs -f api", 40),
            ("git status", 90),
            ("cargo test -q -p hzksh", 7),
            ("cargo test -q -p hzksh-api", 6),
            ("ls", 200),
            ("kubectl get pods -A", 3),
            ("export GITHUB_TOKEN=abc123 && make release", 9),
            ("git checkout main", 12),
        ]);
        let known = HashSet::from(["git checkout main"]);
        let found = suggestions(&history, 5, 10, &known, &worth, &mut |name| {
            name == "ctqph" || name == "dclfa"
        });
        let shown: Vec<(&str, &str, usize)> = found
            .iter()
            .map(|s| (s.name.as_str(), s.expansion.as_str(), s.count))
            .collect();
        assert_eq!(
            shown,
            [
                ("dclfa2", "docker compose logs -f api", 40),
                ("ctqph2", "cargo test -q -p hzksh", 7),
                ("ctqph3", "cargo test -q -p hzksh-api", 6),
            ]
        );
        let none = suggestions(&history, 5, 1, &known, &worth, &mut |_| false);
        assert_eq!(none.len(), 1);
    }

    #[test]
    fn the_line_written_defines_it_again() {
        let suggestion = Suggestion {
            name: "gcm".into(),
            expansion: "git commit -m 'wip'".into(),
            count: 3,
        };
        assert_eq!(
            abbr_line(&suggestion),
            r"abbr gcm 'git commit -m '\''wip'\'''"
        );
    }

    #[test]
    fn appending_starts_on_a_line_of_its_own() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-suggest-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let rc = dir.join(".hzkshrc");
        std::fs::write(&rc, "alias ll='ls -l'").unwrap();
        append(&rc, &["abbr dclfa 'docker compose logs -f api'".to_owned()]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&rc).unwrap(),
            "alias ll='ls -l'\nabbr dclfa 'docker compose logs -f api'\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
