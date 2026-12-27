//! Line editor: reedline with hzksh's highlighter, hints, history and keys.

pub mod commands;
pub mod compfunc;
pub mod complete;
pub mod highlight;
mod history;
pub mod history_expand;
pub mod indent;
pub mod keys;
pub mod learned;
pub mod snippet;

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crossterm::cursor::SetCursorStyle;
use hzksh_api::{Key, KeyCode as ApiKey};
use reedline::{
    ColumnarMenu, CursorConfig, CwdAwareHinter, EditCommand, EditMode, Emacs, KeyCode,
    KeyModifiers, Keybindings, MenuBuilder, Reedline, ReedlineEvent, ReedlineMenu,
    ValidationResult, Validator, Vi, default_emacs_keybindings, default_vi_insert_keybindings,
    default_vi_normal_keybindings, default_vi_visual_keybindings,
};

use crate::ShellError;
use crate::config::Config;
use crate::parse::lexer::PARSE_INCOMPLETE;
use crate::parse::parse;
use crate::plugin_host::PluginHost;
use commands::CommandIndex;
use complete::{CompletionState, ShellCompleter};
use highlight::ShellHighlighter;

const COMPLETION_MENU: &str = "completion_menu";

/// Prefix of host commands sent by key bindings: `hzk:<kind>:<index>`.
pub const HOST_PREFIX: &str = "hzk:";

/// Asks for another line while the input is unfinished (open quote,
/// trailing `|`, ...), instead of running it.
struct ShellValidator;

impl Validator for ShellValidator {
    fn validate(&self, line: &str) -> ValidationResult {
        match parse(line, &|_| None) {
            Err(error) if error.code == PARSE_INCOMPLETE => ValidationResult::Incomplete,
            _ => ValidationResult::Complete,
        }
    }
}

/// Converts a hzksh key to reedline's representation.
pub fn to_reedline(key: Key) -> (KeyModifiers, KeyCode) {
    let mut modifiers = KeyModifiers::NONE;
    if key.ctrl {
        modifiers |= KeyModifiers::CONTROL;
    }
    if key.alt {
        modifiers |= KeyModifiers::ALT;
    }
    if key.shift {
        modifiers |= KeyModifiers::SHIFT;
    }
    let code = match key.code {
        // The editor looks letters up in lower case whenever a modifier is
        // held (Shift included), so `alt-shift-c` is Alt+Shift+`c`.
        ApiKey::Char(c) => KeyCode::Char(c.to_ascii_lowercase()),
        ApiKey::Left => KeyCode::Left,
        ApiKey::Right => KeyCode::Right,
        ApiKey::Up => KeyCode::Up,
        ApiKey::Down => KeyCode::Down,
        ApiKey::Home => KeyCode::Home,
        ApiKey::End => KeyCode::End,
        ApiKey::Enter => KeyCode::Enter,
        ApiKey::Tab => KeyCode::Tab,
        ApiKey::Esc => KeyCode::Esc,
        ApiKey::Backspace => KeyCode::Backspace,
        ApiKey::Delete => KeyCode::Delete,
        ApiKey::F(n) => KeyCode::F(n),
    };
    (modifiers, code)
}

/// What the editor shares with the REPL.
pub struct EditorShared {
    pub commands: CommandIndex,
    pub cwd: Arc<RwLock<PathBuf>>,
    pub completion: Arc<RwLock<CompletionState>>,
    pub plugins: Arc<PluginHost>,
    pub typed: crate::prompt::TypedCommands,
    pub theme: Arc<RwLock<crate::theme::Theme>>,
    /// The snippet Alt+S put in the line, for Tab.
    pub snippet: snippet::Slot,
    /// Lines these match are never saved to the history.
    pub secrets: Arc<RwLock<crate::secrets::Secrets>>,
}

pub fn history_path(home: Option<&str>) -> Option<PathBuf> {
    let data = hzksh_api::paths::data_home(&|name| match name {
        "HOME" => home.map(str::to_owned),
        other => std::env::var(other).ok(),
    })?;
    Some(data.join("hzksh/history.db"))
}

