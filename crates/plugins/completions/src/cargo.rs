//! cargo: subcommands, `-p` with the workspace's crates, `--bin`,
//! `--example`, `--test` and `--bench` with the targets of the project,
//! read from the files (no `cargo metadata`, which is slow).

use std::path::{Path, PathBuf};

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

const SUBCOMMANDS: &[(&str, &str)] = &[
    ("add", "Add a dependency"),
    ("bench", "Run the benchmarks"),
    ("build", "Compile the package"),
    ("check", "Check for errors without building"),
    ("clean", "Remove the target directory"),
    ("clippy", "Run the lints"),
    ("doc", "Build the documentation"),
    ("fetch", "Download the dependencies"),
    ("fix", "Apply compiler suggestions"),
    ("fmt", "Format the code"),
    ("init", "Create a package in this directory"),
    ("install", "Install a binary"),
    ("metadata", "Print the package metadata as JSON"),
    ("new", "Create a package"),
    ("publish", "Upload the package to the registry"),
    ("remove", "Remove a dependency"),
    ("run", "Run a binary or example"),
    ("search", "Search the registry"),
    ("test", "Run the tests"),
    ("tree", "Show the dependency tree"),
    ("uninstall", "Remove an installed binary"),
    ("update", "Update the lockfile"),
];

/// The flags that take a target or a package, and where its names come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Package,
    Bin,
    Example,
    Test,
    Bench,
}

fn kind_of(flag: &str) -> Option<Kind> {
    match flag {
        "-p" | "--package" | "--exclude" => Some(Kind::Package),
        "--bin" => Some(Kind::Bin),
        "--example" => Some(Kind::Example),
        "--test" => Some(Kind::Test),
        "--bench" => Some(Kind::Bench),
        _ => None,
    }
}

fn read_toml(path: &Path) -> Option<toml::Table> {
    std::fs::read_to_string(path).ok()?.parse().ok()
}

/// The directory of the workspace `dir` is in: the outermost `Cargo.toml`
/// with a `[workspace]`, else the nearest `Cargo.toml`.
pub fn root(dir: &Path) -> Option<PathBuf> {
    let manifests: Vec<&Path> = dir
        .ancestors()
        .filter(|d| d.join("Cargo.toml").is_file())
        .collect();
    let workspace = manifests
        .iter()
        .rev()
        .find(|d| read_toml(&d.join("Cargo.toml")).is_some_and(|t| t.contains_key("workspace")));
    workspace.or(manifests.first()).map(|d| d.to_path_buf())
}

/// Package directories of the workspace at `root`: its `members`
/// (`crates/*` globs list a directory), and the root itself when it is a
/// package.
pub fn packages(root: &Path) -> Vec<PathBuf> {
    let Some(manifest) = read_toml(&root.join("Cargo.toml")) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    if manifest.contains_key("package") {
        dirs.push(root.to_path_buf());
    }
    let members = manifest
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array);
    for member in members
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
    {
        match member.strip_suffix("/*") {
            Some(parent) => {
                let Ok(entries) = std::fs::read_dir(root.join(parent)) else {
                    continue;
                };
                let mut found: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.join("Cargo.toml").is_file())
                    .collect();
                found.sort();
                dirs.extend(found);
            }
            None => dirs.push(root.join(member)),
        }
    }
    dirs
}

fn package_name(dir: &Path) -> Option<String> {
    let manifest = read_toml(&dir.join("Cargo.toml"))?;
    Some(manifest.get("package")?.get("name")?.as_str()?.to_owned())
}

/// `.rs` files and `name/main.rs` directories in `dir`, by name.
fn targets_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            match path.extension().is_some_and(|e| e == "rs") {
                true => path.file_stem().map(|s| s.to_string_lossy().into_owned()),
                false if path.join("main.rs").is_file() => {
                    path.file_name().map(|s| s.to_string_lossy().into_owned())
                }
                false => None,
            }
        })
        .collect()
}

