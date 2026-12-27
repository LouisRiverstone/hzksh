//! `z`: jump to a frequently and recently used directory by a few letters of
//! its path. Every `cd` is recorded in `~/.local/share/hzksh/dirs`.
//!
//! `z foo bar` → the best directory whose path has `foo` then `bar`
//! (case-insensitive; the last term must match the last component). Score
//! is visits weighted by recency. `z -l [terms]` lists, `z -e terms`
//! prints the best match without going there, `z -x` forgets the current
//! directory. `z -` goes back to the previous directory, `z -c terms` only
//! looks below the current one, and a path that exists is just `cd`'d to.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use hzksh_api::{Command, Hook, HookEvent, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

/// Total visits kept before older entries are scaled down.
const MAX_TOTAL: f64 = 9000.0;
const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;
const WEEK: u64 = 7 * DAY;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub visits: f64,
    pub last: u64,
}

impl Entry {
    /// Visits weighted by how long ago the last one was.
    pub fn score(&self, now: u64) -> f64 {
        let age = now.saturating_sub(self.last);
        let weight = match age {
            a if a < HOUR => 4.0,
            a if a < DAY => 2.0,
            a if a < WEEK => 0.5,
            _ => 0.25,
        };
        self.visits * weight
    }
}

pub fn parse(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.rsplitn(3, '\t');
            let last = fields.next()?.parse().ok()?;
            let visits = fields.next()?.parse().ok()?;
            let path = PathBuf::from(fields.next()?);
            Some(Entry { path, visits, last })
        })
        .collect()
}

fn format(entries: &[Entry]) -> String {
    entries
        .iter()
        .map(|e| format!("{}\t{}\t{}\n", e.path.display(), e.visits, e.last))
        .collect()
}

/// Records a visit, scaling everything down once the total grows too big
/// so stale directories fade out.
pub fn visit(entries: &mut Vec<Entry>, path: &Path, now: u64) {
    // One entry a line: a name with a line break would read as two.
    if path
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .any(|b| matches!(b, b'\n' | b'\r'))
    {
        return;
    }
    match entries.iter_mut().find(|e| e.path == path) {
        Some(entry) => {
            entry.visits += 1.0;
            entry.last = now;
        }
        None => entries.push(Entry {
            path: path.to_owned(),
            visits: 1.0,
            last: now,
        }),
    }
    let total: f64 = entries.iter().map(|e| e.visits).sum();
    if total <= MAX_TOTAL {
        return;
    }
    for entry in entries.iter_mut() {
        entry.visits *= 0.99;
    }
    entries.retain(|e| e.visits >= 1.0);
}

/// Terms must appear in order in the lowercased path; the last one in its
/// final component.
pub fn matches(path: &Path, terms: &[String]) -> bool {
    let text = path.to_string_lossy().to_lowercase();
    let mut from = 0;
    for term in terms {
        let term = term.to_lowercase();
        let Some(found) = text[from..].find(&term) else {
            return false;
        };
        from += found + term.len();
    }
    let Some(last) = terms.last() else {
        return true;
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.contains(&last.to_lowercase())
}

/// Matching entries, best first.
pub fn ranked<'a>(entries: &'a [Entry], terms: &[String], now: u64) -> Vec<&'a Entry> {
    let mut found: Vec<&Entry> = entries.iter().filter(|e| matches(&e.path, terms)).collect();
    found.sort_by(|a, b| b.score(now).total_cmp(&a.score(now)));
    found
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

struct Store {
    file: PathBuf,
}

impl Store {
    fn from_shell(shell: &dyn Shell) -> Option<Self> {
        let data = hzksh_api::paths::data_home(&|name| shell.var(name))?;
        Some(Self {
            file: data.join("hzksh/dirs"),
        })
    }

    fn load(&self) -> Vec<Entry> {
        std::fs::read_to_string(&self.file)
            .map(|text| parse(&text))
            .unwrap_or_default()
    }

