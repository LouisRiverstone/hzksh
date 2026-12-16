//! `taskwarrior` prompt segment: the number of pending tasks. Read from the
//! task database in `TASKDATA` (default `~/.task`): `taskchampion.sqlite3`
//! (Taskwarrior 3) or `pending.data` (Taskwarrior 2). Never runs `task`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use std::path::{Path, PathBuf};

use hzksh_seg_common::{env, home};

pub struct Taskwarrior;

fn data_dir(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    env(ctx, "TASKDATA")
        .map(PathBuf::from)
        .or_else(|| home(ctx).map(|h| h.join(".task")))
}

/// Pending tasks in a Taskwarrior 2 `pending.data` file.
pub fn pending_in_data(text: &str) -> usize {
    text.lines()
        .filter(|line| line.contains("status:\"pending\""))
        .count()
}

/// Pending tasks in a Taskwarrior 3 database, opened read-only.
pub fn pending_in_db(file: &Path) -> Option<usize> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = rusqlite::Connection::open_with_flags(file, flags).ok()?;
    db.query_row(
        "SELECT count(*) FROM tasks WHERE json_extract(data, '$.status') = 'pending'",
        [],
        |row| row.get::<_, i64>(0),
    )
    .ok()
    .and_then(|count| usize::try_from(count).ok())
}

fn pending(dir: &Path) -> Option<usize> {
    let db = dir.join("taskchampion.sqlite3");
    if db.is_file() {
        return pending_in_db(&db);
    }
    let text = std::fs::read_to_string(dir.join("pending.data")).ok()?;
    Some(pending_in_data(&text))
}

impl Segment for Taskwarrior {
    fn name(&self) -> &'static str {
        "taskwarrior"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        data_dir(ctx).is_some_and(|dir| dir.is_dir())
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let count = data_dir(ctx)
            .and_then(|dir| pending(&dir))
            .filter(|n| *n > 0);
        Ok(count.map(|count| SegmentOut::new(count.to_string(), 74).icon("\u{f4a0}")))
    }
}

hzksh_seg_common::segment_plugin!("taskwarrior", Taskwarrior);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::{render, temp};

    use super::*;

    #[test]
    fn taskwarrior_2_pending_file() {
        let text = "[description:\"a\" status:\"pending\"]\n[description:\"b\" status:\"waiting\"]\n[description:\"c\" status:\"pending\"]\n";
        assert_eq!(pending_in_data(text), 2);
    }

    #[test]
    fn taskwarrior_3_database() {
        let dir = temp("taskwarrior");
        let db = rusqlite::Connection::open(dir.join("taskchampion.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TABLE tasks (uuid TEXT PRIMARY KEY, data TEXT);
             INSERT INTO tasks VALUES ('1', '{\"status\":\"pending\"}');
             INSERT INTO tasks VALUES ('2', '{\"status\":\"completed\"}');
             INSERT INTO tasks VALUES ('3', '{\"status\":\"pending\"}');",
        )
        .unwrap();
        drop(db);
        let dir_text = dir.display().to_string();
        assert_eq!(
            render(&Taskwarrior, &[("TASKDATA", &dir_text)]).as_deref(),
            Some("2")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
