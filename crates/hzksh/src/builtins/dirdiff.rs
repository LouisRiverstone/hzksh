//! `dirdiff [-q] A B`: what differs between two folders: what is only in A,
//! what is only in B and the files with other content. Files of the same
//! size are compared byte by byte; of other sizes, not read. As `dupes`:
//! links are not followed (their targets are compared), another disk and
//! `.git` are not entered. It only reads: nothing is copied or changed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use hzksh_api::ui::{Colors, Role};

use super::dupes::{Interruptible, on_screen};
use super::io_error;
use super::sizes::size_label;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: dirdiff [-q] A B";

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    File(u64),
    Dir,
    Link(PathBuf),
    Other,
}

/// What is below one folder, the paths relative to it.
#[derive(Default)]
struct Tree {
    entries: BTreeMap<PathBuf, Entry>,
    /// Not looked into (`.git`, another disk, unreadable): neither side of
    /// these is compared, so nothing is reported as missing by mistake.
    skipped: BTreeSet<PathBuf>,
    unreadable: usize,
}

/// `None` when interrupted.
fn walk(root: &Path) -> Option<Tree> {
    let mut tree = Tree::default();
    let device = std::fs::metadata(root).map(|meta| meta.dev()).ok();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        if jobs::interrupted() {
            return None;
        }
        // `join("")` would add a slash; the root is read as it is.
        let full = match folder.as_os_str().is_empty() {
            true => root.to_path_buf(),
            false => root.join(&folder),
        };
        let Ok(entries) = std::fs::read_dir(full) else {
            tree.unreadable += 1;
            tree.skipped.insert(folder);
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                // Which name is missing is unknown: the folder is left out.
                tree.unreadable += 1;
                tree.skipped.insert(folder.clone());
                continue;
            };
            let path = folder.join(entry.file_name());
            // `DirEntry::metadata` does not follow links.
            let Ok(meta) = entry.metadata() else {
                tree.unreadable += 1;
                tree.skipped.insert(path);
                continue;
            };
            let kind = meta.file_type();
            let other_disk = Some(meta.dev()) != device;
            if other_disk || (kind.is_dir() && entry.file_name() == ".git") {
                tree.skipped.insert(path);
                continue;
            }
            let found = if kind.is_dir() {
                folders.push(path.clone());
                Entry::Dir
            } else if kind.is_file() {
                Entry::File(meta.len())
            } else if kind.is_symlink() {
                match std::fs::read_link(entry.path()) {
                    Ok(target) => Entry::Link(target),
                    Err(_) => {
                        tree.unreadable += 1;
                        tree.skipped.insert(path);
                        continue;
                    }
                }
            } else {
                Entry::Other
            };
            tree.entries.insert(path, found);
        }
    }
    Some(tree)
}

