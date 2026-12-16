//! Word expansion: tilde, parameters, command substitution and globs.
//!
//! Follows zsh defaults: unquoted variables are not split into fields nor
//! globbed, unquoted `$(...)` output is split on whitespace, and a glob with
//! no match is an error (`NO_MATCH`).

use super::ast::{Part, VarOp, Word};
use crate::ShellError;

pub const NO_MATCH: &str = "NO_MATCH";

/// What expansion needs from the shell.
pub trait ExpandEnv {
    fn var(&self, name: &str) -> Option<String>;
    fn set_var(&mut self, name: &str, value: &str);
    /// Runs `source` and returns its stdout.
    fn command_output(&mut self, source: &str) -> Result<String, ShellError>;
}

#[derive(Default)]
struct Field {
    text: String,
    /// `text` with quoted pieces escaped, for glob matching.
    pattern: String,
    has_glob: bool,
}

impl Field {
    fn push_quoted(&mut self, text: &str) {
        self.text.push_str(text);
        self.pattern.push_str(&glob::Pattern::escape(text));
    }

    fn push_unquoted(&mut self, text: &str) {
        self.text.push_str(text);
        self.pattern.push_str(text);
        self.has_glob |= text.contains(['*', '?', '[']);
    }
}

struct Expansion {
    fields: Vec<Field>,
    /// False when the word was only unquoted expansions: an empty result then
    /// yields no argument at all.
    keep_empty: bool,
}

impl Expansion {
    fn current(&mut self) -> &mut Field {
        if self.fields.is_empty() {
            self.fields.push(Field::default());
        }
        let last = self.fields.len() - 1;
        &mut self.fields[last]
    }
}

fn tilde(text: &str, is_first: bool, env: &dyn ExpandEnv) -> Option<String> {
    if !is_first {
        return None;
    }
    let rest = text.strip_prefix('~')?;
    if !(rest.is_empty() || rest.starts_with('/')) {
        return None;
    }
    let home = env.var("HOME")?;
    Some(format!("{home}{rest}"))
}

fn var_value(
    name: &str,
    op: Option<&VarOp>,
    env: &mut dyn ExpandEnv,
) -> Result<String, ShellError> {
    let value = env.var(name);
    let is_set = value.as_deref().is_some_and(|v| !v.is_empty());
    let Some(op) = op else {
        return Ok(value.unwrap_or_default());
    };
    match op {
        VarOp::Length => Ok(value.unwrap_or_default().chars().count().to_string()),
        VarOp::Default(_) | VarOp::Assign(_) if is_set => Ok(value.unwrap_or_default()),
        VarOp::Default(word) => expand_joined(word, env),
        VarOp::Assign(word) => {
            let fallback = expand_joined(word, env)?;
            env.set_var(name, &fallback);
            Ok(fallback)
        }
        VarOp::Alternative(word) if is_set => expand_joined(word, env),
        VarOp::Alternative(_) => Ok(String::new()),
    }
}

fn expand_parts(word: &Word, env: &mut dyn ExpandEnv) -> Result<Expansion, ShellError> {
    let mut expansion = Expansion {
        fields: Vec::new(),
        keep_empty: false,
    };
    for (index, part) in word.iter().enumerate() {
        match part {
            Part::Lit(text) => {
                expansion.keep_empty = true;
                let expanded = tilde(text, index == 0, env);
                match expanded {
                    Some(home) => expansion.current().push_quoted(&home),
                    None => expansion.current().push_unquoted(text),
                }
            }
            Part::Quoted(text) => {
                expansion.keep_empty = true;
                expansion.current().push_quoted(text);
            }
            Part::Var { name, op, quoted } => {
                expansion.keep_empty |= *quoted;
                let value = var_value(name, op.as_ref(), env)?;
                expansion.current().push_quoted(&value);
            }
            Part::Cmd { source, quoted } => {
                let output = env.command_output(source)?;
                let output = output.trim_end_matches('\n');
                if *quoted {
                    expansion.keep_empty = true;
                    expansion.current().push_quoted(output);
                    continue;
                }
                let mut pieces = output.split_whitespace();
                if let Some(first) = pieces.next() {
                    expansion.current().push_quoted(first);
                }
                for piece in pieces {
                    expansion.fields.push(Field::default());
                    expansion.current().push_quoted(piece);
                }
            }
        }
    }
    Ok(expansion)
}

/// Expands a word to a single string (no field splitting, no globbing).
/// Used for assignments, redirection targets and `${X:-word}` operands.
pub fn expand_joined(word: &Word, env: &mut dyn ExpandEnv) -> Result<String, ShellError> {
    let expansion = expand_parts(word, env)?;
    let texts: Vec<String> = expansion.fields.into_iter().map(|f| f.text).collect();
    Ok(texts.join(" "))
}

