//! What builds up on a developer's disk, and how much each thing takes:
//! build folders of projects, tool caches, Docker, the system's package
//! caches and, under WSL or on macOS, the virtual disks that never shrink.
//! `hzksh clean` shows it; nothing here removes anything.

mod containers;

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

/// Smaller things are not worth a line.
const MIN_BYTES: u64 = 10 * 1024 * 1024;
/// A project untouched this long comes first among the build folders.
pub const STALE_DAYS: u64 = 90;
/// How deep under a root projects are looked for.
const MAX_DEPTH: usize = 7;
const DAY: u64 = 86_400;

/// Where a thing comes from; the report groups by it, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Build,
    Cache,
    Docker,
    System,
    Disk,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::Build => "build folders of projects",
            Group::Cache => "tool caches",
            Group::Docker => "Docker",
            Group::System => "system",
            Group::Disk => "virtual disks: their space goes back only with these steps",
        }
    }
}

/// What freeing a thing takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Moved to the shell's trash: a project's build folder.
    Trash(PathBuf),
    /// What is inside goes, the folder stays.
    Empty(PathBuf),
    /// These go, with what is inside.
    Remove(Vec<PathBuf>),
    /// The tool's own command.
    Run(Vec<String>),
    /// The command, as root.
    Root(Vec<String>),
    /// Nothing the shell can do from here: the steps to take.
    Advice(String),
}

/// One thing that can be freed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub group: Group,
    /// What it is: a path under HOME as `~/...`, or a name.
    pub what: String,
    pub bytes: u64,
    /// Days since its project was last touched.
    pub idle_days: Option<u64>,
    pub action: Action,
    /// Said beside it: what the command keeps, why it is listed.
    pub note: Option<String>,
    /// It is in the project of the current directory.
    pub current: bool,
}

impl Item {
    /// The command that frees it, as it would be typed.
    pub fn command(&self, home: &Path) -> String {
        let short = |path: &Path| tilde(path, home);
        match &self.action {
            Action::Trash(path) => format!("trash {}", quote(&short(path))),
            Action::Empty(path) => format!("rm -rf {}/*", quote(&short(path))),
            Action::Remove(paths) => {
                let first = paths
                    .first()
                    .map(|path| quote(&short(path)))
                    .unwrap_or_default();
                match paths.len() {
                    0 | 1 => format!("rm -rf {first}"),
                    count => format!("rm -rf {first} … ({count})"),
                }
            }
            Action::Run(words) => typed(words),
            Action::Root(words) => format!("sudo {}", typed(words)),
            Action::Advice(text) => text.clone(),
        }
    }

    /// The paths it would touch, for `[clean] keep`.
    fn paths(&self) -> Vec<&Path> {
        match &self.action {
            Action::Trash(path) | Action::Empty(path) => vec![path.as_path()],
            Action::Remove(paths) => paths.iter().map(PathBuf::as_path).collect(),
            _ => Vec::new(),
        }
    }

    /// Its space comes back by running something, not only by steps on
    /// the host.
    pub fn freeable(&self) -> bool {
        !matches!(self.action, Action::Advice(_))
    }
}

/// `path` with HOME written as `~`.
pub fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

fn quote(text: &str) -> String {
    match text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-~+@".contains(c))
    {
        true => text.to_owned(),
        false => format!("'{}'", text.replace('\'', r"'\''")),
    }
}

