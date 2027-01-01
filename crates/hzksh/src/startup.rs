//! Wires everything together: arguments, config, plugins, rc files, REPL.

use std::io::IsTerminal;
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hzksh_api::{HookEvent, Plugin};

use crate::config::{Config, config_dir};
use crate::exec::jobs::JobControl;
use crate::exec::run_line;
use crate::plugin_host::PluginHost;
use crate::rc::{create_user_files, source_file};
use crate::shell::{Shell, Vars};
use crate::{ShellError, builtins, repl, update};

#[derive(Debug, Default)]
struct Args {
    command: Option<String>,
    script: Option<PathBuf>,
    rcfile: Option<PathBuf>,
    norc: bool,
    /// `-i`: read the rc files even with `-c` or a script.
    force_interactive: bool,
    /// Words after the script (or after `-c cmd`): `$1`, `$2`, ...
    positional: Vec<String>,
    /// `-c cmd name`: the `$0` given.
    arg0: Option<String>,
    /// `-l`, or started with a name beginning with `-` (as `login` does):
    /// read `/etc/profile` and `~/.profile` first.
    login: bool,
    /// `--noprofile`: a login shell that skips the profile files.
    noprofile: bool,
    /// `-s`: commands come from stdin even with words after the flags.
    read_stdin: bool,
    /// `-e`, `-x`, `-o pipefail`...: options turned on as `set` would.
    set_options: Vec<String>,
    /// `--safe`: no plugins, rc files or config.toml, to fix a broken setup.
    safe: bool,
}

/// Set in the shell that an internal error reopened in safe mode, so a
/// second error falls back to `/bin/sh` instead of looping.
const RECOVERED: &str = "HZKSH_RECOVERED";

/// Whether this process runs the interactive shell, for [`recover`].
static INTERACTIVE: AtomicBool = AtomicBool::new(false);

pub const HELP: &str = "usage: hzksh [options] [script [args...]]
       hzksh <command> [args...]

options:
  -c CMD [NAME [ARGS...]]  run CMD; NAME is $0, ARGS are $1, $2...
  -i                       read the rc files even with -c or a script
  --rcfile FILE            read FILE instead of ~/.hzkshrc
  --norc                   skip the rc files
  -l, --login              login shell: read /etc/profile and ~/.profile first
  --noprofile              skip the profile files of a login shell
  --safe                   no plugins, rc files or config.toml, to fix a broken setup
  -s [ARGS...]             read commands from stdin; ARGS are $1, $2...
  -e, -u, -x, -f, -C       turn on the `set` option of that letter
  -o NAME                  turn on the `set` option NAME (pipefail...)
  --posix                  sh rules: split and glob unquoted expansions, plain echo
  --version                print the version
  -h, --help               print this help

commands:
  update [--check]         install the latest release (--rollback: the one before)
  set-default              make hzksh your login shell (adds it to /etc/shells)
  uninstall [--purge]      give back the login shell and remove hzksh (--yes: no questions)
  doctor [--script F]      check font, colors, login shell, config, plugins; --script: lines of F that differ under sh
  theme list|show NAME     list the themes or preview one
  design list|show NAME    list the prompt designs or preview one
  configure                pick the prompt's look step by step
  keys                     every key that does something: the shell's, the plugins', yours
  record [FILE]            save this session as an asciicast file to replay later
  present                  a shell in presentation mode, for sharing the screen
  config get|set|unset KEY change one setting (`config set prompt.lines 1`), checked
  config edit|path|reset   open config.toml, print where it is, back to the default
  icons                    every icon in its forms, to check the font
  history import [FILE..]  bring in another shell's history (default ~/.bash_history)
  stats [--here] [--days N] the commands run most, slowest and failing most
  suggest [--min N]        abbreviations for the long lines you repeat; Enter saves them
  sync [init|clone URL]    config, rc, themes and marks kept in a git repository
  lint FILE...             lines of a script that run differently under sh rules, with the fix
  fmt [-w|--check] FILE... reindent a script without changing what it does
  profile [--all]          time plugins, rc and prompt segments
  plugin new|add|remove    manage plugins
  rebuild                  rebuild the binary with the plugins in config.toml
  bug-report               the text of an issue to paste; nothing is sent
  clean [--dry-run]        what fills the disk, biggest first; frees what you mark, after asking
  docs [TOPIC]             open the documentation installed with hzksh at TOPIC
  tips                     every tip of the day, marking those already shown
  tour                     a five-minute lesson in a practice shell
  mcp                      server for AI tools (Model Context Protocol) on stdin and stdout
  ai setup|status|remove   register that server in Claude Code, Codex, opencode and Kiro
  ssh HOST                 this shell, with your config, on another Linux machine
  wsl profile              under WSL: a Windows Terminal profile for hzksh
