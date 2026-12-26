//! `scratch`: a new empty folder to try something in, under
//! `~/.cache/hzksh/scratch/<date>-<n>`; `scratch list` shows them and
//! `scratch keep` moves the current one where it stays (`~/scratch`).
//! `hzksh clean` lists the ones untouched for a week.
//!
//! `up 3` goes three folders up, `up src` up to the nearest folder above
//! named `src`; Tab after `up` offers the names of the folders above.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const SCRATCH_USAGE: &str = "usage: scratch [list | keep [DEST]]";
const UP_USAGE: &str = "usage: up [N | NAME]";
/// Days without a change after which `hzksh clean` lists a folder.
pub const STALE_DAYS: u64 = 7;

fn usage(text: &str) -> ShellError {
    ShellError::new("BUILTIN_USAGE", text.to_owned())
}

/// `$XDG_CACHE_HOME/hzksh/scratch`, else `~/.cache/hzksh/scratch`.
pub fn root(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let cache = var("XDG_CACHE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            var("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| Path::new(&home).join(".cache"))
        })?;
    Some(cache.join("hzksh/scratch"))
}

fn shell_root(shell: &Shell) -> Result<PathBuf, ShellError> {
    root(&|name| shell.var(name))
        .ok_or_else(|| ShellError::new("SCRATCH_HOME", tr("scratch: HOME is not set").into_owned()))
}

/// The next free `<date>-<n>` among `names`.
fn next_name(date: &str, names: &[String]) -> String {
    let taken = names
        .iter()
        .filter_map(|name| {
            name.strip_prefix(date)?
                .strip_prefix('-')?
                .parse::<u32>()
                .ok()
        })
        .max()
        .unwrap_or(0);
    format!("{date}-{}", taken + 1)
}

fn children(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Makes the next folder of today; a race with another shell takes the
/// following number.
fn create(root: &Path) -> Result<PathBuf, ShellError> {
    std::fs::create_dir_all(root).map_err(io_error)?;
    let date = jiff::Zoned::now().strftime("%Y-%m-%d").to_string();
    for _ in 0..100 {
        let names: Vec<String> = children(root).iter().map(|path| name_of(path)).collect();
        let dir = root.join(next_name(&date, &names));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    Err(io_error(std::io::Error::from(
        std::io::ErrorKind::AlreadyExists,
    )))
}

/// `today`, `yesterday` or `N days ago`.
fn age(days: u64) -> String {
    match days {
        0 => tr("changed today").into_owned(),
        1 => tr("changed yesterday").into_owned(),
        n => tr(&format!("changed {n} days ago")).into_owned(),
    }
}

/// The scratch folder `cwd` is in: the child of `root` holding it.
fn current(root: &Path, cwd: &Path) -> Option<PathBuf> {
    let rest = cwd.strip_prefix(root).ok()?;
    let first = rest.components().next()?;
    Some(root.join(first))
}

/// Where `keep` puts `folder`: in DEST when it is a folder, else at DEST;
/// `~/scratch/<name>` without one.
fn kept_at(folder: &Path, dest: Option<&str>, home: &Path, cwd: &Path) -> PathBuf {
    let name = name_of(folder);
    let Some(dest) = dest else {
        return home.join("scratch").join(name);
    };
    let dest = match dest.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => cwd.join(dest),
    };
    match dest.is_dir() {
        true => dest.join(name),
        false => dest,
    }
}

fn move_folder(from: &Path, to: &Path) -> Result<(), ShellError> {
    if to.exists() {
        return Err(ShellError::new(
            "SCRATCH_EXISTS",
            tr(&format!("scratch keep: {} is already there", to.display())).into_owned(),
        ));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(io_error)?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        // Another disk: `mv` copies and removes.
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
            let moved = std::process::Command::new("mv")
                .arg("--")
                .arg(from)
                .arg(to)
                .status()
                .map_err(io_error)?;
            match moved.success() {
                true => Ok(()),
                false => Err(io_error(error)),
            }
        }
        Err(error) => Err(io_error(error)),
    }
}

