//! Tool versions (`php -v`, `go version`, ...) cached on disk, keyed by the
//! binary path and its mtime: only an upgraded binary runs again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use hzksh_api::VersionCache;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    binary: PathBuf,
    mtime: u128,
    value: String,
}

#[derive(Debug)]
pub struct DiskVersionCache {
    file: Option<PathBuf>,
    entries: Mutex<HashMap<String, Entry>>,
}

fn mtime(binary: &Path) -> Option<u128> {
    let modified = binary.metadata().and_then(|m| m.modified()).ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_nanos())
}

fn parse(text: &str) -> HashMap<String, Entry> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(4, '\t');
            let key = fields.next()?.to_owned();
            let binary = PathBuf::from(fields.next()?);
            let mtime = fields.next()?.parse().ok()?;
            let value = fields.next()?.to_owned();
            Some((
                key,
                Entry {
                    binary,
                    mtime,
                    value,
                },
            ))
        })
        .collect()
}

impl DiskVersionCache {
    pub fn open(file: Option<PathBuf>) -> Self {
        let entries = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|text| parse(&text))
            .unwrap_or_default();
        Self {
            file,
            entries: Mutex::new(entries),
        }
    }

    /// Rewrites the cache file atomically (tmp + rename).
    fn persist(&self, entries: &HashMap<String, Entry>) {
        let Some(file) = &self.file else {
            return;
        };
        let text: String = entries
            .iter()
            .map(|(key, e)| format!("{key}\t{}\t{}\t{}\n", e.binary.display(), e.mtime, e.value))
            .collect();
        let tmp = file.with_extension(format!("tmp{}", std::process::id()));
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, file);
        }
    }
}

impl VersionCache for DiskVersionCache {
    fn get_or_compute(
        &self,
        key: &str,
        binary: &Path,
        compute: &dyn Fn() -> Option<String>,
    ) -> Option<String> {
        let stamp = mtime(binary)?;
        if let Ok(entries) = self.entries.lock()
            && let Some(entry) = entries.get(key)
            && entry.binary == binary
            && entry.mtime == stamp
        {
            return Some(entry.value.clone());
        }
        let value = compute()?.replace(['\t', '\n'], " ");
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(
                key.to_owned(),
                Entry {
                    binary: binary.to_owned(),
                    mtime: stamp,
                    value: value.clone(),
                },
            );
            self.persist(&entries);
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn computes_once_per_binary_mtime_and_persists() {
        let dir = std::env::temp_dir().join(format!("hzksh-ver-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("versions");
        let calls = AtomicUsize::new(0);
        let compute = || {
            calls.fetch_add(1, Ordering::SeqCst);
            Some("1.2.3".to_owned())
        };
        let binary = Path::new("/bin/sh");

        let cache = DiskVersionCache::open(Some(file.clone()));
        assert_eq!(
            cache.get_or_compute("sh", binary, &compute).as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            cache.get_or_compute("sh", binary, &compute).as_deref(),
            Some("1.2.3")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let reopened = DiskVersionCache::open(Some(file));
        assert_eq!(
            reopened.get_or_compute("sh", binary, &compute).as_deref(),
            Some("1.2.3")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        assert!(
            cache
                .get_or_compute("x", Path::new("/missing"), &compute)
                .is_none()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
