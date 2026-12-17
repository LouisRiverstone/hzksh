//! Tab completion: commands in command position, `$VARS`, plugin
//! completers (git, docker, npm...) for their arguments, paths otherwise.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use hzksh_api::{Candidate, CompletionCtx};
use reedline::{Completer, CompletionResult, Span, Suggestion};

use super::commands::CommandIndex;
use crate::plugin_host::PluginHost;
use crate::theme::{IconMode, Icons, file_icon};

/// What completion needs from the shell, refreshed before each prompt (the
/// completer runs inside the line editor, away from the shell itself).
#[derive(Debug, Default, Clone)]
pub struct CompletionState {
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    pub aliases: HashMap<String, String>,
    pub builtins: Vec<String>,
    pub vars: Vec<String>,
    /// `LS_COLORS`, colors path candidates.
    pub ls_colors: Option<String>,
    pub icons: IconMode,
    /// The icons with the user's overrides, for the kind of each candidate.
    pub glyphs: Icons,
    /// Functions defined in the shell.
    pub functions: Vec<String>,
    /// `complete` definitions, by command name.
    pub specs: HashMap<String, crate::shell::CompleteSpec>,
}

/// How path candidates look in the menu.
pub struct PathLook {
    pub ls_colors: Option<lscolors::LsColors>,
    /// Icons in front of names (Nerd Font mode only).
    pub icons: bool,
}

impl PathLook {
    pub fn plain() -> Self {
        PathLook {
            ls_colors: None,
            icons: false,
        }
    }

    fn from_state(state: &CompletionState) -> Self {
        PathLook {
            ls_colors: state
                .ls_colors
                .as_deref()
                .map(lscolors::LsColors::from_string),
            icons: state.icons == IconMode::Nerd,
        }
    }
}

pub struct ShellCompleter {
    pub commands: CommandIndex,
    pub state: Arc<RwLock<CompletionState>>,
    pub plugins: Arc<PluginHost>,
}

/// The command being typed, split into unquoted words up to the cursor.
#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    /// Last item is the word under the cursor (may be empty).
    pub words: Vec<String>,
    /// Byte offset where the word under the cursor starts.
    pub word_start: usize,
    /// Quote left open in the current word.
    pub quote: Option<char>,
}

pub fn split(line: &str) -> Line {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut start = line.len();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = line.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if let Some(q) = quote {
            match c {
                c if c == q => quote = None,
                '\\' if q == '"' => {
                    if let Some((_, next)) = chars.next() {
                        current.push(next);
                    }
                }
                c => current.push(c),
            }
            continue;
        }
        match c {
            ' ' | '\t' | '\n' => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
                continue;
            }
            '|' | ';' | '&' | '(' | ')' => {
                words.clear();
                current.clear();
                in_word = false;
                continue;
            }
            // A redirect target is completed like any path.
            '<' | '>' if !in_word => continue,
            _ => {}
        }
        if !in_word {
            start = i;
            in_word = true;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '\\' => {
                if let Some((_, next)) = chars.next() {
                    current.push(next);
                }
            }
            c => current.push(c),
        }
    }
    if !in_word {
        start = line.len();
    }
    words.push(current);
    Line {
        words,
        word_start: start,
        quote,
    }
}

fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Backslash-escapes what the shell would otherwise interpret.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        let tilde_home = c == '~' && i == 0;
        if !tilde_home && " \t'\"\\$`!&|;()<>*?[]{}#".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Full replacement for the word (unescaped).
    pub value: String,
    /// Shown in the menu (file name only, for paths).
    pub display: String,
    pub description: Option<String>,
    /// Directories and partial words take no trailing space.
    pub complete: bool,
    /// Inserted as is: `$VAR` must stay a variable.
    pub verbatim: bool,
    pub style: Option<nu_ansi_term::Style>,
    /// Characters of `display` matching the typed text, from `matched.0`
    /// (after an icon) for `matched.1` characters.
    pub matched: Option<(usize, usize)>,
}

/// Names starting with `prefix`; case-insensitive when nothing matches
/// exactly.
fn filter_prefix<'a, T>(items: Vec<T>, prefix: &str, key: impl Fn(&T) -> &str + 'a) -> Vec<T> {
    let (exact, rest): (Vec<T>, Vec<T>) =
        items.into_iter().partition(|i| key(i).starts_with(prefix));
    if !exact.is_empty() {
        return exact;
    }
    let lower = prefix.to_lowercase();
    rest.into_iter()
        .filter(|i| key(i).to_lowercase().starts_with(&lower))
        .collect()
}

