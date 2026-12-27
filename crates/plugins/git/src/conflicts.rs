//! `gconf`: the files a merge, rebase or cherry-pick left in conflict, in a
//! picker with their conflicting parts beside the list. Enter opens one in
//! `$VISUAL`/`$EDITOR` at its first marker; Alt+O keeps our side of every
//! conflict in it, Alt+T theirs. A file left without markers is staged
//! after asking; when none is left it says how to go on.

use std::path::{Path, PathBuf};

use hzksh_api::{Command, Io, Pick, PickAction, PickActionKey, PickItem, PluginError, Shell};

use crate::quote;
use crate::staging::{changes, git, io_error, pathspec};

/// Lines of a file that open, split and close a conflict.
const OPEN: &str = "<<<<<<<";
const BASE: &str = "|||||||";
const SPLIT: &str = "=======";
const CLOSE: &str = ">>>>>>>";

/// The side kept of each conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Ours,
    Theirs,
}

/// Where each conflict starts (1-based line numbers).
pub fn markers(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| line.starts_with(OPEN))
        .map(|(at, _)| at + 1)
        .collect()
}

/// `text` with every conflict replaced by one of its sides; the parts
/// git merged on its own stay. `None` when a conflict is not closed.
pub fn keep(text: &str, side: Side) -> Option<String> {
    #[derive(PartialEq)]
    enum Part {
        Outside,
        Ours,
        Base,
        Theirs,
    }
    let mut part = Part::Outside;
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let next = match (&part, line) {
            (Part::Outside, l) if l.starts_with(OPEN) => Some(Part::Ours),
            (Part::Ours, l) if l.starts_with(BASE) => Some(Part::Base),
            (Part::Ours | Part::Base, l) if l.starts_with(SPLIT) => Some(Part::Theirs),
            (Part::Theirs, l) if l.starts_with(CLOSE) => Some(Part::Outside),
            _ => None,
        };
        if let Some(next) = next {
            part = next;
            continue;
        }
        let kept = match part {
            Part::Outside => true,
            Part::Ours => side == Side::Ours,
            Part::Theirs => side == Side::Theirs,
            Part::Base => false,
        };
        if kept {
            out.push_str(line);
        }
    }
    (part == Part::Outside).then_some(out)
}

/// The conflicts of a file, each with its line number, for the preview.
pub fn excerpt(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut inside = false;
    for (at, line) in text.lines().enumerate() {
        if line.starts_with(OPEN) {
            inside = true;
            if !lines.is_empty() {
                lines.push(String::new());
            }
        }
        if inside {
            lines.push(format!("{:>5} {}", at + 1, line.replace('\t', "    ")));
        }
        if line.starts_with(CLOSE) {
            inside = false;
        }
    }
    lines
}

/// What is under way in the repository, as the command that goes on with
/// it once the conflicts are solved.
pub fn continue_command(git_dir: &Path) -> Option<&'static str> {
    [
        ("rebase-merge", "git rebase --continue"),
        ("rebase-apply", "git rebase --continue"),
        ("CHERRY_PICK_HEAD", "git cherry-pick --continue"),
        ("REVERT_HEAD", "git revert --continue"),
        ("MERGE_HEAD", "git merge --continue"),
    ]
    .into_iter()
    .find(|(name, _)| git_dir.join(name).exists())
    .map(|(_, command)| command)
}

/// The command line that opens `file` at `line` in the editor.
pub fn editor_line(editor: &str, file: &str, line: usize) -> String {
    let program = editor
        .split_whitespace()
        .next()
        .and_then(|word| word.rsplit('/').next())
        .unwrap_or_default();
    match program {
        "code" | "codium" | "code-insiders" | "cursor" => {
            format!("{editor} -g {}", quote(&format!("{file}:{line}")))
        }
        _ => format!("{editor} +{line} {}", quote(file)),
    }
}

/// The files in conflict, from the top of the repository.
fn conflicted(cwd: &Path) -> Option<(PathBuf, Vec<String>)> {
    let top = git(cwd, &["rev-parse", "--show-toplevel"])?;
    let text = git(cwd, &["status", "--porcelain", "-z"])?;
    let files = changes(&text)
        .into_iter()
        .filter(|change| {
            change.staged == 'U'
                || change.unstaged == 'U'
                || (change.staged == 'A' && change.unstaged == 'A')
                || (change.staged == 'D' && change.unstaged == 'D')
        })
        .map(|change| change.path)
        .collect();
    Some((PathBuf::from(top.trim_end_matches('\n')), files))
}

