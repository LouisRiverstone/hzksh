//! `undo`: puts back the last file operation typed at the prompt.
//!
//! `replace` hands it the files it is about to write over.
//!
//! Before an external `mv`, `rm`, `mkdir`, `chmod`, `chown`, `chgrp` or `cp`
//! starts, the shell notes what it is about to change and keeps a copy of
//! each small file it removes or overwrites; once it ends, what really
//! changed is saved under `<data>/hzksh/undo`, one record per command. Only
//! what can be put back for sure is kept: an option the shell does not
//! know, `-R`, a folder removed with what is inside or a file bigger than a
//! tenth of `[undo] max_size` leave the whole command out. `undo` refuses a
//! file that changed after the command and says which one. Records leave
//! after 7 days, and the oldest go first past `max_size`.
//!
//! `bak FILE` keeps a dated copy next to it; `bak -r FILE` puts the newest
//! one back, and `undo` takes that back too.

use std::collections::HashSet;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::io_error;
use super::trash::absolute;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const KEEP_FOR: Duration = Duration::from_secs(7 * 24 * 3600);
const DEFAULT_MAX: u64 = 500_000_000;
/// More operands than this and the command is not kept.
const MAX_OPERANDS: usize = 1000;
const LISTED: usize = 20;

/// Commands noted before they run and not yet saved.
#[derive(Default)]
pub struct Recorder {
    /// Notes commands outside an interactive shell too (tests).
    pub forced: bool,
    planned: Vec<Planned>,
}

/// One command about to run: what it will change.
struct Planned {
    id: String,
    line: String,
    cwd: PathBuf,
    store: PathBuf,
    actions: Vec<Pending>,
}

/// A file as it was: kind, size, time, inode, mode and owner.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Stamp {
    kind: u8,
    size: u64,
    mtime: i64,
    ino: u64,
    dev: u64,
    mode: u32,
    uid: u32,
    gid: u32,
}

impl Stamp {
    fn of(meta: &std::fs::Metadata) -> Stamp {
        let kind = match (meta.file_type().is_symlink(), meta.is_dir()) {
            (true, _) => 2,
            (false, true) => 1,
            (false, false) => 0,
        };
        Stamp {
            kind,
            size: meta.len(),
            mtime: meta.mtime() * 1_000_000_000 + meta.mtime_nsec(),
            ino: meta.ino(),
            dev: meta.dev(),
            mode: meta.mode(),
            uid: meta.uid(),
            gid: meta.gid(),
        }
    }

    fn json(&self) -> Value {
        json!([
            self.kind, self.size, self.mtime, self.ino, self.dev, self.mode, self.uid, self.gid
        ])
    }

    fn from_json(value: &Value) -> Option<Stamp> {
        let items = value.as_array()?;
        let unsigned = |at: usize| items.get(at).and_then(Value::as_u64);
        let signed = |at: usize| items.get(at).and_then(Value::as_i64);
        Some(Stamp {
            kind: u8::try_from(unsigned(0)?).ok()?,
            size: unsigned(1)?,
            mtime: signed(2)?,
            ino: unsigned(3)?,
            dev: unsigned(4)?,
            mode: u32::try_from(unsigned(5)?).ok()?,
            uid: u32::try_from(unsigned(6)?).ok()?,
            gid: u32::try_from(unsigned(7)?).ok()?,
        })
    }

    /// The same file, unchanged. A folder may have changed inside: its
    /// name can still go back.
    fn matches(&self, now: &Stamp) -> bool {
        match self.kind {
            1 => {
                (self.kind, self.ino, self.dev, self.mode, self.uid, self.gid)
                    == (now.kind, now.ino, now.dev, now.mode, now.uid, now.gid)
            }
            _ => self == now,
        }
    }
}

fn stamp(path: &Path) -> Option<Stamp> {
    path.symlink_metadata().ok().map(|meta| Stamp::of(&meta))
}

/// A file kept to be put back: a copy in the record's folder, a link's
/// target or an empty folder, with its mode and time.
#[derive(Clone, Debug)]
enum Saved {
    File { copy: String, mode: u32, mtime: i64 },
    Link(String),
    Dir { mode: u32 },
}

impl Saved {
    fn json(&self) -> Value {
        match self {
            Saved::File { copy, mode, mtime } => {
                json!({"copy": copy, "mode": mode, "mtime": mtime})
            }
            Saved::Link(target) => json!({ "link": target }),
            Saved::Dir { mode } => json!({ "dir": mode }),
        }
    }

    fn from_json(value: &Value) -> Option<Saved> {
        if let Some(target) = value.get("link").and_then(Value::as_str) {
            return Some(Saved::Link(target.to_owned()));
        }
        if let Some(mode) = value.get("dir").and_then(Value::as_u64) {
            return Some(Saved::Dir {
                mode: u32::try_from(mode).ok()?,
            });
        }
        Some(Saved::File {
            copy: value.get("copy")?.as_str()?.to_owned(),
            mode: u32::try_from(value.get("mode")?.as_u64()?).ok()?,
            mtime: value.get("mtime")?.as_i64()?,
        })
    }
}

