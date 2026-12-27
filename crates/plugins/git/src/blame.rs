//! `gblame FILE`: each line of the file in a picker with its author, date
//! and commit, and that commit's diff beside the list. Enter shows the file
//! as it was before that commit (the blame of its parent), Alt+C copies the
//! hash. With other arguments, or into a pipe, it runs `git blame`.

use std::path::Path;

use hzksh_api::{Command, Io, Pick, PickAction, PickActionKey, PickItem, PluginError, Shell};

use crate::quote;
use crate::staging::{git, io_error};

/// A commit made of zeros: lines not committed yet.
const UNCOMMITTED: &str = "0000000000000000000000000000000000000000";

/// One line of `git blame --line-porcelain`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub hash: String,
    pub number: usize,
    pub author: String,
    /// Seconds since 1970.
    pub time: i64,
    pub summary: String,
    /// The commit before this one and the file's name there, when any.
    pub previous: Option<(String, String)>,
    pub text: String,
}

/// The lines of `git blame --line-porcelain`.
pub fn lines(porcelain: &str) -> Vec<Line> {
    let mut found = Vec::new();
    let mut line = Line::default();
    for row in porcelain.lines() {
        if let Some(text) = row.strip_prefix('\t') {
            line.text = text.to_owned();
            found.push(std::mem::take(&mut line));
            continue;
        }
        let (key, value) = row.split_once(' ').unwrap_or((row, ""));
        match key {
            "author" => line.author = value.to_owned(),
            "author-time" => line.time = value.parse().unwrap_or(0),
            "summary" => line.summary = value.to_owned(),
            "previous" => {
                line.previous = value
                    .split_once(' ')
                    .map(|(hash, file)| (hash.to_owned(), file.to_owned()));
            }
            _ if key.len() == 40 && key.bytes().all(|b| b.is_ascii_hexdigit()) => {
                line.hash = key.to_owned();
                line.number = value
                    .split(' ')
                    .nth(1)
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
            }
            _ => {}
        }
    }
    found
}

