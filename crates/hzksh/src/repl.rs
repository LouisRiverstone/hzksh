//! Interactive loop: prompt, read a line, run it, repeat.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Instant, SystemTime};

use crate::terminal::{self, Integration};
use hzksh_api::{HookEvent, Key, KeyOutcome, LineBuffer};
use reedline::{
    AutoPairs, EditCommand, History, HistoryItemId, Reedline, SearchDirection, SearchQuery, Signal,
    SqliteBackedHistory,
};

use crate::ShellError;
use crate::config::Config;
use crate::editor::commands::CommandIndex;
use crate::editor::complete::CompletionState;
use crate::editor::{self, EditorShared, HOST_PREFIX};
use crate::exec::run_line;
use crate::prompt::{LeanPrompt, PromptConfig, PromptEngine, cache_file};
use crate::shell::{HistoryReader, HistoryStore, Shell, UserBinding};
use crate::theme::Theme;

/// The history for builtins and plugins: a second connection to the
/// editor's database, opened on first use. The editor reads the database
/// on every step through the history, so changes made here show there.
struct SqliteHistory {
    file: PathBuf,
    connection: RefCell<Option<SqliteBackedHistory>>,
}

impl SqliteHistory {
    fn with<T>(&self, use_it: impl FnOnce(&mut SqliteBackedHistory) -> T) -> Option<T> {
        let mut connection = self.connection.borrow_mut();
        if connection.is_none() {
            *connection = SqliteBackedHistory::with_file(self.file.clone(), None, None).ok();
        }
        connection.as_mut().map(use_it)
    }
}

impl HistoryStore for SqliteHistory {
    fn entries(&self, limit: usize, dir: Option<&Path>) -> Vec<(i64, String)> {
        let mut query = SearchQuery::everything(SearchDirection::Backward, None);
        query.limit = i64::try_from(limit).ok();
        query.filter.cwd_exact = dir.map(|dir| dir.to_string_lossy().into_owned());
        self.with(|history| history.search(query).unwrap_or_default())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| Some((item.id?.0, item.command_line)))
            .collect()
    }

    fn detailed(&self, limit: usize) -> Vec<hzksh_api::HistoryEntry> {
        let mut query = SearchQuery::everything(SearchDirection::Backward, None);
        query.limit = i64::try_from(limit).ok();
        self.with(|history| history.search(query).unwrap_or_default())
            .unwrap_or_default()
            .into_iter()
            .map(|item| hzksh_api::HistoryEntry {
                number: item.id.map(|id| id.0),
                command: item.command_line,
                cwd: item.cwd,
                started: item.start_timestamp.map(|time| time.to_millis()),
                duration: item
                    .duration
                    .and_then(|duration| u64::try_from(duration.as_millis()).ok()),
                status: item.exit_status,
                session: item.session_id.map(i64::from),
            })
            .collect()
    }

    fn clear(&self) -> Result<(), String> {
        self.with(|history| history.clear().map_err(|error| error.to_string()))
            .unwrap_or_else(|| Err("the history file cannot be opened".to_owned()))
    }

    fn delete(&self, number: i64) -> Result<bool, String> {
        let id = HistoryItemId(number);
        self.with(|history| {
            if history.load(id).is_err() {
                return Ok(false);
            }
            history
                .delete(id)
                .map(|()| true)
                .map_err(|error| error.to_string())
        })
        .unwrap_or_else(|| Err("the history file cannot be opened".to_owned()))
    }
}

fn history_reader(file: PathBuf) -> HistoryReader {
    Box::new(SqliteHistory {
        file,
        connection: RefCell::new(None),
    })
}

fn completion_state(shell: &Shell) -> CompletionState {
    let mut vars: Vec<String> = shell.vars.iter().map(|(name, _)| name.clone()).collect();
    vars.sort_unstable();
    CompletionState {
        cwd: shell.cwd.clone(),
        home: shell.var("HOME").map(PathBuf::from),
        aliases: shell.aliases.clone(),
        builtins: shell.builtins.keys().map(|k| (*k).to_owned()).collect(),
        vars,
        values: shell
            .vars
            .iter()
            .map(|(name, var)| (name.clone(), var.value.clone()))
            .collect(),
        ls_colors: shell.var("LS_COLORS").filter(|colors| !colors.is_empty()),
        icons: crate::theme::IconMode::from_config(&shell.config),
        glyphs: crate::theme::Icons::from_config(&shell.config),
        functions: shell.functions.keys().cloned().collect(),
        specs: shell.completions.clone(),
        abbreviations: shell
            .abbreviations
            .keys()
            .map(|name| (name.clone(), shell.global_abbreviations.contains(name)))
            .collect(),
        cursor_expansions: shell
            .abbreviations
            .values()
            .filter(|expansion| crate::builtins::cursor_mark(expansion).is_some())
            .cloned()
            .collect(),
        plain: shell.var("NO_COLOR").is_some_and(|value| !value.is_empty()),
        marks: crate::marks::names(shell),
    }
}

/// Prints finished background jobs before a prompt.
pub fn notify_jobs(shell: &mut Shell) {
    crate::exec::jobs::publish(&shell.jobs);
    shell.jobs.poll();
    for line in shell.jobs.take_finished() {
        eprintln!("{line}");
    }
}

/// Runs commands read from a non-terminal stdin, one line at a time.
fn run_piped(shell: &mut Shell) -> i32 {
    let stdin = std::io::stdin();
    let mut line = String::new();
    loop {
        notify_jobs(shell);
        line.clear();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => return shell.last_status,
            Ok(_) => {}
        }
        run_line(shell, &line);
        if let Some(status) = shell.exit_requested {
            return status;
        }
    }
}

/// Runs one accepted line with its hooks and records it in history.
/// How many entries `!` events look back through.
const EXPANSION_WINDOW: usize = 10_000;

/// History expansion (`!!`, `!$`...): the expanded line, shown before it
/// runs; `None` when the event is missing (the line does not run).
fn expand_history(shell: &mut Shell, line: &str) -> Option<String> {
    if !line.contains('!') {
        return Some(line.to_owned());
    }
    let Some(reader) = &shell.history else {
        return Some(line.to_owned());
    };
    let mut entries = reader.commands(EXPANSION_WINDOW, None);
    // The editor saved the line already: it is not its own event.
    if entries.first().is_some_and(|newest| newest == line) {
        entries.remove(0);
    }
    entries.reverse();
    match editor::history_expand::expand(line, &entries) {
        Ok(None) => Some(line.to_owned()),
        Ok(Some(expanded)) => {
            println!("{expanded}");
            Some(expanded)
        }
        Err(message) => {
            ShellError::new(HISTORY_EVENT_NOT_FOUND, message).print();
            shell.last_status = 1;
            None
        }
    }
}