/// What one command is about to do to one path.
enum Pending {
    Move {
        from: PathBuf,
        to: PathBuf,
        overwritten: Option<Saved>,
    },
    Remove {
        path: PathBuf,
        saved: Saved,
    },
    Mkdir {
        path: PathBuf,
    },
    Mode {
        path: PathBuf,
        before: Stamp,
    },
    Owner {
        path: PathBuf,
        before: Stamp,
        nofollow: bool,
    },
    Copy {
        path: PathBuf,
        before: Option<(Stamp, Saved)>,
    },
}

fn text(path: &Path) -> String {
    crate::bytes::from_os(path.as_os_str())
}

fn path_of(value: &Value, key: &str) -> Option<PathBuf> {
    value.get(key)?.as_str().map(crate::bytes::path)
}

/// `[undo]` in `config.toml`: on, and the most its copies may take.
fn settings(shell: &Shell) -> (bool, u64) {
    let section = shell.config.section("undo");
    let enabled = section
        .and_then(|table| table.get("enabled"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    let max = section
        .and_then(|table| table.get("max_size"))
        .and_then(size_setting)
        .unwrap_or(DEFAULT_MAX);
    (enabled, max)
}

/// `"500MB"`, `"2GiB"`, `"800k"` or a number of bytes.
pub fn size_setting(value: &toml::Value) -> Option<u64> {
    if let Some(bytes) = value.as_integer() {
        return u64::try_from(bytes).ok();
    }
    let text = value.as_str()?.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale: f64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((number * scale) as u64)
}

fn store(shell: &Shell) -> Option<PathBuf> {
    let var = |name: &str| shell.var(name);
    hzksh_api::paths::data_home(&var).map(|dir| dir.join("hzksh").join("undo"))
}

fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{nanos:024}-{}", std::process::id())
}

/// Options of a command the shell knows how to note: short letters, long
/// names (with the letter they stand for), and the letters that take a
/// value. Anything else and the command is not noted.
struct Syntax {
    short: &'static str,
    long: &'static [(&'static str, char)],
    valued: &'static str,
    /// `chmod -x file`: an argument made of mode letters is an operand.
    modes: bool,
}

#[derive(Default)]
struct Parsed {
    flags: HashSet<char>,
    values: Vec<(char, String)>,
    operands: Vec<String>,
}

fn is_mode(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| "rwxXstugoa+-=,01234567".contains(c))
}

fn parse(args: &[String], syntax: &Syntax) -> Option<Parsed> {
    let mut parsed = Parsed::default();
    let mut words = args.iter().skip(1);
    let mut ended = false;
    while let Some(word) = words.next() {
        if ended || word == "-" || !word.starts_with('-') {
            parsed.operands.push(word.clone());
            continue;
        }
        if word == "--" {
            ended = true;
            continue;
        }
        if let Some(long) = word.strip_prefix("--") {
            let (name, value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (long, None),
            };
            let &(_, letter) = syntax.long.iter().find(|(known, _)| *known == name)?;
            if syntax.valued.contains(letter) {
                let value = value.or_else(|| words.next().cloned())?;
                parsed.values.push((letter, value));
                continue;
            }
            parsed.flags.insert(letter);
            continue;
        }
        let letters = &word[1..];
        if syntax.modes && !letters.chars().all(|c| syntax.short.contains(c)) && is_mode(letters) {
            parsed.operands.push(word.clone());
            continue;
        }
        for (at, letter) in letters.char_indices() {
            if syntax.valued.contains(letter) {
                let rest = &letters[at + letter.len_utf8()..];
                let value = match rest.is_empty() {
                    true => words.next().cloned()?,
                    false => rest.to_owned(),
                };
                parsed.values.push((letter, value));
                break;
            }
            if !syntax.short.contains(letter) {
                return None;
            }
            parsed.flags.insert(letter);
        }
    }
    Some(parsed)
}

const MV: Syntax = Syntax {
    short: "finv",
    long: &[
        ("force", 'f'),
        ("interactive", 'i'),
        ("no-clobber", 'n'),
        ("verbose", 'v'),
    ],
    valued: "",
    modes: false,
};
const RM: Syntax = Syntax {
    short: "fiIvdrR",
    long: &[
        ("force", 'f'),
        ("interactive", 'i'),
        ("verbose", 'v'),
        ("dir", 'd'),
        ("recursive", 'r'),
        ("preserve-root", 'P'),
        ("one-file-system", 'P'),
    ],
    valued: "",
    modes: false,
};
const MKDIR: Syntax = Syntax {
    short: "pv",
    long: &[("parents", 'p'), ("verbose", 'v'), ("mode", 'm')],
    valued: "m",
    modes: false,
};
const CHMOD: Syntax = Syntax {
    short: "vcfR",
    long: &[
        ("verbose", 'v'),
        ("changes", 'c'),
        ("silent", 'f'),
        ("quiet", 'f'),
        ("recursive", 'R'),
        ("reference", '='),
        ("preserve-root", 'P'),
        ("no-preserve-root", 'P'),
    ],
    valued: "=",
    modes: true,
};
const CHOWN: Syntax = Syntax {
    short: "vcfhR",
    long: &[
        ("verbose", 'v'),
        ("changes", 'c'),
        ("silent", 'f'),
        ("quiet", 'f'),
        ("no-dereference", 'h'),
        ("dereference", 'D'),
        ("recursive", 'R'),
        ("reference", '='),
        ("preserve-root", 'P'),
        ("no-preserve-root", 'P'),
    ],
    valued: "=",
    modes: false,
};
const CP: Syntax = Syntax {
    short: "finvpruRa",
    long: &[
        ("force", 'f'),
        ("interactive", 'i'),
        ("no-clobber", 'n'),
        ("verbose", 'v'),
        ("preserve", 'p'),
        ("recursive", 'r'),
        ("archive", 'a'),
        ("update", 'u'),
    ],
    valued: "",
    modes: false,
};

