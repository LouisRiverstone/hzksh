//! The shell's own picker: a list that filters as you type, drawn under
//! the prompt in the theme's colors. History, file and directory keys use
//! it when no external finder is installed.

use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::{cursor, queue, terminal};
use hzksh_api::ui::{Colors, Role};
use hzksh_api::{Pick, PickFilter, PickItem};
use unicode_width::UnicodeWidthChar;

/// The share of the screen the list takes, like a drawer under the prompt.
const HEIGHT_PERCENT: u16 = 40;
const MIN_HEIGHT: u16 = 8;
/// The preview only goes next to the list on a wide terminal.
const PREVIEW_MIN_WIDTH: u16 = 100;
/// How much of a file the preview reads.
const PREVIEW_BYTES: usize = 16 * 1024;
const PREVIEW_DIR_ENTRIES: usize = 200;

/// Shows `pick` under the prompt and returns the chosen values; `None`
/// when closed with Esc, or when the terminal cannot show it.
pub fn run(pick: Pick, cwd: &Path) -> Option<Vec<String>> {
    run_removing(pick, cwd).0
}

/// The lines to show beside the list for a value, given by the caller
/// (a diff, a log) instead of the start of a file.
pub type Preview<'a> = &'a dyn Fn(&str) -> Vec<String>;

/// Like [`run`], with `preview` giving what shows beside the list. Lines
/// starting with `+`, `-` or `@@` are colored as in a diff.
pub fn run_with_preview(pick: Pick, cwd: &Path, preview: Preview<'_>) -> Option<Vec<String>> {
    run_inner(pick, cwd, Some(preview), &[]).0
}

/// Like [`run`], also giving the items taken out with Shift+Del.
pub fn run_removing(pick: Pick, cwd: &Path) -> (Option<Vec<String>>, Vec<String>) {
    let (chosen, removed, _) = run_inner(pick, cwd, None, &[]);
    (chosen, removed)
}

/// Whether a builtin with these streams can open the picker: its input,
/// output and errors are the terminal. Piped or redirected, it prints.
pub fn at_terminal(io: &crate::exec::redirect::StdIo) -> bool {
    use crate::exec::redirect::Io;
    use std::io::IsTerminal;
    io.streams
        .0
        .iter()
        .enumerate()
        .all(|(at, stream)| match stream {
            Io::Fd(fd) => fd.is_terminal(),
            Io::Inherit => match at {
                0 => std::io::stdin().is_terminal(),
                1 => std::io::stdout().is_terminal(),
                _ => std::io::stderr().is_terminal(),
            },
        })
}

/// A key the caller acts on besides Enter: pressing it closes the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKey {
    /// Alt and a lower-case letter.
    Alt(char),
    /// Del; Shift+Del still takes items out of a removable list.
    Delete,
    /// Backspace with nothing typed.
    BackspaceEmpty,
}

/// One such key and what it does, for the keys line ("editor", "copy").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub key: ActionKey,
    pub label: String,
}

impl Action {
    pub fn new(key: ActionKey, label: impl Into<String>) -> Action {
        Action {
            key,
            label: label.into(),
        }
    }
}

/// What closed the list: Enter (`action` is `None`) or one of the
/// caller's keys (its index), with the chosen values (none when the list
/// was empty after filtering).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub action: Option<usize>,
    pub values: Vec<String>,
}

/// Like [`run`], with `actions` as more keys that close the list, and an
/// optional preview as in [`run_with_preview`].
pub fn run_with_actions(
    pick: Pick,
    cwd: &Path,
    custom: Option<Preview<'_>>,
    actions: &[Action],
) -> Option<Chosen> {
    let (values, _, action) = run_inner(pick, cwd, custom, actions);
    let values = values?;
    Some(Chosen { action, values })
}

