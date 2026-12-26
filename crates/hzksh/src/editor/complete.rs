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
    /// Their values, to look inside `$HOME/...<Tab>`.
    pub values: HashMap<String, String>,
    /// `LS_COLORS`, colors path candidates.
    pub ls_colors: Option<String>,
    pub icons: IconMode,
    /// The icons with the user's overrides, for the kind of each candidate.
    pub glyphs: Icons,
    /// Functions defined in the shell.
    pub functions: Vec<String>,
    /// `complete` definitions, by command name.
    pub specs: HashMap<String, crate::shell::CompleteSpec>,
    /// The abbreviations defined now, `true` for the global ones: the
    /// editor's own table keeps erased ones.
    pub abbreviations: HashMap<String, bool>,
    /// Expansions with a cursor mark (`git commit -m "%"`).
    pub cursor_expansions: Vec<String>,
    /// `NO_COLOR` is set: the line is drawn without colors.
    pub plain: bool,
    /// Directory marks and where they point, for `cd @<Tab>`.
    pub marks: Vec<(String, PathBuf)>,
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

/// A command that runs another: what of its words comes before the command.
struct Wrapper {
    name: &'static str,
    /// Short options that take a value (`-u USER`, or attached `-uUSER`).
    short: &'static str,
    /// Long options that take the next word as value (without `=`).
    long: &'static [&'static str],
    /// `NAME=value` words may come before the command.
    assignments: bool,
    /// Arguments of its own before the command (`timeout DURATION cmd`).
    args: usize,
}

const fn wrapper(
    name: &'static str,
    short: &'static str,
    long: &'static [&'static str],
) -> Wrapper {
    Wrapper {
        name,
        short,
        long,
        assignments: false,
        args: 0,
    }
}

const WRAPPERS: [Wrapper; 17] = [
    Wrapper {
        assignments: true,
        ..wrapper(
            "sudo",
            "ugCDhpRrtTU",
            &[
                "--user",
                "--group",
                "--chdir",
                "--host",
                "--prompt",
                "--role",
                "--type",
                "--close-from",
                "--chroot",
                "--command-timeout",
                "--other-user",
            ],
        )
    },
    wrapper("doas", "uaC", &[]),
    Wrapper {
        assignments: true,
        ..wrapper("env", "uCS", &["--unset", "--chdir", "--split-string"])
    },
    wrapper("nohup", "", &[]),
    wrapper("time", "fo", &["--format", "--output"]),
    wrapper("nice", "n", &["--adjustment"]),
    wrapper("ionice", "cnpPu", &["--class", "--classdata"]),
    Wrapper {
        args: 1,
        ..wrapper("timeout", "sk", &["--signal", "--kill-after"])
    },
    wrapper("watch", "nq", &["--interval", "--equexit"]),
    wrapper(
        "xargs",
        "nILPdEsa",
        &[
            "--max-args",
            "--max-procs",
            "--delimiter",
            "--arg-file",
            "--max-lines",
            "--max-chars",
        ],
    ),
    wrapper("command", "", &[]),
    wrapper("exec", "a", &[]),
    wrapper("stdbuf", "ioe", &["--input", "--output", "--error"]),
    Wrapper {
        args: 1,
        ..wrapper("chrt", "TPD", &[])
    },
    // The CPU mask, or the list after `-c`.
    Wrapper {
        args: 1,
        ..wrapper("taskset", "", &[])
    },
    wrapper(
        "strace",
        "oepsabPSuEIXO",
        &["--output", "--trace", "--attach", "--user", "--env"],
    ),
    // hzksh's `with NAME... -- command`.
    wrapper("with", "", &[]),
];

/// Where the command run by the wrapper `words[0]` starts; `None` while the
/// word under the cursor (the last) still belongs to the wrapper.
fn wrapped_at(words: &[String]) -> Option<usize> {
    let first = words.first()?;
    let wrapper = WRAPPERS.iter().find(|w| w.name == first)?;
    let last = words.len().checked_sub(1).filter(|last| *last > 0)?;
    if wrapper.name == "with" {
        let dashes = words[..last].iter().position(|w| w == "--")?;
        return Some(dashes + 1);
    }
    let mut at = 1;
    while at < last {
        let word = words[at].as_str();
        if word == "--" {
            at += 1;
            break;
        }
        if !word.starts_with('-') {
            break;
        }
        let takes_next = match word.strip_prefix("--") {
            Some(_) => wrapper.long.contains(&word),
            None => word
                .char_indices()
                .skip(1)
                .find(|(_, c)| wrapper.short.contains(*c))
                .is_some_and(|(i, c)| i + c.len_utf8() == word.len()),
        };
        at += if takes_next { 2 } else { 1 };
    }
    // The cursor is on an option, or on the value one takes.
    if at > last || (at == last && words[last].starts_with('-')) {
        return None;
    }
    let mut args = wrapper.args;
    while at < last && (args > 0 || (wrapper.assignments && is_assignment(&words[at]))) {
        args -= usize::from(!(wrapper.assignments && is_assignment(&words[at])));
        at += 1;
    }
    let own = args > 0 || (wrapper.assignments && is_assignment(&words[at]));
    (!own).then_some(at)
}