/// Called before an external command starts: notes what it will change
/// when it is one of the commands `undo` knows.
pub fn before(shell: &mut Shell, args: &[String]) {
    let Some(name) = args
        .first()
        .map(|first| first.rsplit('/').next().unwrap_or(first))
    else {
        return;
    };
    if !["mv", "rm", "mkdir", "chmod", "chown", "chgrp", "cp"].contains(&name) {
        return;
    }
    let interactive = shell.job_control.is_some() && shell.subshell == 0;
    if !(interactive || shell.undo.forced) || !shell.sources.is_empty() {
        return;
    }
    let (enabled, max) = settings(shell);
    let Some(store) = store(shell).filter(|_| enabled) else {
        return;
    };
    if args.len() > MAX_OPERANDS + 1 {
        return;
    }
    let id = new_id();
    let mut keeper = Keeper {
        dir: store.join(&id),
        limit: max / 10,
        used: 0,
        count: 0,
    };
    let cwd = shell.cwd.clone();
    let actions = match name {
        "mv" => plan_move(&cwd, args, &mut keeper),
        "rm" => plan_remove(&cwd, args, &mut keeper),
        "mkdir" => plan_mkdir(&cwd, args),
        "chmod" => plan_mode(&cwd, args),
        "chown" | "chgrp" => plan_owner(&cwd, args),
        _ => plan_copy(&cwd, args, &mut keeper),
    };
    let Some(actions) = actions.filter(|actions| !actions.is_empty()) else {
        let _ = std::fs::remove_dir_all(&keeper.dir);
        return;
    };
    let line: Vec<String> = args.iter().map(|arg| super::quote(arg)).collect();
    shell.undo.planned.push(Planned {
        id,
        line: line.join(" "),
        cwd,
        store,
        actions,
    });
}

/// The most the copies of one rewrite may take; `None` when `undo` will
/// not record it (a script, not at the prompt, turned off).
pub fn rewrites_limit(shell: &Shell) -> Option<u64> {
    let interactive = shell.job_control.is_some() && shell.subshell == 0;
    if !(interactive || shell.undo.forced) || !shell.sources.is_empty() {
        return None;
    }
    let (enabled, max) = settings(shell);
    store(shell).filter(|_| enabled).map(|_| max / 10)
}

/// Keeps a copy of each file the shell itself is about to write over
/// (`replace`); [`after`] saves those that changed. `false` when nothing
/// will be kept, all or none.
pub fn note_rewrites(shell: &mut Shell, line: &str, paths: &[PathBuf]) -> bool {
    let (Some(limit), Some(store)) = (rewrites_limit(shell), store(shell)) else {
        return false;
    };
    let id = new_id();
    let mut keeper = Keeper {
        dir: store.join(&id),
        limit,
        used: 0,
        count: 0,
    };
    let actions: Option<Vec<Pending>> = paths
        .iter()
        .map(|path| {
            let before = Some((stamp(path)?, keeper.keep(path, false)?));
            Some(Pending::Copy {
                path: path.clone(),
                before,
            })
        })
        .collect();
    let Some(actions) = actions.filter(|actions| !actions.is_empty()) else {
        let _ = std::fs::remove_dir_all(&keeper.dir);
        return false;
    };
    shell.undo.planned.push(Planned {
        id,
        line: line.to_owned(),
        cwd: shell.cwd.clone(),
        store,
        actions,
    });
    true
}

/// Copies files into a record's folder, within the size allowed.
struct Keeper {
    dir: PathBuf,
    limit: u64,
    used: u64,
    count: usize,
}

impl Keeper {
    /// A copy of `path` (not followed when it is a link); `None` when it
    /// cannot be kept for sure.
    fn keep(&mut self, path: &Path, recursive: bool) -> Option<Saved> {
        let meta = path.symlink_metadata().ok()?;
        if meta.file_type().is_symlink() {
            return Some(Saved::Link(text(&std::fs::read_link(path).ok()?)));
        }
        if meta.is_dir() {
            let empty = std::fs::read_dir(path).ok()?.next().is_none();
            return (recursive && empty).then_some(Saved::Dir {
                mode: meta.mode() & 0o7777,
            });
        }
        if !meta.is_file() || self.used + meta.len() > self.limit {
            return None;
        }
        hzksh_api::paths::create_private_dir(&self.dir).ok()?;
        self.count += 1;
        let copy = self.count.to_string();
        std::fs::copy(path, self.dir.join(&copy)).ok()?;
        self.used += meta.len();
        Some(Saved::File {
            copy,
            mode: meta.mode() & 0o7777,
            mtime: Stamp::of(&meta).mtime,
        })
    }
}