fn run_inner(
    pick: Pick,
    cwd: &Path,
    custom: Option<Preview<'_>>,
    actions: &[Action],
) -> (Option<Vec<String>>, Vec<String>, Option<usize>) {
    use std::io::IsTerminal;
    if pick.items.is_empty() || !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal()
    {
        return (None, Vec::new(), None);
    }
    let colors = crate::theme::current_theme().colors(crate::error::no_color_unset());
    let mut state = State::new(pick);
    state.actions = actions.to_vec();
    if terminal::enable_raw_mode().is_err() {
        return (None, Vec::new(), None);
    }
    let result = session(&mut state, &colors, cwd, custom);
    let _ = terminal::disable_raw_mode();
    (result, state.removed, state.action)
}

fn session(
    state: &mut State,
    colors: &Colors,
    cwd: &Path,
    custom: Option<Preview<'_>>,
) -> Option<Vec<String>> {
    // What the caller's preview gave for each value, asked once.
    let mut previews: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let mut out = std::io::stderr();
    let (column, _) = cursor::position().ok()?;
    let (mut columns, rows) = terminal::size().ok()?;
    let height = (rows * HEIGHT_PERCENT / 100)
        .max(MIN_HEIGHT)
        .min(rows.saturating_sub(1))
        .max(3);
    // Room under the prompt line: near the bottom, the screen scrolls up.
    let _ = write!(out, "{}", "\r\n".repeat(usize::from(height)));
    let _ = queue!(out, cursor::MoveUp(height), cursor::Hide);
    let _ = out.flush();
    let (_, top) = cursor::position().ok()?;
    let mut pictures = Pictures::default();
    let answer = loop {
        let shown = custom.and_then(|preview| {
            let found = state.matches.get(state.selected)?;
            let value = state.entries[found.index].item.value.clone();
            Some(
                previews
                    .entry(value.clone())
                    .or_insert_with(|| preview(&value))
                    .clone(),
            )
        });
        let frame = draw(state, colors, cwd, columns, height, shown);
        let _ = queue!(out, cursor::MoveTo(0, top + 1));
        let _ = out.write_all(frame.as_bytes());
        if custom.is_none() {
            pictures.show(&mut out, state, cwd, columns, height, top);
        }
        let _ = out.flush();
        match event::read() {
            Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => match state.key(key) {
                Step::Stay => {}
                Step::Done(answer) => break answer,
            },
            Ok(Event::Resize(width, _)) => columns = width,
            Ok(_) => {}
            Err(_) => break None,
        }
    };
    if let Some(protocol) = pictures.protocol {
        let _ = out.write_all(crate::images::clear(protocol).as_bytes());
    }
    let _ = queue!(
        out,
        cursor::MoveTo(0, top + 1),
        terminal::Clear(terminal::ClearType::FromCursorDown),
        cursor::MoveTo(column, top),
        cursor::Show
    );
    let _ = out.flush();
    answer
}

/// The picture of the selected file in the preview, drawn over the
/// preview's blank lines after each frame. The protocol is asked of the
/// terminal the first time a picture is selected; each file's escape
/// sequence is kept, so moving back to it does not decode it again.
#[derive(Default)]
struct Pictures {
    protocol: Option<crate::images::Protocol>,
    drawn: std::collections::HashMap<std::path::PathBuf, Option<String>>,
}