/// The history (and SQLite's `-wal`/`-shm` files next to it) readable by
/// you alone: it holds every command you typed. Creates the file empty so
/// SQLite never makes it with the umask's wider mode.
pub fn keep_private(file: &Path) {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = file.parent() {
        let _ = hzksh_api::paths::create_private_dir(dir);
    }
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(file);
    let name = file.as_os_str().to_owned();
    for suffix in ["", "-wal", "-shm"] {
        let mut path = name.clone();
        path.push(suffix);
        let path = PathBuf::from(path);
        let private = std::fs::Permissions::from_mode(0o600);
        if path
            .metadata()
            .is_ok_and(|meta| meta.permissions().mode() & 0o077 != 0)
        {
            let _ = std::fs::set_permissions(&path, private);
        }
    }
}

/// What a key does in the completion menu before its binding applies:
/// ↑/↓ move in the menu and Esc closes it.
fn menu_event(code: KeyCode, modifiers: KeyModifiers) -> Option<ReedlineEvent> {
    if modifiers != KeyModifiers::NONE {
        return None;
    }
    match code {
        KeyCode::Up => Some(ReedlineEvent::MenuUp),
        KeyCode::Down => Some(ReedlineEvent::MenuDown),
        KeyCode::Esc => Some(ReedlineEvent::Esc),
        _ => None,
    }
}

/// How the line is edited: `[editor] mode` in config.toml.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EditStyle {
    #[default]
    Emacs,
    Vi,
}

impl EditStyle {
    pub fn from_config(config: &Config) -> Self {
        let mode = config
            .section("editor")
            .and_then(|table| table.get("mode"))
            .and_then(toml::Value::as_str);
        match mode {
            Some("vi") => EditStyle::Vi,
            _ => EditStyle::Emacs,
        }
    }
}

/// The emacs keymap with hzksh's keys: Tab completion, plus host commands
/// for plugin and user bindings.
pub fn keybindings(bindings: &[(Key, String)]) -> Keybindings {
    let mut keys = default_emacs_keybindings();
    add_shell_keys(&mut keys, bindings, false);
    keys
}

/// The editor for `style`. In vi mode the shell's keys work in insert and
/// normal mode, except a plain Esc in insert mode: there it switches to
/// normal mode (a binding such as sudo's Esc Esc still works from normal).
pub fn edit_mode(style: EditStyle, bindings: &[(Key, String)]) -> Box<dyn EditMode> {
    match style {
        EditStyle::Emacs => Box::new(Emacs::new(keybindings(bindings))),
        EditStyle::Vi => {
            let mut insert = default_vi_insert_keybindings();
            add_shell_keys(&mut insert, bindings, true);
            // In normal mode the space moves the cursor: it never types.
            let normal_bindings: Vec<(Key, String)> = bindings
                .iter()
                .filter(|(_, command)| !command.ends_with(":abbr:0"))
                .cloned()
                .collect();
            let mut normal = default_vi_normal_keybindings();
            add_shell_keys(&mut normal, &normal_bindings, false);
            Box::new(Vi::new(insert, normal, default_vi_visual_keybindings()))
        }
    }
}

fn is_plain_esc(key: &Key) -> bool {
    key.code == ApiKey::Esc && !(key.ctrl || key.alt || key.shift)
}

