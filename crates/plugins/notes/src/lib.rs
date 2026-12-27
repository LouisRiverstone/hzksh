//! `notes`: notes kept per project, outside the repository.
//!
//! `note TEXT` adds one to the project the shell is in (the nearest folder
//! with `.git` or `.hzksh.toml`, else the folder itself); `note` lists the
//! open ones, `note done N` closes one, `note all` shows the closed ones too
//! and `note clear` forgets them. Entering a project with open notes says
//! how many, in one line. The `notes` prompt segment shows the count.
//!
//! The notes live in `<data>/hzksh/notes/`, one file per project.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use hzksh_api::{
    Command, Hook, HookEvent, Io, Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment,
    SegmentOut, Shell, Side,
};

const USAGE: &str = "usage: note [TEXT... | done N... | all | clear]";
/// What marks a project's root.
const MARKERS: [&str; 2] = [".git", ".hzksh.toml"];

/// One note: open or closed, when it was written, what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub open: bool,
    pub written: u64,
    pub text: String,
}

pub fn parse(text: &str) -> Vec<Note> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let open = match fields.next()? {
                "o" => true,
                "x" => false,
                _ => return None,
            };
            let written = fields.next()?.parse().ok()?;
            let text = fields.next()?.to_owned();
            Some(Note {
                open,
                written,
                text,
            })
        })
        .collect()
}

pub fn render(notes: &[Note]) -> String {
    notes
        .iter()
        .map(|note| {
            let mark = if note.open { "o" } else { "x" };
            // A note is one line: line breaks become spaces.
            format!(
                "{mark}\t{}\t{}\n",
                note.written,
                note.text.replace(['\n', '\t'], " ")
            )
        })
        .collect()
}

/// The project `dir` belongs to: the nearest folder with a marker.
pub fn project_of(dir: &Path) -> PathBuf {
    dir.ancestors()
        .find(|folder| MARKERS.iter().any(|marker| folder.join(marker).exists()))
        .unwrap_or(dir)
        .to_path_buf()
}

/// The file of `project`'s notes: its name for people, a hash of its path
/// so two projects with the same name do not share one.
pub fn notes_file(data: &Path, project: &Path) -> PathBuf {
    let path = project.to_string_lossy();
    let hash = path.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    let name: String = project
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".to_owned())
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    data.join("hzksh")
        .join("notes")
        .join(format!("{name}-{hash:016x}.txt"))
}

fn data_of(shell: &dyn Shell) -> Option<PathBuf> {
    hzksh_api::paths::data_home(&|name| shell.var(name))
}

fn read(file: &Path) -> Vec<Note> {
    std::fs::read_to_string(file)
        .map(|text| parse(&text))
        .unwrap_or_default()
}

fn write(file: &Path, notes: &[Note]) -> Result<(), PluginError> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(PluginError::from)?;
    }
    if notes.is_empty() {
        let _ = std::fs::remove_file(file);
        return Ok(());
    }
    // Whole or not at all, and only the owner reads it.
    let staged = file.with_extension(format!("tmp-{}", std::process::id()));
    let _ = std::fs::remove_file(&staged);
    let written = std::fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staged)
        .and_then(|mut open| open.write_all(render(notes).as_bytes()))
        .and_then(|()| std::fs::rename(&staged, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    written.map_err(PluginError::from)
}

/// Held while `file` is read, changed and written back, so two shells do
/// not drop each other's notes. Released when dropped.
fn lock(file: &Path) -> Result<std::fs::File, PluginError> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(PluginError::from)?;
    }
    let lock = std::fs::File::options()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(file.with_extension("lock"))
        .map_err(PluginError::from)?;
    lock.lock().map_err(PluginError::from)?;
    Ok(lock)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// `5m`, `3h`, `2d` ago.