/// Drops wrappers and their own words (`sudo -u bob timeout 5`), leaving
/// the command they run.
fn skip_wrappers(words: &mut Vec<String>) {
    while let Some(at) = wrapped_at(words) {
        words.drain(..at);
    }
}

/// Backslash-escapes what the shell would otherwise interpret.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        let tilde_home = c == '~' && i == 0;
        if let Some(byte) = crate::bytes::raw_byte(c) {
            out.push_str(&format!("$'\\x{byte:02x}'"));
            continue;
        }
        if !tilde_home && " \t'\"\\$`!&|;()<>*?[]{}#".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `dir` with its `$VAR` and `${VAR}` replaced, to list it, and as it goes
/// back on the line: the variables as typed, the rest escaped. `None` when
/// it holds no known variable.
fn expand_vars(
    dir: &str,
    values: &HashMap<String, String>,
    quote: Option<char>,
) -> Option<(String, String)> {
    let literal = |text: &str| match quote {
        Some(q) => quoted(text, q),
        None => escape(text),
    };
    let (mut expanded, mut typed) = (String::new(), String::new());
    let (mut rest, mut from) = (dir, 0);
    while let Some(at) = rest[from..].find('$').map(|at| from + at) {
        let after = &rest[at + 1..];
        let (name, length) = match after.strip_prefix('{') {
            Some(inner) => inner
                .split_once('}')
                .map_or(("", 0), |(name, _)| (name, name.len() + 2)),
            None => {
                let end = after
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .unwrap_or(after.len());
                (&after[..end], end)
            }
        };
        let Some(value) = values.get(name) else {
            from = at + 1;
            continue;
        };
        expanded.push_str(&rest[..at]);
        expanded.push_str(value);
        typed.push_str(&literal(&rest[..at]));
        typed.push_str(&rest[at..=at + length]);
        rest = &rest[at + 1 + length..];
        from = 0;
    }
    if typed.is_empty() {
        return None;
    }
    expanded.push_str(rest);
    typed.push_str(&literal(rest));
    Some((expanded, typed))
}

/// [`paths`] for the word of `line`, looking through variables in its
/// directory part (not inside '...', where they are plain text).
fn typed_paths(
    word: &str,
    quote: Option<char>,
    dirs_only: bool,
    state: &CompletionState,
) -> Vec<Item> {
    let look = PathLook::from_state(state);
    let list = |word: &str| paths(word, &state.cwd, state.home.as_deref(), dirs_only, &look);
    let (dir, name) = word.split_at(word.rfind('/').map_or(0, |at| at + 1));
    // A directory really called `$x` is that directory.
    let literal = quote == Some('\'') || state.cwd.join(dir).is_dir();
    let Some((expanded, typed)) = (!literal)
        .then(|| expand_vars(dir, &state.values, quote))
        .flatten()
    else {
        return list(word);
    };
    list(&format!("{expanded}{name}"))
        .into_iter()
        .map(|mut item| {
            let found = &item.value[expanded.len()..];
            item.value = match quote {
                Some(q) => {
                    let close = if item.complete {
                        q.to_string()
                    } else {
                        String::new()
                    };
                    format!("{q}{typed}{}{close}", quoted(found, q))
                }
                None => format!("{typed}{}", escape(found)),
            };
            item.verbatim = true;
            item
        })
        .collect()
}

/// `text` as it goes inside the open quote `q`.
fn quoted(text: &str, q: char) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            _ if crate::bytes::raw_byte(c).is_some() => {
                // Only `$'...'` writes the byte: the quote closes around it.
                out.push(q);
                out.push_str(&escape(c.encode_utf8(&mut [0; 4])));
                out.push(q);
                continue;
            }
            '\'' if q == '\'' => out.push_str("'\\'"),
            '"' | '$' | '`' | '\\' if q == '"' => out.push('\\'),
            _ => {}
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
    /// Positions (in characters) of `display` that match the typed text,
    /// highlighted in the menu.
    pub matched: Vec<usize>,
}

