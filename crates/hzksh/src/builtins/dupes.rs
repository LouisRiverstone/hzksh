//! `dupes [-m SIZE] [FOLDER]`: the files with the same content below a
//! folder, the group wasting the most space first. Only regular files of
//! the same size are read, and compared by SHA-256. As `sizes` measures:
//! links are not followed, another disk is not entered and a file with
//! several hard links counts once. It only lists: nothing is changed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use super::sizes::size_label;
use crate::ShellError;
use crate::digest::{Algorithm, of_reader};
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: dupes [-m SIZE] [FOLDER]";

/// Files with one content.
#[derive(Debug, PartialEq, Eq)]
struct Group {
    bytes: u64,
    /// Relative to the folder looked into, sorted.
    paths: Vec<PathBuf>,
}

impl Group {
    /// What the copies beyond the first take.
    fn wasted(&self) -> u64 {
        self.bytes * (self.paths.len() as u64 - 1)
    }
}

/// The regular files of at least `min` bytes below `root`, as `(size,
/// path relative to root)`, and how many entries could not be read.
/// `None` when interrupted.
fn scan(root: &Path, min: u64) -> Option<(Vec<(u64, PathBuf)>, usize)> {
    let mut found = Vec::new();
    let mut unreadable = 0;
    let Ok(device) = std::fs::metadata(root).map(|meta| meta.dev()) else {
        return Some((Vec::new(), 1));
    };
    let mut seen: HashSet<u64> = HashSet::new();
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
            unreadable += 1;
            continue;
        };
        for entry in entries {
            // `DirEntry::metadata` does not follow links.
            let Ok((entry, meta)) = entry.and_then(|entry| {
                let meta = entry.metadata()?;
                Ok((entry, meta))
            }) else {
                unreadable += 1;
                continue;
            };
            if meta.dev() != device {
                continue;
            }
            let path = folder.join(entry.file_name());
            if meta.is_dir() {
                if entry.file_name() != ".git" {
                    folders.push(path);
                }
                continue;
            }
            if !meta.is_file() || meta.len() < min {
                continue;
            }
            found.push((meta.len(), meta.nlink(), meta.ino(), path));
        }
    }
    // Sorted first, so the name kept of a hard linked file is always the same.
    found.sort_by(|a, b| a.3.cmp(&b.3));
    found.retain(|(_, links, inode, _)| *links < 2 || seen.insert(*inode));
    let files = found.into_iter().map(|(len, _, _, path)| (len, path));
    Some((files.collect(), unreadable))
}

/// A file read until Ctrl+C: a large one does not hold the shell.
pub(super) struct Interruptible(pub(super) File);

impl Read for Interruptible {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if jobs::interrupted() {
            return Err(std::io::Error::other("interrupted"));
        }
        self.0.read(buffer)
    }
}

fn hash(path: &Path) -> std::io::Result<String> {
    let file = File::open(path)?;
    of_reader(Algorithm::Sha256, &mut Interruptible(file))
}

/// The files with the same content, the most space wasted first, and how
/// many could not be read. Only sizes shared by two or more are read.
/// `None` when interrupted.
fn groups(root: &Path, files: Vec<(u64, PathBuf)>) -> Option<(Vec<Group>, usize)> {
    let mut sizes: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
    for (bytes, path) in files {
        sizes.entry(bytes).or_default().push(path);
    }
    let mut unreadable = 0;
    let mut found = Vec::new();
    for (bytes, paths) in sizes {
        if paths.len() < 2 {
            continue;
        }
        let mut contents: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for path in paths {
            let digest = hash(&root.join(&path));
            if jobs::interrupted() {
                return None;
            }
            match digest {
                Ok(digest) => contents.entry(digest).or_default().push(path),
                Err(_) => unreadable += 1,
            }
        }
        for mut paths in contents.into_values() {
            if paths.len() < 2 {
                continue;
            }
            paths.sort();
            found.push(Group { bytes, paths });
        }
    }
    found.sort_by(|a, b| b.wasted().cmp(&a.wasted()).then(a.paths.cmp(&b.paths)));
    Some((found, unreadable))
}