impl Pictures {
    fn show(
        &mut self,
        out: &mut impl Write,
        state: &State,
        cwd: &Path,
        columns: u16,
        height: u16,
        top: u16,
    ) {
        use crate::images::Protocol;
        if !state.preview || columns < PREVIEW_MIN_WIDTH {
            return;
        }
        if let Some(protocol) = self.protocol {
            let _ = out.write_all(crate::images::clear(protocol).as_bytes());
        }
        let Some(found) = state.matches.get(state.selected) else {
            return;
        };
        let path = cwd.join(&state.entries[found.index].item.value);
        if !is_picture(&path) {
            return;
        }
        let protocol = *self
            .protocol
            .get_or_insert_with(|| crate::images::protocol(&|name| std::env::var(name).ok(), true));
        if protocol == Protocol::None {
            return;
        }
        let list_width = usize::from(columns) / 2;
        let width = usize::from(columns).saturating_sub(list_width + 3);
        // Under the line that names the picture, above the keys line.
        let rows = usize::from(height).saturating_sub(4).max(1);
        let sequence = self.drawn.entry(path.clone()).or_insert_with(|| {
            let bytes = picture_bytes(&path)?;
            crate::images::draw(protocol, &bytes, width, rows)
        });
        let Some(sequence) = sequence else {
            return;
        };
        let column = u16::try_from(list_width + 2).unwrap_or(u16::MAX);
        let _ = queue!(out, cursor::MoveTo(column, top + 3));
        let _ = out.write_all(sequence.as_bytes());
    }
}

fn is_picture(path: &Path) -> bool {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "pdf"
    )
}

/// The bytes to draw: the file itself, or a PDF's first page.
fn picture_bytes(path: &Path) -> Option<Vec<u8>> {
    let is_pdf = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
    match is_pdf {
        true => crate::images::pdf_page(path),
        false => std::fs::read(path).ok(),
    }
}

struct Entry {
    item: PickItem,
    /// The value lowercased one character at a time, so positions line up.
    lower: Vec<char>,
}

struct Match {
    index: usize,
    score: i64,
    /// Matched characters of the value, for highlighting.
    positions: Vec<usize>,
}

enum Step {
    Stay,
    Done(Option<Vec<String>>),
}

struct State {
    title: String,
    query: String,
    entries: Vec<Entry>,
    filters: Vec<PickFilter>,
    /// Bits of the filters turned on.
    active: u8,
    multi: bool,
    preview: bool,
    marked: Vec<bool>,
    matches: Vec<Match>,
    selected: usize,
    /// First match shown.
    offset: usize,
    /// Rows of the list, set by the last draw.
    page: usize,
    /// Shift+Del takes items out, kept here.
    removable: bool,
    removed: Vec<String>,
    /// The caller's keys, and the one that closed the list.
    actions: Vec<Action>,
    action: Option<usize>,
}

impl State {
    fn new(pick: Pick) -> State {
        let entries: Vec<Entry> = pick
            .items
            .into_iter()
            .map(|item| Entry {
                lower: item.value.chars().map(lowercase).collect(),
                item,
            })
            .collect();
        let mut state = State {
            title: pick.title,
            query: pick.query,
            marked: vec![false; entries.len()],
            entries,
            filters: pick.filters,
            active: 0,
            multi: pick.multi,
            preview: pick.preview,
            matches: Vec::new(),
            selected: 0,
            offset: 0,
            page: 1,
            removable: pick.removable,
            removed: Vec::new(),
            actions: Vec::new(),
            action: None,
        };
        state.refilter();
        state
    }