fn glob_field(field: Field, out: &mut Vec<String>) -> Result<(), ShellError> {
    if !field.has_glob {
        out.push(field.text);
        return Ok(());
    }
    let options = glob::MatchOptions {
        require_literal_leading_dot: true,
        ..glob::MatchOptions::new()
    };
    // An invalid pattern (e.g. a lone `[`) is kept as plain text.
    let Ok(paths) = glob::glob_with(&field.pattern, options) else {
        out.push(field.text);
        return Ok(());
    };
    let mut matches: Vec<String> = paths
        .filter_map(Result::ok)
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if matches.is_empty() {
        return Err(ShellError::new(
            NO_MATCH,
            format!("no matches found: {}", field.text),
        ));
    }
    matches.sort();
    out.extend(matches);
    Ok(())
}

/// Expands command words into arguments.
pub fn expand_words(words: &[Word], env: &mut dyn ExpandEnv) -> Result<Vec<String>, ShellError> {
    let mut args = Vec::with_capacity(words.len());
    for word in words {
        let expansion = expand_parts(word, env)?;
        let is_empty = expansion.fields.iter().all(|f| f.text.is_empty());
        if is_empty && !expansion.keep_empty {
            continue;
        }
        if expansion.fields.is_empty() {
            args.push(String::new());
            continue;
        }
        for field in expansion.fields {
            glob_field(field, &mut args)?;
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::parse::lexer::{Token, tokenize};

    #[derive(Default)]
    struct Env {
        vars: HashMap<String, String>,
    }

    impl ExpandEnv for Env {
        fn var(&self, name: &str) -> Option<String> {
            self.vars.get(name).cloned()
        }
        fn set_var(&mut self, name: &str, value: &str) {
            self.vars.insert(name.into(), value.into());
        }
        fn command_output(&mut self, source: &str) -> Result<String, ShellError> {
            match source {
                "list" => Ok("a b\nc\n".into()),
                "empty" => Ok(String::new()),
                _ => Err(ShellError::new("CMD_NOT_FOUND", source)),
            }
        }
    }

    fn env() -> Env {
        let mut env = Env::default();
        env.set_var("HOME", "/home/u");
        env.set_var("NAME", "two words");
        env.set_var("EMPTY", "");
        env
    }

    fn expand(source: &str, env: &mut Env) -> Result<Vec<String>, ShellError> {
        let words: Vec<Word> = tokenize(source)
            .unwrap()
            .into_iter()
            .filter_map(|t| match t {
                Token::Word(w) => Some(w),
                _ => None,
            })
            .collect();
        expand_words(&words, env)
    }

    #[test]
    fn variables_are_not_split() {
        let mut env = env();
        assert_eq!(
            expand("echo $NAME", &mut env).unwrap(),
            ["echo", "two words"]
        );
        assert_eq!(expand("x${NAME}y", &mut env).unwrap(), ["xtwo wordsy"]);
        assert_eq!(expand("$UNSET $EMPTY end", &mut env).unwrap(), ["end"]);
        assert_eq!(expand("\"$UNSET\" ''", &mut env).unwrap(), ["", ""]);
    }

    #[test]
    fn parameter_operators() {
        let mut env = env();
        assert_eq!(
            expand("${UNSET:-def} ${EMPTY:-d2}", &mut env).unwrap(),
            ["def", "d2"]
        );
        assert_eq!(
            expand("${NAME:+yes} ${UNSET:+no}", &mut env).unwrap(),
            ["yes"]
        );
        assert_eq!(expand("${NEW:=v} $NEW", &mut env).unwrap(), ["v", "v"]);
        assert_eq!(expand("${#NAME}", &mut env).unwrap(), ["9"]);
        assert_eq!(
            expand("${UNSET:-$HOME/x}", &mut env).unwrap(),
            ["/home/u/x"]
        );
    }

    #[test]
    fn tilde_only_at_word_start() {
        let mut env = env();
        assert_eq!(
            expand("~ ~/src a~ '~' ~other", &mut env).unwrap(),
            ["/home/u", "/home/u/src", "a~", "~", "~other"]
        );
    }

    #[test]
    fn command_substitution_splits_when_unquoted() {
        let mut env = env();
        assert_eq!(expand("x$(list)", &mut env).unwrap(), ["xa", "b", "c"]);
        assert_eq!(expand("\"$(list)\"", &mut env).unwrap(), ["a b\nc"]);
        assert_eq!(expand("$(empty) z", &mut env).unwrap(), ["z"]);
        assert_eq!(
            expand("$(nope)", &mut env).unwrap_err().code,
            "CMD_NOT_FOUND"
        );
    }

    #[test]
    fn globs_match_sorted_and_fail_without_match() {
        let dir = std::env::temp_dir().join(format!("hzksh-glob-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["b.rs", "a.rs", ".hidden.rs", "c.txt"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let base = dir.to_string_lossy();
        let mut env = env();

        let found = expand(&format!("{base}/*.rs"), &mut env).unwrap();
        assert_eq!(found, [format!("{base}/a.rs"), format!("{base}/b.rs")]);

        let quoted = expand(&format!("'{base}/*.rs'"), &mut env).unwrap();
        assert_eq!(quoted, [format!("{base}/*.rs")]);

        let missing = expand(&format!("{base}/*.go"), &mut env).unwrap_err();
        assert_eq!(missing.code, NO_MATCH);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn variable_values_are_not_globbed() {
        let mut env = env();
        env.set_var("PAT", "*");
        assert_eq!(expand("$PAT", &mut env).unwrap(), ["*"]);
    }
}