pub fn age(seconds: u64) -> String {
    match seconds {
        s if s < 3600 => format!("{}m", (s / 60).max(1)),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

pub struct NoteCommand;

impl Command for NoteCommand {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let Some(data) = data_of(shell) else {
            return Err(PluginError::new(
                "NOTES_NO_DATA",
                "note: no data folder (HOME is not set)",
            ));
        };
        let project = project_of(shell.cwd());
        let file = notes_file(&data, &project);
        // Listing changes nothing and creates nothing.
        let _lock = match args.get(1).map(String::as_str) {
            None | Some("all") => None,
            Some(_) => Some(lock(&file)?),
        };
        let mut notes = read(&file);
        let colors = hzksh_api::ui::Colors::new(shell, io.color);
        let muted = |text: &str| colors.paint(hzksh_api::ui::Role::Muted, text);
        let open_count = |notes: &[Note]| notes.iter().filter(|note| note.open).count();
        let words = &args[1..];
        match words.first().map(String::as_str) {
            None | Some("all") => {
                let all = !words.is_empty();
                let now = now();
                let mut number = 0;
                for note in &notes {
                    if note.open {
                        number += 1;
                    }
                    if !note.open && !all {
                        continue;
                    }
                    let when = muted(&age(now.saturating_sub(note.written)));
                    match note.open {
                        true => writeln!(io.stdout, "{number:>3}  {}  {when}", note.text),
                        false => writeln!(io.stdout, "  ✓  {}  {when}", muted(&note.text)),
                    }
                    .map_err(PluginError::from)?;
                }
                let closed = notes.len() - open_count(&notes);
                if notes.is_empty() {
                    let line = hzksh_api::ui::tr("no notes for this project; `note TEXT` adds one");
                    writeln!(io.stdout, "{}", muted(&line)).map_err(PluginError::from)?;
                }
                if closed > 0 && !all {
                    let line = hzksh_api::ui::tr(&format!("{closed} done (`note all` shows them)"));
                    writeln!(io.stdout, "{}", muted(&line)).map_err(PluginError::from)?;
                }
                Ok(0)
            }
            Some("done") => {
                let numbers: Vec<usize> = words[1..]
                    .iter()
                    .filter_map(|word| word.parse().ok())
                    .collect();
                if numbers.is_empty() || numbers.len() != words.len() - 1 {
                    writeln!(io.stderr, "{USAGE}").map_err(PluginError::from)?;
                    return Ok(2);
                }
                let mut number = 0;
                let mut closed = 0;
                for note in notes.iter_mut().filter(|note| note.open) {
                    number += 1;
                    if numbers.contains(&number) {
                        note.open = false;
                        closed += 1;
                    }
                }
                if closed != numbers.len() {
                    let line =
                        hzksh_api::ui::tr("note: no open note has that number (`note` lists them)");
                    writeln!(io.stderr, "{line}").map_err(PluginError::from)?;
                    return Ok(1);
                }
                write(&file, &notes)?;
                let open = open_count(&notes);
                let line = hzksh_api::ui::tr(&format!("{open} open"));
                writeln!(io.stdout, "{}", muted(&line)).map_err(PluginError::from)?;
                Ok(0)
            }
            Some("clear") => {
                notes.retain(|note| note.open);
                write(&file, &notes)?;
                Ok(0)
            }
            Some(_) => {
                // `note -- done …` writes a note that starts with a keyword.
                let words = match words.first().map(String::as_str) {
                    Some("--") => &words[1..],
                    _ => words,
                };
                let text = words.join(" ");
                if text.trim().is_empty() {
                    writeln!(io.stderr, "{USAGE}").map_err(PluginError::from)?;
                    return Ok(2);
                }
                notes.push(Note {
                    open: true,
                    written: now(),
                    text,
                });
                write(&file, &notes)?;
                let open = open_count(&notes);
                let line = hzksh_api::ui::tr(&format!("noted, {open} open"));
                writeln!(io.stdout, "{}", muted(&line)).map_err(PluginError::from)?;
                Ok(0)
            }
        }
    }
}

/// Entering another project with open notes says how many.
pub struct EnterProject;

impl Hook for EnterProject {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        let HookEvent::Chpwd { old, new } = event else {
            return Ok(());
        };
        let project = project_of(new);
        if project_of(old) == project {
            return Ok(());
        }
        let Some(data) = data_of(shell) else {
            return Ok(());
        };
        let open = read(&notes_file(&data, &project))
            .iter()
            .filter(|note| note.open)
            .count();
        if open == 0 {
            return Ok(());
        }
        use std::io::IsTerminal;
        let color = std::io::stderr().is_terminal()
            && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
        let colors = hzksh_api::ui::Colors::new(shell, color);
        let line = hzksh_api::ui::tr(&format!("{open} open notes here (`note` lists them)"));
        eprintln!("{}", colors.paint(hzksh_api::ui::Role::Muted, &line));
        Ok(())
    }
}