fn detail(top: &Path, path: &str) -> String {
    let count = std::fs::read_to_string(top.join(path))
        .map(|text| markers(&text).len())
        .unwrap_or(0);
    match count {
        0 => hzksh_api::ui::tr("no markers left"),
        1 => hzksh_api::ui::tr("1 conflict"),
        n => hzksh_api::ui::tr(&format!("{n} conflicts")),
    }
}

fn ask(io: &mut Io<'_>, question: &str) -> Result<bool, PluginError> {
    write!(io.stdout, "{question} [y/N] ").map_err(io_error)?;
    io.stdout.flush().map_err(io_error)?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).map_err(io_error)?;
    Ok(matches!(
        answer.trim().to_lowercase().as_str(),
        "y" | "yes" | "s" | "sim"
    ))
}

fn say(io: &mut Io<'_>, text: &str) -> Result<(), PluginError> {
    writeln!(io.stdout, "{}", hzksh_api::ui::tr(text)).map_err(io_error)
}

/// When nothing is left in conflict: the command that goes on.
fn done(io: &mut Io<'_>, cwd: &Path) -> Result<i32, PluginError> {
    let git_dir = git(cwd, &["rev-parse", "--absolute-git-dir"]).unwrap_or_default();
    match continue_command(Path::new(git_dir.trim_end_matches('\n'))) {
        Some(command) => say(io, &format!("no conflicts left: {command} goes on"))?,
        None => say(io, "no conflicts left")?,
    }
    Ok(0)
}

pub struct Conflicts;

