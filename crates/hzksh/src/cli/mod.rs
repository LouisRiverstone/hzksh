//! Subcommands of the binary: `hzksh plugin ...`, `hzksh rebuild`,
//! `hzksh update`, `hzksh theme ...` and `hzksh profile`.

pub mod default_shell;
mod doctor;
mod manifest;
mod plugin;

pub use plugin::TEMPLATE as PLUGIN_TEMPLATE;
mod ai;
mod bug_report;
pub mod clean;
pub mod complete;
pub(crate) mod config;
mod configure;
mod design;
mod docs;
mod history;
mod icons;
mod mcp;
mod profile;
mod rebuild;
mod record;
mod share;
mod ssh;

mod script;
pub(crate) mod stats;
mod sync;
mod theme;
mod tour;
mod uninstall;
mod wsl;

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
    let data_dir = hzksh_api::paths::data_home(&var)
        .ok_or_else(|| ShellError::new("CONFIG_INVALID", "HOME is not set"))?
        .join("hzksh");
    let (config, _) = Config::load(&config_dir.join("config.toml"));
    Ok(Env {
        source: resolve_source(&config),
        config_dir,
        data_dir,
    })
}

/// What `hzksh <command> --help` prints. Part of the stable surface: the
/// snapshot in `tests/fixtures/cli-help.txt` changes only on purpose.
pub const USAGES: [(&str, &str); 30] = [
    (
        "ai",
        "usage: hzksh ai setup [claude|codex|opencode|kiro|all] [--yes]\n       \
                hzksh ai status | remove [claude|codex|opencode|kiro|all] [--yes]\n\
                registers `hzksh mcp` in the AI tools installed, with each tool's own command or\n\
                in its config file (a .hzksh.bak copy is kept) and turns on [ai] mcp; it shows\n\
                the change and asks first. remove all turns [ai] mcp off",
    ),
    (
        "mcp",
        "usage: hzksh mcp\n\
                a Model Context Protocol server on stdin and stdout, for AI tools: the last\n\
                session's context, help, explain, doctor, the config and a command proposed at\n\
                the next prompt; off until [ai] mcp = true, running commands needs\n\
                [ai] mcp_run = true",
    ),
    (
        "clean",
        "usage: hzksh clean [--dry-run] [DIR...]\n\
                what builds up on the disk, biggest first: build folders of projects under DIR\n\
                (default [clean] roots, else HOME), tool caches, Docker, package caches and\n\
                virtual disks, each with the command that frees it; in a terminal Tab marks\n\
                what to free and it asks before running anything; --dry-run only lists",
    ),
    (
        "bug-report",
        "usage: hzksh bug-report\n\
                prints the text of an issue: version, system, terminal, doctor, config with\n\
                private values masked and the latest internal error; nothing is sent",
    ),
    (
        "config",
        "usage: hzksh config get KEY | set KEY VALUE | unset KEY\n       \
                hzksh config edit | path | reset | migrate | schema [--print]\n\
                KEY is section.key: hzksh config set prompt.lines 1",
    ),
    (
        "configure",
        "usage: hzksh configure\npicks the prompt's look step by step and writes it into config.toml",
    ),
    (
        "design",
        "usage: hzksh design list | show [NAME] | export | import FILE\n\
                draws the prompt designs in your colors; export and import share one",
    ),
    (
        "doctor",
        "usage: hzksh doctor [--script FILE]\n\
                checks font, colors, login shell, config and plugins;\n\
                --script: the lines of FILE that run differently under sh",
    ),
    (
        "history",
        "usage: hzksh history import [FILE...] | export [--format plain|json] [FILE] | prune [--dry-run]\n\
                import brings in another shell's history (default ~/.bash_history);\n\
                export writes this one;\n\
                prune applies [history] max_entries and max_age now",
    ),
    (
        "icons",
        "usage: hzksh icons\nevery icon in its forms, to check the font",
    ),
    (
        "keys",
        "usage: hzksh keys\nevery key that does something: the shell's, the plugins', yours",
    ),
    (
        "plugin",
        "usage: hzksh plugin new NAME [DIR]\n       \
                hzksh plugin add PATH|GIT-URL [--name N] [--branch B|--tag T|--rev R]\n       \
                hzksh plugin remove NAME | list\nthen: hzksh rebuild",
    ),
    (
        "profile",
        "usage: hzksh profile [--all]\ntimes plugins, rc files and prompt segments in this directory",
    ),
    (
        "present",
        "usage: hzksh present\nopens a shell in presentation mode (`present off` ends it); typed in hzksh, turns it on there",
    ),
    (
        "rebuild",
        "usage: hzksh rebuild [--install-to PATH]\nrebuilds the binary with the plugins in config.toml",
    ),
    (
        "record",
        "usage: hzksh record [FILE]\nsaves this session as an asciicast file (default hzksh-DATE.cast)",
    ),
    (
        "set-default",
        "usage: hzksh set-default\nmakes hzksh your login shell (adds it to /etc/shells)",
    ),
    (
        "stats",
        "usage: hzksh stats [--here] [--days N] [--top N]\nthe commands run most, slowest and failing most",
    ),
    (
        "suggest",
        "usage: hzksh suggest [--min N] [--top N]\n\
                the long command lines the history repeats (N times or more, 5 by default), each\n\
                with an abbreviation that names nothing yet; in a terminal, Enter adds the ones\n\
                marked to ~/.hzkshrc, else they print as abbr lines and nothing is written",
    ),
    (
        "sync",
        "usage: hzksh sync [init URL | clone URL | status]\n\
                keeps config.toml, ~/.hzkshrc, themes, snippets, plugins and marks in a git\n\
                repository; history and files with secrets never go in",
    ),
    (
        "lint",
        "usage: hzksh lint FILE...\nthe lines of a script that give another result under sh rules than under hzksh's,\neach with the way to write it for both; exits 1 when there is any",
    ),
    (
        "fmt",
        "usage: hzksh fmt [-w | --check] FILE...\nreindents a script two spaces a block and puts `then`/`do` on their line;\n-w writes it back, --check lists the files it would change; it never changes what the script does",
    ),
    (
        "theme",
        "usage: hzksh theme list | show [NAME] [--background COLOR]\n       \
                hzksh theme export [NAME] | import FILE [NAME] [--force]\n\
                lists the color themes, draws one, or shares one as a file",
    ),
    (
        "ssh",
        "usage: hzksh ssh [--clean] [--rc] [SSH OPTIONS] HOST\nopens hzksh on a Linux host with your config, kept in ~/.cache/hzksh-remote there;\n--rc also takes ~/.hzkshrc; --clean removes that folder from the host",
    ),
    (
        "wsl",
        "usage: hzksh wsl profile [--font FACE] [--remove]\nunder WSL: a Windows Terminal profile that opens hzksh in this distribution",
    ),
    (
        "docs",
        "usage: hzksh docs [TOPIC...] [--text] [--path]\n\
                opens the documentation installed with hzksh at the section that matches TOPIC\n\
                (in a browser, or as text where none can open); --path prints its folder",
    ),
    (
        "tips",
        "usage: hzksh tips\nevery tip shown at the first prompt of the day, ✓ for those already shown; [ui] tips = false turns them off",
    ),
    (
        "tour",
        "usage: hzksh tour\na five-minute lesson in a practice shell: suggestions, Tab, Ctrl+R, abbreviations, z and configure",
    ),
    (
        "uninstall",
        "usage: hzksh uninstall [--purge] [--yes]\n\
                gives back the login shell and removes hzksh; --purge also removes config and history",
    ),
    (
        "update",
        "usage: hzksh update [--check | --rollback]\ninstalls the latest release, keeping the current one; --check only says whether there is one;\n--rollback puts back the version the last update replaced",
    ),
];

