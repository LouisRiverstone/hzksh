//! `sizes [FOLDER]`: what takes the space in a folder, biggest first,
//! measured as `hzksh clean` measures (bytes on disk, each folder in its
//! own thread, without following links or entering another disk). Enter
//! goes into a folder, Backspace back up, Del moves the selected item to
//! the trash after asking; as with `hzksh clean`, only below HOME and
//! never what `[clean] keep` holds.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;
use hzksh_api::{PickAction, PickActionKey};

const USAGE: &str = "usage: sizes [FOLDER]";

/// One thing in the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub dir: bool,
    /// A link: its own size, never what it points to.
    pub link: bool,
    /// A folder on another disk (a mount point): not entered.
    pub other_disk: bool,
}

/// Everything in `dir`, biggest first; the folders measured side by side.
pub fn measure(dir: &Path) -> Vec<Item> {
    let Ok(here) = dir.symlink_metadata() else {
        return Vec::new();
    };
    let mut items: Vec<Item> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let meta = entry.path().symlink_metadata().ok()?;
            let link = meta.file_type().is_symlink();
            let is_dir = meta.is_dir();
            Some(Item {
                name: crate::bytes::from_os(&entry.file_name()),
                path: entry.path(),
                bytes: meta.blocks() * 512,
                dir: is_dir,
                link,
                other_disk: is_dir && meta.dev() != here.dev(),
            })
        })
        .collect();
    let folders: Vec<usize> = (0..items.len())
        .filter(|&at| items[at].dir && !items[at].other_disk)
        .collect();
    let measured = crate::clean::sizes(folders.iter().map(|&at| items[at].path.clone()).collect());
    for (at, (bytes, _)) in folders.into_iter().zip(measured) {
        items[at].bytes += bytes;
    }
    items.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.name.cmp(&b.name)));
    items
}

/// `512 B`, `12.3 KB`, `4.0 GB` (powers of 1024).
pub fn size_label(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} B"),
        _ => format!("{value:.1} {}", UNITS[unit]),
    }
}

/// Why `path` may not go to the trash, by the rules of `hzksh clean`:
/// only below HOME (never HOME itself), and nothing `[clean] keep` holds
/// or a folder holding it.
pub fn refusal(path: &Path, home: &Path, keep: &[PathBuf]) -> Option<String> {
    if !crate::cli::clean::safe(path, home, &[]) {
        return Some(
            crate::i18n::tr(&format!(
                "{path} is outside your home folder: left alone",
                path = path.display()
            ))
            .into_owned(),
        );
    }
    let kept = keep
        .iter()
        .any(|kept| path.starts_with(kept) || kept.starts_with(path));
    kept.then(|| {
        crate::i18n::tr(&format!(
            "{}: [clean] keep holds it; left alone",
            path.display()
        ))
        .into_owned()
    })
}

fn detail(item: &Item, total: u64, kept: bool) -> String {
    let share = match total {
        0 => 0,
        total => item.bytes * 100 / total,
    };
    let mut parts = vec![format!("{:>9}  {share:>3}%", size_label(item.bytes))];
    if item.link {
        parts.push(crate::i18n::tr("symbolic link").into_owned());
    }
    if item.other_disk {
        parts.push(crate::i18n::tr("another disk, not measured").into_owned());
    }
    if kept {
        parts.push("[clean] keep".to_owned());
    }
    parts.join("  ")
}