fn add_shell_keys(keys: &mut Keybindings, bindings: &[(Key, String)], keep_esc: bool) {
    keys.add_binding(
        KeyModifiers::NONE,
        KeyCode::Tab,
        ReedlineEvent::Multiple(vec![
            ReedlineEvent::Menu(snippet::SNIPPET_MENU.to_owned()),
            ReedlineEvent::UntilFound(vec![
                ReedlineEvent::Menu(COMPLETION_MENU.to_owned()),
                ReedlineEvent::MenuNext,
            ]),
        ]),
    );
    keys.add_binding(
        KeyModifiers::SHIFT,
        KeyCode::BackTab,
        ReedlineEvent::MenuPrevious,
    );
    // Redo on Alt+_ (its Ctrl+G may belong to a plugin), undo also on
    // Ctrl+_, and Alt+Enter breaks the line without running it.
    for modifiers in [KeyModifiers::ALT, KeyModifiers::ALT | KeyModifiers::SHIFT] {
        keys.add_binding(
            modifiers,
            KeyCode::Char('_'),
            ReedlineEvent::Edit(vec![EditCommand::Redo]),
        );
    }
    keys.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char('_'),
        ReedlineEvent::Edit(vec![EditCommand::Undo]),
    );
    keys.add_binding(
        KeyModifiers::ALT,
        KeyCode::Enter,
        ReedlineEvent::Edit(vec![EditCommand::InsertNewline]),
    );
    // Inside an open `if`/`for`/`{`, the line Enter opens starts indented.
    keys.add_binding(KeyModifiers::NONE, KeyCode::Enter, indent::enter_event());
    // Ctrl+W takes the whole word back to the space (`~/src/app` at
    // once); Alt+Backspace one piece of a path.
    keys.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char('w'),
        ReedlineEvent::Edit(vec![EditCommand::CutBigWordLeft]),
    );
    for (key, host_command) in bindings {
        if keep_esc && is_plain_esc(key) {
            continue;
        }
        let (modifiers, code) = to_reedline(*key);
        let host = ReedlineEvent::ExecuteHostCommand(host_command.clone());
        // The space is typed (which expands an abbreviation) before the
        // shell puts the cursor where the expansion marks it.
        if host_command.ends_with(":abbr:0") {
            let typed = ReedlineEvent::Edit(vec![EditCommand::InsertChar(' ')]);
            let place = ReedlineEvent::Menu(ABBR_CURSOR_MENU.to_owned());
            keys.add_binding(modifiers, code, ReedlineEvent::Multiple(vec![typed, place]));
            continue;
        }
        let event = match menu_event(code, modifiers) {
            Some(menu) => ReedlineEvent::UntilFound(vec![menu, host]),
            None => host,
        };
        keys.add_binding(modifiers, code, event);
    }
}

/// The completion menu in the theme's colors: candidates in the terminal's
/// text color, the typed part in the accent, the selected one on the
/// selection background behind the `❯` marker, descriptions muted.
pub fn completion_menu(theme: &crate::theme::Theme) -> ReedlineMenu {
    use nu_ansi_term::Style;
    let accent = theme.accent.to_nu();
    let selected = Style::new().fg(accent).on(theme.selection.to_nu());
    // The `❯` that stands for the prompt while the menu is open.
    let marker = format!("{} ", theme.accent.wrap("❯"));
    let menu = ColumnarMenu::default()
        .with_name(COMPLETION_MENU)
        .with_marker(&marker)
        .with_text_style(Style::new())
        .with_selected_text_style(selected)
        .with_match_text_style(Style::new().fg(accent))
        .with_selected_match_text_style(selected.bold())
        .with_description_text_style(theme.suggestion.to_nu().normal());
    let empty = theme.suggestion.wrap(&crate::i18n::tr("nothing matches"));
    ReedlineMenu::EngineCompleter(Box::new(Completions {
        inner: menu,
        empty: empty.to_string(),
    }))
}

/// The completion menu, saying "nothing matches" in the user's language
/// and the theme's muted color where the editor would print its own
/// `NO RECORDS FOUND`.
struct Completions {
    inner: ColumnarMenu,
    empty: String,
}

