//! A list to choose from, drawn by the shell in the theme's colors: the
//! interactive search behind history, file and directory keys.

/// One choice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PickItem {
    /// What the pick gives back, and what the query matches.
    pub value: String,
    /// Shown muted at the right: when it ran, how long it took.
    pub detail: String,
    /// Bit `n` set: the item passes filter `n` of [`Pick::filters`].
    pub tags: u8,
}

impl PickItem {
    /// An item with no detail and no tags.
    pub fn new(value: impl Into<String>) -> PickItem {
        PickItem {
            value: value.into(),
            ..PickItem::default()
        }
    }
}

/// A filter turned on and off with Ctrl and its key while picking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickFilter {
    /// The letter pressed with Ctrl.
    pub key: char,
    /// Its name in the help line: `dir`, `session`.
    pub label: String,
}

/// What to pick from and how.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pick {
    /// Shown before the query.
    pub title: String,
    /// The query the search starts with.
    pub query: String,
    /// Best first when nothing is typed.
    pub items: Vec<PickItem>,
    /// Tab marks several items.
    pub multi: bool,
    /// Values are paths: the start of the selected file (or the list of a
    /// directory) shows beside the list.
    pub preview: bool,
    /// Up to 8 filters, each for one bit of [`PickItem::tags`].
    pub filters: Vec<PickFilter>,
    /// Shift+Del takes the selected item out of the list; see
    /// [`crate::Shell::pick_removing`].
    pub removable: bool,
}

/// The lines shown beside the list for a value (a diff, a log).
pub type PickPreview<'a> = &'a dyn Fn(&str) -> Vec<String>;

/// A key the caller acts on besides Enter: pressing it closes the list;
/// see [`crate::Shell::pick_with_actions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickActionKey {
    /// Alt and a lower-case letter.
    Alt(char),
    /// Del; Shift+Del still takes items out of a removable list.
    Delete,
    /// Backspace with nothing typed.
    BackspaceEmpty,
}

/// One such key and what it does, for the keys line ("editor", "copy").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickAction {
    /// The key.
    pub key: PickActionKey,
    /// What it does, in the keys line.
    pub label: String,
}

impl PickAction {
    /// `key` doing `label`.
    pub fn new(key: PickActionKey, label: impl Into<String>) -> PickAction {
        PickAction {
            key,
            label: label.into(),
        }
    }
}

/// What closed the list: Enter (`action` is `None`) or one of the
/// caller's keys (its index), with the chosen values (none when the list
/// was empty after filtering).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    /// The index of the action whose key closed the list; `None` for Enter.
    pub action: Option<usize>,
    /// The chosen values.
    pub values: Vec<String>,
}

/// One command of the history with what is known about its run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryEntry {
    /// Its number, as `history` shows it.
    pub number: Option<i64>,
    /// The command line.
    pub command: String,
    /// The directory it ran in.
    pub cwd: Option<String>,
    /// When it started, in milliseconds since 1970.
    pub started: Option<i64>,
    /// How long it ran, in milliseconds.
    pub duration: Option<u64>,
    /// Its exit status.
    pub status: Option<i64>,
    /// The shell session that ran it.
    pub session: Option<i64>,
}