/// The items `typed` matches best, each with the positions it matches: the
/// ones starting with it; else starting with it in another case; else
/// holding it; else holding its letters in order (`chk`: `checkout`).
fn best<T>(items: Vec<T>, typed: &str, key: impl Fn(&T) -> &str) -> Vec<(T, Vec<usize>)> {
    let ranked: Vec<(T, hzksh_api::fuzzy::Level, Vec<usize>)> = items
        .into_iter()
        .filter_map(|item| {
            let (level, positions) = hzksh_api::fuzzy::rank(key(&item), typed)?;
            Some((item, level, positions))
        })
        .collect();
    let Some(top) = ranked.iter().map(|(_, level, _)| *level).min() else {
        return Vec::new();
    };
    ranked
        .into_iter()
        .filter(|(_, level, _)| *level == top)
        .map(|(item, _, positions)| (item, positions))
        .collect()
}

/// `positions` moved right by `by` characters (an icon or `$` in front).
fn shifted(positions: Vec<usize>, by: usize) -> Vec<usize> {
    positions.into_iter().map(|p| p + by).collect()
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
        .map(|e| (crate::bytes::from_os(&e.file_name()), e.path().is_dir()))
        .filter(|(name, is_dir)| (show_hidden || !name.starts_with('.')) && (*is_dir || !dirs_only))
        .collect();
    found.sort();
    best(found, prefix, |(name, _)| name)
        .into_iter()
        .map(|((name, is_dir), positions)| {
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
                matched: shifted(positions, offset),
            }
        })
        .collect()
}

/// `item` with the icon of its kind in front, the matched characters still
/// highlighted after it. No icon in this mode: unchanged.
fn with_icon(mut item: Item, kind: Option<&str>, glyphs: &Icons) -> Item {
    let Some(icon) = kind.and_then(|kind| glyphs.icon(kind)) else {
        return item;
    };
    item.matched = shifted(item.matched, icon.chars().count() + 1);
    item.display = format!("{icon} {}", item.display);
    item
}

use super::commands::Origin;

impl ShellCompleter {
    fn commands(&self, prefix: &str, state: &CompletionState) -> Vec<Item> {
        use hzksh_api::icons::{
            KIND_ALIAS, KIND_BUILTIN, KIND_COMMAND, KIND_FUNCTION, KIND_PLUGIN,
        };
        let mut found: Vec<(bool, Item)> =
            best(self.commands.candidates(prefix), prefix, |(name, _)| name)
                .into_iter()
                .map(|((name, origin), positions)| {
                    let own = origin == Origin::Shell;
                    let (description, kind) = match (own, state.aliases.get(&name)) {
                        (true, Some(value)) => (Some(value.clone()), KIND_ALIAS),
                        (true, None) if state.builtins.contains(&name) => {
                            (Some("builtin".to_owned()), KIND_BUILTIN)
                        }
                        (true, None) if state.functions.contains(&name) => {
                            (Some("function".to_owned()), KIND_FUNCTION)
                        }
                        (true, None) => (Some("plugin".to_owned()), KIND_PLUGIN),
                        (false, _) if origin == Origin::Windows => {
                            (Some("Windows".to_owned()), KIND_COMMAND)
                        }
                        (false, _) => (None, KIND_COMMAND),
                    };
                    let item = Item {
                        display: crate::bytes::visible(&name).into_owned(),
                        value: name,
                        description,
                        complete: true,
                        verbatim: false,
                        style: None,
                        matched: positions,
                    };
                    (
                        origin == Origin::Windows,
                        with_icon(item, Some(kind), &state.glyphs),
                    )
                })
                .collect();
        // Windows programs after the rest, each group by name.
        found.sort_by(|a, b| (a.0, &a.1.value).cmp(&(b.0, &b.1.value)));
        let mut found: Vec<Item> = found.into_iter().map(|(_, item)| item).collect();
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
        let mut ranked = best(found, prefix, |c: &Candidate| &c.value);
        super::learned::order(&words[0], &mut ranked, |(c, _)| &c.value);
        let items: Vec<Item> = ranked
            .into_iter()
            .map(|(c, positions)| {
                // `host:`, `dir/` and `--opt=` go on: no space after them.
                let complete = !c.value.ends_with(['/', ':', '=']);
                let item = Item {
                    display: c.value.clone(),
                    value: c.value,
                    description: c.description,
                    complete,
                    verbatim: false,
                    style: None,
                    matched: positions,
                };
                with_icon(item, c.icon, glyphs)
            })
            .collect();
        (!items.is_empty()).then_some(items)
    }

    pub fn items(&self, line: &Line) -> Vec<Item> {
        self.items_typed(line, "")
    }

