//! `hzksh plugin new|add|remove|list`.

use std::path::{Path, PathBuf};

use hzksh_api::Plugin;

use super::manifest::{self, Entry, Origin, PLUGIN_EXISTS, PLUGIN_INVALID, PLUGIN_NOT_FOUND};
use super::{Env, Source};
use crate::ShellError;

const USAGE: &str = "usage:
  hzksh plugin new <name> [dir]        scaffold a plugin crate
  hzksh plugin add <path|git-url> [--name n] [--branch b|--tag t|--rev r]
  hzksh plugin remove <name>
  hzksh plugin list                    with the commit of each one from git
  hzksh plugin update [name] [--install-to path]
                                       newer commits of git plugins, then rebuild
then: hzksh rebuild";

fn bad_args(message: &str) -> ShellError {
    ShellError::new("BAD_ARGS", format!("{message}\n{USAGE}"))
}

pub fn run(args: &[String], env: &Env, compiled: &[Box<dyn Plugin>]) -> Result<(), ShellError> {
    let manifest_file = env.config_dir.join("plugins.toml");
    match args.first().map(String::as_str) {
        Some("new") => {
            let name = args.get(1).ok_or_else(|| bad_args("missing plugin name"))?;
            let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
            let dir = args.get(2).map_or_else(|| cwd.join(name), |d| cwd.join(d));
            scaffold(name, &dir, &env.source)?;
            println!("created {}", dir.display());
            println!("next: hzksh plugin add {} && hzksh rebuild", dir.display());
            Ok(())
        }
        Some("add") => {
            let target = args
                .get(1)
                .ok_or_else(|| bad_args("missing path or git url"))?;
            let named = args[2..].iter().any(|flag| flag == "--name");
            let entry = verify(entry_for(target, &args[2..])?, named)?;
            let mut entries = manifest::load(&manifest_file)?;
            if entries.iter().any(|e| e.name == entry.name) {
                return Err(ShellError::new(
                    PLUGIN_EXISTS,
                    format!("{} is already added", entry.name),
                ));
            }
            println!("added {}: run `hzksh rebuild` to compile it in", entry.name);
            entries.push(entry);
            manifest::save(&manifest_file, &entries)
        }
        Some("remove") => {
            let name = args.get(1).ok_or_else(|| bad_args("missing plugin name"))?;
            let mut entries = manifest::load(&manifest_file)?;
            let before = entries.len();
            entries.retain(|e| &e.name != name);
            if entries.len() == before {
                return Err(ShellError::new(
                    PLUGIN_NOT_FOUND,
                    format!("{name} is not in plugins.toml"),
                ));
            }
            manifest::save(&manifest_file, &entries)?;
            println!("removed {name}: run `hzksh rebuild` to drop it from the binary");
            Ok(())
        }
        Some("list") | None => {
            let names: Vec<&str> = compiled.iter().map(|p| p.name()).collect();
            println!("compiled in: {}", names.join(", "));
            let lock =
                std::fs::read_to_string(env.data_dir.join("build/Cargo.lock")).unwrap_or_default();
            for entry in manifest::load(&manifest_file)? {
                let line = match &entry.origin {
                    Origin::Path(path) => format!("crate {}: {path}", entry.name),
                    Origin::Git { url, reference } => {
                        let built = locked_commit(&lock, entry.package());
                        let pinned = reference
                            .as_ref()
                            .map(|(kind, value)| format!(" ({kind} {value})"))
                            .unwrap_or_default();
                        let at = built.as_deref().map_or_else(
                            || crate::i18n::tr("not built yet").into_owned(),
                            |commit| commit.chars().take(10).collect(),
                        );
                        let newer = built.as_deref().is_some_and(|commit| {
                            remote_commit(url, reference.as_ref())
                                .is_some_and(|remote| remote != commit)
                        });
                        let note = match newer {
                            true => format!(
                                "; {}",
                                crate::i18n::tr(&format!(
                                    "a newer commit exists: hzksh plugin update {}",
                                    entry.name
                                ))
                            ),
                            false => String::new(),
                        };
                        format!("crate {}: {url}{pinned} @ {at}{note}", entry.name)
                    }
                };
                println!("{line}");
            }
            Ok(())
        }
        Some("update") => {
            // `update [name] [--install-to path]`: the options go to rebuild.
            let name = args.get(1).filter(|arg| !arg.starts_with("--"));
            let options = &args[1 + usize::from(name.is_some())..];
            let entries = manifest::load(&manifest_file)?;
            let wanted: Vec<&Entry> = entries
                .iter()
                .filter(|entry| matches!(entry.origin, Origin::Git { .. }))
                .filter(|entry| name.is_none_or(|name| *name == entry.name))
                .collect();
            if wanted.is_empty() {
                let why = match name {
                    Some(name) => format!("{name} is not a plugin from git in plugins.toml"),
                    None => "no plugin from git in plugins.toml".to_owned(),
                };
                return Err(ShellError::new(
                    PLUGIN_NOT_FOUND,
                    crate::i18n::tr(&why).into_owned(),
                ));
            }
            let project = env.data_dir.join("build");
            if project.join("Cargo.lock").exists() {
                let cargo = super::rebuild::cargo_binary()?;
                for entry in &wanted {
                    let _ = std::process::Command::new(&cargo)
                        .args(["update", "-q", "-p", entry.package()])
                        .current_dir(&project)
                        .status();
                }
            }
            super::rebuild::run(options, env)
        }
        Some(other) => Err(bad_args(&format!("unknown subcommand {other}"))),
    }
}