/// `(source, where it ends up)` for `mv`/`cp` operands: `a b` or
/// `a b... dir`.
fn destinations(cwd: &Path, operands: &[String]) -> Option<Vec<(PathBuf, PathBuf)>> {
    let (dest, sources) = operands.split_last()?;
    if sources.is_empty() {
        return None;
    }
    let dest = absolute(cwd, dest);
    let into = dest.is_dir();
    if sources.len() > 1 && !into {
        return None;
    }
    sources
        .iter()
        .map(|source| {
            let trimmed = source.trim_end_matches('/');
            let from = absolute(cwd, trimmed);
            let to = match into {
                true => dest.join(from.file_name()?),
                false => dest.clone(),
            };
            Some((from, to))
        })
        .collect()
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.symlink_metadata(), b.symlink_metadata()) {
        (Ok(a), Ok(b)) => a.ino() == b.ino() && a.dev() == b.dev(),
        _ => false,
    }
}

fn plan_move(cwd: &Path, args: &[String], keeper: &mut Keeper) -> Option<Vec<Pending>> {
    let parsed = parse(args, &MV)?;
    let mut actions = Vec::new();
    for (from, to) in destinations(cwd, &parsed.operands)? {
        if from.symlink_metadata().is_err() {
            continue;
        }
        if same_file(&from, &to) || to.starts_with(&from) {
            return None;
        }
        let overwritten = match to.symlink_metadata() {
            Ok(meta) if meta.is_dir() => return None,
            Ok(_) => Some(keeper.keep(&to, false)?),
            Err(_) => None,
        };
        actions.push(Pending::Move {
            from,
            to,
            overwritten,
        });
    }
    Some(actions)
}

fn plan_remove(cwd: &Path, args: &[String], keeper: &mut Keeper) -> Option<Vec<Pending>> {
    let parsed = parse(args, &RM)?;
    let folders = ['r', 'R', 'd']
        .iter()
        .any(|flag| parsed.flags.contains(flag));
    let mut actions = Vec::new();
    for operand in &parsed.operands {
        let path = absolute(cwd, operand);
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.is_dir() && !folders {
            continue;
        }
        let saved = keeper.keep(&path, folders)?;
        actions.push(Pending::Remove { path, saved });
    }
    Some(actions)
}

fn plan_mkdir(cwd: &Path, args: &[String]) -> Option<Vec<Pending>> {
    let parsed = parse(args, &MKDIR)?;
    let parents = parsed.flags.contains(&'p');
    let mut seen = HashSet::new();
    let mut actions = Vec::new();
    for operand in &parsed.operands {
        let path = absolute(cwd, operand);
        let mut missing: Vec<PathBuf> = match parents {
            true => path
                .ancestors()
                .take_while(|dir| dir.symlink_metadata().is_err())
                .map(Path::to_owned)
                .collect(),
            false => vec![path]
                .into_iter()
                .filter(|dir| dir.symlink_metadata().is_err())
                .collect(),
        };
        missing.reverse();
        for dir in missing {
            if seen.insert(dir.clone()) {
                actions.push(Pending::Mkdir { path: dir });
            }
        }
    }
    Some(actions)
}

/// The files of `chmod`/`chown`: all operands with `--reference`, else
/// those after the mode or owner.
fn changed_files(parsed: &Parsed) -> &[String] {
    match parsed.values.iter().any(|(letter, _)| *letter == '=') {
        true => &parsed.operands,
        false => parsed.operands.get(1..).unwrap_or_default(),
    }
}

fn plan_mode(cwd: &Path, args: &[String]) -> Option<Vec<Pending>> {
    let parsed = parse(args, &CHMOD)?;
    if parsed.flags.contains(&'R') {
        return None;
    }
    let actions = changed_files(&parsed)
        .iter()
        .filter_map(|operand| absolute(cwd, operand).canonicalize().ok())
        .filter_map(|path| {
            let before = stamp(&path)?;
            Some(Pending::Mode { path, before })
        })
        .collect();
    Some(actions)
}

fn plan_owner(cwd: &Path, args: &[String]) -> Option<Vec<Pending>> {
    let parsed = parse(args, &CHOWN)?;
    if parsed.flags.contains(&'R') {
        return None;
    }
    let nofollow = parsed.flags.contains(&'h');
    let actions = changed_files(&parsed)
        .iter()
        .filter_map(|operand| {
            let path = absolute(cwd, operand);
            match nofollow {
                true => Some(path),
                false => path.canonicalize().ok(),
            }
        })
        .filter_map(|path| {
            let before = stamp(&path)?;
            Some(Pending::Owner {
                path,
                before,
                nofollow,
            })
        })
        .collect();
    Some(actions)
}