const HISTORY_EVENT_NOT_FOUND: &str = "HISTORY_EVENT_NOT_FOUND";

/// Under WSL, a pasted `C:\Users\me` runs as `/mnt/c/Users/me`; the line
/// that runs is shown, as after `!!`.
fn windows_paths(shell: &Shell, line: String) -> String {
    let Some(distro) = crate::wsl::distro(&|name| shell.var(name)) else {
        return line;
    };
    let Some(converted) = crate::wsl::convert_line(&line, &distro) else {
        return line;
    };
    let shown = match shell.var("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        true => converted.clone(),
        false => crate::theme::current_theme().muted.wrap(&converted),
    };
    println!("{shown}");
    converted
}

/// config.toml and how it was when last read: an edit applies at the next
/// prompt, without `reload`.
struct ConfigWatch {
    file: PathBuf,
    seen: Option<(SystemTime, u64)>,
}

impl ConfigWatch {
    fn new(shell: &Shell) -> Option<Self> {
        let file = crate::config::config_dir(&|name| shell.var(name))?.join("config.toml");
        let seen = stamp(&file);
        Some(Self { file, seen })
    }

    /// Whether the file changed since the last look.
    fn changed(&mut self) -> bool {
        let now = stamp(&self.file);
        if now == self.seen {
            return false;
        }
        self.seen = now;
        true
    }
}

