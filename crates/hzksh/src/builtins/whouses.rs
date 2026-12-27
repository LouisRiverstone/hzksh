//! `whouses FILE|PORT|FOLDER`: which process holds a file open, listens on
//! a port or keeps a folder from being unmounted, read from `/proc/*/fd`
//! and `/proc/net`. `whouses --deleted` lists the deleted files still
//! held open, with the space they keep taking.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;
use crate::sysread::{Deleted, Hold, Root};

const USAGE: &str = "usage: whouses FILE|PORT|FOLDER | whouses --deleted";

/// What was asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Port(u16),
    /// A file: only that path.
    File(PathBuf),
    /// A folder: anything below it too.
    Folder(PathBuf),
}

/// One process holding the target, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
    pub hold: Hold,
    /// The path or socket held.
    pub what: String,
}

/// What `word` names: `:N` or a number that is no file here is a port,
/// a folder or anything else is a path.
pub fn target(word: &str, cwd: &Path) -> Option<Target> {
    let path = cwd.join(word);
    let port = word.strip_prefix(':').unwrap_or(word);
    if (word.starts_with(':') || !path.exists())
        && let Ok(port) = port.parse::<u16>()
    {
        return Some(Target::Port(port));
    }
    let path = std::fs::canonicalize(&path).ok()?;
    match path.is_dir() {
        true => Some(Target::Folder(path)),
        false => Some(Target::File(path)),
    }
}

/// The processes holding `target`, by pid, and whether some process
/// could not be read (another user's).
pub fn holders(root: &Root, target: &Target) -> (Vec<Holder>, bool) {
    let sockets: Vec<String> = match target {
        Target::Port(port) => root
            .sockets_on(*port)
            .iter()
            .map(|inode| format!("socket:[{inode}]"))
            .collect(),
        _ => Vec::new(),
    };
    let matches = |what: &str| match target {
        Target::Port(_) => sockets.iter().any(|socket| socket == what),
        Target::File(path) => Path::new(what) == path,
        Target::Folder(dir) => Path::new(what).starts_with(dir),
    };
    let mut found = Vec::new();
    let mut hidden = false;
    for pid in root.pids() {
        let Some(holds) = root.holds(pid) else {
            hidden = true;
            continue;
        };
        let mut mine: Vec<(Hold, String)> = holds
            .into_iter()
            .filter(|(hold, what)| matches(what) && !(*hold == Hold::Root && what == "/"))
            .collect();
        if mine.is_empty() {
            continue;
        }
        // A program mapped and run, or a file open twice: once is enough
        // to say who it is.
        mine.dedup_by(|a, b| a.1 == b.1 && !matches!(a.0, Hold::Fd(_)));
        let name = root.process(pid).map(|task| task.name).unwrap_or_default();
        found.extend(mine.into_iter().map(|(hold, what)| Holder {
            pid,
            name: name.clone(),
            hold,
            what,
        }));
    }
    (found, hidden)
}

fn how(hold: Hold) -> String {
    match hold {
        Hold::Fd(fd) => format!("fd {fd}"),
        Hold::Cwd => tr("folder").into_owned(),
        Hold::Root => "root".to_owned(),
        Hold::Exe => tr("program").into_owned(),
        Hold::Mapped => tr("mapped").into_owned(),
    }
}