    /// Matches the query against every entry the filters let through:
    /// each word must match, best score first, then the given order.
    fn refilter(&mut self) {
        let terms: Vec<Vec<char>> = self
            .query
            .split_whitespace()
            .map(|term| term.chars().collect())
            .collect();
        // Smart case: an upper-case letter in the query makes it exact.
        let exact = self.query.chars().any(char::is_uppercase);
        let active = self.active;
        self.matches = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.item.tags & active == active)
            .filter_map(|(index, entry)| {
                let original: Vec<char>;
                let text: &[char] = match exact {
                    true => {
                        original = entry.item.value.chars().collect();
                        &original
                    }
                    false => &entry.lower,
                };
                let mut score = 0;
                let mut positions = Vec::new();
                for term in &terms {
                    let (points, found) = score_term(text, term)?;
                    score += points;
                    positions.extend(found);
                }
                positions.sort_unstable();
                positions.dedup();
                Some(Match {
                    index,
                    score,
                    positions,
                })
            })
            .collect();
        self.matches
            .sort_by(|a, b| b.score.cmp(&a.score).then(a.index.cmp(&b.index)));
        self.selected = 0;
        self.offset = 0;
    }

    fn step(&mut self, by: isize) {
        let last = self.matches.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(by).min(last);
        if self.selected < self.offset {
            self.offset = self.selected;
        }
        if self.selected >= self.offset + self.page {
            self.offset = self.selected + 1 - self.page;
        }
    }

    /// Takes the selected item out of the list, keeping the place.
    fn remove_selected(&mut self) {
        let Some(found) = self.matches.get(self.selected) else {
            return;
        };
        let index = found.index;
        let entry = self.entries.remove(index);
        self.marked.remove(index);
        self.removed.push(entry.item.value);
        let (selected, offset) = (self.selected, self.offset);
        self.refilter();
        self.selected = selected.min(self.matches.len().saturating_sub(1));
        self.offset = offset.min(self.selected);
    }

    fn chosen(&self) -> Option<Vec<String>> {
        let marked: Vec<String> = self
            .entries
            .iter()
            .zip(&self.marked)
            .filter(|(_, marked)| **marked)
            .map(|(entry, _)| entry.item.value.clone())
            .collect();
        if !marked.is_empty() {
            return Some(marked);
        }
        let found = self.matches.get(self.selected)?;
        Some(vec![self.entries[found.index].item.value.clone()])
    }

    /// The caller's key `key` is, if any.
    fn action_for(&self, key: KeyEvent) -> Option<usize> {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        self.actions.iter().position(|action| match action.key {
            ActionKey::Alt(letter) => {
                alt && matches!(key.code, KeyCode::Char(c) if lowercase(c) == letter)
            }
            ActionKey::Delete => key.code == KeyCode::Delete && !shift,
            ActionKey::BackspaceEmpty => key.code == KeyCode::Backspace && self.query.is_empty(),
        })
    }

    fn key(&mut self, key: KeyEvent) -> Step {
        if let Some(at) = self.action_for(key) {
            self.action = Some(at);
            return Step::Done(Some(self.chosen().unwrap_or_default()));
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let page = isize::try_from(self.page).unwrap_or(1);
        match key.code {
            KeyCode::Esc => return Step::Done(None),
            KeyCode::Char('c' | 'g') if ctrl => return Step::Done(None),
            KeyCode::Enter => {
                if let Some(chosen) = self.chosen() {
                    return Step::Done(Some(chosen));
                }
            }
            KeyCode::Delete if self.removable && key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.remove_selected();
            }
            KeyCode::Up => self.step(-1),
            KeyCode::Char('p' | 'k') if ctrl => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::Char('n' | 'j') if ctrl => self.step(1),
            KeyCode::PageUp => self.step(-page),
            KeyCode::PageDown => self.step(page),
            KeyCode::Tab | KeyCode::BackTab if self.multi => {
                if let Some(found) = self.matches.get(self.selected) {
                    let mark = &mut self.marked[found.index];
                    *mark = !*mark;
                }
                self.step(match key.code {
                    KeyCode::BackTab => -1,
                    _ => 1,
                });
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.refilter();
            }
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.refilter();
            }
            KeyCode::Char('w') if ctrl => {
                let kept = self.query.trim_end().rfind(' ').map_or(0, |at| at + 1);
                self.query.truncate(kept);
                self.refilter();
            }
            KeyCode::Char(c) if ctrl => {
                if let Some(bit) = self.filters.iter().position(|f| f.key == c) {
                    self.active ^= 1 << bit;
                    self.refilter();
                }
            }
            KeyCode::Char(c) if !alt => {
                self.query.push(c);
                self.refilter();
            }
            _ => {}
        }
        Step::Stay
    }
}

