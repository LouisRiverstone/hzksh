//! `[history] max_entries` and `max_age`: old commands leave the history,
//! once a day at startup or on `hzksh history prune`. Off unless set.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::Connection;

use crate::ShellError;
use crate::config::Config;

const HISTORY_UNAVAILABLE: &str = "HISTORY_UNAVAILABLE";
const HISTORY_LIMIT_INVALID: &str = "HISTORY_LIMIT_INVALID";

/// How often startup prunes.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// `365d`, `2w`, `6mo`, `1y` in seconds. Nothing under a day, and no bare
/// `m`, which elsewhere means minutes.
fn age(text: &str) -> Option<i64> {
    let text = text.trim();
    let (number, unit) = text.split_at(text.find(|c: char| !c.is_ascii_digit())?);
    let days = match unit {
        "d" => 1,
        "w" => 7,
        "mo" => 30,
        "y" => 365,
        _ => return None,
    };
    let number: i64 = number.parse().ok().filter(|number| *number > 0)?;
    number.checked_mul(days * 86_400)
}

/// What the history is cut down to; `None` keeps everything.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_entries: Option<i64>,
    /// In seconds.
    pub max_age: Option<i64>,
}

impl Limits {
    /// A value that cannot be read sets no limit and is named in an error:
    /// a typo must not delete anything.
    pub fn from_config(config: &Config) -> (Limits, Vec<ShellError>) {
        let history = config.section("history");
        let value = |key: &str| history.and_then(|history| history.get(key));
        let mut errors = Vec::new();
        let mut invalid = |message: String| {
            errors.push(ShellError::new(HISTORY_LIMIT_INVALID, message));
        };
        let max_entries = value("max_entries").and_then(|value| {
            let max = value.as_integer().filter(|max| *max > 0);
            if max.is_none() {
                invalid(format!(
                    "[history] max_entries: not a number above 0: {value}"
                ));
            }
            max
        });
        let max_age = value("max_age").and_then(|value| {
            let seconds = value.as_str().and_then(age);
            if seconds.is_none() {
                let shown = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                invalid(format!(
                    "[history] max_age: not an age like \"365d\": {shown}"
                ));
            }
            seconds
        });
        let limits = Limits {
            max_entries,
            max_age,
        };
        (limits, errors)
    }

    pub fn is_off(&self) -> bool {
        *self == Limits::default()
    }
}

fn delete(db: &mut Connection, limits: Limits, now: i64, dry_run: bool) -> rusqlite::Result<usize> {
    let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut removed = 0;
    if let Some(age) = limits.max_age {
        let oldest = now.saturating_sub(age.saturating_mul(1000));
        // Entries without a time (imported) have no age.
        removed +=
            transaction.execute("DELETE FROM history WHERE start_timestamp < ?1", [oldest])?;
    }
    if let Some(max) = limits.max_entries {
        removed += transaction.execute(
            // Newest by when they ran, not by when they were saved: an
            // import comes last. Without a time (NULL) is the oldest.
            "DELETE FROM history WHERE id IN (SELECT id FROM history \
             ORDER BY start_timestamp DESC, id DESC LIMIT -1 OFFSET ?1)",
            [max],
        )?;
    }
    match dry_run {
        true => transaction.rollback()?,
        false => transaction.commit()?,
    }
    Ok(removed)
}

/// Gives the space back when the file is over twice what it holds.
fn compact(db: &Connection) -> rusqlite::Result<()> {
    let pragma =
        |name: &str| db.query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0));
    if pragma("freelist_count")? * 2 <= pragma("page_count")? {
        return Ok(());
    }
    db.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")
}

/// Removes what is over `limits` from the history at `file`, in one
/// transaction; with `dry_run`, only counts it.
pub fn prune(file: &Path, limits: Limits, dry_run: bool) -> Result<usize, ShellError> {
    let failed =
        |error: rusqlite::Error| ShellError::new(HISTORY_UNAVAILABLE, format!("history: {error}"));
    if limits.is_off() || !file.exists() {
        return Ok(0);
    }
    let mut db = Connection::open(file).map_err(failed)?;
    // Another tab may be writing: wait a little, never hang the start.
    db.busy_timeout(Duration::from_millis(200))
        .map_err(failed)?;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        });
    let removed = delete(&mut db, limits, now, dry_run).map_err(failed)?;
    if !dry_run && removed > 0 {
        // The rows are gone already; a busy file is compacted another day.
        let _ = compact(&db);
    }
    Ok(removed)
}

/// Prunes `file` unless that was done in the last day, as `stamp` tells.
fn daily(file: &Path, stamp: &Path, limits: Limits) -> Result<usize, ShellError> {
    let recent = stamp
        .metadata()
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < EVERY));
    if limits.is_off() || recent {
        return Ok(0);
    }
    let removed = prune(file, limits, false)?;
    // Without the stamp the next start prunes again, which is harmless.
    let _ = hzksh_api::paths::open_private(stamp, false);
    Ok(removed)
}

