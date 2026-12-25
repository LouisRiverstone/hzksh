//! `history-substring-search`: Up/Down walk the history entries that contain
//! what is typed (anywhere, not just as a prefix), newest first, skipping
//! duplicates.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::sync::Mutex;

use hzksh_api::{
    Key, KeyAction, KeyOutcome, LineBuffer, Plugin, PluginConfig, PluginError, Registry, Shell,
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
            "up".parse::<Key>()?,
            Step {
                search: search.clone(),
                older: true,
            },
        );
        registry.bind(
            "down".parse::<Key>()?,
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

/// The cursor one line up or down, in the same column or at the end of a
/// shorter line; `None` when there is no such line.
fn line_step(text: &str, cursor: usize, up: bool) -> Option<usize> {
    let (before, after) = text.split_at_checked(cursor)?;
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    let column = before[line_start..].chars().count();
    let target = match up {
        true => text[..line_start.checked_sub(1)?]
            .rfind('\n')
            .map_or(0, |at| at + 1),
        false => cursor + after.find('\n')? + 1,
    };
    let line = text[target..].split('\n').next().unwrap_or_default();
    let offset = line
        .char_indices()
        .nth(column)
        .map_or(line.len(), |(at, _)| at);
    Some(target + offset)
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
        // Inside a multi-line buffer the arrows move between its lines.
        if let Some(cursor) = line_step(&buffer.text, buffer.cursor, self.older) {
            buffer.cursor = cursor;
            return Ok(KeyOutcome::Redraw);
        }
        let Ok(mut search) = self.search.lock() else {
            return Ok(KeyOutcome::Redraw);
        };
        if !search.is_current(&buffer.text) {
            // Down with nothing recalled has nowhere to go.
            if !self.older {
                return Ok(KeyOutcome::Redraw);
            }
            search.start(&buffer.text, hzksh_api::scoped_history(shell, SEARCH_DEPTH));
        }
        if let Some(text) = search.step(self.older) {
            buffer.cursor = text.len();
            buffer.text = text;
        }
        Ok(KeyOutcome::Redraw)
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

    #[test]
    fn arrows_move_between_the_lines_of_a_multi_line_buffer() {
        let text = "for f in *\ndo é\ndone";
        assert_eq!(line_step(text, text.len(), true), Some(16));
        assert_eq!(line_step(text, 16, true), Some(4));
        assert_eq!(line_step(text, 4, true), None, "first line: history");
        assert_eq!(line_step(text, 4, false), Some(16));
        assert_eq!(
            line_step(text, text.len(), false),
            None,
            "last line: history"
        );
        assert_eq!(line_step("git", 3, true), None);
    }
}