/// A file name for the screen: nothing in it drives the terminal.
pub(super) fn on_screen(path: &Path) -> String {
    let name = crate::bytes::from_os(path.as_os_str());
    crate::bytes::visible(&name).replace(|c: char| c.is_control(), "?")
}

/// In color, each group under its size and copies, and a total. Plain,
/// only the paths, below `folder` as it was given (so other commands find
/// them), with an empty line between groups.
fn render(found: &[Group], folder: &Path, colors: &Colors) -> Vec<u8> {
    let mut out = Vec::new();
    for (at, group) in found.iter().enumerate() {
        if at > 0 {
            out.push(b'\n');
        }
        if !colors.enabled() {
            for path in &group.paths {
                out.extend_from_slice(folder.join(path).as_os_str().as_bytes());
                out.push(b'\n');
            }
            continue;
        }
        let size = format!("{} × {}", size_label(group.bytes), group.paths.len());
        let extra = format!("{} in extra copies", size_label(group.wasted()));
        let header = format!(
            "{}   {}\n",
            colors.paint(Role::Accent, &size),
            colors.paint(Role::Muted, &tr(&extra)),
        );
        out.extend_from_slice(header.as_bytes());
        for path in &group.paths {
            out.extend_from_slice(format!("  {}\n", on_screen(path)).as_bytes());
        }
    }
    if colors.enabled() && !found.is_empty() {
        let size = size_label(found.iter().map(Group::wasted).sum());
        let total = match found.len() {
            1 => format!("1 group, {size} can be freed"),
            count => format!("{count} groups, {size} can be freed"),
        };
        let total = format!("\n{}\n", colors.paint(Role::Muted, &tr(&total)));
        out.extend_from_slice(total.as_bytes());
    }
    out
}

/// `300`, `10K`, `1.5M`, `2G` (powers of 1024), above zero.
fn bytes_of(text: &str) -> Option<u64> {
    let (number, unit) = match text.char_indices().next_back()? {
        (at, 'K') => (&text[..at], 1u64 << 10),
        (at, 'M') => (&text[..at], 1 << 20),
        (at, 'G') => (&text[..at], 1 << 30),
        _ => (text, 1),
    };
    if !number.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let bytes = match unit {
        1 => number.parse().ok()?,
        unit => (number.parse::<f64>().ok()? * unit as f64) as u64,
    };
    (bytes > 0).then_some(bytes)
}

/// The smallest size that counts and the folder, if one was given.
fn parse(args: &[String]) -> Option<(u64, Option<&str>)> {
    let (min, rest) = match args {
        [flag, size, rest @ ..] if flag == "-m" => (bytes_of(size)?, rest),
        rest => (1, rest),
    };
    match rest {
        [] => Some((min, None)),
        [folder] if !folder.starts_with('-') => Some((min, Some(folder))),
        _ => None,
    }
}