impl reedline::Menu for Completions {
    fn settings(&self) -> &reedline::MenuSettings {
        self.inner.settings()
    }
    fn is_active(&self) -> bool {
        self.inner.is_active()
    }
    fn set_active(&mut self, active: bool) {
        self.inner.set_active(active);
    }
    fn clear_input(&mut self) {
        self.inner.clear_input();
    }
    fn on_activate(&mut self) {
        self.inner.on_activate();
    }
    fn on_deactivate(&mut self) {
        self.inner.on_deactivate();
    }
    fn handle_menu_event(&mut self, event: &reedline::MenuEvent) {
        self.inner.handle_menu_event(event);
    }
    fn menu_event(&mut self, event: reedline::MenuEvent) {
        self.inner.menu_event(event);
    }
    fn can_quick_complete(&self) -> bool {
        self.inner.can_quick_complete()
    }
    fn can_partially_complete(
        &mut self,
        values_updated: bool,
        editor: &mut reedline::Editor,
        completer: &mut dyn reedline::Completer,
    ) -> bool {
        self.inner
            .can_partially_complete(values_updated, editor, completer)
    }
    fn update_values(
        &mut self,
        editor: &mut reedline::Editor,
        completer: &mut dyn reedline::Completer,
    ) {
        self.inner.update_values(editor, completer);
    }
    fn reset_position(&mut self) {
        self.inner.reset_position();
    }
    fn reload(
        &mut self,
        updated: bool,
        editor: &mut reedline::Editor,
        completer: &mut dyn reedline::Completer,
    ) {
        self.inner.reload(updated, editor, completer);
    }
    fn update_working_details(
        &mut self,
        editor: &mut reedline::Editor,
        completer: &mut dyn reedline::Completer,
        painter: &reedline::Painter,
    ) {
        self.inner
            .update_working_details(editor, completer, painter);
    }
    fn replace_in_buffer(&self, editor: &mut reedline::Editor) {
        self.inner.replace_in_buffer(editor);
    }
    fn menu_required_lines(&self, terminal_columns: u16) -> u16 {
        self.inner.menu_required_lines(terminal_columns)
    }
    fn menu_string(&self, available_lines: u16, use_ansi_coloring: bool) -> String {
        let text = self.inner.menu_string(available_lines, use_ansi_coloring);
        match self.inner.get_values().is_empty() && text.contains("NO RECORDS FOUND") {
            true if use_ansi_coloring => self.empty.clone(),
            true => crate::prompt::style::strip_ansi(&self.empty),
            false => text,
        }
    }
    fn min_rows(&self) -> u16 {
        self.inner.min_rows()
    }
    fn get_values(&self) -> &[reedline::Suggestion] {
        self.inner.get_values()
    }
    fn results_are_provisional(&self) -> bool {
        self.inner.results_are_provisional()
    }
    fn is_awaiting_first_answer(&self) -> bool {
        self.inner.is_awaiting_first_answer()
    }
    fn is_visible(&self) -> bool {
        self.inner.is_visible()
    }
    fn set_cursor_pos(&mut self, pos: (u16, u16)) {
        self.inner.set_cursor_pos(pos);
    }
    fn selection_at(
        &self,
        column: u16,
        menu_row: u16,
        terminal_columns: u16,
        available_lines: u16,
    ) -> Option<usize> {
        self.inner
            .selection_at(column, menu_row, terminal_columns, available_lines)
    }
    fn set_selection(&mut self, index: usize) {
        self.inner.set_selection(index);
    }
}

/// The autosuggestion, in the theme's suggestion color.
pub fn hinter(theme: &crate::theme::Theme) -> Box<dyn reedline::Hinter> {
    Box::new(CalcHinter {
        history: CwdAwareHinter::default().with_style(theme.suggestion.to_nu().normal()),
        style: theme.suggestion.to_nu().normal(),
        showing: false,
        follows: Follows::default(),
        followed: None,
    })
}

/// How far back the history is read to learn what follows what.
const FOLLOWS_READ: i64 = 3000;

/// What was run right after the last command of this session, newest
/// first, with where it ran. Read again when a new command is saved.
#[derive(Default)]
struct Follows {
    /// The id of the last entry it was built for.
    last: Option<reedline::HistoryItemId>,
    next: Vec<(String, Option<String>)>,
}

impl Follows {
    fn refresh(&mut self, history: &dyn reedline::History) {
        use reedline::{SearchDirection, SearchFilter, SearchQuery};
        let newest = |session, limit| SearchQuery {
            direction: SearchDirection::Backward,
            start_time: None,
            end_time: None,
            start_id: None,
            end_id: None,
            limit: Some(limit),
            filter: SearchFilter::anything(session),
        };
        let last = history
            .search(newest(history.session(), 1))
            .ok()
            .and_then(|items| items.into_iter().next());
        let id = last.as_ref().and_then(|item| item.id);
        if id == self.last {
            return;
        }
        self.last = id;
        self.next.clear();
        let Some(previous) = last.map(|item| item.command_line) else {
            return;
        };
        let items = history
            .search(newest(None, FOLLOWS_READ))
            .unwrap_or_default();
        // Newest first: item `i + 1` ran just before item `i`.
        for pair in items.windows(2) {
            if pair[1].command_line == previous && pair[0].command_line != previous {
                self.next
                    .push((pair[0].command_line.clone(), pair[0].cwd.clone()));
            }
        }
    }

