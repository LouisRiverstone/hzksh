//! Subcommands of the binary: `hzksh plugin ...`, `hzksh rebuild`,
//! `hzksh update`, `hzksh theme ...` and `hzksh profile`.

pub mod default_shell;
mod doctor;
mod manifest;
mod plugin;

pub use plugin::TEMPLATE as PLUGIN_TEMPLATE;
pub mod complete;
mod config;
mod configure;
mod design;
mod history;
mod icons;
mod profile;
mod rebuild;
mod record;
mod share;
mod stats;
mod theme;
mod uninstall;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use hzksh_api::Plugin;

use crate::ShellError;
use crate::config::{Config, config_dir};

const REPO_URL: &str = "https://github.com/LouisRiverstone/hzksh";

/// Where the hzksh crates come from when building plugins against them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A checkout of the repository.
    Path(PathBuf),
    Git(String),
}

impl Source {
    /// Cargo dependency spec for crate `name` (a directory under `crates/`).
    pub fn dependency(&self, dir: &str) -> String {
        match self {
            Source::Path(root) => format!("{{ path = {:?} }}", root.join("crates").join(dir)),
            Source::Git(url) => format!("{{ git = {url:?}, branch = \"main\" }}"),
        }
    }
}

struct Env {
    config_dir: PathBuf,
    data_dir: PathBuf,
    source: Source,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// `[build] source` in config.toml wins; then the checkout this binary was
/// built from, if it is still there; then the git repository.
fn resolve_source(config: &Config) -> Source {
    let configured = config
        .section("build")
        .and_then(|t| t.get("source"))
        .and_then(toml::Value::as_str)
        .map(PathBuf::from);
    if let Some(root) = configured {
        return Source::Path(root);
    }
    let built_from = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
    match built_from {
        Some(root) if root.join("crates/hzksh-api/Cargo.toml").exists() => {
            Source::Path(root.to_owned())
        }
        _ => Source::Git(REPO_URL.to_owned()),
    }
}

fn env() -> Result<Env, ShellError> {
    let config_dir =
        config_dir(&var).ok_or_else(|| ShellError::new("CONFIG_INVALID", "HOME is not set"))?;
    let data_dir = var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| ShellError::new("CONFIG_INVALID", "HOME is not set"))?
        .join("hzksh");
    let (config, _) = Config::load(&config_dir.join("config.toml"));
    Ok(Env {
        source: resolve_source(&config),
        config_dir,
        data_dir,
    })
}

/// Handles `hzksh plugin ...`, `hzksh rebuild` and `hzksh update`; `None`
/// for anything else, which the shell itself runs.
pub fn dispatch(args: &[String], compiled: &[Box<dyn Plugin>]) -> Option<ExitCode> {
    const COMMANDS: [&str; 16] = [
        "keys",
        "plugin",
        "rebuild",
        "update",
        "theme",
        "design",
        "configure",
        "icons",
        "profile",
        "set-default",
        "uninstall",
        "doctor",
        "history",
        "config",
        "stats",
        "record",
    ];
    let command = args.get(1)?.as_str();
    if !COMMANDS.contains(&command) {
        return None;
    }
    // Their output uses the icons of the user's config.
    if let Some(dir) = config_dir(&var) {
        crate::theme::set_current_icons(&Config::load(&dir.join("config.toml")).0);
    }
    // The keys of a session: ~/.hzkshrc and the plugins loaded, as at the
    // prompt.
    if command == "keys" {
        let me = std::env::current_exe().unwrap_or_else(|_| "hzksh".into());
        let status = std::process::Command::new(me)
            .args(["-i", "-c", "bind --all"])
            .status()
            .ok()
            .and_then(|status| status.code())
            .unwrap_or(1);
        return Some(ExitCode::from(u8::try_from(status).unwrap_or(1)));
    }
    let result = match command {
        "plugin" => env().and_then(|env| plugin::run(&args[2..], &env, compiled)),
        "rebuild" => env().and_then(|env| rebuild::run(&args[2..], &env)),
        "update" => crate::update::run(&args[2..]),
        "theme" => env().and_then(|env| theme::run(&args[2..], &env)),
        "design" => env().and_then(|env| design::run(&args[2..], &env)),
        "configure" => env().and_then(|env| configure::run(&args[2..], &env)),
        "icons" => env().and_then(|env| icons::run(&args[2..], &env)),
        "profile" => profile::run(&args[2..], compiled),
        "set-default" => default_shell::run(&args[2..]),
        "uninstall" => uninstall::run(&args[2..]),
        "doctor" => doctor::run(&args[2..], compiled),
        "history" => history::run(&args[2..]),
        "config" => config::run(&args[2..], compiled),
        "stats" => stats::run(&args[2..]),
        "record" => record::run(&args[2..]),
        _ => return None,
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    })
}