/// Both files read in blocks, up to the first difference.
fn same_content(a: &Path, b: &Path) -> std::io::Result<bool> {
    const BLOCK: u64 = 64 * 1024;
    let mut a = Interruptible(File::open(a)?);
    let mut b = Interruptible(File::open(b)?);
    let (mut left, mut right) = (Vec::new(), Vec::new());
    loop {
        left.clear();
        right.clear();
        (&mut a).take(BLOCK).read_to_end(&mut left)?;
        (&mut b).take(BLOCK).read_to_end(&mut right)?;
        if left != right {
            return Ok(false);
        }
        if left.is_empty() {
            return Ok(true);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    OnlyA,
    OnlyB,
    Differs,
}

#[derive(Debug, PartialEq, Eq)]
struct Change {
    kind: Kind,
    path: PathBuf,
    /// A folder found on one side only.
    folder: bool,
    /// The sizes in A and in B of two files that differ.
    sizes: Option<(u64, u64)>,
}

#[derive(Default)]
struct Report {
    /// In the order of the paths.
    changes: Vec<Change>,
    /// Files and links that are equal.
    same: usize,
    unreadable: usize,
}

/// `None` when interrupted.
fn compare(a: &Tree, b: &Tree, a_root: &Path, b_root: &Path) -> Option<Report> {
    let mut report = Report {
        unreadable: a.unreadable + b.unreadable,
        ..Report::default()
    };
    let skipped = |path: &Path| {
        path.ancestors()
            .any(|at| a.skipped.contains(at) || b.skipped.contains(at))
    };
    let paths: BTreeSet<&PathBuf> = a.entries.keys().chain(b.entries.keys()).collect();
    // A folder already reported stands for what is inside it; paths sort by
    // component, so that comes right after it.
    let mut reported: Option<&Path> = None;
    for path in paths {
        if jobs::interrupted() {
            return None;
        }
        if reported.is_some_and(|folder| path.starts_with(folder)) || skipped(path) {
            continue;
        }
        let mut sizes = None;
        let (kind, folder) = match (a.entries.get(path), b.entries.get(path)) {
            (Some(entry), None) => (Kind::OnlyA, *entry == Entry::Dir),
            (None, Some(entry)) => (Kind::OnlyB, *entry == Entry::Dir),
            (Some(Entry::Dir), Some(Entry::Dir)) | (None, None) => continue,
            (Some(&Entry::File(left)), Some(&Entry::File(right))) => {
                if left == right {
                    let same = same_content(&a_root.join(path), &b_root.join(path));
                    if jobs::interrupted() {
                        return None;
                    }
                    match same {
                        Ok(true) => {
                            report.same += 1;
                            continue;
                        }
                        Ok(false) => {}
                        Err(_) => {
                            report.unreadable += 1;
                            continue;
                        }
                    }
                }
                sizes = Some((left, right));
                (Kind::Differs, false)
            }
            (Some(left), Some(right)) if left == right => {
                report.same += 1;
                continue;
            }
            _ => (Kind::Differs, false),
        };
        // Also covers a folder on one side that is something else on the other.
        reported = Some(path);
        report.changes.push(Change {
            kind,
            path: path.clone(),
            folder,
            sizes,
        });
    }
    Some(report)
}

/// `- `, `+ ` and `~ ` lines. In color, with the sizes of what differs and
/// a count at the end; plain, only the marks and the paths as they are.
fn render(report: &Report, colors: &Colors) -> Vec<u8> {
    let mut out = Vec::new();
    for change in &report.changes {
        let (role, mark) = match change.kind {
            Kind::OnlyA => (Role::Error, "-"),
            Kind::OnlyB => (Role::Ok, "+"),
            Kind::Differs => (Role::Accent, "~"),
        };
        out.extend_from_slice(colors.paint(role, mark).as_bytes());
        out.push(b' ');
        match colors.enabled() {
            true => out.extend_from_slice(on_screen(&change.path).as_bytes()),
            false => out.extend_from_slice(change.path.as_os_str().as_bytes()),
        }
        if change.folder {
            out.push(b'/');
        }
        if let Some((a, b)) = change.sizes.filter(|_| colors.enabled()) {
            let sizes = format!("{} → {}", size_label(a), size_label(b));
            out.extend_from_slice(format!("  {}", colors.paint(Role::Muted, &sizes)).as_bytes());
        }
        out.push(b'\n');
    }
    if colors.enabled() && !report.changes.is_empty() {
        let count = |kind: Kind| report.changes.iter().filter(|c| c.kind == kind).count();
        let parts = [
            format!("{} only in A", count(Kind::OnlyA)),
            format!("{} only in B", count(Kind::OnlyB)),
            format!("{} differ", count(Kind::Differs)),
            format!("{} same", report.same),
        ];
        let total = parts.map(|part| tr(&part).into_owned()).join(", ");
        out.extend_from_slice(format!("\n{}\n", colors.paint(Role::Muted, &total)).as_bytes());
    }
    out
}

/// Whether only the status is wanted, and the two folders.
fn parse(args: &[String]) -> Option<(bool, &str, &str)> {
    let (quiet, rest) = match args {
        [flag, rest @ ..] if flag == "-q" => (true, rest),
        rest => (false, rest),
    };
    match rest {
        [a, b] if !a.starts_with('-') && !b.starts_with('-') => Some((quiet, a, b)),
        _ => None,
    }
}

/// Exits 0 when the folders are equal, 1 when they differ and 2 when they
/// could not be compared, as `diff` does.
pub fn dirdiff(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let Some((quiet, a, b)) = parse(&args[1..]) else {
        writeln!(io.stderr, "{}", tr(USAGE)).map_err(io_error)?;
        return Ok(2);
    };
    let mut roots = Vec::new();
    for given in [a, b] {
        let root = shell.cwd.join(crate::bytes::path(given));
        if given.is_empty() || !root.is_dir() {
            let why = format!("dirdiff: {given} is not a folder");
            writeln!(io.stderr, "{}", tr(&why)).map_err(io_error)?;
            return Ok(2);
        }
        roots.push(root);
    }
    let (Some(left), Some(right)) = (walk(&roots[0]), walk(&roots[1])) else {
        return Ok(jobs::STATUS_INTERRUPTED);
    };
    let progress = !quiet && io.stderr_tty();
    if progress {
        let count = left.entries.len().max(right.entries.len());
        let line = format!("comparing {count} entries…");
        let _ = write!(io.stderr, "{}\r", tr(&line)).and_then(|()| io.stderr.flush());
    }
    let report = compare(&left, &right, &roots[0], &roots[1]);
    if progress {
        let _ = write!(io.stderr, "\x1b[K");
    }
    let Some(report) = report else {
        return Ok(jobs::STATUS_INTERRUPTED);
    };
    if report.unreadable > 0 {
        let count = report.unreadable;
        let warning = format!("dirdiff: files that could not be read, skipped: {count}");
        writeln!(io.stderr, "{}", tr(&warning)).map_err(io_error)?;
    }
    // Something not read means the folders cannot be called equal.
    let status = match (report.unreadable, report.changes.is_empty()) {
        (0, true) => 0,
        (0, false) => 1,
        _ => 2,
    };
    if quiet {
        return Ok(status);
    }
    let color = io.tty() && crate::error::no_color_unset();
    let out = render(&report, &Colors::new(&*shell, color));
    match io.stdout.write_all(&out).and_then(|()| io.stdout.flush()) {
        Ok(()) => Ok(status),
        // The reader went away (`| head`): done.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(status),
        Err(error) => Err(io_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf, content: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn change(kind: Kind, path: &str, folder: bool, sizes: Option<(u64, u64)>) -> Change {
        Change {
            kind,
            path: path.into(),
            folder,
            sizes,
        }
    }

    #[test]
    fn only_one_side_and_other_content() {
        let dir = crate::fsx::private_temp_dir("dirdiff").unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        // Longer than one block, the difference in the last byte.
        let big = vec![7u8; 70_000];
        let mut other = big.clone();
        other[69_999] = 8;
        for root in [&a, &b] {
            write(root.join("same"), &big);
            std::os::unix::fs::symlink("same", root.join("link")).unwrap();
        }
        write(a.join("big"), &big);
        write(b.join("big"), &other);
        write(a.join("grown"), b"1");
        write(b.join("grown"), b"12");
        write(a.join("gone/deep/x"), b"x");
        write(b.join("new"), b"n");
        write(a.join("kind"), b"file");
        write(b.join("kind/inside"), b"x");
        std::os::unix::fs::symlink("one", a.join("moved")).unwrap();
        std::os::unix::fs::symlink("two", b.join("moved")).unwrap();
        write(a.join(".git/head"), b"a");
        write(b.join("sub/.git/head"), b"b");
        std::fs::create_dir_all(a.join("sub")).unwrap();

        let (left, right) = (walk(&a).unwrap(), walk(&b).unwrap());
        let report = compare(&left, &right, &a, &b).unwrap();
        assert_eq!(
            report.changes,
            [
                change(Kind::Differs, "big", false, Some((70_000, 70_000))),
                change(Kind::OnlyA, "gone", true, None),
                change(Kind::Differs, "grown", false, Some((1, 2))),
                change(Kind::Differs, "kind", false, None),
                change(Kind::Differs, "moved", false, None),
                change(Kind::OnlyB, "new", false, None),
            ]
        );
        assert_eq!((report.same, report.unreadable), (2, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_is_marks_and_paths_and_color_has_sizes_and_a_count() {
        let report = Report {
            changes: vec![
                change(Kind::OnlyA, "gone", true, None),
                change(Kind::OnlyB, "n\x1b", false, None),
                change(Kind::Differs, "f", false, Some((1, 2048))),
            ],
            same: 4,
            unreadable: 0,
        };
        assert_eq!(
            render(&report, &Colors::default()),
            b"- gone/\n+ n\x1b\n~ f\n"
        );
        let colors = Colors::fallback();
        let out = String::from_utf8(render(&report, &colors)).unwrap();
        assert!(
            out.contains(&colors.paint(Role::Ok, "+").to_string()),
            "{out}"
        );
        let plain = regex::Regex::new("\x1b\\[[0-9;]*m")
            .unwrap()
            .replace_all(&out, "")
            .into_owned();
        assert_eq!(
            plain,
            "- gone/\n+ n?\n~ f  1 B → 2.0 KB\n\n1 only in A, 1 only in B, 1 differ, 4 same\n"
        );
    }

    #[test]
    fn two_folders_and_maybe_quiet() {
        let args = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
            parse(&words).map(|(quiet, a, b)| (quiet, a.to_owned() + b))
        };
        assert_eq!(args(&["a", "b"]), Some((false, "ab".into())));
        assert_eq!(args(&["-q", "a", "b"]), Some((true, "ab".into())));
        for bad in [
            &[][..],
            &["a"],
            &["a", "b", "c"],
            &["-x", "a"],
            &["-q", "a"],
        ] {
            assert_eq!(args(bad), None, "{bad:?}");
        }
    }
}