fn keep(
    shell: &mut Shell,
    root: &Path,
    dest: Option<&str>,
    io: &mut StdIo,
) -> Result<i32, ShellError> {
    let Some(folder) = current(root, &shell.cwd) else {
        return Err(ShellError::new(
            "SCRATCH_NOT_IN",
            tr("scratch keep: the current folder is not a scratch folder").into_owned(),
        ));
    };
    let home = shell.var("HOME").map(PathBuf::from).unwrap_or_default();
    let target = kept_at(&folder, dest, &home, &shell.cwd);
    let inside = shell
        .cwd
        .strip_prefix(&folder)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    move_folder(&folder, &target)?;
    shell.change_dir(&target.join(inside), true)?;
    let shown = crate::config_check::tilde(&target, Some(&home));
    writeln!(
        io.stderr,
        "{}",
        crate::ui::done_line(&tr(&format!("kept in {shown}")), true, false)
    )
    .map_err(io_error)?;
    Ok(0)
}

fn list(shell: &mut Shell, root: &Path, io: &mut StdIo) -> Result<i32, ShellError> {
    let mut folders = children(root);
    folders.reverse();
    let measured = crate::clean::sizes(folders.clone());
    let now = SystemTime::now();
    let rows: Vec<(String, String)> = folders
        .iter()
        .zip(measured)
        .map(|(path, (bytes, newest))| {
            let days = newest
                .and_then(|time| now.duration_since(time).ok())
                .map_or(0, |idle| idle.as_secs() / 86_400);
            let mut detail = format!("{}  {}", crate::procs::human_bytes(bytes), age(days));
            if days >= STALE_DAYS {
                detail.push_str("  ");
                detail.push_str(&tr("hzksh clean removes it"));
            }
            (path.to_string_lossy().into_owned(), detail)
        })
        .collect();
    if !crate::picker::at_terminal(io) {
        for (path, detail) in &rows {
            writeln!(io.stdout, "{path}\t{detail}").map_err(io_error)?;
        }
        return Ok(0);
    }
    if rows.is_empty() {
        let text = tr("scratch: no scratch folder yet: scratch makes one");
        writeln!(io.stderr, "{text}").map_err(io_error)?;
        return Ok(1);
    }
    let pick = hzksh_api::Pick {
        title: "scratch".to_owned(),
        items: rows
            .into_iter()
            .map(|(value, detail)| hzksh_api::PickItem {
                value,
                detail,
                tags: 0,
            })
            .collect(),
        preview: true,
        ..hzksh_api::Pick::default()
    };
    let Some(chosen) = crate::picker::run(pick, &shell.cwd) else {
        return Ok(1);
    };
    let Some(dir) = chosen.into_iter().next() else {
        return Ok(1);
    };
    shell.change_dir(Path::new(&dir), true)?;
    Ok(0)
}

pub fn scratch(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let root = shell_root(shell)?;
    match args.get(1).map(String::as_str) {
        None if args.len() == 1 => {
            let dir = create(&root)?;
            shell.change_dir(&dir, true)?;
            Ok(0)
        }
        Some("list") if args.len() == 2 => list(shell, &root, io),
        Some("keep") if args.len() <= 3 => keep(shell, &root, args.get(2).map(String::as_str), io),
        _ => Err(usage(SCRATCH_USAGE)),
    }
}

/// The folders above `cwd`, nearest first, without `/`.
pub fn ancestors(cwd: &Path) -> Vec<PathBuf> {
    cwd.ancestors()
        .skip(1)
        .filter(|dir| dir.file_name().is_some())
        .map(Path::to_path_buf)
        .collect()
}

/// Where `up ARG` goes from `cwd`.
fn up_target(cwd: &Path, arg: Option<&str>) -> Result<PathBuf, ShellError> {
    let steps = match arg {
        None => Some(1),
        Some(text) => text.parse::<usize>().ok().filter(|n| *n > 0),
    };
    if let Some(steps) = steps {
        // More levels than there are stops at the root, without counting
        // each one: `up 99999999999` must not spin.
        let dir = cwd
            .ancestors()
            .nth(steps)
            .or_else(|| cwd.ancestors().last());
        return Ok(dir.unwrap_or(cwd).to_path_buf());
    }
    let name = arg.unwrap_or_default();
    ancestors(cwd)
        .into_iter()
        .find(|dir| name_of(dir) == name)
        .ok_or_else(|| {
            ShellError::new(
                "UP_NOT_FOUND",
                tr(&format!("up: no folder above is named {name}")).into_owned(),
            )
        })
}