/// A command's words as a shell takes them: patterns and parentheses
/// quoted.
fn typed(words: &[String]) -> String {
    words
        .iter()
        .map(|word| match word.contains(['*', '(', ')']) {
            true => quote(word),
            false => word.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// Windows, seen from WSL.
#[derive(Debug, Clone, Default)]
pub struct Windows {
    pub distro: String,
    /// Each distribution's virtual disk: (name, Linux path).
    pub disks: Vec<(String, PathBuf)>,
    /// `%LOCALAPPDATA%` as a Linux path.
    pub local_app_data: Option<PathBuf>,
    /// Bytes used inside this distribution's disk.
    pub used: u64,
    /// What `%TEMP%` holds, as Windows counts it: reading it through
    /// `/mnt/c` takes minutes.
    pub temp_bytes: Option<u64>,
}

/// A thing to measure: its name, the folder whose size it is, what frees
/// it and the note beside it.
type Measured = (String, PathBuf, Action, Option<String>);

/// What a scan looks at, and how it asks the system.
pub struct Scan<'a> {
    pub home: PathBuf,
    /// Where projects are looked for.
    pub roots: Vec<PathBuf>,
    /// `[clean] keep`: nothing under these is listed.
    pub keep: Vec<PathBuf>,
    pub cwd: PathBuf,
    /// Where the system's folders are read from: `/`.
    pub root: PathBuf,
    pub now: SystemTime,
    pub var: &'a dyn Fn(&str) -> Option<String>,
    /// A program is on PATH.
    pub has: &'a dyn Fn(&str) -> bool,
    /// The output of a command, or `None` when it fails or takes too long.
    pub output: &'a dyn Fn(&[&str]) -> Option<String>,
    /// git ignores this path in its repository.
    pub ignored: &'a dyn Fn(&Path) -> bool,
    pub windows: Option<Windows>,
}

/// The result of a scan: the items, biggest group first, and how many
/// `[clean] keep` held back.
pub struct Found {
    pub items: Vec<Item>,
    pub kept: usize,
    /// What could not be measured, a line each.
    pub hints: Vec<String>,
}

impl Scan<'_> {
    pub fn run(&self) -> Found {
        let mut items = Vec::new();
        let mut nvmrc = Vec::new();
        let builds = self.build_folders(&mut nvmrc);
        items.extend(builds);
        items.extend(self.caches(&nvmrc));
        items.extend(self.scratch_folders());
        let mut hints = Vec::new();
        items.extend(self.containers(&mut hints));
        items.extend(self.system());
        hints.extend(self.autoremove());
        items.extend(self.disks());
        items.extend(self.deleted_open());
        let before = items.len();
        items.retain(|item| {
            !item
                .paths()
                .iter()
                .any(|path| self.keep.iter().any(|keep| path.starts_with(keep)))
        });
        let kept = before - items.len();
        items.retain(|item| item.bytes >= MIN_BYTES || self.is_scratch(item));
        sort(&mut items);
        Found { items, kept, hints }
    }

    fn home(&self, relative: &str) -> PathBuf {
        self.home.join(relative)
    }

    fn data_home(&self) -> PathBuf {
        (self.var)("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map_or_else(|| self.home(".local/share"), PathBuf::from)
    }

    /// `doas` where there is no `sudo`, as on Alpine.
    fn elevator_word(&self) -> &'static str {
        match !(self.has)("sudo") && (self.has)("doas") {
            true => "doas",
            false => "sudo",
        }
    }

    /// The packages `apt-get autoremove` would take; how big is not said.
    fn autoremove(&self) -> Option<String> {
        if !(self.has)("apt-get") {
            return None;
        }
        let count = (self.output)(&["apt-get", "-s", "autoremove"])?
            .lines()
            .filter(|line| line.starts_with("Remv "))
            .count();
        let sudo = self.elevator_word();
        (count > 0).then(|| {
            format!("{count} packages no longer needed: `{sudo} apt-get autoremove` removes them")
        })
    }

    /// Flatpak's runtimes: which are unused only its own command tells,
    /// and it asks first, so this one is only said.
    fn flatpak(&self) -> Option<Item> {
        if !(self.has)("flatpak") {
            return None;
        }
        let bytes = (self.output)(&["flatpak", "list", "--runtime", "--columns=size"])?
            .lines()
            .filter_map(|line| docker_size(&line.replace(char::is_whitespace, "")))
            .sum();
        Some(Item {
            group: Group::System,
            what: "Flatpak runtimes".to_owned(),
            bytes,
            idle_days: None,
            action: Action::Advice(
                "`flatpak uninstall --unused` removes the ones no app needs and asks first"
                    .to_owned(),
            ),
            note: Some("the size is of all of them".to_owned()),
            current: false,
        })
    }

    /// Old `*.gz` and `*.1` files under `/var/log`.
    fn rotated_logs(&self) -> Option<Item> {
        let dir = self.root.join("var/log");
        let device = dir.metadata().ok()?.dev();
        let mut bytes = 0;
        let mut stack = vec![dir.clone()];
        while let Some(folder) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.dev() != device {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(entry.path());
                    continue;
                }
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if meta.is_file() && (name.ends_with(".gz") || name.ends_with(".1")) {
                    bytes += meta.blocks() * 512;
                }
            }
        }
        let dir = dir.to_string_lossy();
        Some(Item {
            group: Group::System,
            what: "rotated logs in /var/log".to_owned(),
            bytes,
            idle_days: None,
            action: Action::Root(words(&[
                "find", &dir, "-xdev", "-type", "f", "(", "-name", "*.gz", "-o", "-name", "*.1",
                ")", "-delete",
            ])),
            note: Some("old *.gz and *.1 files".to_owned()),
            current: false,
        })
    }

    fn idle_days(&self, time: Option<SystemTime>) -> Option<u64> {
        let time = time?;
        Some(self.now.duration_since(time).unwrap_or_default().as_secs() / DAY)
    }

    /// `target/`, `node_modules/`, `.venv/`, `.next/`, `dist/`, `build/`
    /// and `__pycache__/` under the roots. In a git repository a folder
    /// counts only when git ignores it, so nothing committed is listed.
    fn build_folders(&self, nvmrc: &mut Vec<String>) -> Vec<Item> {
        let mut found = Vec::new();
        let skip: HashSet<PathBuf> = ["go", "snap", "Library", ".local/share/Trash"]
            .iter()
            .map(|name| self.home(name))
            .collect();
        for root in &self.roots {
            walk(root, 0, &skip, &mut found, nvmrc);
        }
        let found: Vec<(PathBuf, PathBuf)> = found
            .into_iter()
            .filter(|(folder, project)| !in_repository(project) || (self.ignored)(folder))
            .collect();
        let sizes = sizes(found.iter().map(|(folder, _)| folder.clone()).collect());
        let current_project = project_of(&self.cwd);
        found
            .into_iter()
            .zip(sizes)
            .map(|((folder, project), (bytes, _))| Item {
                group: Group::Build,
                what: tilde(&folder, &self.home),
                bytes,
                idle_days: self.idle_days(last_touched(&project)),
                current: current_project.as_deref() == Some(project.as_path())
                    || self.cwd.starts_with(&folder),
                action: Action::Trash(folder),
                note: None,
            })
            .collect()
    }

    fn caches(&self, nvmrc: &[String]) -> Vec<Item> {
        let var = |name: &str| (self.var)(name).filter(|value| !value.is_empty());
        let cargo = var("CARGO_HOME").map_or_else(|| self.home(".cargo"), PathBuf::from);
        let cache = var("XDG_CACHE_HOME").map_or_else(|| self.home(".cache"), PathBuf::from);
        let data = var("XDG_DATA_HOME").map_or_else(|| self.home(".local/share"), PathBuf::from);
        let go_modules = var("GOMODCACHE").map_or_else(
            || {
                var("GOPATH")
                    .map_or_else(|| self.home("go"), PathBuf::from)
                    .join("pkg/mod")
            },
            PathBuf::from,
        );
        let tool =
            |program: &str, words: &[&str], fallback: Option<Action>| match (self.has)(program) {
                true => Some(Action::Run(
                    words.iter().map(|word| (*word).to_owned()).collect(),
                )),
                false => fallback,
            };
        // (name, folder, how, what the command keeps)
        let mut known: Vec<(&str, PathBuf, Option<Action>, Option<&str>)> = vec![
            (
                "cargo registry",
                cargo.join("registry"),
                Some(Action::Empty(cargo.join("registry"))),
                Some("crates download again on the next build"),
            ),
            (
                "cargo git checkouts",
                cargo.join("git"),
                Some(Action::Empty(cargo.join("git"))),
                None,
            ),
            (
                "npm cache",
                self.home(".npm/_cacache"),
                tool(
                    "npm",
                    &["npm", "cache", "clean", "--force"],
                    Some(Action::Empty(self.home(".npm/_cacache"))),
                ),
                None,
            ),
            (
                "pnpm store",
                data.join("pnpm/store"),
                tool("pnpm", &["pnpm", "store", "prune"], None),
                Some("removes only what no project uses"),
            ),
            (
                "bun cache",
                self.home(".bun/install/cache"),
                tool(
                    "bun",
                    &["bun", "pm", "cache", "rm"],
                    Some(Action::Empty(self.home(".bun/install/cache"))),
                ),
                None,
            ),
            (
                "yarn cache",
                cache.join("yarn"),
                tool(
                    "yarn",
                    &["yarn", "cache", "clean"],
                    Some(Action::Empty(cache.join("yarn"))),
                ),
                None,
            ),
            (
                "pip cache",
                cache.join("pip"),
                tool(
                    "pip",
                    &["pip", "cache", "purge"],
                    Some(Action::Empty(cache.join("pip"))),
                ),
                None,
            ),
            (
                "uv cache",
                cache.join("uv"),
                tool(
                    "uv",
                    &["uv", "cache", "clean"],
                    Some(Action::Empty(cache.join("uv"))),
                ),
                None,
            ),
            (
                "go build cache",
                cache.join("go-build"),
                tool(
                    "go",
                    &["go", "clean", "-cache"],
                    Some(Action::Empty(cache.join("go-build"))),
                ),
                None,
            ),
            // Its files are read-only: only go removes them.
            (
                "go modules",
                go_modules,
                tool("go", &["go", "clean", "-modcache"], None),
                Some("modules download again on the next build"),
            ),
            (
                "gradle caches",
                self.home(".gradle/caches"),
                Some(Action::Empty(self.home(".gradle/caches"))),
                None,
            ),
            (
                "maven repository",
                self.home(".m2/repository"),
                Some(Action::Empty(self.home(".m2/repository"))),
                None,
            ),
            (
                "thumbnail cache",
                cache.join("thumbnails"),
                Some(Action::Empty(cache.join("thumbnails"))),
                None,
            ),
            (
                "Playwright browsers",
                cache.join("ms-playwright"),
                Some(Action::Empty(cache.join("ms-playwright"))),
                Some("`npx playwright install` brings them back"),
            ),
            (
                "Homebrew downloads",
                self.home("Library/Caches/Homebrew"),
                tool("brew", &["brew", "cleanup", "--prune=all"], None),
                None,
            ),
            (
                "Xcode DerivedData",
                self.home("Library/Developer/Xcode/DerivedData"),
                Some(Action::Empty(
                    self.home("Library/Developer/Xcode/DerivedData"),
                )),
                None,
            ),
            (
                "Xcode simulators",
                self.home("Library/Developer/CoreSimulator/Devices"),
                tool("xcrun", &["xcrun", "simctl", "delete", "unavailable"], None),
                Some("removes only simulators of runtimes no longer installed"),
            ),
        ];
        known.retain(|(_, folder, action, _)| action.is_some() && folder.is_dir());
        let mut sized: Vec<Measured> = known
            .into_iter()
            .filter_map(|(name, folder, action, note)| {
                Some((name.to_owned(), folder, action?, note.map(str::to_owned)))
            })
            .collect();
        sized.extend(self.toolchains());
        sized.extend(self.node_versions(nvmrc));
        let mut items = self.sized(Group::Cache, sized);
        if let Some(windows) = &self.windows
            && let (Some(temp), Some(bytes)) = (
                windows.local_app_data.as_ref().map(|dir| dir.join("Temp")),
                windows.temp_bytes,
            )
        {
            items.push(Item {
                group: Group::Cache,
                what: "Windows %TEMP%".to_owned(),
                bytes,
                idle_days: None,
                action: Action::Empty(temp),
                note: Some("files a running program holds stay".to_owned()),
                current: false,
            });
        }
        items.extend(self.mac_caches());
        items.extend(self.orphan_caches(&cache));
        items
    }

    /// Items of `group` from (name, folder to measure, action, note).
    fn sized(&self, group: Group, list: Vec<Measured>) -> Vec<Item> {
        let sizes = sizes(
            list.iter()
                .map(|(_, folder, _, _)| folder.clone())
                .collect(),
        );
        list.into_iter()
            .zip(sizes)
            .map(|((what, _, action, note), (bytes, _))| Item {
                group,
                what,
                bytes,
                idle_days: None,
                action,
                note,
                current: false,
            })
            .collect()
    }

    /// `~/Library/Caches` without Homebrew's, which has its own line.
    fn mac_caches(&self) -> Option<Item> {
        let dir = self.home("Library/Caches");
        let children: Vec<PathBuf> = std::fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.file_name().is_some_and(|name| name != "Homebrew"))
            .collect();
        let bytes = sizes(children.clone()).iter().map(|(bytes, _)| bytes).sum();
        Some(Item {
            group: Group::Cache,
            what: "app caches in ~/Library/Caches".to_owned(),
            bytes,
            idle_days: None,
            action: Action::Remove(children),
            note: Some("apps fill them again as they run".to_owned()),
            current: false,
        })
    }

    /// rustup toolchains that are neither the default nor an override.
    fn toolchains(&self) -> Vec<Measured> {
        let rustup = (self.var)("RUSTUP_HOME")
            .filter(|value| !value.is_empty())
            .map_or_else(|| self.home(".rustup"), PathBuf::from);
        let settings = std::fs::read_to_string(rustup.join("settings.toml")).unwrap_or_default();
        let wanted: Vec<String> = settings
            .lines()
            .filter_map(|line| line.split_once('='))
            .filter(|(key, _)| !key.trim().is_empty())
            .map(|(_, value)| value.trim().trim_matches('"').to_owned())
            .collect();
        let Ok(entries) = std::fs::read_dir(rustup.join("toolchains")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        // Without a default in the settings, nothing is known to be unused.
        if wanted.is_empty() || names.len() < 2 {
            return Vec::new();
        }
        names
            .into_iter()
            .filter(|name| {
                !wanted
                    .iter()
                    .any(|want| name == want || name.starts_with(&format!("{want}-")))
            })
            .map(|name| {
                let folder = rustup.join("toolchains").join(&name);
                let action = match (self.has)("rustup") {
                    true => Action::Run(vec![
                        "rustup".into(),
                        "toolchain".into(),
                        "uninstall".into(),
                        name.clone(),
                    ]),
                    false => Action::Remove(vec![folder.clone()]),
                };
                (
                    format!("rust toolchain {name}"),
                    folder,
                    action,
                    Some("neither the default nor an override".to_owned()),
                )
            })
            .collect()
    }

    /// nvm versions no project asks for: not the default, not in an
    /// `.nvmrc` found with the projects, not the one running.
    fn node_versions(&self, nvmrc: &[String]) -> Vec<Measured> {
        let nvm = (self.var)("NVM_DIR")
            .filter(|value| !value.is_empty())
            .map_or_else(|| self.home(".nvm"), PathBuf::from);
        let Ok(entries) = std::fs::read_dir(nvm.join("versions/node")) else {
            return Vec::new();
        };
        let mut versions: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('v'))
            .collect();
        versions.sort_by_key(|name| version_key(name));
        let default = std::fs::read_to_string(nvm.join("alias/default")).unwrap_or_default();
        let mut wanted: Vec<String> = nvmrc.to_vec();
        wanted.push(default.trim().to_owned());
        let mut keep: HashSet<String> = HashSet::new();
        for want in &wanted {
            // The newest version that fits each request: `22`, `v20.1.0`.
            let want = want.trim().trim_start_matches('v');
            let numeric = want.chars().next().is_some_and(|c| c.is_ascii_digit());
            let fits: Vec<&String> = versions
                .iter()
                .filter(|version| {
                    let version = version.trim_start_matches('v');
                    numeric && (version == want || version.starts_with(&format!("{want}.")))
                })
                .collect();
            // `lts/*`, `node`: the newest is the safe guess.
            let chosen = match numeric {
                true => fits.last().copied(),
                false => versions.last(),
            };
            if let Some(version) = chosen {
                keep.insert(version.clone());
            }
        }
        let path = (self.var)("PATH").unwrap_or_default();
        for version in &versions {
            if path.contains(&format!("/versions/node/{version}/")) {
                keep.insert(version.clone());
            }
        }
        if keep.is_empty() {
            return Vec::new();
        }
        versions
            .into_iter()
            .filter(|version| !keep.contains(version))
            .map(|version| {
                let folder = nvm.join("versions/node").join(&version);
                (
                    format!("node {version} (nvm)"),
                    folder.clone(),
                    Action::Remove(vec![folder]),
                    Some("no .nvmrc found asks for it and it is not the default".to_owned()),
                )
            })
            .collect()
    }

    /// Folders in `~/.cache` of programs that are not installed and left
    /// them alone for 90 days.
    fn orphan_caches(&self, cache: &Path) -> Vec<Item> {
        const HANDLED: &[&str] = &[
            "yarn",
            "pip",
            "uv",
            "go-build",
            "ms-playwright",
            "thumbnails",
            "hzksh",
        ];
        let Ok(entries) = std::fs::read_dir(cache) else {
            return Vec::new();
        };
        let candidates: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                !HANDLED.contains(&name.as_str()) && !(self.has)(&name)
            })
            .collect();
        let sizes = sizes(candidates.clone());
        let stale: Vec<(PathBuf, u64)> = candidates
            .into_iter()
            .zip(sizes)
            .filter(|(_, (_, newest))| {
                self.idle_days(*newest)
                    .is_some_and(|days| days >= STALE_DAYS)
            })
            .map(|(path, (bytes, _))| (path, bytes))
            .collect();
        if stale.is_empty() {
            return Vec::new();
        }
        let bytes = stale.iter().map(|(_, bytes)| bytes).sum();
        Vec::from([Item {
            group: Group::Cache,
            what: format!(
                "{} folders in {} of programs not installed",
                stale.len(),
                tilde(cache, &self.home)
            ),
            bytes,
            idle_days: None,
            action: Action::Remove(stale.into_iter().map(|(path, _)| path).collect()),
            note: Some(format!("untouched for {STALE_DAYS} days")),
            current: false,
        }])
    }

    fn scratch_root(&self) -> Option<PathBuf> {
        let home = self.home.to_string_lossy().into_owned();
        crate::builtins::scratch::root(&|name| match name {
            "HOME" => Some(home.clone()),
            _ => (self.var)(name),
        })
    }

    /// `scratch` folders untouched for a week, listed whatever their size:
    /// they were made to be thrown away.
    /// Deleted files that processes still hold open: their space comes
    /// back when those processes close them or end.
    fn deleted_open(&self) -> Option<Item> {
        let files = crate::sysread::Root::at(&self.root).deleted_open();
        let bytes = crate::sysread::deleted_bytes(&files);
        (bytes > 0).then(|| Item {
            group: Group::System,
            what: format!("deleted files still open ({})", files.len()),
            bytes,
            idle_days: None,
            action: Action::Advice(
                "`whouses --deleted` names the processes: restart or stop them".to_owned(),
            ),
            note: None,
            current: false,
        })
    }

    fn scratch_folders(&self) -> Option<Item> {
        use crate::builtins::scratch::STALE_DAYS as SCRATCH_DAYS;
        let root = self.scratch_root()?;
        let folders: Vec<PathBuf> = std::fs::read_dir(&root)
            .ok()?
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        let measured = sizes(folders.clone());
        let stale: Vec<(PathBuf, u64)> = folders
            .into_iter()
            .zip(measured)
            .filter(|(_, (_, newest))| {
                self.idle_days(*newest)
                    .is_some_and(|days| days >= SCRATCH_DAYS)
            })
            .map(|(path, (bytes, _))| (path, bytes))
            .collect();
        if stale.is_empty() {
            return None;
        }
        Some(Item {
            group: Group::Cache,
            what: format!(
                "{} scratch folders in {}",
                stale.len(),
                tilde(&root, &self.home)
            ),
            bytes: stale.iter().map(|(_, bytes)| bytes).sum(),
            idle_days: None,
            action: Action::Remove(stale.into_iter().map(|(path, _)| path).collect()),
            note: Some(format!("untouched for {SCRATCH_DAYS} days")),
            current: false,
        })
    }

    /// The item of [`Scan::scratch_folders`].
    fn is_scratch(&self, item: &Item) -> bool {
        let Some(root) = self.scratch_root() else {
            return false;
        };
        matches!(&item.action, Action::Remove(paths)
            if !paths.is_empty() && paths.iter().all(|path| path.starts_with(&root)))
    }

    fn system(&self) -> Vec<Item> {
        let mut list: Vec<Measured> = Vec::new();
        let caches: [(&str, &str, &str, Vec<String>); 6] = [
            (
                "apt",
                "apt package cache",
                "var/cache/apt/archives",
                words(&["apt-get", "clean"]),
            ),
            (
                "dnf",
                "dnf package cache",
                "var/cache/dnf",
                words(&["dnf", "clean", "all"]),
            ),
            (
                "pacman",
                "pacman package cache",
                "var/cache/pacman/pkg",
                match (self.has)("paccache") {
                    true => words(&["paccache", "-rk1"]),
                    false => words(&["pacman", "-Sc", "--noconfirm"]),
                },
            ),
            (
                "apk",
                "apk package cache",
                // `setup-apkcache` points this link wherever the cache is.
                match self.root.join("etc/apk/cache").is_dir() {
                    true => "etc/apk/cache",
                    false => "var/cache/apk",
                },
                words(&["apk", "cache", "clean"]),
            ),
            (
                "zypper",
                "zypper package cache",
                "var/cache/zypp/packages",
                words(&["zypper", "clean", "--all"]),
            ),
            (
                "xbps-remove",
                "xbps package cache",
                "var/cache/xbps",
                words(&["xbps-remove", "-O"]),
            ),
        ];
        for (program, name, folder, command) in caches {
            let folder = self.root.join(folder);
            if (self.has)(program) && folder.is_dir() {
                list.push((
                    name.to_owned(),
                    // A link is measured where it points.
                    std::fs::canonicalize(&folder).unwrap_or(folder),
                    Action::Root(command),
                    None,
                ));
            }
        }
        let dumps = self.root.join("var/lib/systemd/coredump");
        if dumps.is_dir() {
            let dir = dumps.to_string_lossy().into_owned();
            list.push((
                "systemd coredumps".to_owned(),
                dumps,
                Action::Root(words(&["find", &dir, "-type", "f", "-delete"])),
                Some("crash dumps kept for debugging".to_owned()),
            ));
        }
        let trash = self.data_home().join("Trash");
        if trash.is_dir() {
            list.push((
                "the shell's trash".to_owned(),
                trash.clone(),
                Action::Empty(trash),
                Some("`trash list` shows it".to_owned()),
            ));
        }
        let mut items = self.sized(Group::System, list);
        items.extend(self.rotated_logs());
        items.extend(self.flatpak());
        if (self.has)("journalctl")
            && let Some(text) = (self.output)(&["journalctl", "--disk-usage"])
            && let Some(bytes) = journal_size(&text)
        {
            items.push(Item {
                group: Group::System,
                what: "system journal".to_owned(),
                bytes,
                idle_days: None,
                action: Action::Root(words(&["journalctl", "--vacuum-time=2weeks"])),
                note: Some("keeps the last two weeks".to_owned()),
                current: false,
            });
        }
        if (self.has)("snap")
            && let Some(text) = (self.output)(&["snap", "list", "--all"])
        {
            for (name, revision) in disabled_snaps(&text) {
                let file = PathBuf::from(format!("/var/lib/snapd/snaps/{name}_{revision}.snap"));
                let bytes = file.metadata().map_or(0, |meta| meta.blocks() * 512);
                items.push(Item {
                    group: Group::System,
                    what: format!("snap {name}, old revision {revision}"),
                    bytes,
                    idle_days: None,
                    action: Action::Root(vec![
                        "snap".into(),
                        "remove".into(),
                        name,
                        format!("--revision={revision}"),
                    ]),
                    note: None,
                    current: false,
                });
            }
        }
        items
    }

    /// Virtual disks that keep the space of what was deleted inside them.
    fn disks(&self) -> Vec<Item> {
        let mut items = Vec::new();
        let size_on_disk = |path: &Path| path.metadata().ok().map(|meta| meta.blocks() * 512);
        if let Some(windows) = &self.windows {
            for (name, path) in &windows.disks {
                let Some(size) = size_on_disk(path) else {
                    continue;
                };
                let windows_path = windows_form(path);
                if *name == windows.distro {
                    let slack = size.saturating_sub(windows.used);
                    items.push(Item {
                        group: Group::Disk,
                        what: format!("this distribution's disk ({name}): {} on Windows, {} used", crate::procs::human_bytes(size), crate::procs::human_bytes(windows.used)),
                        bytes: slack,
                        idle_days: None,
                        action: Action::Advice(format!(
                            "from PowerShell: `wsl.exe --shutdown`, then `wsl.exe --manage {name} --set-sparse true` (from then on freed space goes back by itself), or compact it once: `Optimize-VHD -Path '{windows_path}' -Mode Full`"
                        )),
                        note: None,
                        current: false,
                    });
                    continue;
                }
                if name.starts_with("docker-desktop") {
                    items.push(docker_disk(size, &windows_path));
                }
            }
            if let Some(local) = &windows.local_app_data {
                let named: Vec<&PathBuf> = windows.disks.iter().map(|(_, path)| path).collect();
                for relative in [
                    "Docker/wsl/disk/docker_data.vhdx",
                    "Docker/wsl/data/ext4.vhdx",
                ] {
                    let path = local.join(relative);
                    if named.contains(&&path) {
                        continue;
                    }
                    if let Some(size) = size_on_disk(&path) {
                        items.push(docker_disk(size, &windows_form(&path)));
                    }
                }
            }
        }
        let raw = self.home("Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw");
        if let Some(size) = size_on_disk(&raw) {
            items.push(Item {
                group: Group::Disk,
                what: "Docker Desktop's disk (Docker.raw)".to_owned(),
                bytes: size,
                idle_days: None,
                action: Action::Advice("after the Docker lines above, Docker Desktop → Troubleshoot → Clean / Purge data; the file is sparse, so this is what it really takes".to_owned()),
                note: None,
                current: false,
            });
        }
        items
    }
}

