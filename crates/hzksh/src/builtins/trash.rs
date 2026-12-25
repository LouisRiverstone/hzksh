//! `trash`: moves files to the trash of the desktop (the XDG trash in
//! `~/.local/share/Trash`), where the file manager sees them too.
//! `trash list`, `trash restore NAME` and `trash empty` manage it.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: trash [--] FILE... | trash list | trash restore NAME... | trash empty";

fn error(code: &'static str, message: impl Into<String>) -> ShellError {
    ShellError::new(code, message)
}

fn trash_dir(shell: &Shell) -> Option<PathBuf> {
    let data = shell
        .var("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(|dir| crate::bytes::path(&dir))
        .or_else(|| {
            shell
                .var("HOME")
                .map(|home| crate::bytes::path(&home).join(".local/share"))
        })?;
    Some(data.join("Trash"))
}

/// A path as the trash spec writes it: bytes outside `A-Za-z0-9/-._~` as
/// `%XX`.
pub fn encode(path: &str) -> String {
    crate::bytes::encode(path)
        .iter()
        .map(|&byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = text
            .get(at + 1..at + 3)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    crate::bytes::decode_vec(out)
}

/// `Path=` and `DeletionDate=` of a `.trashinfo`.
pub fn read_info(text: &str) -> Option<(String, String)> {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
            .map(str::to_owned)
    };
    Some((
        decode(&field("Path=")?),
        field("DeletionDate=").unwrap_or_default(),
    ))
}

/// A name not yet taken in `files`: `name`, `name.2`, `name.3`...
fn free_name(files: &Path, info: &Path, name: &str) -> String {
    let taken = |candidate: &str| {
        files
            .join(crate::bytes::path(candidate))
            .symlink_metadata()
            .is_ok()
            || record_of(info, candidate).exists()
    };
    if !taken(name) {
        return name.to_owned();
    }
    (2..)
        .map(|n| format!("{name}.{n}"))
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| name.to_owned())
}

/// The `.trashinfo` of the item called `name` in the trash.
fn record_of(info: &Path, name: &str) -> PathBuf {
    info.join(crate::bytes::path(&format!("{name}.trashinfo")))
}

fn now_local() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S").to_string()
}

/// `path` made absolute against the cwd, `.` and `..` resolved in the
/// text; the last part is not followed when it is a link.
pub(super) fn absolute(cwd: &Path, path: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in cwd.join(crate::bytes::path(path)).components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn put(shell: &Shell, names: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let dir =
        trash_dir(shell).ok_or_else(|| error("TRASH_UNAVAILABLE", "trash: HOME is not set"))?;
    let mut status = 0;
    for name in names {
        let trimmed = name.trim_end_matches('/');
        let last = trimmed.rsplit('/').next().unwrap_or_default();
        if last == "." || last == ".." {
            let why = tr("is the current directory or holds it, kept");
            writeln!(io.stderr, "trash: {name}: {why}").map_err(io_error)?;
            status = 1;
            continue;
        }
        let mut path = absolute(&shell.cwd, name);
        // The directory it is really in: `link/../x` is not `x` here.
        let given = shell.cwd.join(crate::bytes::path(name));
        let real = given
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .zip(given.file_name())
            .map(|(parent, file)| parent.join(file));
        if let Some(real) = &real
            && name.split('/').any(|part| part == "..")
        {
            path.clone_from(real);
        }
        if path.symlink_metadata().is_err() {
            writeln!(io.stderr, "trash: {name}: no such file").map_err(io_error)?;
            status = 1;
            continue;
        }
        if path.parent().is_none() || dir.starts_with(&path) {
            writeln!(io.stderr, "trash: {name}: holds the trash itself").map_err(io_error)?;
            status = 1;
            continue;
        }
        let here = shell.cwd.canonicalize().ok();
        if let Some((real, here)) = real.zip(here)
            && here.starts_with(&real)
        {
            let why = tr("is the current directory or holds it, kept");
            writeln!(io.stderr, "trash: {name}: {why}").map_err(io_error)?;
            status = 1;
            continue;
        }
        if let Err(why) = move_to(&dir, &path) {
            writeln!(io.stderr, "trash: {name}: {why}").map_err(io_error)?;
            status = 1;
        }
    }
    Ok(status)
}

/// The trash of `HOME` (or `XDG_DATA_HOME`), as the shell's `trash` uses it.
pub fn dir_for(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let data = var("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| Path::new(&home).join(".local/share")))?;
    Some(data.join("Trash"))
}

/// Moves `path` (absolute) into the trash at `dir`, with the record that
/// lets `trash restore` put it back; the name in the trash on success.
pub fn move_to(dir: &Path, path: &Path) -> Result<String, String> {
    let (files, info) = (dir.join("files"), dir.join("info"));
    std::fs::create_dir_all(&files).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&info).map_err(|error| error.to_string())?;
    let base = path
        .file_name()
        .map(crate::bytes::from_os)
        .unwrap_or_default();
    let taken = free_name(&files, &info, &base);
    let record = record_of(&info, &taken);
    let text = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        encode(&crate::bytes::from_os(path.as_os_str())),
        now_local()
    );
    std::fs::write(&record, text).map_err(|error| error.to_string())?;
    if let Err(failed) = std::fs::rename(path, files.join(crate::bytes::path(&taken))) {
        let _ = std::fs::remove_file(&record);
        return Err(match failed.raw_os_error() == Some(nix::libc::EXDEV) {
            true => "on another disk, kept where it is (`command rm` removes it)".to_owned(),
            false => failed.to_string(),
        });
    }
    Ok(taken)
}