pub fn up(shell: &mut Shell, args: &[String], _io: &mut StdIo) -> Result<i32, ShellError> {
    if args.len() > 2 || args.get(1).is_some_and(|arg| arg.starts_with('-')) {
        return Err(usage(UP_USAGE));
    }
    let target = up_target(&shell.cwd, args.get(1).map(String::as_str))?;
    shell.change_dir(&target, true)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_counts_levels_or_finds_the_name() {
        let cwd = Path::new("/home/me/src/app/src/lib");
        assert_eq!(
            up_target(cwd, None).unwrap(),
            Path::new("/home/me/src/app/src")
        );
        assert_eq!(
            up_target(cwd, Some("3")).unwrap(),
            Path::new("/home/me/src")
        );
        assert_eq!(up_target(cwd, Some("99")).unwrap(), Path::new("/"));
        assert_eq!(
            up_target(cwd, Some("99999999999999")).unwrap(),
            Path::new("/")
        );
        assert_eq!(
            up_target(Path::new("/"), Some("1")).unwrap(),
            Path::new("/")
        );
        // The nearest one of that name.
        assert_eq!(
            up_target(cwd, Some("src")).unwrap(),
            Path::new("/home/me/src/app/src")
        );
        assert_eq!(up_target(cwd, Some("me")).unwrap(), Path::new("/home/me"));
        assert!(up_target(cwd, Some("lib")).is_err());
        assert!(up_target(cwd, Some("nope")).is_err());
        assert_eq!(
            ancestors(cwd)
                .iter()
                .map(|dir| name_of(dir))
                .collect::<Vec<_>>(),
            ["src", "app", "src", "me", "home"]
        );
    }

    #[test]
    fn scratch_names_count_up_each_day() {
        let names: Vec<String> = ["2026-12-25-4", "2026-12-26-1", "2026-12-26-2", "notes"]
            .map(str::to_owned)
            .to_vec();
        assert_eq!(next_name("2026-12-26", &names), "2026-12-26-3");
        assert_eq!(next_name("2026-12-27", &names), "2026-12-27-1");
        let var = |name: &str| match name {
            "HOME" => Some("/home/me".to_owned()),
            _ => None,
        };
        assert_eq!(
            root(&var).unwrap(),
            Path::new("/home/me/.cache/hzksh/scratch")
        );
        let root = Path::new("/home/me/.cache/hzksh/scratch");
        assert_eq!(
            current(root, &root.join("2026-12-26-1/src")).unwrap(),
            root.join("2026-12-26-1")
        );
        assert!(current(root, Path::new("/home/me")).is_none());
        assert_eq!(
            kept_at(
                &root.join("2026-12-26-1"),
                None,
                Path::new("/home/me"),
                Path::new("/")
            ),
            Path::new("/home/me/scratch/2026-12-26-1")
        );
        assert_eq!(
            kept_at(
                &root.join("2026-12-26-1"),
                Some("~/projects/demo"),
                Path::new("/home/me"),
                Path::new("/")
            ),
            Path::new("/home/me/projects/demo")
        );
    }

    #[test]
    fn scratch_makes_lists_and_keeps_in_a_temporary_home() {
        let home = crate::fsx::private_temp_dir("hzksh-scratch").unwrap();
        let mut shell = Shell::new(crate::shell::Vars::default(), home.clone());
        crate::builtins::install(&mut shell);
        shell.vars.set("HOME", &home.to_string_lossy());
        let run = |shell: &mut Shell, line: &str| crate::exec::capture(shell, line).unwrap();
        // `capture` runs as `$( )` does: the folder changes only here.
        let at = |shell: &mut Shell, line: &str| crate::exec::run_line(shell, line);
        assert_eq!(at(&mut shell, "scratch"), 0);
        let first = shell.cwd.clone();
        assert!(
            first.starts_with(home.join(".cache/hzksh/scratch")),
            "{first:?}"
        );
        assert!(name_of(&first).ends_with("-1"));
        std::fs::create_dir(first.join("sub")).unwrap();
        assert_eq!(at(&mut shell, "cd sub; scratch"), 0);
        assert!(name_of(&shell.cwd).ends_with("-2"));
        let listed = run(&mut shell, "scratch list");
        assert_eq!(listed.lines().count(), 2, "{listed}");
        assert!(
            listed.starts_with(&shell.cwd.to_string_lossy().into_owned()),
            "{listed}"
        );
        at(
            &mut shell,
            &format!("cd {}/sub; scratch keep 2>/dev/null", first.display()),
        );
        let kept = home.join("scratch").join(name_of(&first));
        assert_eq!(shell.cwd, kept.join("sub"));
        assert!(!first.exists());
        assert_eq!(
            run(&mut shell, "cd ~; scratch keep 2>/dev/null; echo $?"),
            "1\n"
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