impl Command for Conflicts {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 {
            writeln!(io.stderr, "{}", hzksh_api::ui::tr("usage: gconf")).map_err(io_error)?;
            return Ok(2);
        }
        let cwd = shell.cwd().to_owned();
        let Some((top, files)) = conflicted(&cwd) else {
            writeln!(
                io.stderr,
                "{}",
                hzksh_api::ui::tr("gconf: not in a git repository")
            )
            .map_err(io_error)?;
            return Ok(1);
        };
        if files.is_empty() {
            return done(io, &cwd);
        }
        if !crate::staging::interactive(io) {
            for path in &files {
                writeln!(io.stdout, "{path}\t{}", detail(&top, path)).map_err(io_error)?;
            }
            return Ok(1);
        }
        let actions = [
            PickAction::new(PickActionKey::Alt('o'), hzksh_api::ui::tr("keep ours")),
            PickAction::new(PickActionKey::Alt('t'), hzksh_api::ui::tr("keep theirs")),
        ];
        let preview = |path: &str| -> Vec<String> {
            std::fs::read_to_string(top.join(path))
                .map(|text| excerpt(&text))
                .unwrap_or_default()
        };
        loop {
            let Some((_, files)) = conflicted(&cwd) else {
                return Ok(1);
            };
            if files.is_empty() {
                return done(io, &cwd);
            }
            let pick = Pick {
                title: hzksh_api::ui::tr("conflicts"),
                items: files
                    .iter()
                    .map(|path| PickItem {
                        value: path.clone(),
                        detail: detail(&top, path),
                        tags: 0,
                    })
                    .collect(),
                ..Pick::default()
            };
            let Some(picked) = shell.pick_with_actions(pick, Some(&preview), &actions) else {
                return Ok(1);
            };
            let Some(path) = picked.values.into_iter().next() else {
                return Ok(1);
            };
            let file = top.join(&path);
            let text = std::fs::read_to_string(&file).map_err(io_error)?;
            match picked.action {
                Some(index) => {
                    let side = match index {
                        0 => Side::Ours,
                        _ => Side::Theirs,
                    };
                    let Some(solved) = keep(&text, side) else {
                        say(
                            io,
                            &format!(
                                "gconf: {path} has a conflict that is not closed; open it with Enter"
                            ),
                        )?;
                        continue;
                    };
                    std::fs::write(&file, solved).map_err(io_error)?;
                }
                None => {
                    let line = markers(&text).first().copied().unwrap_or(1);
                    let editor = shell
                        .var("VISUAL")
                        .filter(|value| !value.is_empty())
                        .or_else(|| shell.var("EDITOR").filter(|value| !value.is_empty()))
                        .unwrap_or_else(|| "vi".to_owned());
                    let at = file.to_string_lossy().into_owned();
                    shell.run(&editor_line(&editor, &at, line));
                }
            }
            let left = std::fs::read_to_string(&file)
                .map(|text| markers(&text).len())
                .unwrap_or(0);
            if left > 0 {
                continue;
            }
            let question = hzksh_api::ui::tr(&format!("{path} has no conflicts left: git add it?"));
            if ask(io, &question)? {
                let spec = pathspec(&path);
                shell.run(&format!("git add -- {}", quote(&spec)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "a\n<<<<<<< HEAD\nours 1\n=======\ntheirs 1\n>>>>>>> topic\nb\n<<<<<<< HEAD\nours 2\n||||||| base\nold 2\n=======\ntheirs 2\n>>>>>>> topic\nc\n";

    #[test]
    fn a_side_is_kept_of_every_conflict() {
        assert_eq!(markers(TEXT), [2, 8]);
        assert_eq!(keep(TEXT, Side::Ours).unwrap(), "a\nours 1\nb\nours 2\nc\n");
        assert_eq!(
            keep(TEXT, Side::Theirs).unwrap(),
            "a\ntheirs 1\nb\ntheirs 2\nc\n"
        );
        assert_eq!(keep("x\n<<<<<<< HEAD\ny\n", Side::Ours), None);
        assert_eq!(
            keep("no conflict\n", Side::Theirs).unwrap(),
            "no conflict\n"
        );
    }

    #[test]
    fn the_preview_shows_each_conflict_with_its_lines() {
        let shown = excerpt(TEXT);
        assert_eq!(shown[0], "    2 <<<<<<< HEAD");
        assert_eq!(shown[4], "    6 >>>>>>> topic");
        assert_eq!(shown[5], "");
        assert_eq!(shown[6], "    8 <<<<<<< HEAD");
        assert_eq!(shown.len(), 13);
    }

    #[test]
    fn the_editor_opens_at_the_line() {
        assert_eq!(editor_line("vim", "/r/a b.rs", 12), "vim +12 '/r/a b.rs'");
        assert_eq!(
            editor_line("/usr/bin/code --wait", "/r/x.rs", 3),
            "/usr/bin/code --wait -g '/r/x.rs:3'"
        );
    }

    #[test]
    fn a_merge_in_conflict_is_listed_solved_and_continued() {
        let top = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-gconf-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(&top)
                .env("HOME", &top)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            output.status.success()
        };
        assert!(run(&["init", "-q", "-b", "main"]));
        std::fs::write(top.join("f.txt"), "a\nb\nc\n").unwrap();
        assert!(run(&["add", "."]));
        assert!(run(&["commit", "-qm", "one"]));
        assert!(run(&["checkout", "-qb", "topic"]));
        std::fs::write(top.join("f.txt"), "a\ntopic\nc\n").unwrap();
        assert!(run(&["commit", "-qam", "topic"]));
        assert!(run(&["checkout", "-q", "main"]));
        std::fs::write(top.join("f.txt"), "a\nmain\nc\n").unwrap();
        assert!(run(&["commit", "-qam", "main"]));
        assert!(!run(&["merge", "-q", "topic"]));
        let (root, files) = conflicted(&top).unwrap();
        assert_eq!(files, ["f.txt"]);
        let git_dir = root.join(".git");
        assert_eq!(continue_command(&git_dir), Some("git merge --continue"));
        let text = std::fs::read_to_string(top.join("f.txt")).unwrap();
        assert!(excerpt(&text).iter().any(|line| line.ends_with("topic")));
        std::fs::write(top.join("f.txt"), keep(&text, Side::Theirs).unwrap()).unwrap();
        assert_eq!(
            std::fs::read_to_string(top.join("f.txt")).unwrap(),
            "a\ntopic\nc\n"
        );
        assert!(run(&["add", "--", &pathspec("f.txt")]));
        assert!(conflicted(&top).unwrap().1.is_empty());
        std::fs::remove_dir_all(&top).unwrap();
    }
}