fn plan_copy(cwd: &Path, args: &[String], keeper: &mut Keeper) -> Option<Vec<Pending>> {
    let parsed = parse(args, &CP)?;
    let mut actions = Vec::new();
    for (from, to) in destinations(cwd, &parsed.operands)? {
        // Only files: a folder or a link copied is left out.
        if !from.symlink_metadata().ok()?.is_file() || same_file(&from, &to) {
            return None;
        }
        let before = match to.symlink_metadata() {
            Ok(meta) if !meta.is_file() => return None,
            Ok(meta) => Some((Stamp::of(&meta), keeper.keep(&to, false)?)),
            Err(_) => None,
        };
        actions.push(Pending::Copy { path: to, before });
    }
    Some(actions)
}

/// Called once the commands of a line ended: saves what really changed.
pub fn after(shell: &mut Shell) {
    if shell.undo.planned.is_empty() {
        return;
    }
    let (_, max) = settings(shell);
    for planned in std::mem::take(&mut shell.undo.planned) {
        let actions: Vec<Value> = planned.actions.iter().filter_map(changed).collect();
        save(
            &planned.store,
            &planned.id,
            &planned.cwd,
            &planned.line,
            actions,
        );
        prune(&planned.store, max);
    }
}

/// Writes the record of one command; with no actions, drops its copies.
fn save(store: &Path, id: &str, cwd: &Path, line: &str, actions: Vec<Value>) {
    let folder = store.join(id);
    if actions.is_empty() {
        let _ = std::fs::remove_dir_all(&folder);
        return;
    }
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let record = json!({
        "time": time,
        "cwd": text(cwd),
        "line": line,
        "bytes": folder_size(&folder),
        "actions": actions,
    });
    let saved = hzksh_api::paths::create_private_dir(store).and_then(|()| {
        crate::fsx::write_atomic(
            &store.join(format!("{id}.json")),
            record.to_string().as_bytes(),
        )
    });
    if saved.is_err() {
        let _ = std::fs::remove_dir_all(&folder);
    }
}

/// Saves names changed together (`rename`): `undo` gives them all back
/// at once, cycles too.
pub fn note_renames(shell: &Shell, line: &str, pairs: &[(PathBuf, PathBuf)]) {
    let (enabled, max) = settings(shell);
    let Some(store) = store(shell).filter(|_| enabled) else {
        return;
    };
    let pairs: Vec<Value> = pairs
        .iter()
        .filter_map(|(from, to)| Some(json!([text(from), text(to), stamp(to)?.json()])))
        .collect();
    let action = json!({"kind": "rename", "pairs": pairs});
    save(&store, &new_id(), &shell.cwd, line, vec![action]);
    prune(&store, max);
}

/// `(from, to, after)` of a `rename` record.
fn renamed(action: &Value) -> Vec<(PathBuf, PathBuf, Option<Stamp>)> {
    action
        .get("pairs")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|pair| {
            let from = crate::bytes::path(pair.get(0)?.as_str()?);
            let to = crate::bytes::path(pair.get(1)?.as_str()?);
            Some((from, to, pair.get(2).and_then(Stamp::from_json)))
        })
        .collect()
}

fn rename_refusal(action: &Value) -> Option<String> {
    let pairs = renamed(action);
    let names: HashSet<&PathBuf> = pairs.iter().map(|(_, to, _)| to).collect();
    pairs.iter().find_map(|(from, to, after)| {
        let same = after
            .zip(stamp(to))
            .is_some_and(|(after, now)| after.matches(&now));
        if !same {
            let shown = text(to);
            return Some(
                tr(&format!("{shown} changed after the command, left as it is")).into_owned(),
            );
        }
        (from.symlink_metadata().is_ok() && !names.contains(from))
            .then(|| tr(&format!("{} exists again, left as it is", text(from))).into_owned())
    })
}

fn folder_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.metadata().ok())
        .map(|meta| meta.len())
        .sum()
}

/// The record of one action that did happen, `None` when it did not.
fn changed(action: &Pending) -> Option<Value> {
    match action {
        Pending::Move {
            from,
            to,
            overwritten,
        } => {
            let after = stamp(to).filter(|_| from.symlink_metadata().is_err())?;
            Some(json!({
                "kind": "move", "from": text(from), "to": text(to), "after": after.json(),
                "saved": overwritten.as_ref().map(Saved::json),
            }))
        }
        Pending::Remove { path, saved } => (path.symlink_metadata().is_err())
            .then(|| json!({"kind": "remove", "path": text(path), "saved": saved.json()})),
        Pending::Mkdir { path } => path
            .is_dir()
            .then(|| json!({"kind": "mkdir", "path": text(path)})),
        Pending::Mode { path, before } => {
            let after = stamp(path).filter(|after| after.mode != before.mode)?;
            Some(json!({
                "kind": "mode", "path": text(path), "mode": before.mode & 0o7777,
                "after": after.json(),
            }))
        }
        Pending::Owner {
            path,
            before,
            nofollow,
        } => {
            let after =
                stamp(path).filter(|after| (after.uid, after.gid) != (before.uid, before.gid))?;
            Some(json!({
                "kind": "owner", "path": text(path), "uid": before.uid, "gid": before.gid,
                "nofollow": nofollow, "after": after.json(),
            }))
        }
        Pending::Copy { path, before } => {
            let after = stamp(path)?;
            if before.as_ref().is_some_and(|(old, _)| *old == after) {
                return None;
            }
            Some(json!({
                "kind": "copy", "path": text(path), "after": after.json(),
                "saved": before.as_ref().map(|(_, saved)| saved.json()),
            }))
        }
    }
}