";

/// `-lic` as `-l -i -c`, as editors and terminals call shells, up to the
/// first word that is not a flag cluster (a script or `-c`'s command).
fn split_flags(raw: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw.len());
    let mut words = raw.iter();
    out.extend(words.next().cloned());
    while let Some(word) = words.next() {
        let cluster = word.len() > 2
            && word.starts_with('-')
            && !word.starts_with("--")
            && word[1..]
                .chars()
                .all(|c| matches!(c, 'c' | 'i' | 'l' | 's' | 'e' | 'u' | 'x' | 'f' | 'C'));
        if !cluster {
            let takes_value = matches!(word.as_str(), "-c" | "--rcfile" | "-o" | "+o");
            out.push(word.clone());
            if !word.starts_with('-') {
                break;
            }
            if takes_value {
                out.extend(words.next().cloned());
            }
            // What follows `-c cmd` is `$0` and the arguments.
            if word == "-c" {
                break;
            }
            continue;
        }
        out.extend(word[1..].chars().map(|c| format!("-{c}")));
        if word.contains('c') {
            out.extend(words.next().cloned());
            break;
        }
    }
    out.extend(words.cloned());
    out
}

fn parse_args(raw: &[String]) -> Result<Args, ShellError> {
    let mut args = Args {
        login: raw.first().is_some_and(|name| name.starts_with('-')),
        ..Args::default()
    };
    let raw = split_flags(raw);
    let mut rest = raw.iter().skip(1);
    let missing = |flag: &str| ShellError::new("BAD_ARGS", format!("{flag} needs a value"));
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            word if args.command.is_some() => {
                // `-c cmd [name [args...]]`: `name` is `$0`.
                args.arg0 = Some(word.to_owned());
                args.positional = rest.cloned().collect();
                break;
            }
            "-c" => args.command = Some(rest.next().ok_or_else(|| missing("-c"))?.clone()),
            "--rcfile" => {
                args.rcfile = Some(rest.next().ok_or_else(|| missing("--rcfile"))?.into());
            }
            "--norc" => args.norc = true,
            "-i" => args.force_interactive = true,
            "-l" | "--login" => args.login = true,
            "-s" => args.read_stdin = true,
            "-e" | "-u" | "-x" | "-f" | "-C" => args.set_options.push(arg[1..].to_owned()),
            "-o" => args
                .set_options
                .push(rest.next().ok_or_else(|| missing("-o"))?.clone()),
            "--noprofile" => args.noprofile = true,
            "--posix" => args.set_options.push("posix".to_owned()),
            "--safe" => {
                args.safe = true;
                args.norc = true;
            }
            "--version" => {
                println!("hzksh {}", env!("CARGO_PKG_VERSION"));
                return Err(ShellError::new("EXIT", ""));
            }
            "-h" | "--help" => {
                print!("{HELP}");
                return Err(ShellError::new("EXIT", ""));
            }
            flag if flag.starts_with('-') && flag.len() > 1 && args.command.is_none() => {
                return Err(ShellError::new(
                    "BAD_ARGS",
                    format!("unknown option {flag} (see hzksh --help)"),
                ));
            }
            word if args.read_stdin => {
                // `-s a b`: commands come from stdin, the words are `$1`...
                args.positional = std::iter::once(word.to_owned())
                    .chain(rest.cloned())
                    .collect();
                break;
            }
            script => {
                args.script = Some(script.into());
                args.positional = rest.cloned().collect();
                break;
            }
        }
    }
    Ok(args)
}

