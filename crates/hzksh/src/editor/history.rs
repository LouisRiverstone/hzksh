//! The editor's history file: opened, set aside when corrupt, and kept free
//! of lines with a secret.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use reedline::{
    History, HistoryItem, HistoryItemId, HistorySessionId, HistoryTimestamp, ReedlineError,
    ReedlineErrorVariants, SearchQuery, SqliteBackedHistory,
};

use crate::ShellError;
use crate::secrets::Secrets;

/// Opens `file`. A corrupt one (SQLite's `NOTADB` or `CORRUPT`) is renamed
/// to `history.db.corrupt-<time>` and a new one starts; any other failure
/// (locked, permissions) is returned.
pub fn open(
    file: &Path,
    session: Option<HistorySessionId>,
    opened: Option<HistoryTimestamp>,
) -> Result<SqliteBackedHistory, ShellError> {
    let unavailable =
        |error: ReedlineError| ShellError::new("HISTORY_UNAVAILABLE", error.to_string());
    let attempt = || {
        super::keep_private(file);
        SqliteBackedHistory::with_file(file.to_owned(), session, opened)
    };
    let error = match attempt() {
        Ok(history) => return Ok(history),
        Err(error) if !corrupt(&error) => return Err(unavailable(error)),
        Err(error) => error,
    };
    // Shells starting together: the first one in moves the file, the rest
    // find the new one. Without the lock nothing is moved.
    let lock =
        std::fs::File::create(suffixed(file, ".lock")).and_then(|lock| lock.lock().map(|()| lock));
    let Ok(_lock) = lock else {
        return Err(unavailable(error));
    };
    match attempt() {
        Ok(history) => return Ok(history),
        Err(error) if !corrupt(&error) => return Err(unavailable(error)),
        Err(_) => {}
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let aside = suffixed(file, &format!(".corrupt-{stamp}"));
    std::fs::rename(file, &aside).map_err(|_| unavailable(error))?;
    for suffix in ["-wal", "-shm"] {
        // Absent unless a shell was killed while writing.
        let _ = std::fs::rename(suffixed(file, suffix), suffixed(&aside, suffix));
    }
    ShellError::new(
        "HISTORY_CORRUPT",
        format!(
            "the history was corrupt; it is now {} and a new one started",
            aside.display()
        ),
    )
    .print();
    attempt().map_err(unavailable)
}

fn corrupt(error: &ReedlineError) -> bool {
    let text = error.to_string();
    text.contains("NotADatabase") || text.contains("DatabaseCorrupt")
}

fn suffixed(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// A history that refuses lines with a secret, so they are never on disk,
/// not even while they run.
pub struct NoSecrets<H> {
    pub inner: H,
    pub secrets: Arc<RwLock<Secrets>>,
}

impl<H: History> History for NoSecrets<H> {
    fn save(&mut self, item: HistoryItem) -> reedline::Result<HistoryItem> {
        let secret = self
            .secrets
            .read()
            .is_ok_and(|secrets| secrets.found_in(&item.command_line));
        // The editor treats a refused line like one with a leading space.
        // Presentation mode keeps the whole session out of the file.
        if secret || crate::present::on() {
            return Err(ReedlineError(ReedlineErrorVariants::HistoryDatabaseError(
                "line with a secret".to_owned(),
            )));
        }
        self.inner.save(item)
    }

    fn load(&self, id: HistoryItemId) -> reedline::Result<HistoryItem> {
        self.inner.load(id)
    }

    fn count(&self, query: SearchQuery) -> reedline::Result<i64> {
        self.inner.count(query)
    }

    fn search(&self, query: SearchQuery) -> reedline::Result<Vec<HistoryItem>> {
        self.inner.search(query)
    }

    fn update(
        &mut self,
        id: HistoryItemId,
        updater: &dyn Fn(HistoryItem) -> HistoryItem,
    ) -> reedline::Result<()> {
        self.inner.update(id, updater)
    }

    fn clear(&mut self) -> reedline::Result<()> {
        self.inner.clear()
    }

    fn delete(&mut self, id: HistoryItemId) -> reedline::Result<()> {
        self.inner.delete(id)
    }

    fn sync(&mut self) -> std::io::Result<()> {
        self.inner.sync()
    }

    fn session(&self) -> Option<HistorySessionId> {
        self.inner.session()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_with_a_secret_is_never_saved() {
        let mut history = NoSecrets {
            inner: SqliteBackedHistory::in_memory().unwrap(),
            secrets: Arc::default(),
        };
        let line = HistoryItem::from_command_line("export API_TOKEN=abc && sleep 9");
        assert!(history.save(line).is_err());
        assert!(history.save(HistoryItem::from_command_line("ls")).is_ok());
        assert_eq!(history.inner.count_all().unwrap(), 1);
    }
}