pub fn paths(
    word: &str,
    cwd: &Path,
    home: Option<&Path>,
    dirs_only: bool,
    look: &PathLook,
) -> Vec<Item> {
    let (dir_part, prefix) = match word.rfind('/') {
        Some(i) => (&word[..=i], &word[i + 1..]),
        None => ("", word),
    };
    let base = match (dir_part.strip_prefix('~'), home) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
        _ => cwd.join(dir_part),
    };
    let Ok(entries) = std::fs::read_dir(&base) else {
        return Vec::new();
    };
    let show_hidden = prefix.starts_with('.');
    let mut found: Vec<(String, bool)> = entries
        .flatten()
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                e.path().is_dir(),
            )
        })
        .filter(|(name, is_dir)| (show_hidden || !name.starts_with('.')) && (*is_dir || !dirs_only))
        .collect();
    found.sort();
    filter_prefix(found, prefix, |(name, _)| name)
        .into_iter()
        .map(|(name, is_dir)| {
            let slash = if is_dir { "/" } else { "" };
            let style = look
                .ls_colors
                .as_ref()
                .and_then(|colors| colors.style_for_path(base.join(&name)))
                .map(lscolors::Style::to_nu_ansi_term_style);
            let (display, offset) = match look.icons {
                true => (format!("{} {name}{slash}", file_icon(&name, is_dir)), 2),
                false => (format!("{name}{slash}"), 0),
            };
            Item {
                value: format!("{dir_part}{name}{slash}"),
                display,
                description: None,
                complete: !is_dir,
                verbatim: false,
                style,
                matched: Some((offset, prefix.chars().count())),
            }
        })
        .collect()
}

/// `item` with the icon of its kind in front, the typed part (`typed`
/// characters) still highlighted after it. No icon in this mode: unchanged.
fn with_icon(mut item: Item, kind: Option<&str>, glyphs: &Icons, typed: usize) -> Item {
    let Some(icon) = kind.and_then(|kind| glyphs.icon(kind)) else {
        return item;
    };
    item.matched = Some((icon.chars().count() + 1, typed));
    item.display = format!("{icon} {}", item.display);
    item
}

impl ShellCompleter {
    fn commands(&self, prefix: &str, state: &CompletionState) -> Vec<Item> {
        use hzksh_api::icons::{
            KIND_ALIAS, KIND_BUILTIN, KIND_COMMAND, KIND_FUNCTION, KIND_PLUGIN,
        };
        let typed = prefix.chars().count();
        let mut found: Vec<Item> = self
            .commands
            .matching(prefix)
            .into_iter()
            .map(|(name, own)| {
                let (description, kind) = match (own, state.aliases.get(&name)) {
                    (true, Some(value)) => (Some(value.clone()), KIND_ALIAS),
                    (true, None) if state.builtins.contains(&name) => {
                        (Some("builtin".to_owned()), KIND_BUILTIN)
                    }
                    (true, None) if state.functions.contains(&name) => {
                        (Some("function".to_owned()), KIND_FUNCTION)
                    }
                    (true, None) => (Some("plugin".to_owned()), KIND_PLUGIN),
                    (false, _) => (None, KIND_COMMAND),
                };
                let item = Item {
                    display: name.clone(),
                    value: name,
                    description,
                    complete: true,
                    verbatim: false,
                    style: None,
                    matched: None,
                };
                with_icon(item, Some(kind), &state.glyphs, typed)
            })
            .collect();
        found.sort_by(|a, b| a.value.cmp(&b.value));
        found.dedup_by(|a, b| a.value == b.value);
        found
    }

    /// Candidates of the plugin completer for `words[0]`, if any.
    fn plugin(&self, words: &[String], cwd: &Path, glyphs: &Icons) -> Option<Vec<Item>> {
        let completers = &self.plugins.registry.completers;
        let completer = completers
            .get(words.first()?)
            .or_else(|| completers.get(hzksh_api::ANY_COMMAND))?;
        if self.plugins.is_disabled(completer.owner) {
            return None;
        }
        let ctx = CompletionCtx {
            words,
            current: words.len() - 1,
            cwd,
        };
        let found = self
            .plugins
            .guard(completer.owner, || completer.item.complete(&ctx))
            .ok()?;
        let prefix = words.last().map_or("", String::as_str);
        let typed = prefix.chars().count();
        let items: Vec<Item> = filter_prefix(found, prefix, |c: &Candidate| &c.value)
            .into_iter()
            .map(|c| {
                let item = Item {
                    display: c.value.clone(),
                    value: c.value,
                    description: c.description,
                    complete: true,
                    verbatim: false,
                    style: None,
                    matched: None,
                };
                with_icon(item, c.icon, glyphs, typed)
            })
            .collect();
        (!items.is_empty()).then_some(items)
    }