/// The size too: a file finished within the clock's tick still differs.
fn stamp(file: &Path) -> Option<(SystemTime, u64)> {
    let meta = file.metadata().ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Sections whose changes need `reload`: plugins and key bindings are set
/// up once, when the shell starts.
const RESTART_SECTIONS: [&str; 3] = ["plugins", "editor", "build"];

/// `[history] share`: every tab sees the others' commands at once, instead
/// of only those from before it opened.
fn history_shared(config: &Config) -> bool {
    config
        .section("history")
        .and_then(|history| history.get("share"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
}

/// Applies an edited config.toml: prompt, colors, icons, terminal and
/// motion change now; an invalid file keeps the current config.
fn apply_config(shell: &mut Shell, file: &Path, engine: &mut PromptEngine) {
    let (config, error) = Config::load(file);
    if let Some(error) = error {
        error.print();
        if error.code == crate::config::CONFIG_INVALID {
            return;
        }
    }
    let mut pending: Vec<String> = RESTART_SECTIONS
        .iter()
        .filter(|section| config.table.get(**section) != shell.config.table.get(**section))
        .map(|section| format!("[{section}]"))
        .collect();
    if history_shared(&config) != history_shared(&shell.config) {
        pending.push("[history] share".to_owned());
    }
    forget_changed_secrets(shell, &config);
    crate::secrets::Secrets::apply(shell, &config);
    crate::theme::set_current_icons(&config);
    let transient = engine.config.transient;
    engine.config = PromptConfig::from_config(&config);
    // The editor keeps the transient prompt it was built with.
    engine.config.transient = transient;
    shell.terminal = Integration::from_config(&config, shell.var("TERM").as_deref());
    link_prompt(shell, engine);
    crate::startup::publish_ui(shell, &config);
    crate::startup::warn_config_problems(shell, &config, file);
    crate::i18n::select(Some(&config), &|name| shell.var(name));
    shell.config = config;
    if !pending.is_empty() {
        let message = format!(
            "config.toml: changes to {} apply after `reload`",
            pending.join(", ")
        );
        ShellError::new("CONFIG_NEEDS_RELOAD", message).print();
    }
}

/// A kept secret value may come from a command `[secrets]` no longer has.
fn forget_changed_secrets(shell: &mut Shell, config: &Config) {
    if config.table.get("secrets") != shell.config.table.get("secrets") {
        shell.vault.clear();
    }
}

/// Prints `text` to the terminal now, before the editor or a command draws.
fn emit(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

/// Whether the prompt draws links, and the host its `file://` links name.
fn link_prompt(shell: &Shell, engine: &mut PromptEngine) {
    engine.config.links = shell.terminal.links;
    engine.config.host = shell.var("HOSTNAME").unwrap_or_default();
}

/// The directory for the terminal and the title, before each prompt.
fn announce_prompt(shell: &Shell) {
    let integration = shell.terminal;
    if integration.marks {
        let host = shell.var("HOSTNAME").unwrap_or_default();
        emit(&terminal::before_prompt(&shell.cwd, &host, &|name| {
            shell.var(name)
        }));
    }
    if integration.title {
        emit(&terminal::title(&title_dir(shell)));
    }
}

/// How long `line` usually takes in `cwd`: its last successful runs there.
fn usual_duration(editor: &Reedline, line: &str, cwd: &str) -> Option<std::time::Duration> {
    let mut filter = reedline::SearchFilter::anything(None);
    filter.command_line = Some(reedline::CommandLineSearch::Exact(line.to_owned()));
    filter.cwd_exact = Some(cwd.to_owned());
    filter.exit_successful = Some(true);
    let query = reedline::SearchQuery {
        direction: reedline::SearchDirection::Backward,
        start_time: None,
        end_time: None,
        start_id: None,
        end_id: None,
        limit: Some(20),
        filter,
    };
    let runs = editor.history().search(query).ok()?;
    crate::estimate::usual(runs.into_iter().filter_map(|item| item.duration).collect())
}

/// Where the output of `line` starts, and the title while it runs.
fn announce_command(shell: &Shell, line: &str) {
    let integration = shell.terminal;
    if integration.title {
        let first = line.lines().next().unwrap_or_default().trim();
        let usual = shell
            .usual_duration
            .filter(|usual| *usual >= crate::estimate::SHOWN_FROM)
            .map(|usual| format!(" ~{}", hzksh_seg_duration::format_duration(usual)))
            .unwrap_or_default();
        emit(&terminal::title(&format!(
            "{first}{usual} · {}",
            title_dir(shell)
        )));
    }
    if integration.marks {
        emit(terminal::OUTPUT_START);
    }
    if integration.progress {
        emit(terminal::PROGRESS_RUNNING);
    }
}

/// For the `sudo` segment: when a `sudo` command last worked (sudo then
/// remembers the password), forgotten on `sudo -k`.
fn note_sudo(shell: &mut Shell, line: &str, status: i32) {
    let mut words = line.split_whitespace();
    if words.next() != Some("sudo") {
        return;
    }
    if words.next().is_some_and(|flag| matches!(flag, "-k" | "-K")) {
        shell.vars.unset("HZKSH_SUDO_AT");
        return;
    }
    if status != 0 {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    shell.vars.set("HZKSH_SUDO_AT", &now.to_string());
}

fn announce_end(shell: &Shell, status: i32) {
    if shell.terminal.marks {
        emit(&terminal::command_end(status));
    }
    if shell.terminal.progress {
        emit(terminal::progress_end(status));
    }
    if shell.terminal.separator {
        emit(&separator_line(shell));
    }
}

/// A full-width line in the muted color, under a command's output.
fn separator_line(shell: &Shell) -> String {
    let columns = shell
        .var("COLUMNS")
        .and_then(|columns| columns.parse::<usize>().ok())
        .filter(|columns| *columns > 0)
        .unwrap_or(80);
    let glyph = match crate::theme::current_icons().mode {
        crate::theme::IconMode::Ascii => "-",
        _ => "─",
    };
    let line = glyph.repeat(columns);
    match shell.var("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        true => format!("{line}\n"),
        false => format!("{}\n", crate::theme::current_theme().muted.wrap(&line)),
    }
}

/// The working directory for the title, with `~` for home.
fn title_dir(shell: &Shell) -> String {
    if crate::present::on() {
        let home = shell.var("HOME").map(PathBuf::from);
        return crate::present::short_dir(&shell.cwd, home.as_deref());
    }
    let cwd = shell.cwd.to_string_lossy().into_owned();
    let Some(home) = shell.var("HOME").filter(|home| !home.is_empty()) else {
        return cwd;
    };
    match cwd.strip_prefix(home.as_str()) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => cwd,
    }
}

/// Runs a typed line; with `[terminal] keep_output` its output goes through
/// the session's pty and is kept for `out` and Alt+O.
fn run_kept(shell: &mut Shell, line: &str) -> i32 {
    let terminal = shell.config.section("terminal");
    let on = terminal
        .and_then(|section| section.get("keep_output"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    let skip: Vec<String> = terminal
        .and_then(|section| section.get("keep_output_skip"))
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .map(str::to_owned)
        .collect();
    let Some(terminal_fd) = shell
        .job_control
        .as_ref()
        .map(|control| control.terminal_fd())
    else {
        return run_line(shell, line);
    };
    if !on || !crate::capture::wanted(line, &skip) {
        if let Some(capture) = shell.capture.as_mut() {
            capture.skipped();
        }
        return run_line(shell, line);
    }
    if shell.capture.is_none() {
        shell.capture = crate::capture::Capture::open(terminal_fd);
    }
    let Some(slave) = shell
        .capture
        .as_ref()
        .and_then(crate::capture::Capture::begin)
    else {
        return run_line(shell, line);
    };
    let Ok(second) = slave.try_clone() else {
        return run_line(shell, line);
    };
    let streams = crate::exec::redirect::Streams(
        [
            crate::exec::redirect::Io::Inherit,
            crate::exec::redirect::Io::Fd(slave),
            crate::exec::redirect::Io::Fd(second),
        ],
        crate::exec::redirect::ExtraFds::new(),
    );
    let status = crate::exec::run_line_with(shell, line, &streams);
    drop(streams);
    if let Some(capture) = shell.capture.as_mut() {
        capture.end();
    }
    status
}

/// `$COLUMNS` and `$LINES` from the terminal's current size.
fn update_size(shell: &mut Shell) {
    if let Ok((columns, lines)) = crossterm::terminal::size() {
        shell.vars.set("COLUMNS", &columns.to_string());
        shell.vars.set("LINES", &lines.to_string());
    }
}

/// `= 2^10 / 3`: prints the value and copies it.
fn calculate(shell: &mut Shell, expression: &str) {
    let value = match crate::calc::evaluate(shell, expression) {
        Ok(value) => value,
        Err(error) => {
            error.print();
            shell.last_status = 1;
            return;
        }
    };
    let theme = crate::theme::current_theme();
    let plain = shell.var("NO_COLOR").is_some_and(|value| !value.is_empty());
    let paint = |color: crate::theme::Paint, text: &str| match plain {
        true => text.to_owned(),
        false => color.wrap(text),
    };
    let copied = match crate::calc::copy(shell, &value) {
        true => format!(" {}", paint(theme.muted, "(copied)")),
        false => String::new(),
    };
    println!("{} {value}{copied}", paint(theme.accent, "="));
    shell.last_status = 0;
}

fn execute(shell: &mut Shell, editor: &mut Reedline, typed: &str) {
    // The window may have been resized while the line was typed.
    update_size(shell);
    if typed.trim().is_empty() {
        shell.fire(&HookEvent::EmptyLine);
        return;
    }
    if let Some(expression) = crate::calc::expression(typed) {
        calculate(shell, expression);
        return;
    }
    let Some(line) = expand_history(shell, typed) else {
        return;
    };
    let line = windows_paths(shell, line);
    let line = line.as_str();
    // Risky lines ask first; `[safety] trash` turns `rm` into `trash`.
    let Some(guarded) = crate::guard::guard(shell, line) else {
        shell.last_status = 1;
        return;
    };
    let guarded = guarded.into_owned();
    let line = guarded.as_str();
    crate::crash::note_line(line, &shell.secrets);
    // The `exit` warning about jobs counts only right before another exit.
    if !line.trim_start().starts_with("exit") {
        shell.exit_warned = false;
    }
    shell.fire(&HookEvent::Preexec { line });
    let cwd = shell.cwd.to_string_lossy().into_owned();
    shell.usual_duration = usual_duration(editor, line, &cwd);
    announce_command(shell, line);
    let started = Instant::now();
    let started_at = std::time::SystemTime::now();
    let before = shell.cwd.clone();
    let stack_before = shell.dir_stack.len();
    let status = run_kept(shell, line);
    let duration = started.elapsed();
    if shell.cwd != before || shell.dir_stack.len() != stack_before {
        crate::session::save(shell);
    }
    if shell.cwd != before {
        after_cd(shell);
    }
    announce_end(shell, status);
    crate::hints::after(shell, line, status);
    note_sudo(shell, line, status);
    // A line the history keeps out keeps out of the counts too.
    if status == 0 && !shell.secrets.found_in(line) && !line.starts_with(' ') {
        crate::editor::learned::record(line);
    }
    shell.last_duration = Some(duration);
    let recorded = shell.history_rewrite.take();
    let ran_fix = line.split_whitespace().next() == Some("fix");
    match (status, ran_fix) {
        (_, true) => {}
        (0, false) => shell.last_failed = None,
        (_, false) => shell.last_failed = Some((line.to_owned(), status)),
    }
    let line = recorded.as_deref().unwrap_or(line);
    shell.fire(&HookEvent::Postexec {
        line,
        status,
        duration,
    });
    // A line with a secret leaves the history (it was saved when typed).
    if shell.secrets.found_in(line) {
        let id = std::cell::Cell::new(None);
        let _ = editor.update_last_command_context(&|item| {
            id.set(item.id);
            item
        });
        if let Some(id) = id.get() {
            let _ = editor.history_mut().delete(id);
        }
        return;
    }
    // The history keeps what ran: `!!` is stored expanded.
    let _ = editor.update_last_command_context(&|mut item| {
        line.clone_into(&mut item.command_line);
        item.exit_status = Some(i64::from(status));
        item.duration = Some(duration);
        item.cwd = Some(cwd.clone());
        item.start_timestamp = Some(reedline::HistoryTimestamp::from(started_at));
        item
    });
}

/// `[cd]` options read after a command changed the directory.
fn cd_option<T>(shell: &Shell, key: &str, read: impl Fn(&toml::Value) -> Option<T>) -> Option<T> {
    shell
        .config
        .section("cd")
        .and_then(|table| table.get(key))
        .and_then(read)
}

/// After a command changed directory at the prompt: `[cd] restore` keeps
/// it for the next shell, `[cd] list` shows what is there.
fn after_cd(shell: &mut Shell) {
    if cd_option(shell, "restore", toml::Value::as_bool).unwrap_or(false)
        && let Some(file) = last_dir_file(shell)
    {
        let _ = hzksh_api::paths::open_private(&file, false).and_then(|mut file| {
            std::io::Write::write_all(&mut file, shell.cwd.to_string_lossy().as_bytes())
        });
    }
    if !cd_option(shell, "list", toml::Value::as_bool).unwrap_or(false) {
        return;
    }
    let lines = cd_option(shell, "list_lines", toml::Value::as_integer)
        .filter(|lines| *lines > 0)
        .unwrap_or(10);
    // In a pipe `ls` only colors and fills columns when told to.
    let flags = match cfg!(target_os = "macos") {
        true => "CLICOLOR_FORCE=1 command ls -C -G",
        false => "command ls -C --color=always",
    };
    run_line(
        shell,
        &format!("COLUMNS=$COLUMNS {flags} | head -n {lines}"),
    );
}

/// Where `[cd] restore` keeps the last directory, next to the history.
pub fn last_dir_file(shell: &Shell) -> Option<std::path::PathBuf> {
    let home = shell.var("HOME");
    let history = crate::editor::history_path(home.as_deref())?;
    Some(history.with_file_name("last-dir"))
}

/// The cursor a plugin asked for, moved back to the start of its character.
fn char_start(text: &str, cursor: usize) -> usize {
    let end = cursor.min(text.len());
    (0..=end)
        .rev()
        .find(|at| text.is_char_boundary(*at))
        .unwrap_or(0)
}

fn set_buffer(editor: &mut Reedline, buffer: &LineBuffer) {
    editor.run_edit_commands(&[
        EditCommand::Clear,
        EditCommand::InsertString(buffer.text.clone()),
        EditCommand::MoveToPosition {
            position: char_start(&buffer.text, buffer.cursor),
            select: false,
        },
    ]);
}

/// A new file in `dir` holding `text`, readable by its owner only; never an
/// existing one, so a link left there is not written through.
fn edit_file(dir: &Path, text: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let path = dir.join(format!("hzksh-edit-{}-{stamp}.sh", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(text.as_bytes())?;
    Ok(path)
}

/// `bind key --edit cmd`: opens the current buffer in `cmd` and loads the
/// edited text back.
fn edit_buffer(shell: &mut Shell, editor: &mut Reedline, command: &str) {
    let Ok(path) = edit_file(&std::env::temp_dir(), editor.current_buffer_contents()) else {
        return;
    };
    let quoted = editor::complete::escape(&crate::bytes::from_os(path.as_os_str()));
    run_line(shell, &format!("{command} {quoted}"));
    let read = std::fs::read(&path);
    let _ = std::fs::remove_file(&path);
    let text = match read {
        Ok(bytes) => crate::bytes::decode_vec(bytes),
        Err(error) => {
            let message = format!("could not read the edited line: {error}");
            ShellError::new("EDIT_FAILED", message).print();
            return;
        }
    };
    let text = text.trim_end_matches('\n').to_owned();
    let cursor = text.len();
    set_buffer(editor, &LineBuffer { text, cursor });
}

/// Outcome of a key bound to a host command.
enum HostOutcome {
    Continue,
    /// Run the (already updated) buffer as if Enter was pressed.
    Accept,
}

fn run_plugin_binding(shell: &mut Shell, editor: &mut Reedline, index: usize) -> HostOutcome {
    let host = Arc::clone(&shell.plugins);
    let Some(binding) = host.registry.bindings.get(index) else {
        return HostOutcome::Continue;
    };
    let mut buffer = LineBuffer {
        text: editor.current_buffer_contents().to_owned(),
        cursor: editor.current_insertion_point(),
    };
    let action = Arc::clone(&binding.item.1);
    match host.guard(binding.owner, || action.act(&mut buffer, shell)) {
        Ok(outcome) => {
            set_buffer(editor, &buffer);
            match outcome {
                KeyOutcome::Accept => HostOutcome::Accept,
                KeyOutcome::Redraw => HostOutcome::Continue,
            }
        }
        Err(error) => {
            error.print();
            HostOutcome::Continue
        }
    }
}

fn run_host_command(
    shell: &mut Shell,
    editor: &mut Reedline,
    command: &str,
    snippet: &editor::snippet::Slot,
) -> HostOutcome {
    let Some((kind, index)) = command
        .strip_prefix(HOST_PREFIX)
        .and_then(|rest| rest.split_once(':'))
    else {
        return HostOutcome::Continue;
    };
    let Ok(index) = index.parse::<usize>() else {
        return HostOutcome::Continue;
    };
    if kind == "plugin" {
        return run_plugin_binding(shell, editor, index);
    }
    if kind == "edit" {
        edit_buffer(shell, editor, LINE_EDITOR);
        return HostOutcome::Continue;
    }
    if kind == "lastarg" {
        insert_last_argument(shell, editor);
        return HostOutcome::Continue;
    }
    if kind == "palette" {
        let Some(action) = pick_from_palette(shell) else {
            return HostOutcome::Continue;
        };
        return match action {
            crate::palette::Action::Line(text) => {
                let mut edits = Vec::new();
                if !editor.current_buffer_contents().is_empty() {
                    edits.push(EditCommand::Clear);
                }
                edits.push(EditCommand::InsertString(text));
                editor.run_edit_commands(&edits);
                HostOutcome::Continue
            }
            crate::palette::Action::Key { key, host } => {
                println!();
                println!("{}", crate::i18n::tr(&format!("tip: {key} does this")));
                match host {
                    Some(kind) => {
                        run_host_command(shell, editor, &format!("{HOST_PREFIX}{kind}:0"), snippet)
                    }
                    None => HostOutcome::Continue,
                }
            }
        };
    }
    if kind == "whatis" {
        let line = editor.current_buffer_contents().to_owned();
        let cursor = editor.current_insertion_point();
        if let Some(name) = command_at(&line, cursor) {
            println!();
            let summary = crate::builtins::summary(&name)
                .or_else(|| hzksh_plugin_completions::help::summary(&name, &shell.cwd))
                .unwrap_or_else(|| crate::i18n::tr("no summary: it has no man page").into_owned());
            println!("{name}: {summary}");
        }
        return HostOutcome::Continue;
    }
    if kind == "snippet" {
        insert_snippet(shell, editor, snippet);
        return HostOutcome::Continue;
    }
    if kind == "recent" {
        insert_recent_file(shell, editor);
        return HostOutcome::Continue;
    }
    if kind == "pathback" {
        let line = editor.current_buffer_contents().to_owned();
        let cursor = editor.current_insertion_point();
        let start = editor::keys::path_piece_start(&line, cursor);
        if start < cursor {
            editor.run_edit_commands(&[
                EditCommand::MoveToPosition {
                    position: start,
                    select: true,
                },
                EditCommand::CutSelection {
                    granularity: reedline::Granularity::CharWise,
                },
            ]);
        }
        return HostOutcome::Continue;
    }
    if kind == "indent" {
        let line = editor.current_buffer_contents().to_owned();
        let cursor = editor.current_insertion_point();
        let indent = editor::keys::indent_after(&line[..cursor]);
        editor.run_edit_commands(&[EditCommand::InsertString(format!("\n{indent}"))]);
        return HostOutcome::Continue;
    }
    if kind == "lastoutput" {
        let text = shell.capture.as_ref().and_then(|capture| capture.text(1));
        let note = match text {
            Some(text) if crate::calc::copy(shell, &text) => crate::i18n::tr(&format!(
                "copied the last output ({} lines)",
                text.lines().count()
            ))
            .into_owned(),
            Some(_) => {
                crate::i18n::tr("the clipboard is not reachable (clipcopy failed)").into_owned()
            }
            None => crate::i18n::tr("nothing kept: turn on [terminal] keep_output").into_owned(),
        };
        println!();
        eprintln!("{note}");
        return HostOutcome::Continue;
    }
    if kind == "ctrlz" {
        let stopped = shell.jobs.jobs.iter().any(|job| job.is_stopped());
        if editor.current_buffer_contents().is_empty() && stopped {
            println!();
            run_line(shell, "fg");
            return HostOutcome::Continue;
        }
        editor.run_edit_commands(&[EditCommand::Undo]);
        return HostOutcome::Continue;
    }
    if kind == "help" {
        let line = editor.current_buffer_contents().to_owned();
        let cursor = editor.current_insertion_point();
        if let Some(name) = command_at(&line, cursor) {
            println!();
            let command = help_command(shell, &name);
            run_line(shell, &command);
        }
        return HostOutcome::Continue;
    }
    let Some(binding) = shell.user_bindings.get(index).cloned() else {
        return HostOutcome::Continue;
    };
    match binding.edit {
        true => edit_buffer(shell, editor, &binding.command),
        false => {
            run_line(shell, &binding.command);
        }
    }
    HostOutcome::Continue
}

/// What the last Alt+. typed, so pressing it again swaps in the argument of
/// the command before.
struct LastArgument {
    /// How many commands back the inserted argument came from (0 = last).
    depth: usize,
    start: usize,
    text: String,
}

thread_local! {
    static LAST_ARGUMENT: RefCell<Option<LastArgument>> = const { RefCell::new(None) };
}

/// Alt+S: picks a snippet and puts it at the cursor with its first blank
/// selected; Tab walks the rest (see [`crate::snippets`]).
/// Alt+P: the palette's list, and what the entry picked does.
fn pick_from_palette(shell: &Shell) -> Option<crate::palette::Action> {
    let entries = crate::palette::entries(shell, &HOST_KEYS);
    let filter = |key: char, label: &str| hzksh_api::PickFilter {
        key,
        label: crate::i18n::tr(label).into_owned(),
    };
    let pick = hzksh_api::Pick {
        title: crate::i18n::tr("palette").into_owned(),
        items: entries
            .iter()
            .map(|entry| hzksh_api::PickItem {
                value: entry.value.clone(),
                detail: entry.detail.clone(),
                tags: entry.tags,
            })
            .collect(),
        filters: vec![
            filter('k', "keys"),
            filter('o', "commands"),
            filter('s', "settings"),
        ],
        ..hzksh_api::Pick::default()
    };
    let value = crate::picker::run(pick, &shell.cwd)?.into_iter().next()?;
    entries
        .into_iter()
        .find(|entry| entry.value == value)
        .map(|entry| entry.action)
}

fn insert_snippet(shell: &Shell, editor: &mut Reedline, slot: &editor::snippet::Slot) {
    let found = match crate::builtins::snip::all(shell) {
        Ok(found) => found,
        Err(error) => {
            println!();
            error.print();
            return;
        }
    };
    if found.is_empty() {
        println!();
        crate::ShellError::new(
            "SNIP_NONE",
            "no snippets yet: save one with `snip add NAME TEMPLATE`",
        )
        .print();
        return;
    }
    let items = found
        .iter()
        .map(|(name, template, _)| hzksh_api::PickItem {
            value: name.clone(),
            detail: template.clone(),
            tags: 0,
        })
        .collect();
    let pick = hzksh_api::Pick {
        title: "snippet".to_owned(),
        items,
        ..hzksh_api::Pick::default()
    };
    let Some(name) =
        crate::picker::run(pick, &shell.cwd).and_then(|names| names.into_iter().next())
    else {
        return;
    };
    let Some((_, template, _)) = found.iter().find(|(own, _, _)| *own == name) else {
        return;
    };
    let template = crate::snippets::Template::parse(template);
    let line = editor.current_buffer_contents().to_owned();
    let cursor = editor.current_insertion_point();
    let (new_line, (start, end), session) = crate::snippets::insert(&line, cursor, &template);
    let inserted = &new_line[cursor..new_line.len() - (line.len() - cursor)];
    editor.run_edit_commands(&[
        EditCommand::InsertString(inserted.to_owned()),
        EditCommand::MoveToPosition {
            position: start,
            select: false,
        },
        EditCommand::MoveToPosition {
            position: end,
            select: true,
        },
    ]);
    if let Ok(mut slot) = slot.lock() {
        *slot = session;
    }
}

/// Alt+R: a file of a recent command here, quoted, at the cursor; a space
/// first when the cursor is right after a word.
fn insert_recent_file(shell: &Shell, editor: &mut Reedline) {
    let Some(file) = crate::builtins::recent::pick(shell, "") else {
        return;
    };
    let line = editor.current_buffer_contents().to_owned();
    let cursor = editor.current_insertion_point();
    let after_word = line[..cursor]
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_whitespace());
    let mut text = crate::builtins::quote(&file);
    if after_word {
        text.insert(0, ' ');
    }
    editor.run_edit_commands(&[EditCommand::InsertString(text)]);
}

/// Alt+.: types the last argument of the previous command at the cursor;
/// pressed again right away, it replaces it with the one before.
fn insert_last_argument(shell: &Shell, editor: &mut Reedline) {
    let line = editor.current_buffer_contents().to_owned();
    let cursor = editor.current_insertion_point();
    let previous = LAST_ARGUMENT.with(|last| last.borrow_mut().take());
    let repeated = previous.filter(|last| {
        last.start + last.text.len() == cursor
            && line.get(last.start..cursor) == Some(last.text.as_str())
    });
    let (depth, start) = match &repeated {
        Some(last) => (last.depth + 1, last.start),
        None => (0, cursor),
    };
    let Some(history) = shell.history.as_ref() else {
        return;
    };
    let arguments: Vec<String> = history
        .entries(depth + 64, None)
        .into_iter()
        .filter_map(|(_, command)| last_argument(&command))
        .collect();
    // Past the oldest one, the oldest stays.
    let Some(text) = arguments.get(depth).or(arguments.last()).cloned() else {
        return;
    };
    let depth = depth.min(arguments.len().saturating_sub(1));
    let mut new_line = line.clone();
    new_line.replace_range(start..cursor, &text);
    set_buffer(
        editor,
        &LineBuffer {
            text: new_line,
            cursor: start + text.len(),
        },
    );
    LAST_ARGUMENT.with(|last| *last.borrow_mut() = Some(LastArgument { depth, start, text }));
}

/// The last word of `line` as it was typed, quotes included; `None` for a
/// line with no argument after its command.
pub fn last_argument(line: &str) -> Option<String> {
    let mut words: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (at, c) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\\') => {
                escaped = true;
                start.get_or_insert(at);
            }
            (None, '\'' | '"') => {
                quote = Some(c);
                start.get_or_insert(at);
            }
            (None, c) if c.is_whitespace() || matches!(c, ';' | '|' | '&') => {
                if let Some(begin) = start.take() {
                    words.push((begin, at));
                }
                if matches!(c, ';' | '|' | '&') {
                    words.clear();
                }
            }
            (None, _) => {
                start.get_or_insert(at);
            }
        }
    }
    if let Some(begin) = start {
        words.push((begin, line.len()));
    }
    if words.len() < 2 {
        return None;
    }
    words
        .last()
        .map(|(begin, end)| line[*begin..*end].to_owned())
}

/// The program Alt+E opens the line in.
const LINE_EDITOR: &str = "${VISUAL:-${EDITOR:-vi}}";

/// Words that run the command after them.
const PRECOMMANDS: [&str; 9] = [
    "sudo", "command", "builtin", "env", "nice", "nohup", "time", "exec", "doas",
];

/// The command the cursor is in: the first word of its pipeline stage,
/// past assignments and words like `sudo`.
fn command_at(line: &str, cursor: usize) -> Option<String> {
    let before = &line[..cursor.min(line.len())];
    let start = before
        .rfind(['|', ';', '&', '(', '\n', '`'])
        .map_or(0, |index| index + 1);
    let stage = &line[start..];
    let end = stage
        .find(['|', ';', '&', ')', '\n', '`'])
        .unwrap_or(stage.len());
    stage[..end]
        .split_whitespace()
        .find(|word| !PRECOMMANDS.contains(word) && !word.starts_with('-') && !word.contains('='))
        .map(str::to_owned)
}

/// What Alt+H runs for `name`: `help` for a builtin, `type` for an alias
/// or function, the manual page when there is one, else the start of its
/// `--help`.
fn help_command(shell: &mut Shell, name: &str) -> String {
    let quoted = crate::builtins::quote(name);
    if shell.builtins.contains_key(name) || crate::parse::KEYWORDS.contains(&name) {
        return format!("help {quoted}");
    }
    if shell.aliases.contains_key(name) || shell.functions.contains_key(name) {
        return format!("type {quoted}");
    }
    let has_manual = std::process::Command::new("man")
        .args(["-w", name])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    match has_manual {
        true => format!("man {quoted}"),
        false => format!("command {quoted} --help 2>&1 | head -n 40"),
    }
}

/// Key → host command: Alt+E opens the line in `$VISUAL`/`$EDITOR`, Alt+H
/// shows help for the command being typed, Alt+. inserts the last argument
/// of an earlier command, Ctrl+Z on an empty line resumes the stopped job,
/// then
/// plugin bindings, then user bindings (later ones win).
/// The shell's keys run by the host, and the host command of each.
const HOST_KEYS: [(&str, &str); 11] = [
    ("alt-e", "edit"),
    ("alt-h", "help"),
    ("alt-.", "lastarg"),
    ("ctrl-z", "ctrlz"),
    ("alt-backspace", "pathback"),
    ("alt-enter", "indent"),
    ("alt-s", "snippet"),
    ("alt-r", "recent"),
    ("alt-w", "whatis"),
    ("alt-p", "palette"),
    ("alt-o", "lastoutput"),
];

fn all_bindings(shell: &Shell) -> Vec<(Key, String)> {
    let edit = HOST_KEYS.into_iter().filter_map(|(text, kind)| {
        text.parse::<Key>()
            .ok()
            .map(|key| (key, format!("{HOST_PREFIX}{kind}:0")))
    });
    // Only when an abbreviation places the cursor.
    let marks = shell
        .abbreviations
        .values()
        .any(|expansion| crate::builtins::cursor_mark(expansion).is_some());
    let space = marks
        .then(|| "space".parse::<Key>().ok())
        .flatten()
        .map(|key| (key, format!("{HOST_PREFIX}abbr:0")));
    let plugin = shell
        .plugins
        .registry
        .bindings
        .iter()
        .enumerate()
        .map(|(i, b)| (b.item.0, format!("{HOST_PREFIX}plugin:{i}")));
    let user = shell
        .user_bindings
        .iter()
        .enumerate()
        .map(|(i, b)| (b.key, format!("{HOST_PREFIX}user:{i}")));
    edit.chain(space).chain(plugin).chain(user).collect()
}

/// Settings that, when changed by builtins, need the editor rebuilt.
#[derive(PartialEq)]
struct EditorInputs {
    abbreviations: HashMap<String, String>,
    bindings: Vec<UserBinding>,
    pairs: Vec<(char, char)>,
}

/// The pairs plugins typed in pairs (`autopair`), skipping disabled ones.
fn auto_pairs(shell: &Shell) -> Vec<(char, char)> {
    shell
        .plugins
        .registry
        .pairs
        .iter()
        .filter(|pair| !shell.plugins.is_disabled(pair.owner))
        .map(|pair| pair.item)
        .collect()
}

fn interactive(shell: &mut Shell) -> i32 {
    let shared = EditorShared {
        commands: CommandIndex::default(),
        cwd: Arc::new(RwLock::new(shell.cwd.clone())),
        completion: Arc::default(),
        plugins: Arc::clone(&shell.plugins),
        typed: Arc::default(),
        theme: Arc::new(RwLock::new(Theme::from_config(&shell.config))),
        snippet: Arc::default(),
        secrets: Arc::default(),
    };
    let home = shell.var("HOME");
    let history = editor::history_path(home.as_deref());
    let style = editor::EditStyle::from_config(&shell.config);
    let share = history_shared(&shell.config);
    let mut editor =
        match editor::build(&shared, history.clone(), &all_bindings(shell), style, share) {
            Ok(editor) => {
                // The editor opened the history: a corrupt one is aside by now.
                if let Some(file) = &history {
                    let vars = |name: &str| shell.var(name);
                    crate::history_prune::at_startup(&shell.config, &vars, file);
                }
                editor
            }
            Err(error) => {
                error.print();
                let Ok(editor) = editor::build(&shared, None, &all_bindings(shell), style, share)
                else {
                    return run_piped(shell);
                };
                editor
            }
        };
    if let Some(file) = history.clone() {
        shell.history = Some(history_reader(file));
    }
    crate::tips::of_the_day(shell);
    crate::cli::clean::remind(&shell.config, &|name| {
        shell.var(name).filter(|value| !value.is_empty())
    });
    shell.history_session = editor.get_history_session_id().map(i64::from);
    let commands = shared.commands.clone();
    shell.command_lister = Some(Box::new(move || commands.all()));
    let mut engine = PromptEngine::new(
        PromptConfig::from_config(&shell.config),
        cache_file(home.as_deref().map(Path::new)),
    );
    engine.set_repaint(editor.repaint_signal());
    engine.set_typed_commands(Arc::clone(&shared.typed));
    if engine.config.transient {
        editor = editor.with_transient_prompt(Box::new(engine.transient()));
    }
    let integration = Integration::from_config(&shell.config, shell.var("TERM").as_deref());
    shell.terminal = integration;
    link_prompt(shell, &mut engine);
    let mut marks = integration.marks;
    if marks {
        editor = editor.with_semantic_markers(Some(reedline::Osc133Markers::boxed()));
    }
    crate::present::start(shell);
    let mut watch = ConfigWatch::new(shell);
    let mut first_prompt = true;
    let mut applied: Option<EditorInputs> = None;
    let mut accept_next = false;
    let mut resumed = false;
    let mut last_prompt: Option<(PathBuf, i32, LeanPrompt)> = None;
    let mut menu_theme: Option<Theme> = None;
    // Where `hzksh mcp` finds this shell, only with `[ai] mcp = true`.
    let mut presence: Option<crate::ai_sessions::Presence> = None;
    loop {
        notify_jobs(shell);
        update_size(shell);
        crate::project::update(shell);
        crate::profiles::update(shell);
        crate::builtins::later::publish(shell);
        shared.commands.refresh(shell);
        if let Ok(mut cwd) = shared.cwd.write() {
            cwd.clone_from(&shell.cwd);
        }
        if let Ok(mut completion) = shared.completion.write() {
            *completion = completion_state(shell);
        }
        let theme = Theme::from_config(&shell.config);
        if let Ok(mut shared_theme) = shared.theme.write() {
            *shared_theme = theme;
        }
        // The menu and the hint keep the colors they were made with.
        if menu_theme != Some(theme) {
            editor = editor
                .with_menu(editor::completion_menu(&theme))
                .with_hinter(editor::hinter(&theme));
            menu_theme = Some(theme);
        }
        let inputs = EditorInputs {
            abbreviations: shell.abbreviations.clone(),
            bindings: shell.user_bindings.clone(),
            pairs: auto_pairs(shell),
        };
        if applied.as_ref() != Some(&inputs) {
            editor = editor
                .with_edit_mode(editor::edit_mode(style, &all_bindings(shell)))
                .with_abbreviations(inputs.abbreviations.clone());
            editor = match inputs.pairs.is_empty() {
                true => editor.disable_auto_pairs(),
                false => editor.with_auto_pairs(AutoPairs::new(inputs.pairs.clone())),
            };
            applied = Some(inputs);
        }
        if let Some(watch) = watch.as_mut()
            && watch.changed()
        {
            apply_config(shell, &watch.file, &mut engine);
            if engine.config.transient {
                editor = editor.with_transient_prompt(Box::new(engine.transient()));
            }
            if shell.terminal.marks != marks {
                marks = shell.terminal.marks;
                let markers = marks.then(reedline::Osc133Markers::boxed);
                editor = editor.with_semantic_markers(markers);
            }
        }
        let fresh = !resumed;
        if fresh {
            shell.fire(&HookEvent::Precmd);
        }
        announce_prompt(shell);
        let cwd = shell.cwd.to_string_lossy().into_owned();
        editor = editor
            .with_cwd(Some(cwd))
            .with_immediately_accept(std::mem::take(&mut accept_next));
        // A host command resumes the same prompt: no blank line then.
        if engine.config.add_newline && !first_prompt && !resumed {
            println!();
        }
        first_prompt = false;
        let width = crossterm::terminal::size()
            .ok()
            .map(|(columns, _)| usize::from(columns))
            .filter(|columns| *columns > 0)
            .unwrap_or(80);
        // A key action that left cwd and status alone keeps the prompt.
        let reuse = resumed
            && last_prompt
                .as_ref()
                .is_some_and(|(cwd, status, _)| *cwd == shell.cwd && *status == shell.last_status);
        if !reuse {
            let prompt = engine.render(shell, width);
            last_prompt = Some((shell.cwd.clone(), shell.last_status, prompt));
        }
        resumed = false;
        let Some((_, _, prompt)) = &last_prompt else {
            return shell.last_status;
        };
        if let Ok(mut secrets) = shared.secrets.write() {
            secrets.clone_from(&shell.secrets);
        }
        // A resumed prompt may accept its line at once: a proposal waits for
        // a new one.
        if fresh {
            match crate::ai_sessions::mcp_enabled(&shell.config) {
                true if presence.is_none() => {
                    presence = shell.history_session.and_then(|session| {
                        crate::ai_sessions::Presence::new(&|name| shell.var(name), session)
                    });
                }
                true => {}
                false => presence = None,
            }
        }
        if fresh && let Some(presence) = presence.as_mut() {
            presence.at(&shell.cwd);
            if shell.next_line.is_none()
                && let Some(line) = presence.take()
            {
                // Keys typed before the line showed must not run it.
                let _ = nix::sys::termios::tcflush(
                    std::io::stdin(),
                    nix::sys::termios::FlushArg::TCIFLUSH,
                );
                eprintln!(
                    "{}",
                    crate::i18n::tr(
                        "hzksh: an AI tool proposed this line; Enter runs it, Ctrl+C drops it"
                    )
                );
                shell.next_line = Some(line);
            }
        }
        if let Some(text) = shell.next_line.take() {
            let cursor = text.len();
            set_buffer(&mut editor, &LineBuffer { text, cursor });
        }
        let read = editor::compfunc::lend(shell, || editor.read_line(prompt));
        if !matches!(read, Ok(Signal::HostCommand(_)))
            && let Ok(mut slot) = shared.snippet.lock()
        {
            // The line ran or was dropped: its snippet is done.
            *slot = None;
        }
        match read {
            Ok(Signal::Success(line)) => {
                execute(shell, &mut editor, &line);
                engine.command_ran = true;
            }
            Ok(Signal::HostCommand(command)) => {
                resumed = true;
                accept_next = matches!(
                    run_host_command(shell, &mut editor, &command, &shared.snippet),
                    HostOutcome::Accept
                );
            }
            Ok(Signal::CtrlD) => {
                if let Some(warning) = crate::builtins::jobs_warning(shell) {
                    let warning = warning.replace("exit again", "press Ctrl+D again");
                    crate::ShellError::new("JOBS_LEFT", warning).print();
                    continue;
                }
                return shell.last_status;
            }
            Ok(_) => {}
            Err(error) => {
                eprintln!("hzksh: editor: {error}");
                return shell.last_status;
            }
        }
        if let Some(status) = shell.exit_requested {
            return status;
        }
    }
}

pub fn run(shell: &mut Shell, interactive_mode: bool) -> i32 {
    match interactive_mode {
        true => interactive(shell),
        false => run_piped(shell),
    }
}

#[cfg(test)]
mod last_argument_tests {
    use super::last_argument;

    #[test]
    fn last_argument_keeps_quotes_and_skips_bare_commands() {
        assert_eq!(
            last_argument("vim src/main.rs").as_deref(),
            Some("src/main.rs")
        );
        assert_eq!(last_argument("echo 'a b'").as_deref(), Some("'a b'"));
        assert_eq!(
            last_argument("cp a my\\ file").as_deref(),
            Some("my\\ file")
        );
        assert_eq!(last_argument("make test; ls").as_deref(), None);
        assert_eq!(last_argument("git log | head -5").as_deref(), Some("-5"));
        assert_eq!(last_argument("ls").as_deref(), None);
    }
}

#[cfg(test)]
mod help_key_tests {
    use super::command_at;

    #[test]
    fn finds_the_command_under_the_cursor() {
        let at = |line: &str, cursor: usize| command_at(line, cursor);
        assert_eq!(at("git status", 3).as_deref(), Some("git"));
        assert_eq!(
            at("sudo -E FOO=1 apt install x", 20).as_deref(),
            Some("apt")
        );
        assert_eq!(at("ls | grep foo", 12).as_deref(), Some("grep"));
        assert_eq!(at("cd /; tar xf a.tar", 18).as_deref(), Some("tar"));
        assert_eq!(at("   ", 2), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_secrets_section_forgets_the_values() {
        let parsed = |text| Config::parse(text).unwrap();
        let mut shell = Shell::new(crate::shell::Vars::from_env(), "/".into());
        shell.config = parsed("[secrets]\nA = \"echo one\"\n");
        assert_eq!(crate::vault::value(&mut shell, "A").unwrap(), "one");
        let new = parsed("[secrets]\nA = \"echo two\"\n");
        forget_changed_secrets(&mut shell, &new);
        shell.config = new;
        assert_eq!(crate::vault::value(&mut shell, "A").unwrap(), "two");
    }

    #[test]
    fn a_plugin_cursor_is_moved_to_a_character_start() {
        assert_eq!(char_start("aé", 2), 1);
        assert_eq!(char_start("aé", 3), 3);
        assert_eq!(char_start("aé", 99), 3);
    }

    #[test]
    fn the_edit_file_is_new_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-editfile-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let path = edit_file(&dir, "echo hi").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "echo hi");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_edit_that_is_not_utf8_keeps_its_bytes() {
        let mut shell = Shell::new(crate::shell::Vars::from_env(), std::env::temp_dir());
        crate::builtins::install(&mut shell);
        crate::exec::run_line(&mut shell, "edit_latin1() { printf 'caf\\351' > \"$1\"; }");
        let mut editor = Reedline::create();
        set_buffer(
            &mut editor,
            &LineBuffer {
                text: "old".into(),
                cursor: 3,
            },
        );
        edit_buffer(&mut shell, &mut editor, "edit_latin1");
        assert_eq!(
            editor.current_buffer_contents(),
            crate::bytes::decode(b"caf\xe9")
        );
        // Nothing to read back: the line stays.
        edit_buffer(&mut shell, &mut editor, "rm");
        assert_eq!(
            editor.current_buffer_contents(),
            crate::bytes::decode(b"caf\xe9")
        );
    }

    #[test]
    fn a_config_finished_within_the_same_tick_is_still_seen() {
        let file = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-watch-{}.toml", std::process::id())),
        );
        std::fs::write(&file, "[prompt").unwrap();
        let mut watch = ConfigWatch {
            file: file.to_path_buf(),
            seen: None,
        };
        assert!(watch.changed());
        let stamp = file.metadata().unwrap().modified().unwrap();
        std::fs::write(&file, "[prompt]\nlines = 1\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert!(watch.changed());
        assert!(!watch.changed());
        std::fs::remove_file(file).unwrap();
    }
}