    /// A command that followed the last one and starts with `line`: one run
    /// in `cwd` first.
    fn hint(&self, line: &str, cwd: &str) -> Option<String> {
        let fits = |command: &&(String, Option<String>)| {
            command.0.len() > line.len() && command.0.starts_with(line)
        };
        let here = self
            .next
            .iter()
            .filter(fits)
            .find(|(_, ran)| ran.as_deref() == Some(cwd));
        let found = here.or_else(|| self.next.iter().find(fits))?;
        Some(found.0[line.len()..].to_owned())
    }
}

/// The first word of `hint`, with the spaces before it.
fn first_word(hint: &str) -> String {
    let start = hint.len() - hint.trim_start().len();
    let end = hint[start..]
        .find(char::is_whitespace)
        .map_or(hint.len(), |at| start + at);
    hint[..end].to_owned()
}

/// History suggestions, except on a calculator line (`= 2^10`), which
/// shows its value instead: a value to read, not text to accept. A
/// command that usually comes after the last one wins over the plain
/// history order (which already prefers this directory).
struct CalcHinter {
    history: CwdAwareHinter,
    style: nu_ansi_term::Style,
    showing: bool,
    follows: Follows,
    /// The hint from [`Follows`], when it is the one shown.
    followed: Option<String>,
}

impl reedline::Hinter for CalcHinter {
    fn handle(
        &mut self,
        line: &str,
        pos: usize,
        history: &dyn reedline::History,
        use_ansi_coloring: bool,
        cwd: &str,
    ) -> String {
        self.showing = false;
        self.followed = None;
        // More than one line (pasted, or broken with Alt+Enter): Enter runs
        // all of them, so say how many.
        let lines = line.lines().count() + usize::from(line.ends_with('\n'));
        if lines > 1 && pos == line.len() {
            self.showing = true;
            let text = format!("  ({lines} lines: Enter runs them)");
            return match use_ansi_coloring {
                true => self.style.paint(text).to_string(),
                false => text,
            };
        }
        if crate::calc::expression(line).is_some() {
            let Some(value) = crate::calc::preview(line) else {
                return String::new();
            };
            self.showing = true;
            let text = format!("  = {value}");
            return match use_ansi_coloring {
                true => self.style.paint(text).to_string(),
                false => text,
            };
        }
        // Presentation mode shows nothing from the history.
        if crate::present::on() {
            return String::new();
        }
        if !line.trim().is_empty() && pos == line.len() {
            self.follows.refresh(history);
            if let Some(hint) = self.follows.hint(line, cwd) {
                let shown = match use_ansi_coloring {
                    true => self.style.paint(&hint).to_string(),
                    false => hint.clone(),
                };
                self.followed = Some(hint);
                return shown;
            }
        }
        self.history
            .handle(line, pos, history, use_ansi_coloring, cwd)
    }

    fn complete_hint(&self) -> String {
        match (self.showing, &self.followed) {
            (true, _) => String::new(),
            (false, Some(hint)) => hint.clone(),
            (false, None) => self.history.complete_hint(),
        }
    }

    fn next_hint_token(&self) -> String {
        match (self.showing, &self.followed) {
            (true, _) => String::new(),
            (false, Some(hint)) => first_word(hint),
            (false, None) => self.history.next_hint_token(),
        }
    }
}