/// `2026-12-27` for seconds since 1970 (UTC).
pub fn date(seconds: i64) -> String {
    // Days to a civil date (Howard Hinnant's algorithm).
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `  12 abc1234 the line` and `author · 2026-12-27 · summary`.
fn item(line: &Line, width: usize) -> PickItem {
    let short = line.hash.get(..7).unwrap_or(&line.hash);
    let text = line.text.replace('\t', "    ");
    let detail = match line.hash == UNCOMMITTED {
        true => hzksh_api::ui::tr("not committed yet"),
        false => format!("{} · {} · {}", line.author, date(line.time), line.summary),
    };
    PickItem {
        value: format!("{:>width$} {short} {text}", line.number),
        detail,
        tags: 0,
    }
}

/// The hash in a picked value: the second word.
fn hash_of(value: &str) -> Option<&str> {
    value.split_whitespace().nth(1)
}

/// `git blame` of `file` at `rev` (the worktree when `None`).
fn blame(cwd: &Path, file: &str, rev: Option<&str>) -> Option<Vec<Line>> {
    let mut args = vec!["blame", "--line-porcelain"];
    args.extend(rev);
    args.extend(["--", file]);
    git(cwd, &args).map(|out| lines(&out))
}

pub struct Blame;

impl Command for Blame {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let single = args.len() == 2 && !args[1].starts_with('-');
        if !single || !crate::staging::interactive(io) {
            return crate::picker::passthrough(shell, io, &["blame"], &args[1..]);
        }
        let cwd = shell.cwd().to_owned();
        let has_clipboard = shell.command_names().iter().any(|name| name == "clipcopy");
        let mut actions = Vec::new();
        if has_clipboard {
            actions.push(PickAction::new(
                PickActionKey::Alt('c'),
                hzksh_api::ui::tr("copy hash"),
            ));
        }
        let preview = |value: &str| -> Vec<String> {
            let Some(hash) = hash_of(value).filter(|hash| !UNCOMMITTED.starts_with(hash)) else {
                return Vec::new();
            };
            git(
                &cwd,
                &[
                    "show",
                    "--no-color",
                    "--format=%h %s%n%an · %ad",
                    "--date=short",
                    hash,
                ],
            )
            .unwrap_or_default()
            .lines()
            .map(|line| line.replace('\t', "    "))
            .collect()
        };
        let mut file = args[1].clone();
        let mut rev: Option<String> = None;
        loop {
            let Some(found) = blame(&cwd, &file, rev.as_deref()) else {
                writeln!(
                    io.stderr,
                    "{}",
                    hzksh_api::ui::tr(&format!("gblame: git cannot blame {file}"))
                )
                .map_err(io_error)?;
                return Ok(1);
            };
            let width = found.last().map_or(1, |line| line.number.to_string().len());
            let title = match &rev {
                Some(rev) => format!("{file} @ {}", rev.get(..7).unwrap_or(rev)),
                None => file.clone(),
            };
            let pick = Pick {
                title,
                items: found.iter().map(|line| item(line, width)).collect(),
                ..Pick::default()
            };
            let Some(picked) = shell.pick_with_actions(pick, Some(&preview), &actions) else {
                return Ok(0);
            };
            let Some(value) = picked.values.into_iter().next() else {
                return Ok(1);
            };
            let Some(line) = found.iter().find(|line| item(line, width).value == value) else {
                return Ok(1);
            };
            if picked.action.is_some() {
                let hash = line.hash.clone();
                if shell.run(&format!("printf %s {} | clipcopy", quote(&hash))) == 0 {
                    writeln!(
                        io.stdout,
                        "{}",
                        hzksh_api::ui::tr(&format!("copied {hash}"))
                    )
                    .map_err(io_error)?;
                }
                continue;
            }
            let Some((parent, name)) = line.previous.clone() else {
                let short = line.hash.get(..7).unwrap_or(&line.hash).to_owned();
                writeln!(
                    io.stdout,
                    "{}",
                    hzksh_api::ui::tr(&format!(
                        "gblame: nothing before {short}: the line starts there"
                    ))
                )
                .map_err(io_error)?;
                continue;
            };
            rev = Some(parent);
            file = name;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_civil_days_in_utc() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_798_329_600), "2026-12-27");
    }

    #[test]
    fn a_real_file_is_blamed_line_by_line_back_to_its_parent() {
        let top = hzksh_testdir::TempDir::new("gblame");
        let run = |args: &[&str], who: &str| {
            let output = std::process::Command::new("git")
                .args(["-c", &format!("user.name={who}"), "-c", "user.email=t@t"])
                .args(args)
                .current_dir(&top)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        run(&["init", "-q", "-b", "main"], "Ana");
        std::fs::write(top.join("f.txt"), "one\ntwo\n").unwrap();
        run(&["add", "."], "Ana");
        run(&["commit", "-qm", "first"], "Ana");
        std::fs::write(top.join("f.txt"), "one\nTWO\nthree\n").unwrap();
        run(&["commit", "-qam", "second"], "Bia");
        std::fs::write(top.join("f.txt"), "one\nTWO\nthree\nfour\n").unwrap();

        let now = blame(&top, "f.txt", None).unwrap();
        assert_eq!(now.len(), 4);
        assert_eq!(
            (now[0].author.as_str(), now[0].text.as_str()),
            ("Ana", "one")
        );
        assert_eq!((now[1].summary.as_str(), now[1].number), ("second", 2));
        assert_eq!(now[3].hash, UNCOMMITTED);
        assert_eq!(item(&now[3], 1).detail, "not committed yet");
        assert!(now[0].previous.is_none());
        let shown = item(&now[1], 1);
        assert_eq!(hash_of(&shown.value), now[1].hash.get(..7));
        assert!(shown.detail.starts_with("Bia · "), "{}", shown.detail);
        assert!(shown.detail.ends_with(" · second"), "{}", shown.detail);

        // The file before `second`: line 2 as it was.
        let (parent, name) = now[1].previous.clone().unwrap();
        let before = blame(&top, &name, Some(&parent)).unwrap();
        let texts: Vec<&str> = before.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["one", "two"]);
        assert!(before.iter().all(|line| line.summary == "first"));
    }
}