fn status_code(status: i32) -> ExitCode {
    ExitCode::from(u8::try_from(status & 0xff).unwrap_or(1))
}

fn report(error: &ShellError) {
    error.print();
}

/// Loads config and plugins into `shell`.
/// Loads config.toml and the enabled plugins into `shell`. Returns how long
/// each plugin took to initialize (for `hzksh profile`).
pub(crate) fn load_plugins(
    shell: &mut Shell,
    plugins: &[Box<dyn Plugin>],
    config_file: &Path,
) -> Vec<(&'static str, Duration)> {
    let (config, config_error) = Config::load(config_file);
    if let Some(error) = config_error {
        report(&error);
    }
    load_plugins_with(shell, plugins, config)
}

/// config.toml alone, for a script: the theme, the language and the
/// secret patterns, without the plugins.
fn load_config(shell: &mut Shell, config_file: &Path) {
    let (config, config_error) = Config::load(config_file);
    if let Some(error) = config_error {
        report(&error);
    }
    crate::theme::set_current_icons(&config);
    publish_ui(shell, &config);
    crate::i18n::select(Some(&config), &|name| shell.var(name));
    crate::secrets::Secrets::apply(shell, &config);
    shell.config = config;
}

/// Loads the plugins a script put off, once. The aliases they add are left
/// out: a script sees only the ones it defines.
pub(crate) fn load_deferred_plugins(shell: &mut Shell) {
    let Some(deferred) = shell.deferred_plugins.take() else {
        return;
    };
    let config = std::mem::take(&mut shell.config);
    let aliases = std::mem::take(&mut shell.aliases);
    let abbreviations = std::mem::take(&mut shell.abbreviations);
    let _ = load_plugins_with(shell, deferred.plugins, config);
    shell.aliases = aliases;
    shell.abbreviations = abbreviations;
}

fn load_plugins_with(
    shell: &mut Shell,
    plugins: &[Box<dyn Plugin>],
    config: Config,
) -> Vec<(&'static str, Duration)> {
    crate::theme::set_current_icons(&config);
    let mut loaded = PluginHost::load(plugins, config.plugin_configs(), |name| {
        config.is_enabled(name)
    });
    // hzksh completes itself, whatever a plugin asked for.
    loaded.host.registry.completers.remove("hzksh");
    loaded.host.registry.set_owner("hzksh");
    loaded
        .host
        .registry
        .completer("hzksh", crate::cli::complete::Hzksh);
    for failure in &loaded.failures {
        report(failure);
    }
    for alias in &loaded.host.registry.aliases {
        let (name, value) = &alias.item;
        shell.aliases.insert(name.clone(), value.clone());
        shell.alias_owners.insert(name.clone(), alias.owner);
    }
    for abbr in &loaded.host.registry.abbreviations {
        let (name, value) = &abbr.item;
        shell.abbreviations.insert(name.clone(), value.clone());
        shell.abbr_owners.insert(name.clone(), abbr.owner);
    }
    shell.plugins = Arc::new(loaded.host);
    shell.plugin_names = plugins.iter().map(|plugin| plugin.name()).collect();
    publish_ui(shell, &config);
    crate::i18n::select(Some(&config), &|name| shell.var(name));
    crate::secrets::Secrets::apply(shell, &config);
    shell.config = config;
    loaded.timings
}