/// The lines `whouses` prints for `found`.
pub fn render(found: &[Holder], target: &Target) -> String {
    let pids = found
        .iter()
        .map(|holder| holder.pid.to_string().len())
        .max()
        .unwrap_or(0);
    let names = found
        .iter()
        .map(|holder| holder.name.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for holder in found {
        let what = match target {
            Target::Port(port) => format!(":{port}"),
            _ => holder.what.clone(),
        };
        out.push_str(&format!(
            "{:>pids$}  {:<names$}  {:<7}  {what}\n",
            holder.pid,
            holder.name,
            how(holder.hold)
        ));
    }
    out
}

/// The lines `whouses --deleted` prints: each file, biggest first, and
/// the total they keep from the disk.
pub fn render_deleted(files: &[Deleted]) -> String {
    let mut out = String::new();
    for file in files {
        out.push_str(&format!(
            "{:>9}  {}  {}  {}\n",
            super::sizes::size_label(file.bytes),
            file.pid,
            file.name,
            file.path
        ));
    }
    let total = super::sizes::size_label(crate::sysread::deleted_bytes(files));
    out.push_str(&tr(&format!(
        "{total} held by deleted files: closing or restarting these processes gives it back"
    )));
    out.push('\n');
    out
}

pub fn whouses(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new("BUILTIN_USAGE", USAGE);
    let root = Root::real();
    let word = match args {
        [_, flag] if flag == "--deleted" => {
            let files = root.deleted_open();
            if files.is_empty() {
                writeln!(
                    io.stderr,
                    "{}",
                    tr("whouses: no process of yours holds a deleted file")
                )
                .map_err(io_error)?;
                return Ok(1);
            }
            io.stdout
                .write_all(render_deleted(&files).as_bytes())
                .map_err(io_error)?;
            return Ok(0);
        }
        [_, flag] if flag.starts_with('-') && flag.len() > 1 => return Err(usage()),
        [_, word] => word,
        _ => return Err(usage()),
    };
    let Some(target) = target(word, &shell.cwd) else {
        return Err(ShellError::new(
            "WHOUSES_NOT_FOUND",
            tr(&format!("whouses: {word}: no such file, folder or port")).into_owned(),
        ));
    };
    let (found, hidden) = holders(&root, &target);
    if found.is_empty() {
        let message = match hidden {
            true => format!(
                "whouses: no process of yours holds {word}; other users' processes cannot be read without root"
            ),
            false => format!("whouses: no process holds {word}"),
        };
        writeln!(io.stderr, "{}", tr(&message)).map_err(io_error)?;
        return Ok(1);
    }
    io.stdout
        .write_all(render(&found, &target).as_bytes())
        .map_err(io_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysread::fake;

    fn stat(pid: u32, name: &str) -> String {
        format!("{pid} ({name}) S 1 {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0")
    }

    /// node (5) runs in /srv/app with a log open and listens on 3000;
    /// vim (6) edits /srv/app/notes.txt; 7 belongs to another user.
    fn system() -> (Root, hzksh_testdir::TempDir) {
        let (root, dir) = fake(
            "whouses",
            &[
                ("/proc/5/stat", &stat(5, "node")),
                ("/proc/6/stat", &stat(6, "vim")),
                ("/proc/7/stat", &stat(7, "sshd")),
                (
                    "/proc/net/tcp6",
                    "  sl  local_address rem_address st tx rx tr tm retr uid timeout inode\n\
                     0: 00000000000000000000000000000000:0BB8 00000000000000000000000000000000:0000 0A 0:0 0:0 0 1000 0 901 1\n",
                ),
            ],
        );
        let link = |pid: u32, name: &str, to: &str| {
            let at = dir.join(format!("proc/{pid}/{name}"));
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, at).unwrap();
        };
        link(5, "fd/1", "/srv/app/app.log");
        link(5, "fd/3", "socket:[901]");
        link(5, "cwd", "/srv/app");
        link(5, "root", "/");
        link(5, "exe", "/usr/bin/node");
        link(6, "fd/4", "/srv/app/notes.txt");
        link(6, "cwd", "/home/me");
        (root, dir)
    }

    #[test]
    fn a_file_a_folder_or_a_port_names_who_holds_it() {
        let (root, dir) = system();
        let file = Target::File(PathBuf::from("/srv/app/notes.txt"));
        let (found, hidden) = holders(&root, &file);
        assert!(hidden);
        assert_eq!(
            render(&found, &file),
            "6  vim  fd 4     /srv/app/notes.txt\n"
        );
        let folder = Target::Folder(PathBuf::from("/srv/app"));
        let (found, _) = holders(&root, &folder);
        let who: Vec<(u32, Hold)> = found
            .iter()
            .map(|holder| (holder.pid, holder.hold))
            .collect();
        assert_eq!(who, [(5, Hold::Fd(1)), (5, Hold::Cwd), (6, Hold::Fd(4))]);
        let port = Target::Port(3000);
        let (found, _) = holders(&root, &port);
        assert_eq!(render(&found, &port), "5  node  fd 3     :3000\n");
        assert!(holders(&root, &Target::Port(3001)).0.is_empty());
        // The root `/` every process has is not a hold on a folder.
        let all = Target::Folder(PathBuf::from("/"));
        let (found, _) = holders(&root, &all);
        assert!(found.iter().all(|holder| holder.hold != Hold::Root));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_number_is_a_port_unless_a_file_has_that_name() {
        let guard = hzksh_testdir::TempDir::new("whouses-target");
        std::fs::write(guard.join("8080"), "").unwrap();
        let dir = std::fs::canonicalize(&guard).unwrap();
        assert_eq!(target("3000", &dir), Some(Target::Port(3000)));
        assert_eq!(target(":8080", &dir), Some(Target::Port(8080)));
        assert_eq!(target("8080", &dir), Some(Target::File(dir.join("8080"))));
        assert_eq!(target(".", &dir), Some(Target::Folder(dir.clone())));
        assert_eq!(target("nope", &dir), None);
    }

    #[test]
    fn deleted_files_say_the_space_they_keep() {
        let files = [
            Deleted {
                pid: 9,
                name: "java".to_owned(),
                fd: 3,
                path: "/var/log/app.log".to_owned(),
                bytes: 3 * 1024 * 1024,
                file: (1, 2),
            },
            Deleted {
                pid: 10,
                name: "tail".to_owned(),
                fd: 3,
                path: "/var/log/app.log".to_owned(),
                bytes: 3 * 1024 * 1024,
                file: (1, 2),
            },
        ];
        let out = render_deleted(&files);
        assert!(
            out.starts_with("   3.0 MB  9  java  /var/log/app.log\n"),
            "{out}"
        );
        assert!(out.ends_with("3.0 MB held by deleted files: closing or restarting these processes gives it back\n"), "{out}");
    }
}