    pub fn items(&self, line: &Line) -> Vec<Item> {
        let Ok(state) = self.state.read() else {
            return Vec::new();
        };
        let word = line.words.last().map_or("", String::as_str);
        let mut words: Vec<String> = line
            .words
            .iter()
            .skip_while(|w| is_assignment(w))
            .cloned()
            .collect();
        if words.first().is_some_and(|w| w == "sudo") && words.len() > 1 {
            words.remove(0);
        }
        if words.len() <= 1 {
            if word.contains('/') || word.starts_with('~') || word.starts_with('.') {
                let look = PathLook::from_state(&state);
                return paths(word, &state.cwd, state.home.as_deref(), false, &look);
            }
            return self.commands(word, &state);
        }
        if let Some(name) = word.strip_prefix('$') {
            let vars: Vec<String> = filter_prefix(state.vars.clone(), name, String::as_str);
            let typed = word.chars().count();
            return vars
                .into_iter()
                .map(|v| {
                    let item = Item {
                        value: format!("${v}"),
                        display: format!("${v}"),
                        description: None,
                        complete: true,
                        verbatim: true,
                        style: None,
                        matched: None,
                    };
                    with_icon(
                        item,
                        Some(hzksh_api::icons::KIND_VARIABLE),
                        &state.glyphs,
                        typed,
                    )
                })
                .collect();
        }
        // `gco <Tab>` completes like `git checkout <Tab>`.
        if let Some(value) = state.aliases.get(&words[0]) {
            let expanded: Vec<String> = value.split_whitespace().map(str::to_owned).collect();
            words.splice(0..1, expanded.into_iter().skip_while(|w| is_assignment(w)));
        }
        if let Some(spec) = state.specs.get(&words[0]) {
            return from_spec(spec, word, &state);
        }
        if let Some(items) = self.plugin(&words, &state.cwd, &state.glyphs) {
            return items;
        }
        let dirs_only = matches!(words[0].as_str(), "cd" | "pushd" | "rmdir");
        let look = PathLook::from_state(&state);
        paths(word, &state.cwd, state.home.as_deref(), dirs_only, &look)
    }
}

/// Candidates of a `complete` definition: its words, then paths.
fn from_spec(spec: &crate::shell::CompleteSpec, word: &str, state: &CompletionState) -> Vec<Item> {
    let mut items: Vec<Item> = filter_prefix(spec.words.clone(), word, String::as_str)
        .into_iter()
        .map(|value| Item {
            display: value.clone(),
            value,
            description: None,
            complete: true,
            verbatim: false,
            style: None,
            matched: None,
        })
        .collect();
    if spec.dirs || spec.files {
        let look = PathLook::from_state(state);
        let dirs_only = !spec.files;
        items.extend(paths(
            word,
            &state.cwd,
            state.home.as_deref(),
            dirs_only,
            &look,
        ));
    }
    items
}

fn suggestion(item: Item, line: &Line, pos: usize) -> Suggestion {
    let value = match line.quote {
        _ if item.verbatim => item.value,
        Some(q) if item.complete => format!("{q}{}{q}", item.value),
        Some(q) => format!("{q}{}", item.value),
        None => escape(&item.value),
    };
    Suggestion {
        value,
        display_override: Some(item.display),
        description: item.description,
        style: item.style,
        extra: None,
        span: Span::new(line.word_start.min(pos), pos),
        append_whitespace: item.complete,
        match_indices: item
            .matched
            .map(|(start, len)| (start..start + len).collect()),
    }
}

impl Completer for ShellCompleter {
    fn complete(&mut self, text: &str, pos: usize) -> CompletionResult {
        let pos = pos.min(text.len());
        let line = split(&text[..pos]);
        let suggestions: Vec<Suggestion> = self
            .items(&line)
            .into_iter()
            .map(|item| suggestion(item, &line, pos))
            .collect();
        CompletionResult::Fresh {
            suggestions: suggestions.into(),
            partial: None,
        }
    }
}

#[cfg(test)]
mod tests;