fn package_name(dir: &Path) -> Result<String, ShellError> {
    let file = dir.join("Cargo.toml");
    let text = std::fs::read_to_string(&file)
        .map_err(|e| ShellError::new(PLUGIN_INVALID, format!("{}: {e}", file.display())))?;
    let table: toml::Table = text
        .parse()
        .map_err(|e| ShellError::new(PLUGIN_INVALID, format!("{}: {e}", file.display())))?;
    table
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            ShellError::new(
                PLUGIN_INVALID,
                format!("{}: no package name", file.display()),
            )
        })
}

/// The commit `Cargo.lock` of the build project holds for `name`:
/// `source = "git+URL?tag=v1#<commit>"`.
pub fn locked_commit(lock: &str, name: &str) -> Option<String> {
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line.trim() != format!("name = \"{name}\"") {
            continue;
        }
        for next in lines.by_ref() {
            if next.trim().is_empty() {
                break;
            }
            if let Some(source) = next.trim().strip_prefix("source = \"git+") {
                return source
                    .trim_end_matches('"')
                    .rsplit_once('#')
                    .map(|(_, commit)| commit.to_owned());
            }
        }
        return None;
    }
    None
}

fn git_quiet() -> std::process::Command {
    let mut git = std::process::Command::new("git");
    // Never stop to ask for a password: a private repository fails at once.
    git.env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null());
    git
}

/// The commit the remote has for the reference (or HEAD).
fn remote_commit(url: &str, reference: Option<&(String, String)>) -> Option<String> {
    let name = match reference {
        Some((kind, value)) if kind == "rev" => return Some(value.clone()),
        Some((_, value)) => value.as_str(),
        None => "HEAD",
    };
    // An annotated tag lists its own object first; `^{}` is its commit.
    let peeled = format!("{name}^{{}}");
    let output = git_quiet()
        .args(["ls-remote", url, name, &peeled])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let tag = format!("\trefs/tags/{peeled}");
    text.lines()
        .find(|line| reference.is_some_and(|(kind, _)| kind == "tag") && line.ends_with(&tag))
        .or_else(|| text.lines().next())
        .and_then(|line| line.split_whitespace().next())
        .map(str::to_owned)
}

/// The package name of a plugin crate in `dir`, or why it is not one: a
/// plugin depends on `hzksh-api`.
fn plugin_crate(dir: &Path) -> Result<String, ShellError> {
    let name = package_name(dir)?;
    let text = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    let table: toml::Table = text.parse().unwrap_or_default();
    let depends = ["dependencies", "build-dependencies"]
        .iter()
        .filter_map(|section| table.get(*section).and_then(toml::Value::as_table))
        .any(|deps| deps.contains_key("hzksh-api"));
    match depends {
        true => Ok(name),
        false => Err(ShellError::new(
            PLUGIN_INVALID,
            crate::i18n::tr(&format!(
                "{name} is not a hzksh plugin: its Cargo.toml does not depend on hzksh-api"
            ))
            .into_owned(),
        )),
    }
}