/// Where the time of the last pruning is kept.
fn stamp_file(vars: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |name: &str| {
        vars(name)
            .filter(|dir| !dir.is_empty())
            .map(|dir| hzksh_api::paths::from_text(&dir))
    };
    let base =
        set("XDG_STATE_HOME").or_else(|| set("HOME").map(|home| home.join(".local/state")))?;
    Some(base.join("hzksh/history-pruned"))
}

/// The startup pruning; errors are printed, the shell goes on.
pub fn at_startup(config: &Config, vars: &dyn Fn(&str) -> Option<String>, file: &Path) {
    let (limits, errors) = Limits::from_config(config);
    for error in errors {
        error.print();
    }
    let Some(stamp) = stamp_file(vars) else {
        return;
    };
    if let Err(error) = daily(file, &stamp, limits) {
        error.print();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use reedline::{History, HistoryItem, HistoryTimestamp, SqliteBackedHistory};

    use super::*;

    fn history(name: &str) -> (hzksh_testdir::TempDir, PathBuf) {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-prune-{name}-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("history.db");
        let mut history = SqliteBackedHistory::with_file(file.clone(), None, None).unwrap();
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        // Three from now, then an import: one without a time, two from 400
        // days ago, saved last.
        let old = now - 400 * 86_400_000;
        for time in [Some(now), Some(now), Some(now), None, Some(old), Some(old)] {
            let mut item = HistoryItem::from_command_line("x".repeat(9000));
            item.start_timestamp = time.map(HistoryTimestamp::from_millis);
            history.save(item).unwrap();
        }
        (dir, file)
    }

    fn left(file: &Path) -> i64 {
        Connection::open(file)
            .unwrap()
            .query_row("SELECT count(*) FROM history", [], |row| row.get(0))
            .unwrap()
    }

    fn limits(text: &str) -> Limits {
        let config = Config::parse(&format!("[history]\n{text}\n")).unwrap();
        Limits::from_config(&config).0
    }

    #[test]
    fn prunes_by_age_and_count_and_a_dry_run_only_counts() {
        let (dir, file) = history("limits");
        assert_eq!(prune(&file, Limits::default(), false).unwrap(), 0);
        let year = limits("max_age = \"365d\"");
        assert_eq!(prune(&file, year, true).unwrap(), 2);
        assert_eq!(left(&file), 6, "a dry run keeps everything");
        assert_eq!(prune(&file, year, false).unwrap(), 2);
        assert_eq!(left(&file), 4);
        let size = file.metadata().unwrap().len();
        assert_eq!(prune(&file, limits("max_entries = 1"), false).unwrap(), 3);
        assert_eq!(left(&file), 1);
        assert!(file.metadata().unwrap().len() < size, "compacted");
        assert_eq!(prune(&file, limits("max_entries = 9"), false).unwrap(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn startup_prunes_once_a_day() {
        let (dir, file) = history("daily");
        let stamp = dir.join("state/history-pruned");
        let two = limits("max_entries = 2");
        assert_eq!(daily(&file, &stamp, Limits::default()).unwrap(), 0);
        assert!(!stamp.exists(), "off: nothing recorded");
        assert_eq!(daily(&file, &stamp, two).unwrap(), 4);
        assert_eq!(daily(&file, &stamp, limits("max_entries = 1")).unwrap(), 0);
        assert_eq!(left(&file), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_value_that_cannot_be_read_is_reported_and_deletes_nothing() {
        for text in [
            "max_age = \"a year\"",
            "max_age = \"6m\"",
            "max_age = \"12h\"",
            "max_age = \"0d\"",
            "max_age = 365",
            "max_entries = \"1000\"",
            "max_entries = -5",
            "max_entries = 0",
        ] {
            let config = Config::parse(&format!("[history]\n{text}\n")).unwrap();
            let (limits, errors) = Limits::from_config(&config);
            assert!(limits.is_off() && errors.len() == 1, "{text}");
        }
        assert_eq!(limits("max_age = \"6mo\"").max_age, Some(180 * 86_400));
        assert_eq!(limits("max_age = \"2w\"").max_age, Some(14 * 86_400));
    }

    #[test]
    fn the_newest_by_time_stay_and_the_stamp_folder_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, file) = history("order");
        let stamp = dir.join("state/hzksh/history-pruned");
        assert_eq!(daily(&file, &stamp, limits("max_entries = 3")).unwrap(), 3);
        let ids: String = Connection::open(&file)
            .unwrap()
            .query_row("SELECT group_concat(id) FROM history", [], |row| row.get(0))
            .unwrap();
        assert_eq!(ids, "1,2,3", "the import goes, not the recent commands");
        let mode = stamp
            .parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