fn ask(question: &str) -> bool {
    eprint!("{question} ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    crate::cli::clean::yes(&answer)
}

fn print(items: &[Item], io: &mut StdIo) -> Result<(), ShellError> {
    for item in items {
        let slash = if item.dir { "/" } else { "" };
        writeln!(
            io.stdout,
            "{}\t{}{slash}",
            size_label(item.bytes),
            item.name
        )
        .map_err(io_error)?;
    }
    Ok(())
}

pub fn sizes(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new("BUILTIN_USAGE", USAGE);
    let start = match args {
        [_] => shell.cwd.clone(),
        [_, flag] if flag.starts_with('-') => return Err(usage()),
        [_, dir] => shell.cwd.join(dir),
        _ => return Err(usage()),
    };
    if !start.is_dir() {
        return Err(ShellError::new(
            "SIZES_NOT_A_FOLDER",
            crate::i18n::tr(&format!("sizes: {} is not a folder", start.display())).into_owned(),
        ));
    }
    if !crate::picker::at_terminal(io) {
        print(&measure(&start), io)?;
        return Ok(0);
    }
    let home = hzksh_api::Shell::var(shell, "HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let keep = crate::cli::clean::paths(&shell.config, "keep", &home);
    let trash = crate::builtins::trash::dir_for(&|name| hzksh_api::Shell::var(shell, name));
    let actions = [
        PickAction::new(
            PickActionKey::BackspaceEmpty,
            crate::i18n::tr("parent folder").into_owned(),
        ),
        PickAction::new(
            PickActionKey::Delete,
            crate::i18n::tr("move to the trash").into_owned(),
        ),
    ];
    let mut measured: HashMap<PathBuf, Vec<Item>> = HashMap::new();
    let mut at = start;
    loop {
        if !measured.contains_key(&at) {
            eprint!(
                "{}\r",
                crate::i18n::tr(&format!("measuring {}…", at.display()))
            );
            let _ = std::io::stderr().flush();
            let items = measure(&at);
            eprint!("\x1b[K");
            measured.insert(at.clone(), items);
        }
        let items = &measured[&at];
        if items.is_empty() {
            eprintln!(
                "{}",
                crate::i18n::tr(&format!("sizes: {} is empty", at.display()))
            );
            match at.parent() {
                Some(parent) => {
                    at = parent.to_owned();
                    continue;
                }
                None => return Ok(0),
            }
        }
        let total: u64 = items.iter().map(|item| item.bytes).sum();
        let kept = |item: &Item| {
            keep.iter()
                .any(|kept| item.path.starts_with(kept) || kept.starts_with(&item.path))
        };
        let pick = hzksh_api::Pick {
            title: format!(
                "{}  {}",
                crate::config_check::tilde(&at, Some(&home)),
                size_label(total)
            ),
            items: items
                .iter()
                .map(|item| hzksh_api::PickItem {
                    value: match item.dir {
                        true => format!("{}/", item.name),
                        false => item.name.clone(),
                    },
                    detail: detail(item, total, kept(item)),
                    tags: 0,
                })
                .collect(),
            preview: true,
            ..hzksh_api::Pick::default()
        };
        let Some(chosen) = crate::picker::run_with_actions(pick, &at, None, &actions) else {
            return Ok(0);
        };
        let selected = chosen.values.first().and_then(|value| {
            let name = value.strip_suffix('/').unwrap_or(value);
            items.iter().find(|item| item.name == name).cloned()
        });
        match (chosen.action, selected) {
            (Some(0), _) => {
                if let Some(parent) = at.parent() {
                    at = parent.to_owned();
                }
            }
            (Some(_), Some(item)) => {
                if let Some(why) = refusal(&item.path, &home, &keep) {
                    eprintln!("{why}");
                    continue;
                }
                let Some(trash) = &trash else {
                    eprintln!("{}", crate::i18n::tr("sizes: HOME is not set"));
                    continue;
                };
                let question = crate::i18n::tr(&format!(
                    "move {} ({}) to the trash? [y/N]",
                    crate::config_check::tilde(&item.path, Some(&home)),
                    size_label(item.bytes)
                ))
                .into_owned();
                if !ask(&question) {
                    continue;
                }
                match crate::builtins::trash::move_to(trash, &item.path) {
                    // Every folder that held it is smaller now.
                    Ok(_) => measured.retain(|dir, _| !item.path.starts_with(dir)),
                    Err(error) => eprintln!("sizes: {}: {error}", item.path.display()),
                }
            }
            (None, Some(item)) if item.dir && !item.other_disk => at = item.path,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biggest_first_with_folders_measured_inside() {
        let dir = crate::fsx::private_temp_dir("sizes").unwrap();
        std::fs::create_dir_all(dir.join("big/deeper")).unwrap();
        std::fs::write(dir.join("big/deeper/a"), vec![1u8; 200_000]).unwrap();
        std::fs::write(dir.join("small"), vec![1u8; 10_000]).unwrap();
        std::os::unix::fs::symlink(dir.join("big"), dir.join("link")).unwrap();
        let items = measure(&dir);
        let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names[..2], ["big", "small"]);
        assert!(items[0].dir && items[0].bytes >= 200_000);
        let link = items.iter().find(|item| item.name == "link").unwrap();
        // The link's own size, not the folder it points to.
        assert!(link.link && !link.dir && link.bytes < 200_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_below_home_and_never_what_clean_keeps() {
        let home = Path::new("/home/me");
        let keep = vec![PathBuf::from("/home/me/work/big")];
        assert!(refusal(Path::new("/home/me/junk"), home, &keep).is_none());
        assert!(refusal(home, home, &keep).is_some());
        assert!(refusal(Path::new("/etc/x"), home, &keep).is_some());
        assert!(refusal(Path::new("/home/me/../x"), home, &keep).is_some());
        assert!(refusal(Path::new("/home/me/work/big/target"), home, &keep).is_some());
        // A folder holding a kept one would take it along.
        assert!(refusal(Path::new("/home/me/work"), home, &keep).is_some());
    }

    #[test]
    fn sizes_read_in_binary_units() {
        assert_eq!(size_label(512), "512 B");
        assert_eq!(size_label(1536), "1.5 KB");
        assert_eq!(size_label(5 * 1024 * 1024 * 1024), "5.0 GB");
    }
}
