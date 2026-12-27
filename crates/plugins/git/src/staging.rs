//! `gadd`, `grestore` and `gfixup` with no arguments open a picker with the
//! diff beside the list: files to stage, files whose changes to throw away
//! (after asking), and the commit the staged changes belong to. With
//! arguments they run `git add`, `git restore` and `git commit --fixup`.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use hzksh_api::{Command, Io, Pick, PickItem, PluginError, Shell};

use crate::quote;

pub(crate) fn io_error(error: std::io::Error) -> PluginError {
    PluginError::new("IO_ERROR", error.to_string())
}

fn git_output(cwd: &Path, args: &[&str]) -> Option<std::process::Output> {
    std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
}

pub(crate) fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = git_output(cwd, args)?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(crate) fn interactive(io: &Io<'_>) -> bool {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    std::io::stdin().is_terminal() && (io.color || (no_color && std::io::stdout().is_terminal()))
}

/// One entry of `git status --porcelain -z`: the two status letters and
/// the path from the top of the repository (the new one for a rename).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub staged: char,
    pub unstaged: char,
    pub path: String,
}

/// With `-z` paths come as they are, never quoted, and a rename or copy is
/// followed by the old path as an entry of its own.
pub fn changes(porcelain: &str) -> Vec<Change> {
    let mut entries = porcelain.split('\0');
    let mut found = Vec::new();
    while let Some(entry) = entries.next() {
        let mut letters = entry.chars();
        let (Some(staged), Some(unstaged), Some(path)) =
            (letters.next(), letters.next(), entry.get(3..))
        else {
            continue;
        };
        if [staged, unstaged]
            .iter()
            .any(|letter| matches!(letter, 'R' | 'C'))
        {
            entries.next();
        }
        found.push(Change {
            staged,
            unstaged,
            path: path.to_owned(),
        });
    }
    found
}

/// A path from [`changes`] as git takes it from any folder of the
/// repository, `*` and `[` taken literally.
pub(crate) fn pathspec(path: &str) -> String {
    format!(":(top,literal){path}")
}

/// What a change is, in a word.
fn describe(letter: char) -> &'static str {
    match letter {
        'M' => "modified",
        'A' => "new file",
        'D' => "deleted",
        'R' => "renamed",
        '?' => "new, not tracked",
        'U' => "conflict",
        _ => "changed",
    }
}

/// The top folder of the repository and what changed in it.
fn status(cwd: &Path) -> Option<(PathBuf, Vec<Change>)> {
    let top = git(cwd, &["rev-parse", "--show-toplevel"])?;
    let text = git(
        cwd,
        &["status", "--porcelain", "-z", "--untracked-files=all"],
    )?;
    Some((PathBuf::from(top.trim_end_matches('\n')), changes(&text)))
}

/// The diff of `path` against what is staged; for a new file, its lines.
fn diff_of(cwd: &Path, path: &str) -> Vec<String> {
    let tracked = git(cwd, &["diff", "--no-color", "--", path]).unwrap_or_default();
    let text = match tracked.trim().is_empty() {
        false => tracked,
        // `--no-index` exits 1 when there is a difference: read it anyway.
        true => git_output(
            cwd,
            &["diff", "--no-color", "--no-index", "--", "/dev/null", path],
        )
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default(),
    };
    text.lines()
        .skip_while(|line| !line.starts_with("@@"))
        .map(|line| line.replace('\t', "    "))
        .collect()
}

fn not_a_repo(io: &mut Io<'_>, name: &str) -> Result<i32, PluginError> {
    writeln!(
        io.stderr,
        "{}",
        hzksh_api::ui::tr(&format!("{name}: not in a git repository"))
    )
    .map_err(io_error)?;
    Ok(1)
}

fn run_with_args(shell: &mut dyn Shell, base: &str, args: &[String]) -> i32 {
    let words: Vec<String> = args.iter().map(|arg| quote(arg)).collect();
    shell.run(&format!("git {base} {}", words.join(" ")))
}

