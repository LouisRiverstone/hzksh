//! Tool versions (`php -v`, `go version`, ...) cached on disk, keyed by the
//! binary path and its mtime: only an upgraded binary runs again. Where the
//! binary picks the version by directory (shims, go, dotnet), what picks it
//! is part of the key too.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use hzksh_api::{DirCtx, VersionCache};

/// Files in the directory or a parent that select a version.
const PINS: &[&str] = &[
    ".python-version",
    ".ruby-version",
    ".node-version",
    ".nvmrc",
    ".java-version",
    ".bun-version",
    ".terraform-version",
    ".go-version",
    ".sdkmanrc",
    ".tool-versions",
    "mise.toml",
    ".mise.toml",
    ".config/mise.toml",
    ".config/mise/config.toml",
    "global.json",
    "go.mod",
    "go.work",
    "package.json",
    "rust-toolchain",
    "rust-toolchain.toml",
];

/// The same for the whole user, under `$HOME`.
const GLOBAL_PINS: &[&str] = &[
    ".pyenv/version",
    ".rbenv/version",
    ".nodenv/version",
    ".goenv/version",
    ".tfenv/version",
    ".tool-versions",
    ".config/mise/config.toml",
    ".volta/tools/user/platform.json",
    ".config/go/env",
];

const SELECTORS: &[&str] = &[
    "PYENV_VERSION",
    "PYENV_DIR",
    "PYENV_ROOT",
    "RBENV_VERSION",
    "RBENV_ROOT",
    "NODENV_VERSION",
    "GOENV_VERSION",
    "GOTOOLCHAIN",
    "GOWORK",
    "GOENV",
    "TFENV_TERRAFORM_VERSION",
    "TFENV_ROOT",
    "VOLTA_HOME",
    "RUSTUP_TOOLCHAIN",
    "DOTNET_ROOT",
    "MISE_ENV",
];

/// Whether `binary` stands in for one of several installed versions.
fn is_shim(binary: &Path) -> bool {
    let proxy = |path: &Path| {
        let path = path.to_string_lossy();
        [
            "/shims/", "/.volta/", "/tfenv", "/.tfenv/", "/rustup", "/.cargo/",
        ]
        .iter()
        .any(|mark| path.contains(mark))
    };
    proxy(binary) || std::fs::canonicalize(binary).is_ok_and(|real| proxy(&real))
}

/// A hash of what selects the version `binary` runs here; `None` when the
/// binary alone decides.
fn selection(key: &str, binary: &Path, dir: &DirCtx, env: &HashMap<String, String>) -> Option<u64> {
    // go follows `toolchain` in go.mod, dotnet follows global.json.
    if !matches!(key, "go" | "dotnet") && !is_shim(binary) {
        return None;
    }
    let mut hash = DefaultHasher::new();
    for name in SELECTORS {
        env.get(*name).hash(&mut hash);
    }
    let file = binary.file_name().map(|n| n.to_string_lossy().into_owned());
    for tool in [Some(key.to_owned()), file].into_iter().flatten() {
        for manager in ["ASDF", "MISE"] {
            let name = format!("{manager}_{}_VERSION", tool.to_uppercase());
            env.get(&name).hash(&mut hash);
        }
    }
    let local = dir.levels.iter().flat_map(|(level, entries)| {
        PINS.iter()
            .filter(|pin| {
                let first = pin.split('/').next().unwrap_or_default();
                entries.contains(std::ffi::OsStr::new(first))
            })
            .map(|pin| level.join(pin))
    });
    let home = env.get("HOME").map(Path::new);
    let global = home
        .into_iter()
        .flat_map(|home| GLOBAL_PINS.iter().map(|pin| home.join(pin)));
    for pin in local.chain(global) {
        if let Some(stamp) = mtime(&pin) {
            (pin, stamp).hash(&mut hash);
        }
    }
    Some(hash.finish())
}

/// The cache as one prompt sees it, in its directory and environment.
pub struct Selected<'a> {
    pub cache: &'a DiskVersionCache,
    pub dir: &'a DirCtx,
    pub env: &'a HashMap<String, String>,
}

impl VersionCache for Selected<'_> {
    fn get_or_compute(
        &self,
        key: &str,
        binary: &Path,
        compute: &dyn Fn() -> Option<String>,
    ) -> Option<String> {
        match selection(key, binary, self.dir, self.env) {
            Some(selection) => {
                let key = format!("{key}@{selection:016x}");
                self.cache.get_or_compute(&key, binary, compute)
            }
            None => self.cache.get_or_compute(key, binary, compute),
        }
    }
}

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
    fn what_selects_a_version_is_part_of_the_key() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-sel-{}", std::process::id())),
        );
        let shim = root.join("shims/python3");
        std::fs::create_dir_all(root.join("shims")).unwrap();
        std::fs::create_dir_all(root.join(".pyenv")).unwrap();
        std::fs::write(&shim, "").unwrap();
        let go = root.join("go");
        std::fs::write(&go, "").unwrap();
        let mut env = HashMap::from([("HOME".to_owned(), root.to_string_lossy().into_owned())]);
        let cache = DiskVersionCache::open(None);
        let calls = AtomicUsize::new(0);
        let compute = || Some(calls.fetch_add(1, Ordering::SeqCst).to_string());
        let ask = |key: &str, binary: &Path, dir: &DirCtx, env: &HashMap<String, String>| {
            let selected = Selected {
                cache: &cache,
                dir,
                env,
            };
            selected.get_or_compute(key, binary, &compute).unwrap()
        };
        let bare = DirCtx::default();
        assert_eq!(ask("python", &shim, &bare, &env), "0");
        assert_eq!(ask("python", &shim, &bare, &env), "0");
        std::fs::write(root.join(".pyenv/version"), "3.12\n").unwrap();
        assert_eq!(ask("python", &shim, &bare, &env), "1", "global pin");
        env.insert("PYENV_VERSION".to_owned(), "3.11".to_owned());
        assert_eq!(ask("python", &shim, &bare, &env), "2", "variable");
        std::fs::write(root.join("go.mod"), "toolchain go1.22.0\n").unwrap();
        let module = DirCtx {
            levels: vec![(root.to_path_buf(), ["go.mod".into()].into())],
        };
        assert_eq!(ask("go", &go, &bare, &env), "3");
        assert_eq!(ask("go", &go, &module, &env), "4", "go.mod");
        assert_eq!(ask("go", &go, &bare, &env), "3", "both are kept");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn computes_once_per_binary_mtime_and_persists() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-ver-{}", std::process::id())),
        );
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