/// A saved record: its id and contents.
struct Record {
    id: String,
    value: Value,
}

impl Record {
    fn time(&self) -> u64 {
        self.value.get("time").and_then(Value::as_u64).unwrap_or(0)
    }

    fn line(&self) -> &str {
        self.value.get("line").and_then(Value::as_str).unwrap_or("")
    }

    fn actions(&self) -> &[Value] {
        self.value
            .get("actions")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }
}

/// Every record, newest first.
fn records(store: &Path) -> Vec<Record> {
    let mut found: Vec<Record> = std::fs::read_dir(store)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = crate::bytes::from_os(&entry.file_name());
            let id = name.strip_suffix(".json")?.to_owned();
            let value = serde_json::from_str(&std::fs::read_to_string(entry.path()).ok()?).ok()?;
            Some(Record { id, value })
        })
        .collect();
    found.sort_by(|a, b| b.id.cmp(&a.id));
    found
}

fn forget(store: &Path, id: &str) {
    let _ = std::fs::remove_file(store.join(format!("{id}.json")));
    let _ = std::fs::remove_dir_all(store.join(id));
}

/// Drops records older than 7 days, then the oldest past `max` bytes,
/// and copies no record points to.
fn prune(store: &Path, max: u64) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let mut used = 0;
    let mut kept = HashSet::new();
    for record in records(store) {
        let bytes = record
            .value
            .get("bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        used += bytes;
        if now.saturating_sub(record.time()) > KEEP_FOR.as_secs() || used > max {
            forget(store, &record.id);
            continue;
        }
        kept.insert(record.id);
    }
    let day = Duration::from_secs(24 * 3600);
    for entry in std::fs::read_dir(store).into_iter().flatten().flatten() {
        let name = crate::bytes::from_os(&entry.file_name());
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > day);
        if old && entry.path().is_dir() && !kept.contains(&name) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Why `action` cannot be undone now, `None` when it can. `created` are
/// the folders the same command made.
fn refusal(action: &Value, folder: &Path, created: &HashSet<PathBuf>) -> Option<String> {
    let kind = action.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind == "rename" {
        return rename_refusal(action);
    }
    let Some(path) = path_of(action, if kind == "move" { "to" } else { "path" }) else {
        return Some(tr("the record is damaged").into_owned());
    };
    let shown = text(&path);
    let changed = || {
        let after = action.get("after").and_then(Stamp::from_json);
        let same = after
            .zip(stamp(&path))
            .is_some_and(|(after, now)| after.matches(&now));
        (!same)
            .then(|| tr(&format!("{shown} changed after the command, left as it is")).into_owned())
    };
    let copy_gone = || {
        let saved = action.get("saved").and_then(Saved::from_json);
        match saved {
            Some(Saved::File { copy, .. }) if !folder.join(&copy).is_file() => {
                Some(tr(&format!("the kept copy of {shown} is gone")).into_owned())
            }
            _ => None,
        }
    };
    match kind {
        "move" => {
            let from = path_of(action, "from")?;
            if from.symlink_metadata().is_ok() {
                return Some(
                    tr(&format!("{} exists again, left as it is", text(&from))).into_owned(),
                );
            }
            let parent_dev = from
                .parent()
                .and_then(|parent| parent.metadata().ok())
                .map(|meta| meta.dev());
            if stamp(&path).is_some_and(|now| Some(now.dev) != parent_dev) {
                return Some(tr(&format!("{shown} is on another disk now")).into_owned());
            }
            changed().or_else(copy_gone)
        }
        "remove" => {
            if path.symlink_metadata().is_ok() {
                return Some(tr(&format!("{shown} exists again, left as it is")).into_owned());
            }
            if let Some(parent) = path.parent().filter(|parent| !parent.is_dir()) {
                return Some(tr(&format!("{} is gone", text(parent))).into_owned());
            }
            copy_gone()
        }
        "mkdir" => {
            if !path.is_dir() {
                return Some(tr(&format!("{shown} is gone")).into_owned());
            }
            let others = std::fs::read_dir(&path)
                .into_iter()
                .flatten()
                .flatten()
                .any(|entry| !created.contains(&entry.path()));
            others.then(|| tr(&format!("{shown} is not empty")).into_owned())
        }
        "mode" | "owner" => changed(),
        "copy" => changed().or_else(copy_gone),
        _ => Some(tr(&format!("{shown} changed after the command, left as it is")).into_owned()),
    }
}

fn set_mtime(path: &Path, nanos: i64) -> std::io::Result<()> {
    let time = match u64::try_from(nanos) {
        Ok(nanos) => UNIX_EPOCH + Duration::from_nanos(nanos),
        Err(_) => UNIX_EPOCH,
    };
    std::fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(time)
}

/// Writes a kept file, link or folder back at `path`.
fn put_back(saved: &Saved, folder: &Path, path: &Path) -> std::io::Result<()> {
    match saved {
        Saved::File { copy, mode, mtime } => {
            std::fs::copy(folder.join(copy), path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(*mode))?;
            set_mtime(path, *mtime)
        }
        Saved::Link(target) => std::os::unix::fs::symlink(crate::bytes::path(target), path),
        Saved::Dir { mode } => {
            std::fs::create_dir(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(*mode))
        }
    }
}

fn apply(action: &Value, folder: &Path) -> std::io::Result<()> {
    let kind = action.get("kind").and_then(Value::as_str).unwrap_or("");
    let path = path_of(action, if kind == "move" { "to" } else { "path" }).unwrap_or_default();
    let saved = action.get("saved").and_then(Saved::from_json);
    let number = |key: &str| {
        action
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
    };
    match kind {
        "move" => {
            let from = path_of(action, "from").unwrap_or_default();
            std::fs::rename(&path, &from)?;
            match saved {
                Some(saved) => put_back(&saved, folder, &path),
                None => Ok(()),
            }
        }
        "remove" => match saved {
            Some(saved) => put_back(&saved, folder, &path),
            None => Ok(()),
        },
        "mkdir" => std::fs::remove_dir(&path),
        "rename" => {
            let back: Vec<(PathBuf, PathBuf)> = renamed(action)
                .into_iter()
                .map(|(from, to, _)| (to, from))
                .collect();
            super::rename::move_all(&back).map_err(std::io::Error::other)
        }
        "mode" => std::fs::set_permissions(
            &path,
            std::fs::Permissions::from_mode(number("mode").unwrap_or(0o644)),
        ),
        "owner" => {
            let (uid, gid) = (number("uid"), number("gid"));
            match action.get("nofollow").and_then(Value::as_bool) == Some(true) {
                true => std::os::unix::fs::lchown(&path, uid, gid),
                false => std::os::unix::fs::chown(&path, uid, gid),
            }
        }
        "copy" => match saved {
            Some(saved) => put_back(&saved, folder, &path),
            None => std::fs::remove_file(&path),
        },
        _ => Ok(()),
    }
}

fn when(seconds: u64) -> String {
    let Ok(time) = jiff::Timestamp::from_second(i64::try_from(seconds).unwrap_or(0)) else {
        return String::new();
    };
    time.to_zoned(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

fn undo_last(store: &Path, io: &mut StdIo) -> Result<i32, ShellError> {
    let Some(record) = records(store).into_iter().next() else {
        writeln!(io.stderr, "undo: {}", tr("nothing to undo")).map_err(io_error)?;
        return Ok(1);
    };
    let folder = store.join(&record.id);
    let created: HashSet<PathBuf> = record
        .actions()
        .iter()
        .filter(|action| action.get("kind").and_then(Value::as_str) == Some("mkdir"))
        .filter_map(|action| path_of(action, "path"))
        .collect();
    let refused: Vec<String> = record
        .actions()
        .iter()
        .filter_map(|action| refusal(action, &folder, &created))
        .collect();
    if !refused.is_empty() {
        for why in refused {
            writeln!(io.stderr, "undo: {why}").map_err(io_error)?;
        }
        let line = tr(&format!("nothing was undone: {}", record.line())).into_owned();
        writeln!(io.stderr, "undo: {line}").map_err(io_error)?;
        return Ok(1);
    }
    let mut status = 0;
    for action in record.actions().iter().rev() {
        if let Err(error) = apply(action, &folder) {
            let path = path_of(action, "path")
                .or_else(|| path_of(action, "to"))
                .unwrap_or_default();
            let error = tr(&error.to_string()).into_owned();
            writeln!(io.stderr, "undo: {}: {error}", text(&path)).map_err(io_error)?;
            status = 1;
        }
    }
    forget(store, &record.id);
    let done = tr(&format!("undone: {}", record.line())).into_owned();
    writeln!(io.stdout, "{done}").map_err(io_error)?;
    Ok(status)
}

pub fn undo(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let store =
        store(shell).ok_or_else(|| ShellError::new("UNDO_UNAVAILABLE", "undo: HOME is not set"))?;
    let (_, max) = settings(shell);
    prune(&store, max);
    match args.get(1).map(String::as_str) {
        None => undo_last(&store, io),
        Some("list") if args.len() == 2 => {
            let home = shell.var("HOME").map(|home| crate::bytes::path(&home));
            for record in records(&store).iter().take(LISTED) {
                let cwd = record
                    .value
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(crate::bytes::path)
                    .unwrap_or_default();
                let cwd = crate::config_check::tilde(&cwd, home.as_deref());
                let time = when(record.time());
                writeln!(io.stdout, "{time}  {cwd}  {}", record.line()).map_err(io_error)?;
            }
            Ok(0)
        }
        Some(_) => Err(ShellError::new("BUILTIN_USAGE", "usage: undo [list]")),
    }
}

/// `FILE.20261226-103000.bak` next to `path`.
fn backup_name(path: &Path) -> PathBuf {
    let now = jiff::Zoned::now().strftime("%Y%m%d-%H%M%S").to_string();
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{now}.bak"));
    PathBuf::from(name)
}

/// Copies a file, link or folder with its modes and times.
fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = from.symlink_metadata()?;
    if meta.file_type().is_symlink() {
        return std::os::unix::fs::symlink(std::fs::read_link(from)?, to);
    }
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_all(&entry.path(), &to.join(entry.file_name()))?;
        }
        return std::fs::set_permissions(to, meta.permissions());
    }
    std::fs::copy(from, to)?;
    set_mtime(to, Stamp::of(&meta).mtime)
}