/// `[ui] motion` and the theme's colors for plugins, through variables
/// they can read.
pub(crate) fn publish_ui(shell: &mut Shell, config: &Config) {
    let theme = crate::theme::Theme::from_config(config);
    for role in hzksh_api::ui::Role::ALL {
        shell.vars.set(role.var(), &theme.role_sgr(role));
    }
    crate::theme::set_current_theme(theme);
    let motion = match crate::ui::motion_enabled(config) {
        true => "1",
        false => "0",
    };
    shell.vars.set(hzksh_api::ui::MOTION_VAR, motion);
}

/// Shows what in config.toml does nothing or is ignored: unknown keys
/// (typos, mostly), values hzksh cannot use and prompt segments that do not
/// exist, each with its line, so a setting is never silently dropped.
pub(crate) fn warn_config_problems(shell: &Shell, config: &Config, file: &Path) {
    let segments: Vec<&str> = shell
        .plugins
        .registry
        .segments
        .iter()
        .map(|segment| segment.item.name())
        .collect();
    let scripts = crate::autoload::script_plugin_names(file);
    let mut plugins: Vec<&str> = shell.plugin_names.clone();
    plugins.extend(scripts.iter().map(String::as_str));
    let problems = config.problems(&plugins, &segments);
    let home = shell.var("HOME").map(PathBuf::from);
    let shown = crate::config_check::tilde(file, home.as_deref());
    if let Some(text) = crate::config_check::describe(&shown, &problems) {
        report(&ShellError::new(CONFIG_UNKNOWN_KEY, text));
    }
}

pub(crate) const CONFIG_UNKNOWN_KEY: &str = "CONFIG_UNKNOWN_KEY";

/// A login shell reads `/etc/profile` and `~/.profile`: the system's
/// `PATH` and environment, in POSIX shell syntax.
fn run_profile_files(shell: &mut Shell, home: Option<&Path>) {
    let user = home.map(|home| home.join(".profile"));
    let files = std::iter::once(PathBuf::from("/etc/profile")).chain(user);
    for file in files.filter(|file| file.is_file()) {
        let _ = source_file(shell, &file).map_err(|e| report(&e));
    }
}

/// Variables every shell has: who runs it, where, and on what.
fn set_standard_vars(shell: &mut Shell) {
    let readonly = [
        ("UID", nix::unistd::getuid().to_string()),
        ("EUID", nix::unistd::geteuid().to_string()),
    ];
    for (name, value) in readonly {
        shell.vars.set(name, &value);
        shell.vars.attributes(name).readonly = true;
    }
    let os = match cfg!(target_env = "musl") {
        true => format!("{}-musl", std::env::consts::OS),
        false => format!("{}-gnu", std::env::consts::OS),
    };
    let vendor = match std::env::consts::ARCH {
        "x86_64" | "x86" => "pc",
        _ => "unknown",
    };
    let machine = format!("{}-{vendor}-{os}", std::env::consts::ARCH);
    let host = nix::unistd::gethostname()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let arch = std::env::consts::ARCH.to_owned();
    for (name, value) in [
        ("OSTYPE", os),
        ("MACHTYPE", machine),
        ("HOSTTYPE", arch),
        ("HOSTNAME", host),
    ] {
        if shell.vars.get(name).is_none() {
            shell.vars.set(name, &value);
        }
    }
    // Under WSL, where Windows is from here: `curl $WINHOST:8080`.
    if shell.vars.get("WINHOST").is_none()
        && crate::wsl::distro(&|name| shell.vars.get(name).map(str::to_owned)).is_some()
    {
        let data = hzksh_api::paths::data_home(&|name| shell.vars.get(name).map(str::to_owned));
        if let Some(host) = crate::wsl::windows_host(data.as_deref()) {
            shell.vars.export("WINHOST", Some(&host));
        }
    }
    let level = shell_level(shell.vars.get("SHLVL"));
    shell.vars.export("SHLVL", Some(&level.to_string()));
}

/// `$SHLVL` of this shell: one more than the shell that started it; 1 when
/// there is none or its value is not a number.
fn shell_level(parent: Option<&str>) -> u32 {
    parent
        .and_then(|value| value.trim().parse::<u32>().ok())
        .map_or(1, |level| level.saturating_add(1))
}