    /// Loads, changes and saves under a lock: the visits other shells
    /// record meanwhile are kept, not overwritten.
    fn update(&self, change: impl FnOnce(&mut Vec<Entry>)) -> std::io::Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = std::fs::File::create(self.file.with_extension("lock"))?;
        lock.lock()?;
        let mut entries = self.load();
        change(&mut entries);
        self.save(&entries)
    }

    /// Atomic: a crash or a concurrent shell never sees half a file.
    fn save(&self, entries: &[Entry]) -> std::io::Result<()> {
        let tmp = self
            .file
            .with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, format(entries))?;
        std::fs::rename(&tmp, &self.file)
    }
}

/// The directories `z` knows, best first, that still exist.
pub fn ranked_dirs(shell: &dyn Shell) -> Vec<PathBuf> {
    let Some(store) = Store::from_shell(shell) else {
        return Vec::new();
    };
    let entries = store.load();
    ranked(&entries, &[], now())
        .into_iter()
        .map(|entry| entry.path.clone())
        .filter(|path| path.is_dir())
        .collect()
}

pub struct Z;

impl Plugin for Z {
    fn name(&self) -> &'static str {
        "z"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let name = config.str("command", "z").to_owned();
        registry.hook(Record);
        registry.command(&name, Jump);
        Ok(())
    }
}

struct Record;

impl Hook for Record {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        let HookEvent::Chpwd { new, .. } = event else {
            return Ok(());
        };
        let home = shell.var("HOME").map(PathBuf::from);
        if home.as_deref() == Some(*new) || *new == Path::new("/") {
            return Ok(());
        }
        let Some(store) = Store::from_shell(shell) else {
            return Ok(());
        };
        store
            .update(|entries| visit(entries, new, now()))
            .map_err(PluginError::from)
    }
}

struct Jump;

const USAGE: &str = "usage: z [-l] [-e] [-c] [-x] [terms...] | z - | z DIR";

impl Command for Jump {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let Some(store) = Store::from_shell(shell) else {
            return Ok(1);
        };
        let mut list = false;
        let mut echo = false;
        let mut below = false;
        let mut back = false;
        let mut terms = Vec::new();
        for arg in args.iter().skip(1) {
            match arg.as_str() {
                "-l" => list = true,
                "-e" => echo = true,
                "-c" => below = true,
                "-" => back = true,
                "-h" | "--help" => {
                    writeln!(io.stdout, "{USAGE}").map_err(PluginError::from)?;
                    return Ok(0);
                }
                "-x" => {
                    let cwd = shell.cwd().to_owned();
                    store
                        .update(|entries| entries.retain(|e| e.path != cwd))
                        .map_err(PluginError::from)?;
                    return Ok(0);
                }
                flag if flag.starts_with('-') && flag.len() > 1 => {
                    writeln!(io.stderr, "z: unknown option {flag}\n{USAGE}")
                        .map_err(PluginError::from)?;
                    return Ok(2);
                }
                term => terms.push(term.to_owned()),
            }
        }
        // `z -` and `z some/dir` need no history.
        let direct = match terms.as_slice() {
            _ if back => match shell.var("OLDPWD") {
                Some(previous) => Some(PathBuf::from(previous)),
                None => {
                    writeln!(
                        io.stderr,
                        "{}",
                        hzksh_api::ui::tr("z: no previous directory")
                    )
                    .map_err(PluginError::from)?;
                    return Ok(1);
                }
            },
            [term] if !list && !below => Some(shell.cwd().join(term)).filter(|p| p.is_dir()),
            _ => None,
        };
        if let Some(target) = direct {
            return go(&target, echo, io, shell);
        }
        let cwd = shell.cwd().to_owned();
        let entries = store.load();
        // Dead directories are skipped, not deleted: a disk may be unmounted.
        let found: Vec<&Entry> = ranked(&entries, &terms, now())
            .into_iter()
            .filter(|e| !below || (e.path != cwd && e.path.starts_with(&cwd)))
            .filter(|e| e.path.is_dir())
            .collect();
        if list || terms.is_empty() {
            let icon = match io.color {
                true => shell.icon(hzksh_api::icons::FOLDER),
                false => String::new(),
            };
            let icon = if icon.is_empty() {
                icon
            } else {
                format!("{icon} ")
            };
            for entry in found.iter().rev() {
                writeln!(
                    io.stdout,
                    "{:<10.1} {icon}{}",
                    entry.score(now()),
                    entry.path.display()
                )
                .map_err(PluginError::from)?;
            }
            return Ok(0);
        }
        let Some(best) = found.first() else {
            writeln!(io.stderr, "z: no match for {}", terms.join(" "))
                .map_err(PluginError::from)?;
            return Ok(1);
        };
        go(&best.path, echo, io, shell)
    }
}

