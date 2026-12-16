//! `history-substring-search`: Up/Down walk the history entries that contain
//! what is typed (anywhere, not just as a prefix), newest first, skipping
//! duplicates. `history` prints the history, oldest first.

use std::sync::Mutex;

use hzksh_api::{
    Command, Io, KeyAction, KeyOutcome, LineBuffer, Plugin, PluginConfig, PluginError, Registry,
    Shell,
};

/// Entries searched by Up/Down.
const SEARCH_DEPTH: usize = 10_000;

pub struct HistorySubstringSearch;

impl Plugin for HistorySubstringSearch {
    fn name(&self) -> &'static str {
        "history-substring-search"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        let search = std::sync::Arc::new(Mutex::new(Search::default()));
        registry.bind(
            super::key("up")?,
            Step {
                search: search.clone(),
                older: true,
            },
        );
        registry.bind(
            super::key("down")?,
            Step {
                search,
                older: false,
            },
        );
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct Search {
    query: String,
    matches: Vec<String>,
    /// Position in `matches`; `None` = showing the query itself.
    index: Option<usize>,
    /// Text last put in the buffer: anything else means the user typed and
    /// a new search starts.
    shown: Option<String>,
}

impl Search {
    pub fn is_current(&self, text: &str) -> bool {
        self.shown.as_deref() == Some(text)
    }

    pub fn start(&mut self, query: &str, history: Vec<String>) {
        let mut matches: Vec<String> = Vec::new();
        for entry in history {
            if entry.contains(query) && entry != query && !matches.contains(&entry) {
                matches.push(entry);
            }
        }
        *self = Search {
            query: query.to_owned(),
            matches,
            index: None,
            shown: None,
        };
    }

    /// Text to show after one step, or `None` to leave the buffer alone.
    pub fn step(&mut self, older: bool) -> Option<String> {
        let next = match (self.index, older) {
            (None, true) if !self.matches.is_empty() => Some(0),
            (Some(i), true) if i + 1 < self.matches.len() => Some(i + 1),
            (Some(0), false) => None,
            (Some(i), false) => Some(i - 1),
            _ => return None,
        };
        self.index = next;
        let text = next.map_or_else(|| self.query.clone(), |i| self.matches[i].clone());
        self.shown = Some(text.clone());
        Some(text)
    }
}

struct Step {
    search: std::sync::Arc<Mutex<Search>>,
    older: bool,
}

impl KeyAction for Step {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
        let Ok(mut search) = self.search.lock() else {
            return Ok(KeyOutcome::Redraw);
        };
        if !search.is_current(&buffer.text) {
            // Down with nothing recalled has nowhere to go.
            if !self.older {
                return Ok(KeyOutcome::Redraw);
            }
            search.start(&buffer.text, shell.history(SEARCH_DEPTH));
        }
        if let Some(text) = search.step(self.older) {
            buffer.cursor = text.len();
            buffer.text = text;
        }
        Ok(KeyOutcome::Redraw)
    }
}

/// `history [n]`: the last `n` commands (default 50), oldest first.
pub struct History;

impl Plugin for History {
    fn name(&self) -> &'static str {
        "history"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("history", PrintHistory);
        Ok(())
    }
}

struct PrintHistory;

impl Command for PrintHistory {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let limit = match args.get(1) {
            Some(n) => match n.parse::<usize>() {
                Ok(n) => n,
                Err(_) => {
                    writeln!(io.stderr, "history: not a number: {n}").map_err(super::io_error)?;
                    return Ok(2);
                }
            },
            None => 50,
        };
        let entries = shell.history(limit);
        for (i, entry) in entries.iter().rev().enumerate() {
            writeln!(io.stdout, "{:>5}  {entry}", i + 1).map_err(super::io_error)?;
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history() -> Vec<String> {
        ["git push", "ls", "git status", "git push", "cargo test"]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn walks_matches_newest_first_without_duplicates() {
        let mut search = Search::default();
        search.start("git", history());
        assert_eq!(search.step(true).as_deref(), Some("git push"));
        assert_eq!(search.step(true).as_deref(), Some("git status"));
        assert_eq!(search.step(true), None, "no older match");
        assert_eq!(search.step(false).as_deref(), Some("git push"));
        assert_eq!(
            search.step(false).as_deref(),
            Some("git"),
            "back to the query"
        );
        assert_eq!(search.step(false), None);
    }

    #[test]
    fn matches_anywhere_in_the_line() {
        let mut search = Search::default();
        search.start("test", history());
        assert_eq!(search.step(true).as_deref(), Some("cargo test"));
        assert!(search.is_current("cargo test"));
        assert!(!search.is_current("cargo tes"));
    }

    #[test]
    fn empty_query_walks_everything() {
        let mut search = Search::default();
        search.start("", history());
        assert_eq!(search.matches.len(), 4);
    }
}