fn docker_disk(size: u64, windows_path: &str) -> Item {
    Item {
        group: Group::Disk,
        what: "Docker Desktop's disk".to_owned(),
        bytes: size,
        idle_days: None,
        action: Action::Advice(format!(
            "after the Docker lines above: quit Docker Desktop, `wsl.exe --shutdown`, then from PowerShell `Optimize-VHD -Path '{windows_path}' -Mode Full` (or Docker Desktop → Troubleshoot → Clean / Purge data, which also removes images)"
        )),
        note: None,
        current: false,
    }
}

/// `/mnt/c/Users/me/x.vhdx` → `C:\Users\me\x.vhdx`.
fn windows_form(path: &Path) -> String {
    let text = path.to_string_lossy();
    let Some(rest) = text.strip_prefix("/mnt/") else {
        return text.into_owned();
    };
    let (drive, tail) = rest.split_at(1);
    format!("{}:{}", drive.to_uppercase(), tail.replace('/', "\\"))
}

/// Groups by their total, biggest first; inside a group biggest first,
/// except that among build folders a project untouched for 90 days comes
/// before the others.
fn sort(items: &mut [Item]) {
    let mut totals = std::collections::HashMap::new();
    for item in items.iter() {
        *totals.entry(item.group).or_insert(0u64) += item.bytes;
    }
    items.sort_by_key(|item| {
        let stale =
            item.group == Group::Build && item.idle_days.is_some_and(|days| days >= STALE_DAYS);
        (
            item.group == Group::Disk,
            std::cmp::Reverse(totals[&item.group]),
            item.group,
            !stale,
            std::cmp::Reverse(item.bytes),
        )
    });
}