fn lowercase(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Where `term` matches `text` in order, tightest first: the score
/// favors letters next to each other and at word starts.
fn score_term(text: &[char], term: &[char]) -> Option<(i64, Vec<usize>)> {
    if term.is_empty() {
        return Some((0, Vec::new()));
    }
    let mut wanted = 0;
    let mut end = None;
    for (at, c) in text.iter().enumerate() {
        if *c == term[wanted] {
            wanted += 1;
            if wanted == term.len() {
                end = Some(at);
                break;
            }
        }
    }
    let end = end?;
    // Back from the end: the shortest span holding the term.
    let mut left = term.len();
    let mut start = end;
    for at in (0..=end).rev() {
        if text[at] == term[left - 1] {
            left -= 1;
            if left == 0 {
                start = at;
                break;
            }
        }
    }
    let mut positions = Vec::with_capacity(term.len());
    let mut wanted = term.iter();
    let mut next = wanted.next();
    for (at, c) in text.iter().enumerate().skip(start) {
        if next == Some(c) {
            positions.push(at);
            next = wanted.next();
        }
    }
    let mut score = 0i64;
    let mut previous: Option<usize> = None;
    for &at in &positions {
        score += 16;
        let word_start = at == 0 || !text[at - 1].is_alphanumeric();
        if word_start {
            score += 8;
        }
        match previous {
            Some(before) if at == before + 1 => score += 12,
            Some(before) => score -= i64::try_from(at - before - 1).unwrap_or(0).min(8),
            None => {}
        }
        previous = Some(at);
    }
    Some((score, positions))
}

/// `text` cut to `width` columns, with `…` when cut, and its width.
/// Control characters show as spaces.
fn fit(text: &str, width: usize) -> (String, usize) {
    let clean = |c: char| match c.is_control() {
        true => ' ',
        false => c,
    };
    let total: usize = text.chars().map(|c| clean(c).width().unwrap_or(0)).sum();
    if total <= width {
        return (text.chars().map(clean).collect(), total);
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars().map(clean) {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    if width > 0 {
        out.push('…');
        used += 1;
    }
    (out, used)
}

/// A painted run of text: foreground role, bold, on the selection.
fn paint(colors: &Colors, role: Option<Role>, bold: bool, selected: bool, text: &str) -> String {
    if !colors.enabled() || text.is_empty() {
        return text.to_owned();
    }
    let mut sgr = Vec::new();
    if bold {
        sgr.push("1".to_owned());
    }
    if let Some(role) = role {
        sgr.push(colors.sgr(role).to_owned());
    }
    if selected {
        sgr.push(colors.sgr(Role::Selection).to_owned());
    }
    match sgr.is_empty() {
        true => text.to_owned(),
        false => format!("\x1b[{}m{text}\x1b[0m", sgr.join(";")),
    }
}

/// One frame: the query line, the list (with the preview beside it) and
/// the keys line, `height` lines from the line under the prompt.
fn draw(
    state: &mut State,
    colors: &Colors,
    cwd: &Path,
    columns: u16,
    height: u16,
    custom: Option<Vec<String>>,
) -> String {
    let width = usize::from(columns);
    let rows = usize::from(height).saturating_sub(2).max(1);
    state.page = rows;
    let mut frame = String::new();
    // The query line.
    let title = format!("{} ", state.title);
    let count = format!("{}/{}", state.matches.len(), state.entries.len());
    let on: Vec<&str> = state
        .filters
        .iter()
        .enumerate()
        .filter(|(bit, _)| state.active & (1 << bit) != 0)
        .map(|(_, filter)| filter.label.as_str())
        .collect();
    let right = match on.is_empty() {
        true => count.clone(),
        false => format!("{}  {count}", on.join(" ")),
    };
    let forgotten = match state.removed.len() {
        0 => String::new(),
        1 => "1 forgotten  ".to_owned(),
        n => format!("{n} forgotten  "),
    };
    let right = format!("{forgotten}{right}");
    let (query, query_width) = fit(
        &state.query,
        width.saturating_sub(title.chars().count() + right.chars().count() + 3),
    );
    let used = title.chars().count() + query_width + 1;
    let gap = width.saturating_sub(used + right.chars().count());
    let filters_text = match on.is_empty() {
        true => String::new(),
        false => paint(
            colors,
            Some(Role::Accent),
            false,
            false,
            &format!("{}  ", on.join(" ")),
        ),
    };
    let _ = write!(
        frame,
        "{}{query}{}{}{filters_text}{}\x1b[K\r\n",
        paint(colors, Some(Role::Accent), true, false, &title),
        match colors.enabled() {
            true => "\x1b[7m \x1b[0m".to_owned(),
            false => "_".to_owned(),
        },
        " ".repeat(gap),
        paint(
            colors,
            Some(Role::Muted),
            false,
            false,
            &format!("{forgotten}{count}")
        ),
    );
    // The list, and the preview to its right.
    let colored = custom.is_some();
    let preview = (state.preview || colored) && columns >= PREVIEW_MIN_WIDTH;
    let list_width = match preview {
        true => width / 2,
        false => width,
    };
    let preview_lines = match (preview, custom) {
        (true, Some(lines)) => lines,
        (true, None) => state
            .matches
            .get(state.selected)
            .map(|found| preview_of(&cwd.join(&state.entries[found.index].item.value), rows))
            .unwrap_or_default(),
        (false, _) => Vec::new(),
    };
    for row in 0..rows {
        let shown = state.offset + row;
        let line_width = match state.matches.get(shown) {
            Some(found) => {
                let selected = shown == state.selected;
                let entry = &state.entries[found.index];
                let marked = state.marked[found.index];
                write_row(
                    &mut frame, colors, entry, found, selected, marked, list_width,
                )
            }
            None => 0,
        };
        if preview {
            frame.push_str(&" ".repeat(list_width.saturating_sub(line_width)));
            frame.push_str(&paint(colors, Some(Role::Muted), false, false, "│ "));
            let text = preview_lines.get(row).map_or("", String::as_str);
            let (text, _) = fit(text, width.saturating_sub(list_width + 3));
            let role = match colored {
                true if text.starts_with("+++") || text.starts_with("---") => Some(Role::Muted),
                true if text.starts_with('+') => Some(Role::Ok),
                true if text.starts_with('-') => Some(Role::Error),
                true if text.starts_with("@@") => Some(Role::Accent),
                _ => None,
            };
            match role {
                Some(role) => frame.push_str(&paint(colors, Some(role), false, false, &text)),
                None => frame.push_str(&text),
            }
        }
        frame.push_str("\x1b[K\r\n");
    }
    // The keys.
    let mut help = String::from("↑↓ move  Enter choose");
    if state.multi {
        help.push_str("  Tab mark");
    }
    for action in &state.actions {
        let key = match action.key {
            ActionKey::Alt(letter) => format!("Alt+{}", letter.to_ascii_uppercase()),
            ActionKey::Delete => "Del".to_owned(),
            ActionKey::BackspaceEmpty => "Backspace".to_owned(),
        };
        let _ = write!(help, "  {key} {}", action.label);
    }
    for filter in &state.filters {
        let _ = write!(
            help,
            "  Ctrl+{} {}",
            filter.key.to_ascii_uppercase(),
            filter.label
        );
    }
    help.push_str("  Esc close");
    let (help, _) = fit(&help, width);
    let _ = write!(
        frame,
        "{}\x1b[K",
        paint(colors, Some(Role::Muted), false, false, &help)
    );
    frame
}

/// Writes one item of the list; returns the columns it took.
fn write_row(
    frame: &mut String,
    colors: &Colors,
    entry: &Entry,
    found: &Match,
    selected: bool,
    marked: bool,
    width: usize,
) -> usize {
    let pointer = match (selected, colors.enabled()) {
        (true, true) => "▌",
        (true, false) => ">",
        (false, _) => " ",
    };
    let mark = match marked {
        true => "+",
        false => " ",
    };
    frame.push_str(&paint(colors, Some(Role::Accent), true, selected, pointer));
    frame.push_str(&paint(colors, Some(Role::Accent), true, selected, mark));
    let shown = entry.item.value.replace('\n', " ↵ ");
    // The detail takes what the value leaves, and at least half the row.
    let value_width = fit(&shown, width / 2).1;
    let (detail, detail_width) = fit(
        &entry.item.detail.replace('\n', " ↵ "),
        width.saturating_sub(4 + value_width),
    );
    let room = width.saturating_sub(2 + detail_width + 2 * usize::from(!detail.is_empty()));
    let (text, text_width) = fit(&shown, room);
    // Highlight matched characters; a multi-line value shifts after its
    // first line, which keeps the rest plain.
    let one_line = !entry.item.value.contains('\n');
    let mut run = String::new();
    let mut run_hit = false;
    for (at, c) in text.chars().enumerate() {
        let hit = one_line && found.positions.binary_search(&at).is_ok();
        if hit != run_hit && !run.is_empty() {
            frame.push_str(&paint_text(colors, run_hit, selected, &run));
            run.clear();
        }
        run_hit = hit;
        run.push(c);
    }
    frame.push_str(&paint_text(colors, run_hit, selected, &run));
    let mut used = 2 + text_width;
    if !detail.is_empty() {
        let gap = width.saturating_sub(used + detail_width);
        frame.push_str(&paint(colors, None, false, selected, &" ".repeat(gap)));
        frame.push_str(&paint(colors, Some(Role::Muted), false, selected, &detail));
        used += gap + detail_width;
    } else if selected {
        let gap = width.saturating_sub(used);
        frame.push_str(&paint(colors, None, false, true, &" ".repeat(gap)));
        used += gap;
    }
    used
}

fn paint_text(colors: &Colors, hit: bool, selected: bool, text: &str) -> String {
    match hit {
        true => paint(colors, Some(Role::Accent), true, selected, text),
        false => paint(colors, None, false, selected, text),
    }
}

/// The first `rows` lines of a text file, or the entries of a directory.
fn preview_of(path: &Path, rows: usize) -> Vec<String> {
    if path.is_dir() {
        let mut names: Vec<String> = std::fs::read_dir(path)
            .map(|read| {
                read.flatten()
                    .take(PREVIEW_DIR_ENTRIES)
                    .map(|entry| {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        match entry.path().is_dir() {
                            true => format!("{name}/"),
                            false => name,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        names.sort_unstable();
        names.truncate(rows);
        return names;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut bytes = vec![0; PREVIEW_BYTES];
    let read = std::io::Read::read(&mut file, &mut bytes).unwrap_or(0);
    bytes.truncate(read);
    // A picture: what it is, and the picture itself under it when the
    // terminal draws pictures.
    if bytes.starts_with(b"\xFF\xD8") && crate::images::info(&bytes).is_none() {
        // A JPEG's size can come after a large EXIF block.
        let mut more = Vec::new();
        let _ =
            std::io::Read::read_to_end(&mut std::io::Read::take(&mut file, 512 * 1024), &mut more);
        bytes.extend(more);
    }
    if let Some(info) = crate::images::info(&bytes) {
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        return vec![crate::images::describe(&info, size)];
    }
    if bytes.starts_with(b"%PDF") {
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        return vec![format!("[PDF, {}]", crate::images::size_text(size))];
    }
    if bytes.contains(&0) {
        return vec!["binary file".to_owned()];
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .take(rows)
        .map(|line| line.replace('\t', "    "))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(values: &[&str]) -> State {
        State::new(Pick {
            items: values.iter().map(|v| PickItem::new(*v)).collect(),
            ..Pick::default()
        })
    }

    fn shown(state: &State) -> Vec<&str> {
        state
            .matches
            .iter()
            .map(|found| state.entries[found.index].item.value.as_str())
            .collect()
    }

    #[test]
    fn every_word_must_match_and_tight_matches_win() {
        let mut picker = state(&["git status", "cargo test", "git stash", "gist"]);
        picker.query = "gst".into();
        picker.refilter();
        // Letters at word starts and next to each other rank first; a
        // match spread over the whole line comes last.
        assert_eq!(
            shown(&picker),
            ["git status", "git stash", "gist", "cargo test"]
        );
        picker.query = "git sta".into();
        picker.refilter();
        assert_eq!(shown(&picker), ["git status", "git stash"]);
        picker.query = "Cargo".into();
        picker.refilter();
        assert!(shown(&picker).is_empty(), "upper case matches exactly");
    }

    #[test]
    fn the_callers_keys_close_the_list_and_say_which() {
        let mut picker = state(&["a", "b"]);
        picker.actions = vec![
            Action::new(ActionKey::Alt('e'), "editor"),
            Action::new(ActionKey::Delete, "unset"),
            Action::new(ActionKey::BackspaceEmpty, "up"),
        ];
        // Typed text is still a query, and Backspace deletes it first.
        picker.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        assert!(matches!(
            picker.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)),
            Step::Stay
        ));
        assert_eq!(picker.action, None);
        let Step::Done(Some(values)) =
            picker.key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::ALT))
        else {
            panic!("Alt+E closes the list");
        };
        assert_eq!((picker.action, values), (Some(0), vec!["a".to_owned()]));
        assert!(matches!(
            picker.key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE)),
            Step::Done(Some(_))
        ));
        assert_eq!(picker.action, Some(1));
        assert!(matches!(
            picker.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)),
            Step::Done(Some(_))
        ));
        assert_eq!(picker.action, Some(2));
        // Other Alt keys are not typed into the query.
        picker.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
        assert!(picker.query.is_empty());
    }

    #[test]
    fn empty_query_keeps_the_order_and_filters_need_their_tag() {
        let mut picker = State::new(Pick {
            items: vec![
                PickItem {
                    value: "a".into(),
                    detail: String::new(),
                    tags: 1,
                },
                PickItem::new("b"),
                PickItem {
                    value: "c".into(),
                    detail: String::new(),
                    tags: 1,
                },
            ],
            filters: vec![PickFilter {
                key: 'd',
                label: "dir".into(),
            }],
            ..Pick::default()
        });
        assert_eq!(shown(&picker), ["a", "b", "c"]);
        picker.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(shown(&picker), ["a", "c"]);
        picker.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        let Step::Done(chosen) = picker.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        else {
            panic!("Enter chooses");
        };
        assert_eq!(chosen, Some(vec!["c".to_owned()]));
    }

    #[test]
    fn fit_cuts_with_an_ellipsis() {
        assert_eq!(fit("abcdef", 10), ("abcdef".to_owned(), 6));
        assert_eq!(fit("abcdef", 4), ("abc…".to_owned(), 4));
        assert_eq!(fit("ação", 4), ("ação".to_owned(), 4));
    }

    #[test]
    fn a_long_multi_line_detail_stays_on_its_row() {
        let mut picker = State::new(Pick {
            items: vec![PickItem {
                detail: "for f in *; do\n\techo $f\x1b[2J\ndone ".repeat(5),
                ..PickItem::new("loop")
            }],
            ..Pick::default()
        });
        let frame = draw(&mut picker, &Colors::default(), Path::new("/"), 40, 5, None);
        assert!(!frame.contains("\x1b[2J"), "{frame:?}");
        let row = frame.split("\r\n").nth(1).unwrap().replace("\x1b[K", "");
        assert!(row.contains("loop") && row.ends_with('…'), "{row:?}");
        assert!(!row.contains(['\n', '\t']), "{row:?}");
        assert!(row.chars().count() <= 40, "{row:?}");
    }
}