pub fn build(
    shared: &EditorShared,
    history_file: Option<PathBuf>,
    bindings: &[(Key, String)],
    style: EditStyle,
    share: bool,
) -> Result<Reedline, ShellError> {
    let session = Reedline::create_history_session_id();
    let theme = shared
        .theme
        .read()
        .map(|theme| *theme)
        .unwrap_or(crate::theme::Theme::DARK);
    let mut editor = Reedline::create()
        .with_highlighter(Box::new(ShellHighlighter {
            commands: shared.commands.clone(),
            cwd: Arc::clone(&shared.cwd),
            typed: Arc::clone(&shared.typed),
            theme: Arc::clone(&shared.theme),
            completion: Arc::clone(&shared.completion),
        }))
        .with_hinter(hinter(&theme))
        .with_validator(Box::new(ShellValidator))
        .with_completer(Box::new(ShellCompleter {
            commands: shared.commands.clone(),
            state: Arc::clone(&shared.completion),
            plugins: Arc::clone(&shared.plugins),
        }))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(
            snippet::NextBlank::new(Arc::clone(&shared.snippet)),
        )))
        .with_menu(completion_menu(&theme))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(AbbrCursor::new(
            Arc::clone(&shared.completion),
        ))))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(
            indent::LineFix::dedent(),
        )))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(
            indent::LineFix::indent(),
        )))
        .with_quick_completions(true)
        .with_partial_completions(true)
        .with_edit_mode(edit_mode(style, bindings))
        .with_cursor_config(CursorConfig {
            vi_insert: Some(SetCursorStyle::BlinkingBar),
            vi_normal: Some(SetCursorStyle::SteadyBlock),
            ..CursorConfig::default()
        })
        .with_history_session_id(session)
        // ` secret-command`: a leading space keeps a line out of history.
        .with_history_exclusion_prefix(Some(" ".to_owned()))
        // A paste arrives as one insert: not auto-paired, not run line by line.
        .use_bracketed_paste(true);
    if let Some(file) = history_file {
        // With the session's start time, Up shows this tab's commands and
        // those from before it opened; without it, every tab's at once.
        let opened = (!share).then(reedline::HistoryTimestamp::now);
        let inner = history::open(&file, session, opened)?;
        editor = editor.with_history(Box::new(history::NoSecrets {
            inner,
            secrets: Arc::clone(&shared.secrets),
        }));
    }
    Ok(editor)
}

#[cfg(test)]
mod tests {

    #[test]
    fn shifted_letters_match_what_the_editor_looks_up() {
        let key: Key = "alt-shift-c".parse().unwrap();
        assert_eq!(
            to_reedline(key),
            (KeyModifiers::ALT | KeyModifiers::SHIFT, KeyCode::Char('c'))
        );
    }

    #[test]
    fn what_followed_the_last_command_wins_here_first() {
        let follows = super::Follows {
            last: None,
            next: vec![
                ("git push".to_owned(), Some("/b".to_owned())),
                ("git pull".to_owned(), Some("/a".to_owned())),
            ],
        };
        assert_eq!(follows.hint("git p", "/a").as_deref(), Some("ull"));
        assert_eq!(follows.hint("git p", "/c").as_deref(), Some("ush"));
        assert_eq!(follows.hint("git push", "/b"), None);
        assert_eq!(super::first_word("  status --short"), "  status");
    }

    #[test]
    fn history_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-private-{}", std::process::id())),
        );
        let file = dir.join("h/history.db");
        keep_private(&file);
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        let wal = dir.join("h/history.db-wal");
        std::fs::write(&wal, "").unwrap();
        std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        keep_private(&file);
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&wal), 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }
    use super::*;

    #[test]
    fn edit_style_from_config() {
        let vi = Config::parse("[editor]\nmode = \"vi\"\n").unwrap();
        assert_eq!(EditStyle::from_config(&vi), EditStyle::Vi);
        assert_eq!(EditStyle::from_config(&Config::default()), EditStyle::Emacs);
    }

    #[test]
    fn plain_esc_stays_with_vi_insert_mode() {
        let esc: Key = "esc".parse().unwrap();
        let alt_s: Key = "alt-s".parse().unwrap();
        assert!(is_plain_esc(&esc));
        assert!(!is_plain_esc(&alt_s));
    }
}

/// The name of [`AbbrCursor`].
pub const ABBR_CURSOR_MENU: &str = "hzksh_abbr_cursor";

/// A menu that never shows: right after a space expands an abbreviation
/// with a cursor mark, it puts the cursor on the mark and removes it.
/// Working as a menu keeps this inside the editor, so keys typed right
/// after the space are not lost.
pub struct AbbrCursor {
    settings: reedline::MenuSettings,
    state: Arc<RwLock<complete::CompletionState>>,
    active: bool,
}

impl AbbrCursor {
    pub fn new(state: Arc<RwLock<complete::CompletionState>>) -> AbbrCursor {
        AbbrCursor {
            settings: reedline::MenuSettings::default().with_name(ABBR_CURSOR_MENU),
            state,
            active: false,
        }
    }
}