/// Checks before `add` writes anything: a directory holds a plugin crate;
/// a git URL is reachable and holds one (fetched once, shallow). The entry
/// takes the crate's package name unless `--name` gave one.
fn verify(mut entry: Entry, named: bool) -> Result<Entry, ShellError> {
    let package = match &entry.origin {
        Origin::Path(path) => plugin_crate(Path::new(path))?,
        Origin::Git { url, reference } => {
            let dir =
                std::env::temp_dir().join(format!("hzksh-plugin-check-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let mut clone = git_quiet();
            clone.args(["clone", "-q"]);
            match reference {
                Some((kind, value)) if kind != "rev" => {
                    clone.args(["--depth", "1", "--branch", value]);
                }
                Some(_) => {}
                None => {
                    clone.args(["--depth", "1"]);
                }
            }
            let output = clone
                .arg(url)
                .arg(&dir)
                .output()
                .map_err(|error| ShellError::new(PLUGIN_NOT_FOUND, format!("git: {error}")))?;
            if !output.status.success() {
                let _ = std::fs::remove_dir_all(&dir);
                let why = String::from_utf8_lossy(&output.stderr);
                let why = why
                    .lines()
                    .rfind(|line| !line.trim().is_empty())
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                return Err(ShellError::new(
                    PLUGIN_NOT_FOUND,
                    crate::i18n::tr(&format!(
                        "{url}: no repository there, or it cannot be read ({why})"
                    ))
                    .into_owned(),
                ));
            }
            if let Some((_, rev)) = reference.as_ref().filter(|(kind, _)| kind == "rev") {
                let checked = git_quiet()
                    .arg("-C")
                    .arg(&dir)
                    .args(["checkout", "-q", rev])
                    .status();
                if !checked.is_ok_and(|status| status.success()) {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(ShellError::new(
                        PLUGIN_NOT_FOUND,
                        format!("{url}: no commit {rev}"),
                    ));
                }
            }
            let found = plugin_crate(&dir);
            let _ = std::fs::remove_dir_all(&dir);
            found?
        }
    };
    if !named {
        entry.name = package;
    } else if entry.name != package {
        entry.package = Some(package);
    }
    Ok(entry)
}

/// `add` arguments → manifest entry. A local directory is read for its
/// package name; a git URL is named after its last path segment unless
/// `--name` says otherwise.
pub fn entry_for(target: &str, flags: &[String]) -> Result<Entry, ShellError> {
    let mut name = None;
    let mut reference = None;
    let mut rest = flags.iter();
    while let Some(flag) = rest.next() {
        let value = rest
            .next()
            .ok_or_else(|| bad_args(&format!("{flag} needs a value")))?;
        match flag.as_str() {
            "--name" => name = Some(value.clone()),
            "--branch" | "--tag" | "--rev" => {
                reference = Some((flag.trim_start_matches('-').to_owned(), value.clone()));
            }
            other => return Err(bad_args(&format!("unknown option {other}"))),
        }
    }
    let local = PathBuf::from(target);
    let is_git = target.contains("://") || target.starts_with("git@");
    let entry = match is_git {
        false if local.is_dir() => {
            let dir = local.canonicalize().unwrap_or(local);
            Entry {
                name: name.map_or_else(|| package_name(&dir), Ok)?,
                package: None,
                origin: Origin::Path(dir.to_string_lossy().into_owned()),
            }
        }
        false => {
            return Err(ShellError::new(
                PLUGIN_NOT_FOUND,
                format!("{target}: no such directory"),
            ));
        }
        true => {
            let derived = target
                .trim_end_matches('/')
                .rsplit(['/', ':'])
                .next()
                .unwrap_or_default()
                .trim_end_matches(".git")
                .to_owned();
            Entry {
                name: name.unwrap_or(derived),
                package: None,
                origin: Origin::Git {
                    url: target.to_owned(),
                    reference,
                },
            }
        }
    };
    if !manifest::valid_name(&entry.name) {
        return Err(ShellError::new(
            PLUGIN_INVALID,
            format!("bad crate name {:?} (use --name)", entry.name),
        ));
    }
    Ok(entry)
}

pub fn scaffold(name: &str, dir: &Path, source: &Source) -> Result<(), ShellError> {
    if !manifest::valid_name(name) {
        return Err(ShellError::new(
            PLUGIN_INVALID,
            format!("bad crate name {name:?}"),
        ));
    }
    if dir.exists() {
        return Err(ShellError::new(
            PLUGIN_EXISTS,
            format!("{} already exists", dir.display()),
        ));
    }
    let failed =
        |e: std::io::Error| ShellError::new(PLUGIN_INVALID, format!("{}: {e}", dir.display()));
    std::fs::create_dir_all(dir.join("src")).map_err(failed)?;
    let cargo = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         # Standalone: not part of an enclosing workspace.\n[workspace]\n\n\
         [dependencies]\nhzksh-api = {}\n",
        source.dependency("hzksh-api")
    );
    let command = name.replace('_', "-");
    let lib = TEMPLATE
        .replace("{name}", name)
        .replace("{command}", &command);
    std::fs::write(dir.join("Cargo.toml"), cargo).map_err(failed)?;
    std::fs::write(dir.join("src/lib.rs"), lib).map_err(failed)?;
    std::fs::write(dir.join(".gitignore"), "/target\n").map_err(failed)
}

pub const TEMPLATE: &str = r#"//! {name}: a hzksh plugin.
//!
//! `hzksh rebuild` calls `plugins()` and compiles what it returns into the
//! shell. A plugin registers aliases, commands, key bindings, prompt
//! segments, completers and hooks in `init`; see the docs of `hzksh-api`
//! (`cargo doc --open`).

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

/// Every plugin of this crate.
pub fn plugins() -> Vec<Box<dyn Plugin>> {
    vec![Box::new(Hello)]
}

pub struct Hello;

impl Plugin for Hello {
    fn name(&self) -> &'static str {
        "{name}"
    }

    /// Options come from `[plugins.{name}]` in ~/.config/hzksh/config.toml.
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let greeting = config.str("greeting", "hello").to_owned();
        registry.command("{command}", Greet { greeting });
        Ok(())
    }
}