/// Looks for build folders under `dir`; each is kept with its project's
/// folder. Hidden folders, `node_modules` and cache folders (with a
/// `CACHEDIR.TAG`) are not entered.
fn walk(
    dir: &Path,
    depth: usize,
    skip: &HashSet<PathBuf>,
    found: &mut Vec<(PathBuf, PathBuf)>,
    nvmrc: &mut Vec<String>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    if let Ok(text) = std::fs::read_to_string(dir.join(".nvmrc")) {
        nvmrc.push(text.trim().to_owned());
    }
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_build(dir, &name, &path) {
            found.push((path, dir.to_owned()));
            continue;
        }
        let hidden = name.starts_with('.');
        if hidden || name == "node_modules" || depth + 1 >= MAX_DEPTH || skip.contains(&path) {
            continue;
        }
        if path.join("CACHEDIR.TAG").exists() {
            continue;
        }
        walk(&path, depth + 1, skip, found, nvmrc);
    }
}

/// `name` in `parent` is the output of a build or an install.
fn is_build(parent: &Path, name: &str, path: &Path) -> bool {
    let has = |file: &str| parent.join(file).exists();
    let node = || has("package.json");
    let python = || has("pyproject.toml") || has("setup.py");
    match name {
        "target" => path.join("CACHEDIR.TAG").exists() || has("Cargo.toml"),
        "node_modules" | ".next" => node(),
        ".venv" | "venv" => path.join("pyvenv.cfg").exists(),
        "__pycache__" => true,
        // Also a common name for sources: only inside a repository that
        // ignores it (checked by the caller).
        "dist" | "build" => (node() || python()) && in_repository(parent),
        _ => false,
    }
}