    /// [`Self::items`], with the text up to the cursor for `COMP_LINE`.
    fn items_typed(&self, line: &Line, typed: &str) -> Vec<Item> {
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
        skip_wrappers(&mut words);
        // `gco <Tab>` completes like `git checkout <Tab>`. An alias that is
        // only assignments leaves the next word as the command.
        if words.len() > 1
            && let Some(value) = state.aliases.get(&words[0])
        {
            let expanded: Vec<String> = value.split_whitespace().map(str::to_owned).collect();
            words.splice(0..1, expanded.into_iter().skip_while(|w| is_assignment(w)));
            // `alias please=sudo`.
            skip_wrappers(&mut words);
        }
        if words.len() <= 1 {
            if word.contains('/') || word.starts_with('~') || word.starts_with('.') {
                return typed_paths(word, line.quote, false, &state);
            }
            return self.commands(word, &state);
        }
        if let Some(name) = word.strip_prefix('$').filter(|name| !name.contains('/')) {
            return best(state.vars.clone(), name, String::as_str)
                .into_iter()
                .map(|(v, positions)| {
                    let item = Item {
                        value: format!("${v}"),
                        display: format!("${v}"),
                        description: None,
                        complete: true,
                        verbatim: true,
                        style: None,
                        // `$` is matched too: it was typed.
                        matched: std::iter::once(0).chain(shifted(positions, 1)).collect(),
                    };
                    with_icon(item, Some(hzksh_api::icons::KIND_VARIABLE), &state.glyphs)
                })
                .collect();
        }
        if let Some(spec) = state.specs.get(&words[0]) {
            let reply = spec
                .function
                .as_ref()
                .filter(|function| state.functions.contains(function))
                .and_then(|function| super::compfunc::candidates(function, &words, typed))
                .unwrap_or_default();
            let mut items = from_reply(reply, word);
            let listed = !spec.words.is_empty() || spec.dirs || spec.files;
            if listed {
                items.extend(from_spec(spec, word, line.quote, &state));
            }
            // A function that offers nothing leaves Tab as without it.
            if listed || !items.is_empty() {
                return items;
            }
        }
        // `t <Tab>`: the project's tasks, each with the command it runs.
        if words[0] == "t" && words.len() == 2 && !word.starts_with('-') {
            let found = crate::tasks::all(&state.cwd);
            return best(found, word, |task| task.name.as_str())
                .into_iter()
                .map(|(task, matched)| Item {
                    display: task.name.clone(),
                    description: Some(task.command.clone()),
                    value: task.name,
                    complete: true,
                    verbatim: false,
                    style: None,
                    matched,
                })
                .collect();
        }
        // `up <Tab>`: the names of the folders above, the nearest first.
        if words[0] == "up" && words.len() == 2 && !word.starts_with('-') {
            let mut above = crate::builtins::scratch::ancestors(&state.cwd);
            let mut seen = std::collections::HashSet::new();
            above.retain(|dir| seen.insert(dir.file_name().map(ToOwned::to_owned)));
            let home = state.home.as_deref();
            return best(above, word, |dir| {
                dir.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
            })
            .into_iter()
            .map(|(dir, matched)| {
                let name = dir
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                Item {
                    value: name.clone(),
                    display: name,
                    description: Some(crate::config_check::tilde(&dir, home)),
                    complete: true,
                    verbatim: false,
                    style: None,
                    matched,
                }
            })
            .collect();
        }
        if let Some(items) = self.plugin(&words, &state.cwd, &state.glyphs) {
            return items;
        }
        // `chmod <Tab>`: the usual modes, each with what it does.
        let modes_wanted = words[0] == "chmod"
            && words[1..words.len() - 1]
                .iter()
                .all(|arg| arg.starts_with('-'))
            && !word.starts_with('-');
        if modes_wanted {
            return best(CHMOD_MODES.to_vec(), word, |(mode, _)| mode)
                .into_iter()
                .map(|((mode, what), matched)| Item {
                    value: mode.to_owned(),
                    display: mode.to_owned(),
                    description: Some(crate::i18n::tr(what).into_owned()),
                    complete: true,
                    verbatim: true,
                    style: None,
                    matched,
                })
                .collect();
        }
        // `kill <Tab>`: the user's processes, busiest first.
        if words[0] == "kill" && !word.starts_with(['-', '%']) {
            let processes = crate::procs::own();
            return best(processes, word, |process| process.command.as_str())
                .into_iter()
                .map(|(process, matched)| Item {
                    value: process.pid.to_string(),
                    display: process.command.chars().take(60).collect(),
                    description: Some(format!(
                        "{}  {:.1}%  {}",
                        process.pid,
                        process.cpu,
                        crate::procs::human_bytes(process.memory)
                    )),
                    complete: true,
                    verbatim: false,
                    style: None,
                    matched: matched.into_iter().filter(|at| *at < 60).collect(),
                })
                .collect();
        }
        let dirs_only = matches!(words[0].as_str(), "cd" | "pushd" | "rmdir");
        if let Some(prefix) = word
            .strip_prefix('@')
            .filter(|rest| dirs_only && !rest.contains('/'))
        {
            let home = state.home.as_deref();
            return state
                .marks
                .iter()
                .filter(|(name, _)| name.starts_with(prefix))
                .map(|(name, dir)| Item {
                    value: format!("@{name}"),
                    display: format!("@{name}"),
                    description: Some(crate::config_check::tilde(dir, home)),
                    complete: true,
                    verbatim: false,
                    style: None,
                    matched: (0..=prefix.chars().count()).collect(),
                })
                .collect();
        }
        typed_paths(word, line.quote, dirs_only, &state)
    }
}