struct Greet {
    greeting: String,
}

impl Command for Greet {
    fn run(&self, args: &[String], io: &mut Io<'_>, shell: &mut dyn Shell) -> Result<i32, PluginError> {
        let who = args.get(1).cloned().or_else(|| shell.var("USER")).unwrap_or_default();
        writeln!(io.stdout, "{} {who}", self.greeting)
            .map_err(|e| PluginError::new("IO_ERROR", e.to_string()))?;
        Ok(0)
    }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_file_gives_the_built_commit() {
        let lock = "[[package]]\nname = \"hzk-weather\"\nversion = \"0.1.0\"\nsource = \"git+https://github.com/me/hzk-weather?tag=v2#0123456789abcdef\"\n\n[[package]]\nname = \"other\"\n";
        assert_eq!(
            locked_commit(lock, "hzk-weather").as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(locked_commit(lock, "other"), None);
        assert_eq!(locked_commit(lock, "missing"), None);
    }

    #[test]
    fn add_refuses_what_is_not_a_plugin() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-not-plugin-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"plain\"\n[dependencies]\nserde = \"1\"\n",
        )
        .unwrap();
        let entry = entry_for(dir.to_str().unwrap(), &[]).unwrap();
        let error = verify(entry, false).unwrap_err();
        assert_eq!(error.code, PLUGIN_INVALID);
        assert!(error.message.contains("hzksh-api"), "{}", error.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_refuses_a_repository_that_does_not_exist() {
        let missing = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-no-repo-{}", std::process::id())),
        );
        let url = format!("file://{}", missing.display());
        let entry = entry_for(&url, &[]).unwrap();
        let error = verify(entry, false).unwrap_err();
        assert_eq!(error.code, PLUGIN_NOT_FOUND);
    }

    #[test]
    fn git_urls_name_the_entry() {
        let entry = entry_for("https://github.com/me/hzk-weather.git", &[]).unwrap();
        assert_eq!(entry.name, "hzk-weather");
        let ssh = entry_for("git@github.com:me/clock", &["--tag".into(), "v2".into()]).unwrap();
        assert_eq!(ssh.name, "clock");
        assert_eq!(
            ssh.origin,
            Origin::Git {
                url: "git@github.com:me/clock".into(),
                reference: Some(("tag".into(), "v2".into()))
            }
        );
        assert_eq!(
            entry_for("/nonexistent/x", &[]).unwrap_err().code,
            PLUGIN_NOT_FOUND
        );
    }

    #[test]
    fn scaffold_then_add_by_path() {
        let base = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-scaffold-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("my_plugin");
        scaffold("my_plugin", &dir, &Source::Path("/src/hzksh".into())).unwrap();
        let lib = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
        assert!(lib.contains("registry.command(\"my-plugin\""));
        assert!(!lib.contains("{name}"));
        let cargo = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        assert!(cargo.contains(r#"hzksh-api = { path = "/src/hzksh/crates/hzksh-api" }"#));
        assert_eq!(
            scaffold("my_plugin", &dir, &Source::Git("x".into()))
                .unwrap_err()
                .code,
            PLUGIN_EXISTS
        );

        let entry = entry_for(dir.to_str().unwrap(), &[]).unwrap();
        assert_eq!(entry.name, "my_plugin");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn another_name_keeps_the_package_in_the_dependency() {
        let base = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-renamed-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("real_name");
        scaffold("real_name", &dir, &Source::Path("/src/hzksh".into())).unwrap();
        let flags = ["--name".to_owned(), "other".to_owned()];
        let entry = verify(entry_for(dir.to_str().unwrap(), &flags).unwrap(), true).unwrap();
        assert!(entry.dependency().contains(r#"package = "real_name""#));
        let file = base.join("plugins.toml");
        manifest::save(&file, std::slice::from_ref(&entry)).unwrap();
        assert_eq!(manifest::load(&file).unwrap(), [entry]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn an_annotated_tag_is_its_commit() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-annotated-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let output = git_quiet()
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&["tag", "-a", "v1", "-m", "v1"]);
        let head = git(&["rev-parse", "HEAD"]);
        let tag = ("tag".to_owned(), "v1".to_owned());
        assert_eq!(remote_commit(dir.to_str().unwrap(), Some(&tag)), Some(head));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