/// `dir` is inside a git work tree.
fn in_repository(dir: &Path) -> bool {
    dir.ancestors().any(|dir| dir.join(".git").exists())
}

/// The project folder `dir` is in: the nearest one with a manifest or
/// `.git`.
fn project_of(dir: &Path) -> Option<PathBuf> {
    const MARKERS: &[&str] = &[
        ".git",
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "go.mod",
    ];
    dir.ancestors()
        .find(|dir| MARKERS.iter().any(|marker| dir.join(marker).exists()))
        .map(Path::to_owned)
}

/// When a project was last worked on: its folder, manifests and git state.
fn last_touched(project: &Path) -> Option<SystemTime> {
    [
        "",
        "Cargo.toml",
        "Cargo.lock",
        "package.json",
        "pyproject.toml",
        "go.mod",
        ".git/index",
        ".git/HEAD",
    ]
    .iter()
    .filter_map(|file| project.join(file).metadata().ok()?.modified().ok())
    .max()
}

/// `v20.11.1` → `[20, 11, 1]`.
fn version_key(name: &str) -> Vec<u64> {
    name.trim_start_matches('v')
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// The bytes a folder takes on disk and its newest modification, without
/// following links or crossing into another file system; a file linked
/// several times counts once.
pub fn size_of(path: &Path) -> (u64, Option<SystemTime>) {
    let Ok(meta) = path.symlink_metadata() else {
        return (0, None);
    };
    let device = meta.dev();
    let mut bytes = 0;
    let mut newest = meta.modified().ok();
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let mut stack = vec![path.to_owned()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.dev() != device {
                continue;
            }
            if meta.nlink() > 1 && !meta.is_dir() && !seen.insert((meta.dev(), meta.ino())) {
                continue;
            }
            bytes += meta.blocks() * 512;
            if let Ok(time) = meta.modified() {
                newest = newest.max(Some(time));
            }
            if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    (bytes, newest)
}

/// Bytes on disk and the newest modification.
type Size = (u64, Option<SystemTime>);

/// [`size_of`] for each path, measured side by side.
pub fn sizes(paths: Vec<PathBuf>) -> Vec<(u64, Option<SystemTime>)> {
    let mut results = vec![(0, None); paths.len()];
    if paths.is_empty() {
        return results;
    }
    let workers = std::thread::available_parallelism()
        .map_or(4, |count| count.get())
        .min(8);
    let next = AtomicUsize::new(0);
    let measured: Vec<Vec<(usize, Size)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers.min(paths.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(path) = paths.get(index) else {
                            break;
                        };
                        done.push((index, size_of(path)));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    });
    for (index, size) in measured.into_iter().flatten() {
        results[index] = size;
    }
    results
}

/// `"Type":"Images"` in a line of JSON.
fn json_field(line: &str, key: &str) -> Option<String> {
    let start = line.find(&format!("\"{key}\":\""))? + key.len() + 4;
    let end = line[start..].find('"')? + start;
    Some(line[start..end].to_owned())
}

/// `1.2GB (50%)`, `512kB`, `0B` as Docker prints them, in bytes.
pub fn docker_size(text: &str) -> Option<u64> {
    let text = text.split_whitespace().next()?;
    let split = text.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale = match unit {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((number * scale) as u64)
}

/// `Archived and active journals take up 1.2G in the file system.`
fn journal_size(text: &str) -> Option<u64> {
    let word = text.split("take up ").nth(1)?.split_whitespace().next()?;
    let split = word.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = word.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale = match unit.chars().next()? {
        'B' => 1.0,
        'K' => 1024.0,
        'M' => 1024.0 * 1024.0,
        'G' => 1024.0 * 1024.0 * 1024.0,
        'T' => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((number * scale) as u64)
}

/// `(name, revision)` of each disabled snap in `snap list --all`.
fn disabled_snaps(text: &str) -> Vec<(String, String)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let disabled = fields
                .last()
                .is_some_and(|notes| notes.split(',').any(|note| note == "disabled"));
            match (disabled, fields.first(), fields.get(2)) {
                (true, Some(name), Some(revision)) => {
                    Some(((*name).to_owned(), (*revision).to_owned()))
                }
                _ => None,
            }
        })
        .collect()
}

/// A program on PATH, not counting Windows folders under WSL.
pub fn on_path(program: &str, path: &str) -> bool {
    path.split(':')
        .filter(|dir| !dir.is_empty() && !dir.starts_with("/mnt/"))
        .any(|dir| {
            Path::new(dir)
                .join(program)
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0)
        })
}

/// The output of `words`, or `None` when it fails or runs past `limit`.
pub fn output_within(words: &[&str], limit: Duration) -> Option<String> {
    let mut command = std::process::Command::new(words.first()?);
    command
        .args(&words[1..])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let (status, bytes) = crate::procs::output_in_group(command, limit)?;
    status
        .success()
        .then(|| String::from_utf8(bytes).unwrap_or_default())
}

