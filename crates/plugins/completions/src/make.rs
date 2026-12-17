//! make: the targets of the Makefile in the current directory (or the one
//! after `-C`), with a `## text` comment on the rule or the line above as
//! description.

use std::path::Path;

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

const FILES: [&str; 3] = ["GNUmakefile", "makefile", "Makefile"];

/// Targets of a makefile's text, in order, once each. Pattern rules (`%`),
/// special targets (`.PHONY`) and variable assignments are left out.
pub fn targets(text: &str) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = Vec::new();
    let mut comment_above: Option<String> = None;
    for line in text.lines() {
        if let Some(comment) = line.trim_start().strip_prefix("##") {
            comment_above = Some(comment.trim().to_owned());
            continue;
        }
        let above = comment_above.take();
        if line.starts_with(['\t', ' ', '#']) {
            continue;
        }
        let Some((head, rest)) = line.split_once(':') else {
            continue;
        };
        // `x := 1`, `x ::= 1`: assignments. `a:: b` is a rule.
        if rest.starts_with('=') || rest.starts_with(":=") || head.contains('=') {
            continue;
        }
        let inline = rest.split_once("##").map(|(_, c)| c.trim().to_owned());
        let description = inline.or(above).filter(|d| !d.is_empty());
        for name in head.split_whitespace() {
            if name.starts_with('.') || name.contains(['%', '$']) {
                continue;
            }
            if found.iter().any(|c| c.value == name) {
                continue;
            }
            found.push(Candidate {
                value: name.to_owned(),
                description: description.clone(),
                icon: Some(hzksh_api::icons::KIND_TARGET),
            });
        }
    }
    found
}

pub struct Make;

impl Completer for Make {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current_word().starts_with('-') {
            return Ok(Vec::new());
        }
        let previous = ctx.current.checked_sub(1).and_then(|i| ctx.words.get(i));
        // After `-C`/`-f` comes a path.
        if previous.is_some_and(|p| matches!(p.as_str(), "-C" | "-f" | "--directory" | "--file")) {
            return Ok(Vec::new());
        }
        let dir = ctx
            .words
            .windows(2)
            .find(|pair| pair[0] == "-C")
            .map_or_else(|| ctx.cwd.to_path_buf(), |pair| ctx.cwd.join(&pair[1]));
        let text = FILES
            .iter()
            .find_map(|name| std::fs::read_to_string(Path::new(&dir).join(name)).ok());
        Ok(text.map(|text| targets(&text)).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_become_targets() {
        let text = "\
CC := gcc
.PHONY: build test
## Compile everything
build: src/main.c
\t$(CC) -o app $<
test: build ## Run the tests
%.o: %.c
\tcc -c $<
install clean:
\techo
build:
";
        let found = targets(text);
        let names: Vec<&str> = found.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(names, ["build", "test", "install", "clean"]);
        assert_eq!(found[0].description.as_deref(), Some("Compile everything"));
        assert_eq!(found[1].description.as_deref(), Some("Run the tests"));
        assert_eq!(found[2].description, None);
    }
}
