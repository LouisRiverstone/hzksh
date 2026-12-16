//! `autopair`: typing `(`, `[`, `{`, `"` or `'` also types its closer after
//! the cursor; typing the closer over it moves past it, and Backspace
//! between an empty pair deletes both. The editor skips the pair where it
//! would get in the way: before a word, after a backslash, and for a quote
//! right after a letter (`don't`).
//!
//! `[plugins.autopair] pairs` sets the pairs, two characters each:
//! `pairs = "()[]{}\"\"''"` is the default.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{Plugin, PluginConfig, PluginError, Registry};

const DEFAULT_PAIRS: &str = "()[]{}\"\"''";

pub struct AutoPair;

/// `"()[]"` as `[('(', ')'), ('[', ']')]`; an odd count is an error.
pub fn parse_pairs(text: &str) -> Result<Vec<(char, char)>, PluginError> {
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    if !chars.len().is_multiple_of(2) {
        return Err(PluginError::new(
            "AUTOPAIR_BAD_PAIRS",
            format!("pairs = {text:?}: give two characters per pair, like \"()[]\""),
        ));
    }
    Ok(chars.chunks(2).map(|pair| (pair[0], pair[1])).collect())
}

impl Plugin for AutoPair {
    fn name(&self) -> &'static str {
        "autopair"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        for (open, close) in parse_pairs(config.str("pairs", DEFAULT_PAIRS))? {
            registry.pair(open, close);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_come_two_by_two() {
        assert_eq!(
            parse_pairs(DEFAULT_PAIRS).unwrap(),
            [('(', ')'), ('[', ']'), ('{', '}'), ('"', '"'), ('\'', '\'')]
        );
        assert_eq!(parse_pairs("<> ()").unwrap(), [('<', '>'), ('(', ')')]);
        assert_eq!(parse_pairs("()[").unwrap_err().code, "AUTOPAIR_BAD_PAIRS");
    }
}