/// The `notes` segment: how many notes the project has open.
pub struct NotesSegment;

impl Segment for NotesSegment {
    fn name(&self) -> &'static str {
        "notes"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        hzksh_api::paths::data_home(ctx.env).is_some_and(|data| data.join("hzksh/notes").is_dir())
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(cwd) = ctx.dir.cwd() else {
            return Ok(None);
        };
        let project = MARKERS
            .iter()
            .filter_map(|marker| ctx.dir.find_up(marker))
            .max_by_key(|path| path.components().count())
            .unwrap_or(cwd);
        let Some(data) = hzksh_api::paths::data_home(ctx.env) else {
            return Ok(None);
        };
        let open = read(&notes_file(&data, project))
            .iter()
            .filter(|note| note.open)
            .count();
        Ok((open > 0).then(|| SegmentOut::new(open.to_string(), 179).icon("\u{f249}")))
    }
}

pub struct Notes;

impl Plugin for Notes {
    fn name(&self) -> &'static str {
        "notes"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("note", NoteCommand);
        registry.hook(EnterProject);
        registry.segment(NotesSegment);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_survive_the_file() {
        let notes = vec![
            Note {
                open: true,
                written: 10,
                text: "rotate the S3 key\tbefore friday".to_owned(),
            },
            Note {
                open: false,
                written: 20,
                text: "done one".to_owned(),
            },
        ];
        let back = parse(&render(&notes));
        assert_eq!(back[0].text, "rotate the S3 key before friday");
        assert!(!back[1].open);
        assert_eq!(age(30), "1m");
        assert_eq!(age(7200), "2h");
        assert_eq!(age(3 * 86_400), "3d");
    }

    #[test]
    fn a_project_is_the_nearest_folder_with_a_marker() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-notes-{}", std::process::id())),
        );
        std::fs::create_dir_all(root.join("repo/.git")).unwrap();
        std::fs::create_dir_all(root.join("repo/src/deep")).unwrap();
        assert_eq!(project_of(&root.join("repo/src/deep")), root.join("repo"));
        assert_eq!(project_of(&root), *root);
        let data = Path::new("/data");
        let one = notes_file(data, &root.join("repo"));
        assert!(
            one.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("repo-")
        );
        assert_ne!(one, notes_file(data, Path::new("/elsewhere/repo")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn notes_written_at_once_are_all_kept_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-notes-race-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("project/.git")).unwrap();
        let (cwd, data) = (dir.join("project"), dir.join("data"));
        std::thread::scope(|scope| {
            for n in 0..16 {
                let (cwd, data) = (&cwd, &data);
                scope.spawn(move || {
                    let mut shell = hzksh_api::testing::FakeShell::new(
                        cwd,
                        &[("XDG_DATA_HOME", data.to_str().unwrap())],
                    );
                    for k in 0..10 {
                        let args = ["note".to_owned(), format!("{n}-{k}")];
                        let (mut out, mut err) = (Vec::new(), Vec::new());
                        let mut io = Io {
                            stdin: &mut std::io::empty(),
                            stdout: &mut out,
                            stderr: &mut err,
                            color: false,
                        };
                        NoteCommand.run(&args, &mut io, &mut shell).unwrap();
                    }
                });
            }
        });
        let file = notes_file(&data, &cwd);
        assert_eq!(read(&file).len(), 160);
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