/// Where the cursor goes after `expansions` filled the text before
/// `cursor`: the text without the mark and the mark's place.
pub fn place_cursor(text: &str, cursor: usize, expansions: &[String]) -> Option<(String, usize)> {
    let before = text.get(..cursor)?;
    expansions.iter().find_map(|expansion| {
        let mark = crate::builtins::cursor_mark(expansion)?;
        let inserted = format!("{expansion} ");
        if !before.ends_with(&inserted) {
            return None;
        }
        let at = cursor - inserted.len() + mark;
        let mut changed = text.to_owned();
        changed.remove(at);
        Some((changed, at))
    })
}

impl reedline::Menu for AbbrCursor {
    fn settings(&self) -> &reedline::MenuSettings {
        &self.settings
    }
    fn is_active(&self) -> bool {
        self.active
    }
    fn set_active(&mut self, active: bool) {
        self.active = active;
    }
    fn clear_input(&mut self) {}
    fn menu_event(&mut self, event: reedline::MenuEvent) {
        self.handle_menu_event(&event);
    }
    fn can_quick_complete(&self) -> bool {
        true
    }
    fn can_partially_complete(
        &mut self,
        _: bool,
        _: &mut reedline::Editor,
        _: &mut dyn reedline::Completer,
    ) -> bool {
        false
    }
    fn update_values(&mut self, editor: &mut reedline::Editor, _: &mut dyn reedline::Completer) {
        self.active = false;
        let Ok(state) = self.state.read() else {
            return;
        };
        let text = editor.get_buffer().to_owned();
        let cursor = editor.line_buffer().insertion_point();
        let Some((changed, at)) = place_cursor(&text, cursor, &state.cursor_expansions) else {
            return;
        };
        editor.edit_buffer(
            |buffer| {
                buffer.set_buffer(changed);
                buffer.set_insertion_point(at);
            },
            reedline::UndoBehavior::CreateUndoPoint,
        );
    }
    fn reset_position(&mut self) {}
    fn update_working_details(
        &mut self,
        _: &mut reedline::Editor,
        _: &mut dyn reedline::Completer,
        _: &reedline::Painter,
    ) {
    }
    fn replace_in_buffer(&self, _: &mut reedline::Editor) {}
    fn menu_required_lines(&self, _: u16) -> u16 {
        0
    }
    fn menu_string(&self, _: u16, _: bool) -> String {
        String::new()
    }
    fn min_rows(&self) -> u16 {
        0
    }
    fn get_values(&self) -> &[reedline::Suggestion] {
        &[]
    }
}

#[cfg(test)]
mod abbr_cursor_tests {
    use super::place_cursor;

    #[test]
    fn the_mark_goes_and_the_cursor_takes_its_place() {
        let expansions = vec!["git commit -m \"%\"".to_owned()];
        let text = "sudo git commit -m \"%\" ";
        let (changed, at) = place_cursor(text, text.len(), &expansions).unwrap();
        assert_eq!(changed, "sudo git commit -m \"\" ");
        assert_eq!(&changed[..at], "sudo git commit -m \"");
        assert!(place_cursor("echo hi ", 8, &expansions).is_none());
    }

    #[test]
    fn a_corrupt_history_is_moved_aside_and_a_new_one_starts() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-corrupt-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("history.db");
        let garbage = "not a database, ".repeat(64);
        std::fs::write(&file, &garbage).unwrap();
        let shared = super::EditorShared {
            commands: Default::default(),
            cwd: std::sync::Arc::new(std::sync::RwLock::new(dir.to_path_buf())),
            completion: Default::default(),
            plugins: std::sync::Arc::new(crate::plugin_host::PluginHost::empty()),
            typed: Default::default(),
            theme: std::sync::Arc::new(std::sync::RwLock::new(crate::theme::Theme::DARK)),
            snippet: Default::default(),
            secrets: Default::default(),
        };
        let style = super::EditStyle::from_config(&Default::default());
        assert!(super::build(&shared, Some(file.clone()), &[], style, false).is_ok());
        let aside: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("history.db.corrupt-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read_to_string(aside[0].path()).unwrap(), garbage);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