pub fn dupes(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let Some((min, given)) = parse(&args[1..]) else {
        writeln!(io.stderr, "{}", tr(USAGE)).map_err(io_error)?;
        return Ok(2);
    };
    let folder = crate::bytes::path(given.unwrap_or_default());
    let root = match given {
        Some(_) => shell.cwd.join(&folder),
        None => shell.cwd.clone(),
    };
    if !root.is_dir() {
        let why = format!("dupes: {} is not a folder", root.display());
        return Err(ShellError::new("DUPES_NOT_A_FOLDER", tr(&why).into_owned()));
    }
    let Some((files, mut unreadable)) = scan(&root, min) else {
        return Ok(jobs::STATUS_INTERRUPTED);
    };
    let progress = io.stderr_tty();
    if progress {
        let line = format!("checking {} files…", files.len());
        let _ = write!(io.stderr, "{}\r", tr(&line)).and_then(|()| io.stderr.flush());
    }
    let grouped = groups(&root, files);
    if progress {
        let _ = write!(io.stderr, "\x1b[K");
    }
    let Some((found, failed)) = grouped else {
        return Ok(jobs::STATUS_INTERRUPTED);
    };
    unreadable += failed;
    if unreadable > 0 {
        let warning = format!("dupes: files that could not be read, skipped: {unreadable}");
        writeln!(io.stderr, "{}", tr(&warning)).map_err(io_error)?;
    }
    if found.is_empty() {
        return Ok(1);
    }
    let color = io.tty() && crate::error::no_color_unset();
    let out = render(&found, &folder, &Colors::new(&*shell, color));
    match io.stdout.write_all(&out).and_then(|()| io.stdout.flush()) {
        Ok(()) => Ok(0),
        // The reader went away (`| head`): done.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(0),
        Err(error) => Err(io_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(root: &Path, min: u64) -> Vec<Group> {
        let (files, unreadable) = scan(root, min).unwrap();
        assert_eq!(unreadable, 0);
        groups(root, files).unwrap().0
    }

    fn group(bytes: u64, paths: &[&str]) -> Group {
        Group {
            bytes,
            paths: paths.iter().map(PathBuf::from).collect(),
        }
    }

    #[test]
    fn same_content_grouped_the_most_wasted_first() {
        let dir = crate::fsx::private_temp_dir("dupes").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let big = [7u8; 3000];
        for name in ["a", "sub/b", "sub/c", ".git/a"] {
            std::fs::write(dir.join(name), big).unwrap();
        }
        // Same size, another content.
        std::fs::write(dir.join("other"), [8u8; 3000]).unwrap();
        for name in ["empty", "empty2"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        for name in ["x", "y"] {
            std::fs::write(dir.join(name), "small").unwrap();
        }
        // A link and a second name of one file are not copies.
        std::os::unix::fs::symlink(dir.join("a"), dir.join("link")).unwrap();
        std::fs::write(dir.join("once"), "linked twice").unwrap();
        std::fs::hard_link(dir.join("once"), dir.join("twice")).unwrap();

        assert_eq!(
            found(&dir, 1),
            [group(3000, &["a", "sub/b", "sub/c"]), group(5, &["x", "y"])]
        );
        assert_eq!(found(&dir, 6), [group(3000, &["a", "sub/b", "sub/c"])]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_is_only_paths_and_color_has_header_and_total() {
        let all = [group(3000, &["a", "sub/b"]), group(5, &["c", "d\x1b"])];
        assert_eq!(
            render(&all, Path::new(""), &Colors::default()),
            b"a\nsub/b\n\nc\nd\x1b\n"
        );
        assert_eq!(
            render(&all[..1], Path::new("in"), &Colors::default()),
            b"in/a\nin/sub/b\n"
        );
        let colors = Colors::from_roles(|role| match role {
            Role::Accent => "35".into(),
            _ => "90".into(),
        });
        let out = String::from_utf8(render(&all, Path::new("in"), &colors)).unwrap();
        let plain = regex::Regex::new("\x1b\\[[0-9;]*m")
            .unwrap()
            .replace_all(&out, "")
            .into_owned();
        assert_eq!(
            plain,
            "2.9 KB × 2   2.9 KB in extra copies\n  a\n  sub/b\n\n\
             5 B × 2   5 B in extra copies\n  c\n  d?\n\n\
             2 groups, 2.9 KB can be freed\n"
        );
    }

    #[test]
    fn a_minimum_size_and_one_folder() {
        let args = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
            parse(&words).map(|(min, folder)| (min, folder.map(str::to_owned)))
        };
        assert_eq!(args(&[]), Some((1, None)));
        assert_eq!(args(&["d"]), Some((1, Some("d".into()))));
        assert_eq!(args(&["-m", "300"]), Some((300, None)));
        assert_eq!(
            args(&["-m", "1.5M", "d"]),
            Some((3 << 19, Some("d".into())))
        );
        assert_eq!(args(&["-m", "2G"]), Some((2 << 30, None)));
        for bad in [
            &["-m"][..],
            &["-m", "0"],
            &["-m", "1.5"],
            &["-m", "1T"],
            &["-m", "K"],
            &["-m", "-1"],
            &["-x"],
            &["a", "b"],
        ] {
            assert_eq!(args(bad), None, "{bad:?}");
        }
    }
}