/// Modes `chmod` is most often given, and what each one does.
const CHMOD_MODES: [(&str, &str); 12] = [
    ("+x", "everyone may run it"),
    ("u+x", "the owner may run it"),
    ("-x", "nobody may run it"),
    ("u+rw", "the owner may read and change it"),
    ("go-w", "only the owner may change it"),
    ("a+r", "everyone may read it"),
    ("644", "the owner reads and writes, the others only read"),
    (
        "664",
        "the owner and the group read and write, the others only read",
    ),
    ("755", "the owner does everything, the others read and run"),
    (
        "775",
        "the owner and the group do everything, the others read and run",
    ),
    ("600", "only the owner reads and writes"),
    ("700", "only the owner, and the owner does everything"),
];

/// What a `complete -F` function answered: the ones matching the word, or
/// all of them when it rewrote the word itself.
fn from_reply(reply: Vec<String>, word: &str) -> Vec<Item> {
    // `add ` is `add` and done: the space is the one Tab appends.
    let reply: Vec<(String, bool)> = reply
        .into_iter()
        .map(|value| match value.strip_suffix(' ') {
            Some(done) => (done.to_owned(), true),
            None => {
                let complete = !value.ends_with(['/', ':', '=']);
                (value, complete)
            }
        })
        .collect();
    let mut found = best(reply.clone(), word, |(value, _)| value);
    if found.is_empty() {
        found = reply.into_iter().map(|value| (value, Vec::new())).collect();
    }
    found
        .into_iter()
        .map(|((value, complete), matched)| Item {
            display: value.clone(),
            complete,
            value,
            description: None,
            verbatim: false,
            style: None,
            matched,
        })
        .collect()
}

/// Candidates of a `complete` definition: its words, then paths.
fn from_spec(
    spec: &crate::shell::CompleteSpec,
    word: &str,
    quote: Option<char>,
    state: &CompletionState,
) -> Vec<Item> {
    let mut items: Vec<Item> = best(spec.words.clone(), word, String::as_str)
        .into_iter()
        .map(|(value, positions)| Item {
            display: value.clone(),
            value,
            description: None,
            complete: true,
            verbatim: false,
            style: None,
            matched: positions,
        })
        .collect();
    if spec.dirs || spec.files {
        items.extend(typed_paths(word, quote, !spec.files, state));
    }
    items
}

fn suggestion(item: Item, line: &Line, pos: usize) -> Suggestion {
    let value = match line.quote {
        _ if item.verbatim => item.value,
        Some(q) if item.complete => format!("{q}{}{q}", quoted(&item.value, q)),
        Some(q) => format!("{q}{}", quoted(&item.value, q)),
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
        match_indices: (!item.matched.is_empty()).then_some(item.matched),
    }
}

impl Completer for ShellCompleter {
    fn complete(&mut self, text: &str, pos: usize) -> CompletionResult {
        let pos = pos.min(text.len());
        let mut line = split(&text[..pos]);
        // Under WSL, `C:\Us` completes as `/mnt/c/Us`, and the word becomes
        // the Linux path.
        if let Some(distro) = crate::wsl::distro(&|name| std::env::var(name).ok()) {
            let raw = text[line.word_start.min(pos)..pos].trim_start_matches(['"', '\'']);
            if let Some(linux) = crate::wsl::to_linux(raw, &distro) {
                line = split(&format!("{}{linux}", &text[..line.word_start.min(pos)]));
                line.quote = None;
            }
        }
        let suggestions: Vec<Suggestion> = self
            .items_typed(&line, &text[..pos])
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