/// Every trashed item: (name in the trash, original path, date), oldest
/// first.
fn entries(dir: &Path) -> Vec<(String, String, String)> {
    let mut found: Vec<(String, String, String)> = std::fs::read_dir(dir.join("info"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = crate::bytes::from_os(&entry.file_name());
            let name = file.strip_suffix(".trashinfo")?.to_owned();
            let (path, date) = read_info(&std::fs::read_to_string(entry.path()).ok()?)?;
            Some((name, path, date))
        })
        .collect();
    found.sort_by(|a, b| a.2.cmp(&b.2));
    found
}

pub fn trash(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || error("BUILTIN_USAGE", USAGE);
    let dir =
        || trash_dir(shell).ok_or_else(|| error("TRASH_UNAVAILABLE", "trash: HOME is not set"));
    match args.get(1).map(String::as_str) {
        None => Err(usage()),
        Some("--") => put(shell, &args[2..], io),
        Some("list") => {
            for (name, path, date) in entries(&dir()?) {
                let date = date.replace('T', " ");
                writeln!(io.stdout, "{date}  {path}  ({name})").map_err(io_error)?;
            }
            Ok(0)
        }
        Some("restore") if args.len() > 2 => {
            let dir = dir()?;
            let all = entries(&dir);
            let mut status = 0;
            for wanted in &args[2..] {
                let full = crate::bytes::from_os(absolute(&shell.cwd, wanted).as_os_str());
                // By its name in the trash, or the newest one from that path.
                let found = all
                    .iter()
                    .rev()
                    .find(|(name, path, _)| name == wanted || *path == full || path == wanted);
                let Some((name, path, _)) = found else {
                    writeln!(io.stderr, "trash: {wanted}: not in the trash").map_err(io_error)?;
                    status = 1;
                    continue;
                };
                let target = crate::bytes::path(path);
                if target.symlink_metadata().is_ok() {
                    writeln!(
                        io.stderr,
                        "trash: {path} exists, left in the trash as {name}"
                    )
                    .map_err(io_error)?;
                    status = 1;
                    continue;
                }
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let kept = dir.join("files").join(crate::bytes::path(name));
                match std::fs::rename(kept, &target) {
                    Ok(()) => {
                        let _ = std::fs::remove_file(record_of(&dir.join("info"), name));
                        writeln!(io.stdout, "{path}").map_err(io_error)?;
                    }
                    Err(failed) => {
                        writeln!(io.stderr, "trash: {path}: {failed}").map_err(io_error)?;
                        status = 1;
                    }
                }
            }
            Ok(status)
        }
        Some("empty") => {
            let dir = dir()?;
            let count = entries(&dir).len();
            for sub in ["files", "info"] {
                let _ = std::fs::remove_dir_all(dir.join(sub));
            }
            writeln!(io.stdout, "{count} removed for good").map_err(io_error)?;
            Ok(0)
        }
        Some("restore") => Err(usage()),
        Some(_) => put(shell, &args[1..], io),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_round_trip_through_the_info_file() {
        assert_eq!(encode("/home/me/a b%.txt"), "/home/me/a%20b%25.txt");
        assert_eq!(decode("/home/me/a%20b%25.txt"), "/home/me/a b%.txt");
        assert_eq!(decode("/caf%C3%A9"), "/café");
        let text = "[Trash Info]\nPath=/tmp/a%20b\nDeletionDate=2026-12-23T10:00:00\n";
        assert_eq!(
            read_info(text),
            Some(("/tmp/a b".to_owned(), "2026-12-23T10:00:00".to_owned()))
        );
        assert_eq!(
            absolute(Path::new("/a/b"), "../c/./d"),
            PathBuf::from("/a/c/d")
        );
    }
}
