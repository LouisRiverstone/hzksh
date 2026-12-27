//! The project's tasks, for `t`: `[tasks]` of `.hzksh.toml`, the scripts
//! of `package.json`, the targets of the Makefile, the recipes of the
//! justfile, the tasks of the Taskfile and the aliases of
//! `.cargo/config.toml`. Each is found from the current folder up, and runs
//! from the folder that holds its file.

use std::path::{Path, PathBuf};

use hzksh_plugin_completions::{make, node, tasks};

/// One task: its name, the command line it runs, and from where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub name: String,
    pub command: String,
    /// The folder holding the file it comes from: it runs there.
    pub dir: PathBuf,
    /// Where it comes from: `.hzksh.toml`, `package.json`, `Makefile`...
    pub source: &'static str,
    /// The comment written for it, when there is one.
    pub description: Option<String>,
}

const MAKEFILES: [&str; 3] = ["GNUmakefile", "makefile", "Makefile"];
const JUSTFILES: [&str; 3] = ["justfile", "Justfile", ".justfile"];
const TASKFILES: [&str; 4] = [
    "Taskfile.yml",
    "Taskfile.yaml",
    "taskfile.yml",
    "taskfile.yaml",
];

/// The nearest folder from `cwd` up holding one of `names`, and that file.
fn nearest(cwd: &Path, names: &[&str]) -> Option<(PathBuf, PathBuf)> {
    cwd.ancestors().find_map(|dir| {
        names
            .iter()
            .map(|name| dir.join(name))
            .find(|file| file.is_file())
            .map(|file| (dir.to_path_buf(), file))
    })
}

/// The package manager a project uses, from its lockfile.
fn package_manager(dir: &Path) -> &'static str {
    let has = |name: &str| dir.join(name).is_file();
    match () {
        _ if has("bun.lock") || has("bun.lockb") => "bun",
        _ if has("pnpm-lock.yaml") => "pnpm",
        _ if has("yarn.lock") => "yarn",
        _ => "npm",
    }
}

/// Every task from `cwd`, the first source winning when two share a name:
/// `.hzksh.toml` first, then package.json, Makefile, justfile, Taskfile
/// and cargo aliases.
pub fn all(cwd: &Path) -> Vec<Task> {
    let mut found: Vec<Task> = Vec::new();
    let mut add = |task: Task| {
        if found.iter().all(|known| known.name != task.name) {
            found.push(task);
        }
    };
    if let Some((dir, file)) = nearest(cwd, &[crate::project::FILE]) {
        let table = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok());
        let entries = table
            .as_ref()
            .and_then(|table| table.get("tasks"))
            .and_then(toml::Value::as_table);
        for (name, value) in entries.into_iter().flatten() {
            if let Some(command) = value.as_str() {
                add(Task {
                    name: name.clone(),
                    command: command.to_owned(),
                    dir: dir.clone(),
                    source: crate::project::FILE,
                    description: None,
                });
            }
        }
    }
    if let Some((dir, _)) = nearest(cwd, &["package.json"]) {
        let manager = package_manager(&dir);
        for script in node::scripts(&dir) {
            add(Task {
                command: format!("{manager} run {}", script.value),
                name: script.value,
                dir: dir.clone(),
                source: "package.json",
                description: script.description,
            });
        }
    }
    let mut from_file =
        |names: &[&str], tool: &str, read: fn(&str) -> Vec<hzksh_api::Candidate>| {
            let Some((dir, file)) = nearest(cwd, names) else {
                return;
            };
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let source = match tool {
                "make" => "Makefile",
                "just" => "justfile",
                _ => "Taskfile",
            };
            for target in read(&text) {
                add(Task {
                    command: format!("{tool} {}", target.value),
                    name: target.value,
                    dir: dir.clone(),
                    source,
                    description: target.description,
                });
            }
        };
    from_file(&MAKEFILES, "make", make::targets);
    from_file(&JUSTFILES, "just", tasks::just_recipes);
    from_file(&TASKFILES, "task", tasks::taskfile_tasks);
    if let Some((dir, aliases)) = cargo_aliases(cwd) {
        for (name, expansion) in aliases {
            add(Task {
                command: format!("cargo {name}"),
                name,
                dir: dir.clone(),
                source: ".cargo/config.toml",
                description: Some(expansion),
            });
        }
    }
    found
}

