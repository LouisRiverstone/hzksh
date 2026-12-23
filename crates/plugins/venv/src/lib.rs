//! `venv`: Python virtual environments.
//!
//! - `py` runs `python3`.
//! - `mkv [DIR]` creates a virtual environment (`.venv` by default) and
//!   turns it on; `mkv -r` also installs `requirements.txt`.
//! - `pip install` outside a virtual environment warns first, since it
//!   writes to the system's or the user's Python.
//!
//! ```toml
//! [plugins.venv]
//! warn_pip = false   # no warning
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{Command, Hook, HookEvent, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

pub struct Venv;

impl Plugin for Venv {
    fn name(&self) -> &'static str {
        "venv"
    }

    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.alias("py", "python3");
        registry.command("mkv", MakeVenv);
        if config.bool("warn_pip", true) {
            registry.hook(PipWarning);
        }
        Ok(())
    }
}

/// `'text'` for the shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

struct MakeVenv;

impl Command for MakeVenv {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let failed = |e: std::io::Error| PluginError::new("IO_ERROR", e.to_string());
        let requirements = args.iter().skip(1).any(|arg| arg == "-r");
        let dir = args
            .iter()
            .skip(1)
            .find(|arg| !arg.starts_with('-'))
            .map_or(".venv", String::as_str);
        let activate = shell.cwd().join(dir).join("bin/activate");
        if !activate.is_file() {
            let target = shell.cwd().join(dir);
            let existed = target.exists();
            writeln!(io.stderr, "mkv: creating {dir}").map_err(failed)?;
            let status = shell.run(&format!("python3 -m venv {}", quote(dir)));
            if status != 0 || !activate.is_file() {
                // A half-made environment would be picked up as a real one.
                if !existed {
                    let _ = std::fs::remove_dir_all(&target);
                }
                writeln!(
                    io.stderr,
                    "mkv: python3 -m venv failed (on Debian and Ubuntu it needs the python3-venv package)"
                )
                .map_err(failed)?;
                return Ok(if status == 0 { 1 } else { status });
            }
        }
        let status = shell.run(&format!(". {}", quote(&activate.to_string_lossy())));
        if status != 0 {
            return Ok(status);
        }
        if requirements && shell.cwd().join("requirements.txt").is_file() {
            return Ok(shell.run("python3 -m pip install -r requirements.txt"));
        }
        Ok(0)
    }
}

/// Whether `line` installs with pip into the Python it runs: `pip install
/// x`, `pip3 install`, `python3 -m pip install`, but not `--user`, a
/// `--target`/`--prefix`, or a dry run.
pub fn installs_with_pip(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let rest = match words.as_slice() {
        [first, "install", rest @ ..] if matches!(*first, "pip" | "pip3") => rest,
        [python, "-m", "pip", "install", rest @ ..] if python.starts_with("python") => rest,
        _ => return false,
    };
    !rest.iter().any(|word| {
        matches!(
            *word,
            "--user" | "--dry-run" | "-t" | "--target" | "--prefix" | "--root" | "-h" | "--help"
        ) || word.starts_with("--target=")
            || word.starts_with("--prefix=")
    })
}

struct PipWarning;

impl Hook for PipWarning {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        let HookEvent::Preexec { line } = event else {
            return Ok(());
        };
        let inside = shell.var("VIRTUAL_ENV").is_some_and(|dir| !dir.is_empty())
            || shell.var("CONDA_PREFIX").is_some_and(|dir| !dir.is_empty());
        if inside || !installs_with_pip(line) {
            return Ok(());
        }
        let here = shell.cwd().join(".venv/bin/activate").is_file();
        let hint = match here {
            true => "`. .venv/bin/activate` turns on the one here",
            false => "`mkv` makes one here",
        };
        eprintln!(
            "hzksh: pip installs outside a virtual environment, into the Python it runs; {hint}"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pip_installs_that_warn() {
        assert!(installs_with_pip("pip install requests"));
        assert!(installs_with_pip("pip3 install -r requirements.txt"));
        assert!(installs_with_pip("python3 -m pip install x"));
        assert!(!installs_with_pip("pip install --user x"));
        assert!(!installs_with_pip("pip list"));
        assert!(!installs_with_pip("pip install --target=dir x"));
        assert!(!installs_with_pip("pipx install black"));
        assert_eq!(quote("a'b"), r"'a'\''b'");
    }

    #[test]
    fn registers_py_mkv_and_the_warning() {
        let mut registry = Registry::default();
        Venv.init(&mut registry, &PluginConfig::new(Default::default()))
            .unwrap();
        assert!(registry.aliases.iter().any(|alias| alias.item.0 == "py"));
        let mut off = Registry::default();
        let table: toml::Table = "warn_pip = false".parse().unwrap();
        Venv.init(&mut off, &PluginConfig::new(table)).unwrap();
        assert!(registry.hooks.len() > off.hooks.len());
    }
}