/// Files to pick (several, with Tab), each with its diff beside the list.
fn pick_files(
    shell: &mut dyn Shell,
    top: &Path,
    title: &str,
    files: Vec<Change>,
    letter: fn(&Change) -> char,
) -> Option<Vec<String>> {
    let items = files
        .iter()
        .map(|change| PickItem {
            value: change.path.clone(),
            detail: hzksh_api::ui::tr(describe(letter(change))),
            tags: 0,
        })
        .collect();
    let pick = Pick {
        title: hzksh_api::ui::tr(title),
        items,
        multi: true,
        ..Pick::default()
    };
    shell.pick_with_preview(pick, &|path| diff_of(top, path))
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

pub struct Add;

impl Command for Add {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return Ok(run_with_args(shell, "add", &args[1..]));
        }
        let Some((top, found)) = status(shell.cwd()) else {
            return not_a_repo(io, "gadd");
        };
        let files: Vec<Change> = found
            .into_iter()
            .filter(|change| change.unstaged != ' ')
            .collect();
        if files.is_empty() {
            writeln!(io.stderr, "{}", hzksh_api::ui::tr("gadd: nothing to add"))
                .map_err(io_error)?;
            return Ok(1);
        }
        let Some(picked) = pick_files(shell, &top, "add (Tab marks)", files, |change| {
            change.unstaged
        }) else {
            return Ok(1);
        };
        let specs: Vec<String> = picked.iter().map(|path| pathspec(path)).collect();
        Ok(run_with_args(shell, "add --", &specs))
    }
}

pub struct Restore;

impl Command for Restore {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return Ok(run_with_args(shell, "restore", &args[1..]));
        }
        let Some((top, found)) = status(shell.cwd()) else {
            return not_a_repo(io, "grestore");
        };
        // Tracked files with changes not staged: what `git restore` undoes.
        let files: Vec<Change> = found
            .into_iter()
            .filter(|change| change.unstaged != ' ' && change.unstaged != '?')
            .collect();
        if files.is_empty() {
            writeln!(
                io.stderr,
                "{}",
                hzksh_api::ui::tr("grestore: no changes to throw away")
            )
            .map_err(io_error)?;
            return Ok(1);
        }
        let title = "throw away changes (Tab marks)";
        let Some(picked) = pick_files(shell, &top, title, files, |change| change.unstaged) else {
            return Ok(1);
        };
        for path in &picked {
            writeln!(io.stdout, "  {path}").map_err(io_error)?;
        }
        let count = picked.len();
        let question = hzksh_api::ui::tr(&format!(
            "Throw away the changes in {count} files? They cannot be brought back."
        ));
        if !ask(io, &question)? {
            return Ok(1);
        }
        let specs: Vec<String> = picked.iter().map(|path| pathspec(path)).collect();
        Ok(run_with_args(shell, "restore --", &specs))
    }
}

/// `("abc1234 subject", "3 hours ago")` per commit, newest first, and
/// whether each is already on a remote branch.
pub fn commit_items(listing: &str, pushed: &[String]) -> Vec<(String, String, bool)> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let hash = fields.next().filter(|hash| !hash.is_empty())?;
            let when = fields.next().unwrap_or_default();
            let subject = fields.next().unwrap_or_default();
            let is_pushed = pushed.iter().any(|known| known.starts_with(hash));
            Some((format!("{hash} {subject}"), when.to_owned(), is_pushed))
        })
        .collect()
}

pub struct Fixup;