/// The newest `FILE.YYYYMMDD-HHMMSS.bak` next to `path`.
fn newest_backup(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let base = crate::bytes::from_os(path.file_name()?);
    let prefix = format!("{base}.");
    std::fs::read_dir(parent)
        .ok()?
        .flatten()
        .map(|entry| crate::bytes::from_os(&entry.file_name()))
        .filter(|name| {
            name.strip_prefix(&prefix)
                .and_then(|rest| rest.strip_suffix(".bak"))
                .is_some_and(|stamp| {
                    stamp.len() == 15
                        && stamp.chars().enumerate().all(|(at, c)| match at {
                            8 => c == '-',
                            _ => c.is_ascii_digit(),
                        })
                })
        })
        .max()
        .map(|name| parent.join(crate::bytes::path(&name)))
}

/// `bak -r`: the newest copy goes back over `path`; the file it replaces
/// is kept for `undo`, a folder goes to the trash.
fn restore(shell: &mut Shell, name: &str, io: &mut StdIo) -> Result<bool, ShellError> {
    let path = absolute(&shell.cwd, name);
    let Some(backup) = newest_backup(&path) else {
        writeln!(io.stderr, "bak: {}", tr(&format!("no backup of {name}"))).map_err(io_error)?;
        return Ok(false);
    };
    let current = path.symlink_metadata().ok();
    let result = match current {
        Some(meta) if meta.is_dir() => {
            let trash = super::trash::dir_for(&|var| shell.var(var));
            let moved = trash
                .ok_or_else(|| "HOME is not set".to_owned())
                .and_then(|trash| super::trash::move_to(&trash, &path));
            match moved {
                Ok(_) => {
                    let note = tr(&format!("the old {name} went to the trash")).into_owned();
                    writeln!(io.stderr, "bak: {note}").map_err(io_error)?;
                    copy_all(&backup, &path).map_err(|error| error.to_string())
                }
                Err(why) => Err(why),
            }
        }
        Some(meta) if meta.is_file() && backup.is_file() => {
            // The same note `cp backup path` gets, so `undo` takes it back.
            let args = ["cp".to_owned(), text(&backup), text(&path)];
            before(shell, &args);
            let copied = std::fs::copy(&backup, &path)
                .map(|_| ())
                .and_then(|()| std::fs::set_permissions(&path, backup.metadata()?.permissions()))
                .map_err(|error| error.to_string());
            after(shell);
            copied
        }
        Some(_) => Err(tr("is not a file or folder").into_owned()),
        None => copy_all(&backup, &path).map_err(|error| error.to_string()),
    };
    match result {
        Ok(()) => {
            writeln!(io.stdout, "{}", text(&backup)).map_err(io_error)?;
            Ok(true)
        }
        Err(why) => {
            writeln!(io.stderr, "bak: {name}: {}", tr(&why)).map_err(io_error)?;
            Ok(false)
        }
    }
}