/// `[alias]` of the nearest `.cargo/config.toml`: each name and what it
/// stands for. The folder is the one holding `.cargo`.
fn cargo_aliases(cwd: &Path) -> Option<(PathBuf, Vec<(String, String)>)> {
    let (cargo_dir, file) = nearest(cwd, &[".cargo/config.toml", ".cargo/config"])?;
    let table: toml::Table = std::fs::read_to_string(file).ok()?.parse().ok()?;
    let aliases = table.get("alias")?.as_table()?;
    let pairs = aliases
        .iter()
        .filter_map(|(name, value)| {
            let expansion = match value {
                toml::Value::String(text) => text.clone(),
                toml::Value::Array(words) => words
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => return None,
            };
            Some((name.clone(), expansion))
        })
        .collect();
    Some((cargo_dir, pairs))
}

/// How the last `t NAME` run went, from the history: how long it took
/// and its exit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastRun {
    pub took: std::time::Duration,
    pub status: i64,
}

/// The last run of each task among `history` entries (newest first) typed
/// inside `root`.
pub fn last_run(history: &[hzksh_api::HistoryEntry], name: &str, root: &Path) -> Option<LastRun> {
    let typed = format!("t {name}");
    history.iter().find_map(|entry| {
        let same = entry.command == typed || entry.command.starts_with(&format!("{typed} "));
        let inside = entry
            .cwd
            .as_deref()
            .is_some_and(|cwd| Path::new(cwd).starts_with(root));
        match same && inside {
            true => Some(LastRun {
                took: std::time::Duration::from_millis(entry.duration?),
                status: entry.status?,
            }),
            false => None,
        }
    })
}

/// `12s` or `✗ exit 2 after 12s`.
pub fn last_run_text(run: LastRun) -> String {
    let took = crate::exec::jobs::elapsed(run.took);
    match run.status {
        0 => crate::i18n::tr(&format!("last time {took}")).into_owned(),
        status => {
            crate::i18n::tr(&format!("last time failed with {status} after {took}")).into_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_come_from_every_file_and_the_nearest_wins() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-tasks-{}", std::process::id())),
        );
        let sub = root.join("web");
        std::fs::create_dir_all(sub.join("src")).unwrap();
        std::fs::create_dir_all(root.join(".cargo")).unwrap();
        std::fs::write(
            root.join(".hzksh.toml"),
            "[tasks]\ndev = \"cargo run -- serve\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Makefile"),
            "## build it all\nbuild:\n\tcargo build\ndev:\n\ttrue\n",
        )
        .unwrap();
        std::fs::write(
            root.join(".cargo/config.toml"),
            "[alias]\nxt = [\"test\", \"--workspace\"]\n",
        )
        .unwrap();
        std::fs::write(
            sub.join("package.json"),
            r#"{"scripts":{"lint":"eslint ."}}"#,
        )
        .unwrap();
        std::fs::write(sub.join("pnpm-lock.yaml"), "").unwrap();
        let found = all(&sub.join("src"));
        let by = |name: &str| {
            found
                .iter()
                .find(|task| task.name == name)
                .cloned()
                .unwrap()
        };
        // `.hzksh.toml` wins over the Makefile's `dev`.
        assert_eq!(by("dev").command, "cargo run -- serve");
        assert_eq!(by("dev").dir, root);
        assert_eq!(by("lint").command, "pnpm run lint");
        assert_eq!(by("lint").dir, sub);
        assert_eq!(by("build").description.as_deref(), Some("build it all"));
        assert_eq!(by("xt").command, "cargo xt");
        assert_eq!(by("xt").description.as_deref(), Some("test --workspace"));
        assert_eq!(found.iter().filter(|task| task.name == "dev").count(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_last_run_comes_from_inside_the_project() {
        let entry = |command: &str, cwd: &str, duration, status| hzksh_api::HistoryEntry {
            command: command.to_owned(),
            cwd: Some(cwd.to_owned()),
            duration: Some(duration),
            status: Some(status),
            ..hzksh_api::HistoryEntry::default()
        };
        let history = [
            entry("t dev", "/elsewhere", 1_000, 0),
            entry("t dev --watch", "/proj/src", 12_000, 2),
            entry("t dev", "/proj", 3_000, 0),
        ];
        let run = last_run(&history, "dev", Path::new("/proj")).unwrap();
        assert_eq!(
            run,
            LastRun {
                took: std::time::Duration::from_secs(12),
                status: 2
            }
        );
        assert_eq!(last_run_text(run), "last time failed with 2 after 12s");
        assert_eq!(last_run(&history, "build", Path::new("/proj")), None);
    }
}