/// git ignores `path` in its repository.
pub fn git_ignores(path: &Path) -> bool {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    std::process::Command::new("git")
        .arg("-C")
        .arg(parent)
        .args(["check-ignore", "-q", "--"])
        .arg(name)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home(hzksh_testdir::TempDir);

    impl Home {
        fn new(name: &str) -> Home {
            let dir = hzksh_testdir::TempDir::at(
                std::env::temp_dir().join(format!("hzksh-clean-{name}-{}", std::process::id())),
            );
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Home(dir)
        }

        /// A file of `bytes` at `relative`, folders made.
        fn file(&self, relative: &str, bytes: usize) -> PathBuf {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![1u8; bytes]).unwrap();
            path
        }
    }

    const BIG: usize = 11 * 1024 * 1024;

    fn scan<'a>(
        home: &Path,
        var: &'a dyn Fn(&str) -> Option<String>,
        has: &'a dyn Fn(&str) -> bool,
        output: &'a dyn Fn(&[&str]) -> Option<String>,
        ignored: &'a dyn Fn(&Path) -> bool,
    ) -> Scan<'a> {
        Scan {
            home: home.to_owned(),
            roots: vec![home.to_owned()],
            keep: Vec::new(),
            cwd: home.to_owned(),
            // Never the machine's own system folders.
            root: home.join("root"),
            now: SystemTime::now(),
            var,
            has,
            output,
            ignored,
            windows: None,
        }
    }

    #[test]
    fn build_folders_are_found_and_sources_are_not() {
        let home = Home::new("builds");
        home.file("code/rusty/Cargo.toml", 10);
        home.file("code/rusty/target/debug/big", BIG);
        home.file("code/web/package.json", 10);
        home.file("code/web/node_modules/lib/index.js", BIG);
        // A `build/` with sources: no package.json beside it.
        home.file("code/tool/build/script.sh", BIG);
        // node_modules without a package.json beside it is someone's folder.
        home.file("code/odd/node_modules/x", BIG);
        // Committed: in a repository that does not ignore it.
        home.file("code/vendored/.git/HEAD", 10);
        home.file("code/vendored/package.json", 10);
        home.file("code/vendored/node_modules/x", BIG);
        // A small one is not worth a line.
        home.file("code/tiny/package.json", 10);
        home.file("code/tiny/node_modules/x", 1000);
        let no = |_: &str| None;
        let none = |_: &str| false;
        let quiet = |_: &[&str]| None;
        let ignored = |path: &Path| !path.starts_with(home.0.join("code/vendored"));
        let found = scan(&home.0, &no, &none, &quiet, &ignored).run();
        let names: Vec<&str> = found.items.iter().map(|item| item.what.as_str()).collect();
        assert!(names.contains(&"~/code/rusty/target"), "{names:?}");
        assert!(names.contains(&"~/code/web/node_modules"), "{names:?}");
        assert_eq!(names.len(), 2, "{names:?}");
        let target = found
            .items
            .iter()
            .find(|item| item.what == "~/code/rusty/target")
            .unwrap();
        assert_eq!(
            target.action,
            Action::Trash(home.0.join("code/rusty/target"))
        );
        assert!(target.bytes >= BIG as u64);
        assert_eq!(target.idle_days, Some(0));
        assert_eq!(target.command(&home.0), "trash ~/code/rusty/target");
    }

    #[test]
    fn keep_holds_things_back_and_the_current_project_is_marked() {
        let home = Home::new("keep");
        home.file("a/Cargo.toml", 10);
        home.file("a/target/x", BIG);
        home.file("b/Cargo.toml", 10);
        home.file("b/target/x", BIG);
        let no = |_: &str| None;
        let none = |_: &str| false;
        let quiet = |_: &[&str]| None;
        let ignored = |_: &Path| true;
        let mut scan = scan(&home.0, &no, &none, &quiet, &ignored);
        scan.keep = vec![home.0.join("a")];
        scan.cwd = home.0.join("b/src");
        let found = scan.run();
        assert_eq!(found.kept, 1);
        assert_eq!(found.items.len(), 1);
        assert_eq!(found.items[0].what, "~/b/target");
        assert!(found.items[0].current);
    }

    #[test]
    fn deleted_files_still_open_are_named_with_whouses() {
        let home = Home::new("deleted");
        let held = home.file("held/app.log (deleted)", BIG);
        home.file("root/proc/5/stat", 10);
        std::fs::write(
            home.0.join("root/proc/5/stat"),
            "5 (java) S 1 5 5 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0",
        )
        .unwrap();
        std::fs::create_dir_all(home.0.join("root/proc/5/fd")).unwrap();
        std::os::unix::fs::symlink(&held, home.0.join("root/proc/5/fd/3")).unwrap();
        let no = |_: &str| None;
        let none = |_: &str| false;
        let quiet = |_: &[&str]| None;
        let ignored = |_: &Path| true;
        let found = scan(&home.0, &no, &none, &quiet, &ignored).run();
        let item = found
            .items
            .iter()
            .find(|item| item.what.starts_with("deleted files"))
            .unwrap_or_else(|| panic!("{:?}", found.items));
        assert_eq!(item.what, "deleted files still open (1)");
        assert!(item.bytes >= BIG as u64);
        assert!(item.command(&home.0).contains("whouses --deleted"));
    }

    #[test]
    fn scratch_folders_untouched_for_a_week_are_listed_whatever_their_size() {
        let home = Home::new("scratch");
        let old = home.file(".cache/hzksh/scratch/2026-12-01-1/notes.txt", 10);
        home.file(".cache/hzksh/scratch/2026-12-26-1/new.txt", 10);
        let week_ago = SystemTime::now() - std::time::Duration::from_secs(8 * DAY);
        for path in [old.clone(), old.parent().unwrap().to_path_buf()] {
            std::fs::File::open(&path)
                .unwrap()
                .set_modified(week_ago)
                .unwrap();
        }
        let no = |_: &str| None;
        let none = |_: &str| false;
        let quiet = |_: &[&str]| None;
        let ignored = |_: &Path| true;
        let found = scan(&home.0, &no, &none, &quiet, &ignored).run();
        let scratch: Vec<&Item> = found
            .items
            .iter()
            .filter(|item| item.what.contains("scratch"))
            .collect();
        assert_eq!(scratch.len(), 1, "{:?}", found.items);
        assert_eq!(
            scratch[0].what,
            "1 scratch folders in ~/.cache/hzksh/scratch"
        );
        assert_eq!(
            scratch[0].action,
            Action::Remove(vec![old.parent().unwrap().to_path_buf()])
        );
    }

    #[test]
    fn caches_use_the_tool_when_it_is_there() {
        let home = Home::new("caches");
        home.file(".npm/_cacache/content/x", BIG);
        home.file(".cache/pip/http/x", BIG);
        home.file(".cache/go-build/x", BIG);
        let no = |_: &str| None;
        let npm_only = |program: &str| program == "npm";
        let quiet = |_: &[&str]| None;
        let ignored = |_: &Path| true;
        let found = scan(&home.0, &no, &npm_only, &quiet, &ignored).run();
        let item = |name: &str| {
            found
                .items
                .iter()
                .find(|item| item.what == name)
                .cloned()
                .unwrap()
        };
        assert_eq!(
            item("npm cache").command(&home.0),
            "npm cache clean --force"
        );
        assert_eq!(item("pip cache").command(&home.0), "rm -rf ~/.cache/pip/*");
        assert_eq!(
            item("go build cache").action,
            Action::Empty(home.0.join(".cache/go-build"))
        );
        assert!(found.items.iter().all(|item| item.group == Group::Cache));
    }

    #[test]
    fn node_versions_no_project_asks_for_are_listed() {
        let home = Home::new("nvm");
        for version in ["v18.20.0", "v20.11.1", "v20.12.0", "v22.1.0"] {
            home.file(&format!(".nvm/versions/node/{version}/bin/node"), BIG);
        }
        std::fs::write(home.0.join(".nvm/alias/default").tap_parent(), "22").unwrap();
        home.file("site/package.json", 10);
        std::fs::write(home.0.join("site/.nvmrc"), "20\n").unwrap();
        let no = |_: &str| None;
        let none = |_: &str| false;
        let quiet = |_: &[&str]| None;
        let ignored = |_: &Path| true;
        let found = scan(&home.0, &no, &none, &quiet, &ignored).run();
        let mut names: Vec<&str> = found.items.iter().map(|item| item.what.as_str()).collect();
        names.sort();
        // 22 is the default, 20.12.0 the newest 20 for .nvmrc.
        assert_eq!(names, ["node v18.20.0 (nvm)", "node v20.11.1 (nvm)"]);
    }

    trait TapParent {
        fn tap_parent(self) -> Self;
    }

    impl TapParent for PathBuf {
        fn tap_parent(self) -> PathBuf {
            std::fs::create_dir_all(self.parent().unwrap()).unwrap();
            self
        }
    }

    #[test]
    fn docker_lists_what_no_container_uses() {
        let home = Home::new("docker");
        let no = |_: &str| None;
        let docker = |program: &str| program == "docker";
        let output = |words: &[&str]| {
            (words[..3] == ["docker", "system", "df"]).then(|| {
                [
                    r#"{"Active":"2","Reclaimable":"12.5GB (80%)","Size":"15GB","TotalCount":"30","Type":"Images"}"#,
                    r#"{"Active":"1","Reclaimable":"0B (0%)","Size":"2kB","TotalCount":"1","Type":"Containers"}"#,
                    r#"{"Active":"0","Reclaimable":"1.5GB (100%)","Size":"1.5GB","TotalCount":"3","Type":"Local Volumes"}"#,
                    r#"{"Active":"0","Reclaimable":"3.2GB","Size":"3.2GB","TotalCount":"80","Type":"Build Cache"}"#,
                ]
                .join("\n")
            })
        };
        let ignored = |_: &Path| true;
        let found = scan(&home.0, &no, &docker, &output, &ignored).run();
        let lines: Vec<(String, u64, String)> = found
            .items
            .iter()
            .map(|item| (item.what.clone(), item.bytes, item.command(&home.0)))
            .collect();
        assert_eq!(
            lines,
            [
                (
                    "images no container uses".to_owned(),
                    12_500_000_000,
                    "docker image prune -a -f".to_owned()
                ),
                (
                    "build cache".to_owned(),
                    3_200_000_000,
                    "docker builder prune -f".to_owned()
                ),
                (
                    "volumes no container uses".to_owned(),
                    1_500_000_000,
                    "docker volume prune -a -f".to_owned()
                ),
            ]
        );
    }

    /// What a scan of `home` finds with these programs and answers.
    fn found(home: &Path, programs: &[&str], answers: &[(&str, &str)]) -> Found {
        let no = |_: &str| None;
        let has = |program: &str| programs.contains(&program);
        let output = |words: &[&str]| {
            let line = words.join(" ");
            answers
                .iter()
                .find(|(command, _)| line.starts_with(command))
                .map(|(_, text)| (*text).to_owned())
        };
        let ignored = |_: &Path| true;
        scan(home, &no, &has, &output, &ignored).run()
    }

    fn commands(found: &Found, home: &Path) -> Vec<(String, String)> {
        found
            .items
            .iter()
            .map(|item| (item.what.clone(), item.command(home)))
            .collect()
    }

    #[test]
    fn docker_without_permission_says_so_and_estimates_what_it_can_read() {
        let home = Home::new("denied");
        home.file("root/var/lib/docker/overlay2/x", BIG);
        home.file("root/var/lib/docker/containers/a/a-json.log", BIG);
        home.file(".local/share/docker/x", BIG);
        let denied = [(
            "sh -c docker version",
            "permission denied while trying to connect to the Docker daemon socket",
        )];
        let seen = found(&home.0, &["docker"], &denied);
        assert_eq!(
            seen.hints,
            ["Docker needs sudo here: `sudo hzksh clean` or add yourself to the docker group"]
        );
        assert_eq!(seen.items.len(), 3, "{:?}", seen.items);
        assert!(seen.items.iter().all(|item| !item.freeable()));
        assert!(seen.items.iter().all(|item| item.group == Group::Docker));
        let doas = found(&home.0, &["docker", "doas"], &denied);
        assert!(doas.hints[0].starts_with("Docker needs doas here"));
        // A daemon that is only stopped is not a matter of permission.
        assert!(found(&home.0, &["docker"], &[]).hints.is_empty());
    }

    #[test]
    fn big_container_logs_are_only_advised_about() {
        let home = Home::new("logs");
        home.file("root/var/lib/docker/containers/a/a-json.log", BIG);
        home.file("root/var/lib/docker/containers/b/b-json.log", 1000);
        let seen = found(&home.0, &["docker"], &[("docker system df", "")]);
        assert_eq!(seen.items.len(), 1, "{:?}", seen.items);
        assert_eq!(seen.items[0].what, "container logs");
        assert!(
            seen.items[0]
                .command(&home.0)
                .contains(r#""max-size": "10m""#)
        );
        assert!(!seen.items[0].freeable());
    }

    #[test]
    fn podman_has_its_own_lines_and_answers_for_the_docker_shim() {
        let home = Home::new("podman");
        let answers = [
            ("docker --version", "podman version 5.0.0"),
            (
                "docker system df",
                r#"{"Reclaimable":"9GB","Type":"Images"}"#,
            ),
            (
                "podman system df",
                "Images\t2GB (90%)\nContainers\t20MB (100%)\nLocal Volumes\t1GB (100%)\n",
            ),
        ];
        let seen = found(&home.0, &["docker", "podman"], &answers);
        let lines: Vec<String> = seen
            .items
            .iter()
            .map(|item| item.command(&home.0))
            .collect();
        assert_eq!(
            lines,
            [
                "podman image prune -a -f",
                "podman volume prune -f",
                "podman container prune -f"
            ]
        );
        home.file(".local/share/containers/storage/x", BIG);
        let silent = found(&home.0, &["podman"], &[]);
        assert_eq!(silent.items.len(), 1);
        assert!(!silent.items[0].freeable());
    }

    #[test]
    fn package_caches_coredumps_and_rotated_logs_are_root_lines() {
        let home = Home::new("system");
        home.file("root/var/cache/zypp/packages/a.rpm", BIG);
        home.file("root/var/cache/xbps/a.xbps", BIG);
        home.file("root/var/lib/systemd/coredump/core.zst", BIG);
        home.file("root/var/log/nginx/access.log.2.gz", BIG);
        home.file("root/var/log/syslog.1", BIG);
        home.file("root/var/log/syslog", BIG * 4);
        home.file(".cache/thumbnails/large/x.png", BIG);
        let seen = found(&home.0, &["zypper", "xbps-remove"], &[]);
        let root = home.0.join("root").display().to_string();
        let lines = commands(&seen, &home.0);
        let command = |what: &str| {
            lines
                .iter()
                .find(|(name, _)| name == what)
                .map(|(_, command)| command.as_str())
                .unwrap_or_else(|| panic!("no {what}: {lines:?}"))
        };
        assert_eq!(command("zypper package cache"), "sudo zypper clean --all");
        assert_eq!(command("xbps package cache"), "sudo xbps-remove -O");
        assert_eq!(
            command("systemd coredumps"),
            format!("sudo find {root}/var/lib/systemd/coredump -type f -delete")
        );
        assert_eq!(
            command("rotated logs in /var/log"),
            format!(
                "sudo find {root}/var/log -xdev -type f '(' -name '*.gz' -o -name '*.1' ')' -delete"
            )
        );
        assert_eq!(command("thumbnail cache"), "rm -rf ~/.cache/thumbnails/*");
        let logs = seen
            .items
            .iter()
            .find(|item| item.what == "rotated logs in /var/log")
            .unwrap();
        assert!(logs.bytes < 3 * BIG as u64, "the live log is not counted");
    }

    #[test]
    fn alpine_follows_the_apk_cache_link_and_asks_no_journal() {
        let home = Home::new("alpine");
        home.file("root/media/usb/cache/a.apk", BIG);
        std::fs::create_dir_all(home.0.join("root/etc/apk")).unwrap();
        std::os::unix::fs::symlink(
            home.0.join("root/media/usb/cache"),
            home.0.join("root/etc/apk/cache"),
        )
        .unwrap();
        // journalctl is not there: its answer must not be asked for.
        let journal = [(
            "journalctl",
            "Archived and active journals take up 1.5G in the file system.",
        )];
        let seen = found(&home.0, &["apk", "doas"], &journal);
        assert_eq!(
            commands(&seen, &home.0),
            [(
                "apk package cache".to_owned(),
                "sudo apk cache clean".to_owned()
            )]
        );
        assert!(seen.items[0].bytes >= BIG as u64);
        assert!(seen.hints.is_empty());
    }

    #[test]
    fn flatpak_and_autoremove_are_only_said() {
        let home = Home::new("flatpak");
        let answers = [
            ("flatpak list", "1.2\u{a0}GB\n300.5\u{a0}MB\n"),
            (
                "apt-get -s autoremove",
                "Reading package lists...\nRemv linux-image-1 [1.0]\nRemv libx [2]\n",
            ),
        ];
        let seen = found(&home.0, &["flatpak", "apt-get"], &answers);
        assert_eq!(seen.items.len(), 1, "{:?}", seen.items);
        assert_eq!(seen.items[0].bytes, 1_500_500_000);
        assert!(!seen.items[0].freeable());
        assert_eq!(
            seen.hints,
            ["2 packages no longer needed: `sudo apt-get autoremove` removes them"]
        );
    }

    #[test]
    fn the_wsl_disk_shows_what_windows_could_get_back() {
        let home = Home::new("wsl");
        let disk = home.file("mnt/ext4.vhdx", BIG * 3);
        let docker = home.file("mnt/Local/Docker/wsl/disk/docker_data.vhdx", BIG * 2);
        let no = |_: &str| None;
        let none = |_: &str| false;
        let quiet = |_: &[&str]| None;
        let ignored = |_: &Path| true;
        let mut scan = scan(&home.0, &no, &none, &quiet, &ignored);
        scan.roots.clear();
        scan.windows = Some(Windows {
            distro: "Ubuntu".to_owned(),
            disks: vec![("Ubuntu".to_owned(), disk)],
            local_app_data: Some(home.0.join("mnt/Local")),
            used: BIG as u64,
            temp_bytes: Some(BIG as u64 * 2),
        });
        let found = scan.run();
        let disks: Vec<&Item> = found
            .items
            .iter()
            .filter(|item| item.group == Group::Disk)
            .collect();
        assert_eq!(disks.len(), 2, "{disks:?}");
        let own = disks
            .iter()
            .find(|item| item.what.starts_with("this distribution"))
            .unwrap();
        assert!(own.bytes >= 2 * BIG as u64 && own.bytes < 3 * BIG as u64);
        assert!(
            own.command(&home.0)
                .contains("--manage Ubuntu --set-sparse true")
        );
        assert!(!own.freeable());
        let desktop = disks
            .iter()
            .find(|item| item.what == "Docker Desktop's disk")
            .unwrap();
        assert!(desktop.command(&home.0).contains("docker_data.vhdx"));
        assert!(docker.exists());
        let temp = found
            .items
            .iter()
            .find(|item| item.what == "Windows %TEMP%")
            .unwrap();
        assert_eq!(temp.bytes, BIG as u64 * 2);
        // Disks come last, whatever their size.
        assert_eq!(found.items.last().unwrap().group, Group::Disk);
    }

    #[test]
    fn stale_projects_come_first_among_build_folders() {
        let item = |what: &str, bytes: u64, idle: u64| Item {
            group: Group::Build,
            what: what.to_owned(),
            bytes,
            idle_days: Some(idle),
            action: Action::Advice(String::new()),
            note: None,
            current: false,
        };
        let mut items = vec![
            item("fresh big", 900, 1),
            item("stale small", 100, 120),
            item("fresh small", 50, 3),
        ];
        sort(&mut items);
        let order: Vec<&str> = items.iter().map(|item| item.what.as_str()).collect();
        assert_eq!(order, ["stale small", "fresh big", "fresh small"]);
    }

    #[test]
    fn sizes_and_outputs_are_read_as_their_tools_print_them() {
        assert_eq!(docker_size("1.2GB (50%)"), Some(1_200_000_000));
        assert_eq!(docker_size("512kB"), Some(512_000));
        assert_eq!(docker_size("0B"), Some(0));
        assert_eq!(docker_size("n/a"), None);
        assert_eq!(
            journal_size("Archived and active journals take up 1.5G in the file system."),
            Some(1_610_612_736)
        );
        let snaps = "Name  Version  Rev  Tracking  Publisher  Notes\ncore  16  2244  latest/stable  canonical✓  core,disabled\ncore  16  2300  latest/stable  canonical✓  core\n";
        assert_eq!(
            disabled_snaps(snaps),
            [("core".to_owned(), "2244".to_owned())]
        );
        assert_eq!(
            windows_form(Path::new("/mnt/c/Users/me/a.vhdx")),
            r"C:\Users\me\a.vhdx"
        );
        assert_eq!(quote("~/my dir"), "'~/my dir'");
    }

    #[test]
    fn a_file_linked_twice_counts_once() {
        let home = Home::new("links");
        let file = home.file("store/a", 64 * 1024);
        std::fs::hard_link(&file, home.0.join("store/b")).unwrap();
        let (bytes, newest) = size_of(&home.0.join("store"));
        assert!(bytes < 2 * 64 * 1024 + 8192, "{bytes}");
        assert!(newest.is_some());
    }

    #[test]
    fn output_within_gives_up_on_a_slow_command() {
        assert_eq!(
            output_within(&["sh", "-c", "echo hi"], Duration::from_secs(5)).as_deref(),
            Some("hi\n")
        );
        let start = std::time::Instant::now();
        assert_eq!(
            output_within(&["sleep", "5"], Duration::from_millis(200)),
            None
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(output_within(&["false"], Duration::from_secs(5)), None);
        // A grandchild holding the pipe neither hangs it nor loses output.
        let started = std::time::Instant::now();
        assert_eq!(
            output_within(&["sh", "-c", "sleep 20 & echo hi"], Duration::from_secs(5)).as_deref(),
            Some("hi\n")
        );
        assert_eq!(
            output_within(&["sh", "-c", "sleep 20 & wait"], Duration::from_millis(200)),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

/// `[clean] remind`: a line at the first prompt after a measure in the
/// background found more than this.
pub const REMIND_BYTES: u64 = 20 * 1024 * 1024 * 1024;
/// A measure started this recently is not started again by another shell.
const MEASURE_RUNNING: u64 = 3600;

/// What the last measure in the background found: when it started and
/// ended, the bytes that can be freed, and when the line was shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Memory {
    pub started: u64,
    pub scanned: u64,
    pub bytes: u64,
    pub shown: u64,
}

impl Memory {
    pub fn read(file: &Path) -> Memory {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let field = |key: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(&format!("{key}=")))
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(0)
        };
        Memory {
            started: field("started"),
            scanned: field("scanned"),
            bytes: field("bytes"),
            shown: field("shown"),
        }
    }

    pub fn write(&self, file: &Path) {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(
            file,
            format!(
                "started={}\nscanned={}\nbytes={}\nshown={}\n",
                self.started, self.scanned, self.bytes, self.shown
            ),
        );
    }

    /// The bytes to remind of now: found by a measure whose line was not
    /// shown yet, and worth it.
    pub fn to_show(&self) -> Option<u64> {
        (self.scanned > self.shown && self.bytes >= REMIND_BYTES).then_some(self.bytes)
    }

    /// A new measure is due: the last one is older than `period` seconds
    /// and none is running.
    pub fn due(&self, now: u64, period: u64) -> bool {
        now.saturating_sub(self.scanned) >= period
            && now.saturating_sub(self.started) >= MEASURE_RUNNING
    }
}

/// `30d`, `4w`, `12h` in seconds; `None` for anything else, `off` too.
pub fn period(text: &str) -> Option<u64> {
    let text = text.trim();
    let (number, unit) = text.split_at(text.char_indices().next_back()?.0);
    let number: u64 = number.parse().ok().filter(|number| *number > 0)?;
    let scale = match unit {
        "h" => 3600,
        "d" => DAY,
        "w" => 7 * DAY,
        _ => return None,
    };
    number.checked_mul(scale)
}

/// Where the measures in the background keep what they found.
pub fn memory_file(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    Some(hzksh_api::paths::data_home(var)?.join("hzksh/clean"))
}

#[cfg(test)]
mod remind_tests {
    use super::*;

    #[test]
    fn the_reminder_shows_once_and_measures_again_after_the_period() {
        assert_eq!(period("30d"), Some(30 * DAY));
        assert_eq!(period("2w"), Some(14 * DAY));
        assert_eq!(period("12h"), Some(12 * 3600));
        for bad in ["", "off", "0d", "30", "d", "3x"] {
            assert_eq!(period(bad), None, "{bad}");
        }
        let month = 30 * DAY;
        let now = 100 * DAY;
        let fresh = Memory {
            started: now - 10,
            scanned: now - 5,
            bytes: REMIND_BYTES * 2,
            shown: 0,
        };
        assert_eq!(fresh.to_show(), Some(REMIND_BYTES * 2));
        assert!(!fresh.due(now, month));
        let shown = Memory {
            shown: now,
            ..fresh
        };
        assert_eq!(shown.to_show(), None);
        let small = Memory {
            bytes: REMIND_BYTES - 1,
            ..fresh
        };
        assert_eq!(small.to_show(), None);
        // A month later a new measure is due, unless one just started.
        assert!(shown.due(now + month, month));
        let running = Memory {
            started: now + month - 60,
            ..shown
        };
        assert!(!running.due(now + month, month));
        let file = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-clean-memory-{}", std::process::id())),
        );
        fresh.write(&file);
        assert_eq!(Memory::read(&file), fresh);
        let _ = std::fs::remove_file(&file);
        assert_eq!(
            Memory::read(Path::new("/nonexistent/clean")),
            Memory::default()
        );
    }

    #[test]
    fn a_period_that_cannot_be_read_is_no_period() {
        for bad in ["4週", "é", "999999999999999999w"] {
            assert_eq!(period(bad), None, "{bad}");
        }
    }
}