/// Names of `kind` in the package at `dir`: auto-discovered files plus the
/// `[[bin]]`/`[[example]]`/... tables of its manifest.
fn targets(dir: &Path, kind: Kind) -> Vec<String> {
    let (folder, table) = match kind {
        Kind::Package => return package_name(dir).into_iter().collect(),
        Kind::Bin => ("src/bin", "bin"),
        Kind::Example => ("examples", "example"),
        Kind::Test => ("tests", "test"),
        Kind::Bench => ("benches", "bench"),
    };
    let mut names = targets_in(&dir.join(folder));
    if kind == Kind::Bin && dir.join("src/main.rs").is_file() {
        names.extend(package_name(dir));
    }
    let declared = read_toml(&dir.join("Cargo.toml"))
        .and_then(|m| m.get(table).and_then(toml::Value::as_array).cloned())
        .unwrap_or_default();
    names.extend(declared.iter().filter_map(|t| {
        t.get("name")
            .and_then(toml::Value::as_str)
            .map(String::from)
    }));
    names
}

/// Every name of `kind` in the workspace around `cwd`, sorted, once each.
pub fn names(cwd: &Path, kind: Kind) -> Vec<String> {
    let Some(root) = root(cwd) else {
        return Vec::new();
    };
    let mut all: Vec<String> = packages(&root)
        .iter()
        .flat_map(|dir| targets(dir, kind))
        .collect();
    all.sort();
    all.dedup();
    all
}

pub struct Cargo;

impl Completer for Cargo {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let previous = ctx.current.checked_sub(1).and_then(|i| ctx.words.get(i));
        if let Some(kind) = previous.and_then(|flag| kind_of(flag)) {
            return Ok(names(ctx.cwd, kind)
                .into_iter()
                .map(Candidate::new)
                .collect());
        }
        // `--bin=name`
        if let Some((flag, _)) = ctx.current_word().split_once('=')
            && let Some(kind) = kind_of(flag)
        {
            let found = names(ctx.cwd, kind);
            return Ok(found
                .into_iter()
                .map(|n| Candidate::new(format!("{flag}={n}")))
                .collect());
        }
        if ctx.current == 1 && !ctx.current_word().starts_with('-') {
            return Ok(super::described(SUBCOMMANDS));
        }
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn workspace_packages_and_targets() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-cargocomp-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        write(
            &dir.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\", \"tool\"]\n",
        );
        write(
            &dir.join("crates/core/Cargo.toml"),
            "[package]\nname = \"core\"\n",
        );
        write(&dir.join("crates/core/src/lib.rs"), "");
        write(&dir.join("crates/core/examples/demo.rs"), "");
        write(&dir.join("crates/core/examples/big/main.rs"), "");
        write(
            &dir.join("tool/Cargo.toml"),
            "[package]\nname = \"tool\"\n\n[[bin]]\nname = \"extra\"\npath = \"x.rs\"\n",
        );
        write(&dir.join("tool/src/main.rs"), "");
        write(&dir.join("tool/src/bin/helper.rs"), "");
        let inside = dir.join("crates/core/src");

        assert_eq!(root(&inside).unwrap(), dir);
        assert_eq!(names(&inside, Kind::Package), ["core", "tool"]);
        assert_eq!(names(&inside, Kind::Bin), ["extra", "helper", "tool"]);
        assert_eq!(names(&inside, Kind::Example), ["big", "demo"]);

        let words: Vec<String> = ["cargo", "run", "-p", ""].map(String::from).to_vec();
        let ctx = CompletionCtx {
            words: &words,
            current: 3,
            cwd: &inside,
        };
        let found: Vec<String> = Cargo
            .complete(&ctx)
            .unwrap()
            .into_iter()
            .map(|c| c.value)
            .collect();
        assert_eq!(found, ["core", "tool"]);

        let words: Vec<String> = ["cargo", "run", "--bin=h"].map(String::from).to_vec();
        let ctx = CompletionCtx {
            words: &words,
            current: 2,
            cwd: &inside,
        };
        let found: Vec<String> = Cargo
            .complete(&ctx)
            .unwrap()
            .into_iter()
            .map(|c| c.value)
            .collect();
        assert!(found.contains(&"--bin=helper".to_owned()), "{found:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