impl Command for Fixup {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return Ok(run_with_args(shell, "commit --fixup", &args[1..]));
        }
        let cwd = shell.cwd().to_owned();
        let Some(staged) = git_output(&cwd, &["diff", "--cached", "--quiet"]) else {
            return not_a_repo(io, "gfixup");
        };
        match staged.status.code() {
            Some(1) => {}
            Some(0) => {
                writeln!(
                    io.stderr,
                    "{}",
                    hzksh_api::ui::tr("gfixup: nothing staged; stage the fix first (gadd)")
                )
                .map_err(io_error)?;
                return Ok(1);
            }
            _ => return not_a_repo(io, "gfixup"),
        }
        let Some(listing) = git(&cwd, &["log", "-n", "100", "--format=%h%x09%ar%x09%s"]) else {
            return not_a_repo(io, "gfixup");
        };
        // The commits a remote branch already has: rewriting them needs a force push.
        let pushed: Vec<String> = git(&cwd, &["log", "-n", "100", "--format=%h", "--remotes"])
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        let found = commit_items(&listing, &pushed);
        let pushed_word = hzksh_api::ui::tr("already pushed");
        let items = found
            .iter()
            .map(|(value, when, is_pushed)| PickItem {
                value: value.clone(),
                detail: match is_pushed {
                    true => format!("{when} · {pushed_word}"),
                    false => when.clone(),
                },
                tags: 0,
            })
            .collect();
        let pick = Pick {
            title: hzksh_api::ui::tr("commit to fix"),
            items,
            ..Pick::default()
        };
        let preview = |value: &str| -> Vec<String> {
            let hash = value.split(' ').next().unwrap_or_default();
            git(
                &cwd,
                &[
                    "show",
                    "--no-color",
                    "--stat",
                    "--patch",
                    "--format=%an, %ar%n%n%B",
                    hash,
                ],
            )
            .unwrap_or_default()
            .lines()
            .map(|line| line.replace('\t', "    "))
            .collect()
        };
        let Some(picked) = shell
            .pick_with_preview(pick, &preview)
            .and_then(|picked| picked.into_iter().next())
        else {
            return Ok(1);
        };
        let hash = picked.split(' ').next().unwrap_or_default().to_owned();
        let is_pushed = found
            .iter()
            .any(|(value, _, pushed)| *pushed && *value == picked);
        if is_pushed {
            let question = hzksh_api::ui::tr(&format!(
                "{hash} is already pushed: fixing it rewrites history and needs a force push. Go on?"
            ));
            if !ask(io, &question)? {
                return Ok(1);
            }
        }
        let status = shell.run(&format!("git commit --fixup {}", quote(&hash)));
        if status != 0 {
            return Ok(status);
        }
        // The root commit has no parent to rebase onto.
        let root = git(&cwd, &["rev-list", "--max-parents=0", "HEAD"]).unwrap_or_default();
        let base = match root.lines().any(|line| line.starts_with(&hash)) {
            true => "--root".to_owned(),
            false => quote(&format!("{hash}~1")),
        };
        Ok(shell.run(&format!(
            "GIT_SEQUENCE_EDITOR=true git rebase --interactive --autosquash --autostash {base}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picked_file_is_the_one_restored_from_a_subfolder() {
        let top = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-staging-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&top);
        let docs = top.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let run = |cwd: &Path, args: &[&str]| assert!(git(cwd, args).is_some(), "{args:?}");
        for file in ["README.md", "docs/README.md"] {
            std::fs::write(top.join(file), "old\n").unwrap();
        }
        run(&top, &["init", "-q"]);
        run(&top, &["add", "."]);
        run(
            &top,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "one",
            ],
        );
        for file in ["README.md", "docs/README.md"] {
            std::fs::write(top.join(file), "new\n").unwrap();
        }
        let (root, found) = status(&docs).unwrap();
        let picked = found.iter().find(|c| c.path == "README.md").unwrap();
        assert!(diff_of(&root, &picked.path).contains(&"+new".to_owned()));
        run(&docs, &["restore", "--", &pathspec(&picked.path)]);
        assert_eq!(
            std::fs::read_to_string(top.join("README.md")).unwrap(),
            "old\n"
        );
        assert_eq!(
            std::fs::read_to_string(docs.join("README.md")).unwrap(),
            "new\n"
        );
        std::fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn status_lines_become_changes() {
        let found = changes(" M src/a.rs\0M  b.rs\0?? new \"é\".txt\0R  new.rs\0old.rs\0");
        assert_eq!(
            found[0],
            Change {
                staged: ' ',
                unstaged: 'M',
                path: "src/a.rs".to_owned()
            }
        );
        assert_eq!(found[1].staged, 'M');
        assert_eq!(found[2].unstaged, '?');
        assert_eq!(found[2].path, "new \"é\".txt");
        assert_eq!(found.len(), 4);
        assert_eq!(found[3].path, "new.rs");
        let commits = commit_items(
            "abc1234\t2 days ago\tfix: x\ndef5678\t1 hour ago\tfeat: y\n",
            &["abc1234".to_owned()],
        );
        assert_eq!(
            commits[0],
            ("abc1234 fix: x".to_owned(), "2 days ago".to_owned(), true)
        );
        assert!(!commits[1].2);
    }
}
