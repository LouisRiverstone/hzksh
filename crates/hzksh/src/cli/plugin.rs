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
  hzksh plugin list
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
            let entry = entry_for(target, &args[2..])?;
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
            for entry in manifest::load(&manifest_file)? {
                let origin = match &entry.origin {
                    Origin::Path(path) => path.clone(),
                    Origin::Git { url, .. } => url.clone(),
                };
                println!("crate {}: {origin}", entry.name);
            }
            Ok(())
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
        let base = std::env::temp_dir().join(format!("hzksh-scaffold-{}", std::process::id()));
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
}