pub fn bak(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new("BUILTIN_USAGE", "usage: bak FILE... | bak -r FILE...");
    let (back, names) = match args.get(1).map(String::as_str) {
        Some("-r") => (true, &args[2..]),
        Some("--") => (false, &args[2..]),
        Some(_) => (false, &args[1..]),
        None => return Err(usage()),
    };
    if names.is_empty() {
        return Err(usage());
    }
    let mut status = 0;
    for name in names {
        if back {
            if !restore(shell, name, io)? {
                status = 1;
            }
            continue;
        }
        let path = absolute(&shell.cwd, name.trim_end_matches('/'));
        if path.symlink_metadata().is_err() {
            writeln!(
                io.stderr,
                "bak: {name}: {}",
                tr("No such file or directory")
            )
            .map_err(io_error)?;
            status = 1;
            continue;
        }
        let copy = backup_name(&path);
        if copy.symlink_metadata().is_ok() {
            writeln!(io.stderr, "bak: {}: {}", text(&copy), tr("File exists")).map_err(io_error)?;
            status = 1;
            continue;
        }
        match copy_all(&path, &copy) {
            Ok(()) => writeln!(io.stdout, "{}", text(&copy)).map_err(io_error)?,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&copy);
                let _ = std::fs::remove_file(&copy);
                writeln!(io.stderr, "bak: {name}: {}", tr(&error.to_string())).map_err(io_error)?;
                status = 1;
            }
        }
    }
    Ok(status)
}

#[cfg(test)]
mod tests;