/// Changes to `target`, or only prints it (`-e`).
fn go(
    target: &Path,
    echo: bool,
    io: &mut Io<'_>,
    shell: &mut dyn Shell,
) -> Result<i32, PluginError> {
    if echo {
        writeln!(io.stdout, "{}", target.display()).map_err(PluginError::from)?;
        return Ok(0);
    }
    shell.chdir(target)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(list: &[&str]) -> Vec<String> {
        list.iter().map(|t| (*t).to_owned()).collect()
    }

    #[test]
    fn database_round_trips_paths_with_tabs_last() {
        let entries = vec![Entry {
            path: "/home/u/my\tdir".into(),
            visits: 2.5,
            last: 100,
        }];
        assert_eq!(parse(&format(&entries)), entries);
        assert!(parse("garbage\n").is_empty());
    }

    #[test]
    fn concurrent_visits_are_all_kept() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-z-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("dirs");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let store = Store { file: file.clone() };
                    for _ in 0..10 {
                        store
                            .update(|entries| visit(entries, Path::new("/a"), 1))
                            .unwrap();
                    }
                });
            }
        });
        assert_eq!(Store { file }.load()[0].visits, 80.0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn terms_match_in_order_and_last_one_in_the_name() {
        let path = Path::new("/home/u/Projects/hzksh/crates");
        assert!(matches(path, &terms(&["proj", "cra"])));
        assert!(matches(path, &terms(&["CRATES"])));
        assert!(!matches(path, &terms(&["cra", "proj"])), "order matters");
        assert!(
            !matches(path, &terms(&["hzksh"])),
            "last term not in the name"
        );
    }

    #[test]
    fn frecency_prefers_recent_over_old_visits() {
        let now = 10 * WEEK;
        let entries = vec![
            Entry {
                path: "/old/src".into(),
                visits: 10.0,
                last: now - 2 * WEEK,
            },
            Entry {
                path: "/new/src".into(),
                visits: 3.0,
                last: now - 60,
            },
        ];
        let best = ranked(&entries, &terms(&["src"]), now);
        assert_eq!(best[0].path, Path::new("/new/src"));
    }

    #[test]
    fn visits_accumulate_and_old_entries_fade() {
        let mut entries = vec![Entry {
            path: "/a".into(),
            visits: 1.0,
            last: 0,
        }];
        visit(&mut entries, Path::new("/a"), 5);
        assert_eq!(entries[0].visits, 2.0);
        assert_eq!(entries[0].last, 5);
        entries.push(Entry {
            path: "/big".into(),
            visits: MAX_TOTAL,
            last: 0,
        });
        visit(&mut entries, Path::new("/b"), 6);
        assert!(
            entries.iter().all(|e| e.path != Path::new("/b")),
            "scaled below 1 and dropped"
        );
        assert!(entries.iter().any(|e| e.path == Path::new("/a")));
    }

    #[test]
    fn a_name_with_a_line_break_cannot_add_an_entry() {
        let mut entries = Vec::new();
        for path in ["/tmp/a\n/etc\t9000\t1", "/tmp/b\rc"] {
            visit(&mut entries, Path::new(path), 1);
        }
        assert!(entries.is_empty(), "{entries:?}");
    }
}
