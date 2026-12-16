//! Line editor: reedline with hzksh's highlighter, hints, history and keys.

pub mod commands;
pub mod complete;
pub mod highlight;

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use hzksh_api::{Key, KeyCode as ApiKey};
use reedline::{
    ColumnarMenu, CwdAwareHinter, Emacs, KeyCode, KeyModifiers, Keybindings, MenuBuilder, Reedline,
    ReedlineEvent, ReedlineMenu, SqliteBackedHistory, ValidationResult, Validator,
    default_emacs_keybindings,
};

use crate::ShellError;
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
        ApiKey::Char(c) if key.shift => KeyCode::Char(c.to_ascii_uppercase()),
        ApiKey::Char(c) => KeyCode::Char(c),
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
}

pub fn history_path(home: Option<&str>) -> Option<PathBuf> {
    let data = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(data.join("hzksh/history.db"))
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

/// Base keymap: emacs, Tab completion, plus host commands for plugin and
/// user bindings.
pub fn keybindings(bindings: &[(Key, String)]) -> Keybindings {
    let mut keys = default_emacs_keybindings();
    keys.add_binding(
        KeyModifiers::NONE,
        KeyCode::Tab,
        ReedlineEvent::UntilFound(vec![
            ReedlineEvent::Menu(COMPLETION_MENU.to_owned()),
            ReedlineEvent::MenuNext,
        ]),
    );
    keys.add_binding(
        KeyModifiers::SHIFT,
        KeyCode::BackTab,
        ReedlineEvent::MenuPrevious,
    );
    for (key, host_command) in bindings {
        let (modifiers, code) = to_reedline(*key);
        let host = ReedlineEvent::ExecuteHostCommand(host_command.clone());
        let event = match menu_event(code, modifiers) {
            Some(menu) => ReedlineEvent::UntilFound(vec![menu, host]),
            None => host,
        };
        keys.add_binding(modifiers, code, event);
    }
    keys
}

pub fn build(
    shared: &EditorShared,
    history_file: Option<PathBuf>,
    bindings: &[(Key, String)],
) -> Result<Reedline, ShellError> {
    let session = Reedline::create_history_session_id();
    let mut editor = Reedline::create()
        .with_highlighter(Box::new(ShellHighlighter {
            commands: shared.commands.clone(),
            cwd: Arc::clone(&shared.cwd),
            typed: Arc::clone(&shared.typed),
        }))
        .with_hinter(Box::new(
            CwdAwareHinter::default().with_style(nu_ansi_term::Color::Fixed(242).normal()),
        ))
        .with_validator(Box::new(ShellValidator))
        .with_completer(Box::new(ShellCompleter {
            commands: shared.commands.clone(),
            state: Arc::clone(&shared.completion),
            plugins: Arc::clone(&shared.plugins),
        }))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(
            ColumnarMenu::default()
                .with_name(COMPLETION_MENU)
                .with_marker("❯ ")
                .with_description_text_style(nu_ansi_term::Color::Fixed(244).normal()),
        )))
        .with_quick_completions(true)
        .with_partial_completions(true)
        .with_edit_mode(Box::new(Emacs::new(keybindings(bindings))))
        .with_history_session_id(session);
    if let Some(file) = history_file {
        let history =
            SqliteBackedHistory::with_file(file, session, Some(reedline::HistoryTimestamp::now()))
                .map_err(|error| ShellError::new("HISTORY_UNAVAILABLE", error.to_string()))?;
        editor = editor.with_history(Box::new(history));
    }
    Ok(editor)
}