/// `[cd] restore = true`: a shell opened in the home directory goes back
/// to the directory the last one was in.
fn restore_last_dir(shell: &mut Shell, home: Option<&Path>) {
    let on = shell
        .config
        .section("cd")
        .and_then(|table| table.get("restore"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    let at_home = home.is_some_and(|home| shell.cwd == home);
    if !on || !at_home {
        return;
    }
    let Some(saved) = crate::repl::last_dir_file(shell)
        .and_then(|file| std::fs::read_to_string(file).ok())
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
    else {
        return;
    };
    let _ = shell.change_dir(&saved, true);
}

fn run_rc_files(shell: &mut Shell, args: &Args, home: Option<&Path>) {
    let etc = Path::new("/etc/hzkshrc");
    if etc.exists() {
        let _ = source_file(shell, etc).map_err(|e| report(&e));
    }
    let config_dir = crate::config::config_dir(&|name| shell.var(name));
    shell.autoload = crate::autoload::Functions::new(config_dir.as_deref());
    if let Some(dir) = &config_dir {
        for script in crate::autoload::script_plugins(shell, dir) {
            let _ = source_file(shell, &script).map_err(|e| report(&e));
        }
    }
    let rc = args
        .rcfile
        .clone()
        .or_else(|| home.map(|h| h.join(".hzkshrc")));
    if let Some(rc) = rc.filter(|path| path.exists()) {
        let _ = source_file(shell, &rc).map_err(|e| report(&e));
    }
    shell.fire(&HookEvent::Ready);
}

/// Entry point of the shell binary. `plugins` are compiled in: the built-in
/// ones plus any added with `hzksh plugin add`.
pub fn run(plugins: Vec<Box<dyn Plugin>>) -> ExitCode {
    crate::crash::install_hook();
    let raw: Vec<String> = std::env::args_os()
        .map(|arg| crate::bytes::from_os(&arg))
        .collect();
    // Lives as long as the process: a script loads them only when it
    // first needs one (see `Shell::deferred_plugins`).
    let plugins: &'static [Box<dyn Plugin>] = Box::leak(plugins.into_boxed_slice());
    if let [_, flag, rest @ ..] = raw.as_slice()
        && flag == "--windows-console"
    {
        return crate::wsl::console_filter(rest);
    }
    if let Some(code) = crate::cli::dispatch(&raw, plugins) {
        return code;
    }
    match catch_unwind(AssertUnwindSafe(|| run_shell(&raw, plugins))) {
        Ok(code) => code,
        Err(_) => recover(&raw),
    }
}

/// After an internal error (a panic, whose message is already on stderr).
/// A script or `-c` ends with status 70. An interactive shell may be the
/// login shell, and closing it would close the terminal: it reopens in safe
/// mode, and when safe mode fails too, as `/bin/sh`.
fn recover(raw: &[String]) -> ExitCode {
    if !INTERACTIVE.load(Ordering::Relaxed) {
        return ExitCode::from(70);
    }
    let _ = crossterm::terminal::disable_raw_mode();
    let error = match std::env::var_os(RECOVERED).is_some() {
        true => {
            eprintln!("hzksh: internal error in safe mode too; opening /bin/sh");
            std::process::Command::new("/bin/sh").arg("-i").exec()
        }
        false => {
            eprintln!("hzksh: internal error; reopening in safe mode");
            let login = raw.first().is_some_and(|name| name.starts_with('-'))
                || raw.iter().any(|arg| arg == "-l" || arg == "--login");
            let mut command = match builtins::current_binary() {
                Ok(binary) => std::process::Command::new(binary),
                Err(error) => return failed_to_reopen(&error.to_string()),
            };
            if login {
                command.arg("-l");
            }
            command.arg("--safe").env(RECOVERED, "1").exec()
        }
    };
    failed_to_reopen(&error.to_string())
}

fn failed_to_reopen(error: &str) -> ExitCode {
    eprintln!("hzksh: could not reopen: {error}");
    ExitCode::from(70)
}

/// What safe mode leaves out, said when it starts.
fn safe_notice(recovered: bool) -> String {
    let mut text = String::new();
    if recovered {
        text.push_str(
            "hzksh: the error above is a bug; `hzksh bug-report` writes the text of an issue\n",
        );
    }
    text.push_str(
        "hzksh: safe mode: no plugins, rc files or config.toml. \
         Fix the problem, then open hzksh again.\n",
    );
    text
}

fn run_shell(raw: &[String], plugins: &'static [Box<dyn Plugin>]) -> ExitCode {
    let mut args = match parse_args(raw) {
        Ok(args) => args,
        Err(error) if error.code == "EXIT" => return ExitCode::SUCCESS,
        Err(error) => {
            report(&error);
            return ExitCode::from(2);
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let mut shell = Shell::new(Vars::from_env(), cwd);
    crate::i18n::select(None, &|name| std::env::var(name).ok());
    hzksh_api::ui::set_translator(|text| crate::i18n::tr(text).into_owned());
    builtins::install(&mut shell);
    shell.vars.set("HZKSH_VERSION", env!("CARGO_PKG_VERSION"));
    set_standard_vars(&mut shell);
    if args.command.is_some() {
        shell.invocation_flags.push('c');
    }

    let home = shell.var("HOME").map(|home| crate::bytes::path(&home));
    let config_file = config_dir(&|name| shell.var(name)).map(|dir| dir.join("config.toml"));
    let interactive =
        args.command.is_none() && args.script.is_none() && std::io::stdin().is_terminal();
    INTERACTIVE.store(interactive, Ordering::Relaxed);
    if interactive {
        crate::terminal::allow_background_query();
    }
    let recovered = shell.vars.unset(RECOVERED).is_some();
    if args.safe && interactive {
        eprint!("{}", safe_notice(recovered));
    }

    if interactive
        && !args.norc
        && let (Some(home), Some(config_file)) = (&home, &config_file)
    {
        match create_user_files(home, config_file) {
            Ok(created) => eprint!(
                "{}",
                crate::rc::first_run_message(&created, home, crate::error::stderr_color())
            ),
            Err(error) => report(&error),
        }
    }
    let script = !interactive && !args.force_interactive;
    if interactive || args.force_interactive {
        crate::i18n::allow_windows_language();
    }
    // A folder typed as a command enters it at the prompt; a script gets
    // bash's "is a directory" (126) instead (`shopt -s autocd` turns it on).
    shell.options.autocd = interactive || args.force_interactive;
    if let Some(config_file) = config_file.as_ref().filter(|_| !args.safe) {
        // A script starts without plugins: it loads them the first time a
        // name is neither a builtin, a function nor a program.
        match script {
            true => {
                load_config(&mut shell, config_file);
                shell.deferred_plugins = Some(crate::shell::DeferredPlugins {
                    plugins,
                    config_file: config_file.clone(),
                });
            }
            false => {
                let _ = load_plugins(&mut shell, plugins, config_file);
            }
        }
        if interactive {
            warn_config_problems(&shell, &shell.config, config_file);
        }
    }
    // Git run from an interactive shell pages diffs through `hdiff`.
    if !script {
        crate::builtins::hdiff::apply_git_pager(&mut shell);
    }

    shell.import_functions();
    shell.positional = std::mem::take(&mut args.positional);
    if let Some(name) = args.arg0.take() {
        shell.arg0 = name;
    }
    if let Some(script) = &args.script {
        shell.arg0 = script.display().to_string();
    }
    shell.login = args.login;
    // Started as `sh` or `bash` (a link to hzksh): their rules.
    let started_as = raw.first().cloned().unwrap_or_default();
    let started_as = started_as
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_start_matches('-');
    shell.options.posix |= matches!(started_as, "sh" | "bash" | "dash" | "ksh");
    for name in &args.set_options {
        if !crate::builtins::set_option(&mut shell.options, name, true) {
            report(&ShellError::new(
                "BAD_ARGS",
                format!("unknown option {name} (see hzksh --help)"),
            ));
            return ExitCode::from(2);
        }
    }
    if args.login && !args.noprofile && !args.safe {
        run_profile_files(&mut shell, home.as_deref());
    }
    if args.force_interactive && !args.norc && !interactive {
        run_rc_files(&mut shell, &args, home.as_deref());
    }
    if let Some(command) = &args.command {
        crate::crash::note_line(command, &shell.secrets);
        // Several lines run one command at a time, like a script: an alias
        // defined on one line works on the next.
        // A trailing `\` takes the script path too, which drops it.
        let status = match command.contains('\n') || command.ends_with('\\') {
            true => {
                let status = crate::rc::run_script(
                    &mut shell,
                    "-c",
                    command,
                    &crate::exec::redirect::Streams::inherit(),
                );
                crate::exec::finish_top_level(&mut shell);
                status
            }
            false => run_line(&mut shell, command),
        };
        return status_code(finish(&mut shell, status));
    }
    if let Some(script) = &args.script {
        // A script written for sh or bash runs with their rules.
        shell.options.posix |= crate::rc::wants_posix(script);
        shell.script_sources = 1;
        return match source_file(&mut shell, script) {
            Ok(status) => status_code(finish(&mut shell, status)),
            Err(error) => {
                report(&error);
                ExitCode::from(127)
            }
        };
    }
    if interactive {
        shell.options.failglob = true;
        match JobControl::enable() {
            Ok(control) => shell.job_control = Some(control),
            Err(error) => report(&error),
        }
    }
    if interactive && shell.var("LS_COLORS").is_none() {
        shell
            .vars
            .export("LS_COLORS", Some(crate::theme::DEFAULT_LS_COLORS));
    }
    if !args.norc && interactive {
        run_rc_files(&mut shell, &args, home.as_deref());
    }
    if interactive {
        // After the rc files, which may change PATH.
        let rc = match args.norc {
            true => None,
            false => args
                .rcfile
                .clone()
                .or_else(|| home.as_ref().map(|h| h.join(".hzkshrc"))),
        };
        let risks = crate::safety::risks(&shell, rc.as_deref());
        if let Some(text) = crate::safety::describe(&risks) {
            report(&ShellError::new(crate::safety::UNSAFE_FILES, text));
        }
    }
    if interactive && !args.safe {
        restore_last_dir(&mut shell, home.as_deref());
        crate::session::restore(&mut shell, home.as_deref());
    }
    if interactive && !args.safe && update::enabled(&shell.config) {
        offer_update(&shell);
    }
    panic_for_tests(recovered);
    let status = repl::run(&mut shell, interactive);
    if interactive && !args.safe {
        crate::session::save(&shell);
    }
    status_code(finish(&mut shell, status))
}

/// Debug builds only: `HZKSH_TEST_PANIC=1` fails once (safe mode then
/// works), `=always` fails in safe mode too, to test [`recover`].
#[cfg(debug_assertions)]
#[allow(clippy::panic)]
fn panic_for_tests(recovered: bool) {
    match std::env::var("HZKSH_TEST_PANIC").as_deref() {
        Ok("always") => panic!("HZKSH_TEST_PANIC"),
        Ok(_) if !recovered => panic!("HZKSH_TEST_PANIC"),
        _ => {}
    }
}

#[cfg(not(debug_assertions))]
fn panic_for_tests(_recovered: bool) {}

/// Runs the `EXIT` trap. An `exit` inside it sets the final status.
fn finish(shell: &mut Shell, status: i32) -> i32 {
    // `exit` inside a trap leaves the status in `exit_requested` only.
    let status = shell.exit_requested.take().unwrap_or(status);
    shell.last_status = status;
    crate::builtins::trap::run_exit(shell, &crate::exec::redirect::Streams::inherit());
    crate::builtins::tunnel::close_on_exit(shell);
    shell.exit_requested.unwrap_or(status)
}

/// Offers what the last daily check found, then starts the next check in
/// the background. After an install the shell restarts on the new binary.
fn offer_update(shell: &Shell) {
    if crate::ai_sessions::inside_tool() {
        return;
    }
    let Some(state) = update::state_file(&|name| shell.var(name)) else {
        return;
    };
    match update::offer(&state) {
        Ok(true) => {
            let error = builtins::current_binary().map(|binary| {
                std::process::Command::new(binary)
                    .env_clear()
                    .envs(shell.vars.exported())
                    .current_dir(&shell.cwd)
                    .exec()
            });
            match error {
                Ok(error) => eprintln!("hzksh: could not restart: {error}"),
                Err(error) => eprintln!("hzksh: could not restart: {error}"),
            }
        }
        Ok(false) => update::check_in_background(state),
        Err(error) => report(&error),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn shell_level_counts_up_from_the_parent() {
        assert_eq!(super::shell_level(None), 1);
        assert_eq!(super::shell_level(Some("2")), 3);
        assert_eq!(super::shell_level(Some("x")), 1);
    }
    use super::*;

    fn parse(list: &[&str]) -> Args {
        let raw: Vec<String> = list.iter().map(|s| (*s).to_owned()).collect();
        parse_args(&raw).unwrap()
    }

    #[test]
    fn arguments() {
        let args = parse(&["hzksh", "--norc", "-c", "echo hi"]);
        assert!(args.norc);
        assert!(!args.safe);
        assert_eq!(args.command.as_deref(), Some("echo hi"));
        let args = parse(&["hzksh", "--safe"]);
        assert!(args.safe && args.norc);
        assert!(!args.force_interactive);
        assert!(parse(&["hzksh", "-i", "-c", "exit"]).force_interactive);
        let args = parse(&["hzksh", "-c", "echo $0", "-i"]);
        assert!(!args.force_interactive);
        assert_eq!(args.arg0.as_deref(), Some("-i"));
        let args = parse(&["hzksh", "-ls", "a", "b"]);
        assert!(args.login && args.read_stdin);
        assert_eq!(args.positional, ["a", "b"]);
        let args = parse(&["hzksh", "-ex", "-o", "pipefail", "run.sh"]);
        assert_eq!(args.set_options, ["e", "x", "pipefail"]);
        assert_eq!(args.script.as_deref(), Some(std::path::Path::new("run.sh")));
        let args = parse(&["hzksh", "--rcfile", "/tmp/rc", "script.sh", "-c"]);
        assert_eq!(args.rcfile, Some(PathBuf::from("/tmp/rc")));
        assert_eq!(args.script, Some(PathBuf::from("script.sh")));
        assert!(args.command.is_none());
        assert_eq!(args.positional, ["-c"]);
        let args = parse(&["hzksh", "-lic", "echo $0", "-lc", "x"]);
        assert!(args.force_interactive);
        assert_eq!(args.command.as_deref(), Some("echo $0"));
        assert_eq!(args.arg0.as_deref(), Some("-lc"));
        assert_eq!(args.positional, ["x"]);
        let raw: Vec<String> = ["hzksh", "--nope"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(parse_args(&raw).unwrap_err().code, "BAD_ARGS");
        let args = parse(&["hzksh", "run.sh", "a", "-c", "b"]);
        assert_eq!(args.script, Some(PathBuf::from("run.sh")));
        assert_eq!(args.positional, ["a", "-c", "b"]);
        let args = parse(&["hzksh", "-c", "echo $0 $1", "name", "x"]);
        assert_eq!(args.arg0.as_deref(), Some("name"));
        assert_eq!(args.positional, ["x"]);
    }
}