/// Handles `hzksh plugin ...`, `hzksh rebuild` and `hzksh update`; `None`
/// for anything else, which the shell itself runs.
pub fn dispatch(args: &[String], compiled: &[Box<dyn Plugin>]) -> Option<ExitCode> {
    const COMMANDS: [&str; 30] = [
        "ai",
        "mcp",
        "bug-report",
        "clean",
        "keys",
        "plugin",
        "rebuild",
        "update",
        "theme",
        "design",
        "configure",
        "icons",
        "profile",
        "present",
        "set-default",
        "uninstall",
        "doctor",
        "history",
        "config",
        "stats",
        "suggest",
        "record",
        "tour",
        "tips",
        "docs",
        "ssh",
        "wsl",
        "sync",
        "lint",
        "fmt",
    ];
    let command = args.get(1)?.as_str();
    if !COMMANDS.contains(&command) {
        return None;
    }
    // The commands speak the language the shell does: `[ui] language`,
    // else the locale.
    let config = config_dir(&var).map(|dir| Config::load(&dir.join("config.toml")).0);
    crate::i18n::allow_windows_language();
    crate::i18n::select(config.as_ref(), &var);
    hzksh_api::ui::set_translator(|text| crate::i18n::tr(text).into_owned());
    // `--help` and `-h` work the same for every command: usage on stdout,
    // status 0.
    if let [_, _, flag] = args
        && matches!(flag.as_str(), "--help" | "-h")
        && let Some((_, usage)) = USAGES.iter().find(|(name, _)| *name == command)
    {
        println!("{usage}");
        return Some(ExitCode::SUCCESS);
    }
    // Their output uses the icons of the user's config.
    if let Some(dir) = config_dir(&var) {
        crate::theme::set_current_icons(&Config::load(&dir.join("config.toml")).0);
    }
    // The keys of a session: ~/.hzkshrc and the plugins loaded, as at the
    // prompt.
    // Typed in hzksh, `hzksh present` is the `present` builtin; anywhere
    // else it opens a shell that starts in presentation mode.
    if command == "present" {
        let me = std::env::current_exe().unwrap_or_else(|_| "hzksh".into());
        let status = std::process::Command::new(me)
            .arg("-i")
            .env(crate::present::START_VAR, "1")
            .status()
            .ok()
            .and_then(|status| status.code())
            .unwrap_or(1);
        return Some(ExitCode::from(u8::try_from(status).unwrap_or(1)));
    }
    // The abbreviations, aliases and plugins of a session decide which
    // names are free, so it runs in one.
    if command == "suggest" {
        let me = std::env::current_exe().unwrap_or_else(|_| "hzksh".into());
        let line = std::iter::once("abbr --suggest".to_owned())
            .chain(args[2..].iter().map(|arg| crate::builtins::quote(arg)))
            .collect::<Vec<_>>()
            .join(" ");
        let status = std::process::Command::new(me)
            .args(["-i", "-c", &line])
            .status()
            .ok()
            .and_then(|status| status.code())
            .unwrap_or(1);
        return Some(ExitCode::from(u8::try_from(status).unwrap_or(1)));
    }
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
        "bug-report" => bug_report::run(&args[2..]),
        "tour" => tour::run(&args[2..]),
        "mcp" => mcp::run(&args[2..]),
        "ai" => ai::run(&args[2..]),
        "docs" => docs::run(&args[2..]),
        "clean" => clean::run(&args[2..]),
        "tips" => {
            let data = hzksh_api::paths::data_home(&var);
            print!(
                "{}",
                crate::tips::list(data.map(|data| data.join("hzksh/tips")).as_deref())
            );
            Ok(())
        }
        "ssh" => ssh::run(&args[2..]),
        "wsl" => wsl::run(&args[2..]),
        "sync" => sync::run(&args[2..]),
        "lint" => script::lint(&args[2..]),
        "fmt" => script::fmt(&args[2..]),
        _ => return None,
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        // An empty message: the command already said what it found.
        Err(error) if error.message.is_empty() => ExitCode::from(1),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    })
}
