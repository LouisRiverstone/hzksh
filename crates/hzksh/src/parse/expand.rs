//! Word expansion: tilde, parameters, command substitution and globs.
//!
//! Defaults: unquoted variables are not split into fields nor
//! globbed, unquoted `$(...)` output is split on whitespace, and a glob with
//! no match is an error (`NO_MATCH`). A script that sets `IFS` to something
//! else (`IFS=:`) asks for splitting: unquoted variables and `$(...)` are
//! then split on its characters.

use super::arith::{ArithVars, evaluate};
use super::ast::{Part, VarOp, Word};
use super::lexer::lex_word;
use crate::ShellError;

pub const NO_MATCH: &str = "NO_MATCH";
pub const VAR_UNBOUND: &str = "VAR_UNBOUND";

/// What expansion needs from the shell.
pub trait ExpandEnv {
    fn var(&self, name: &str) -> Option<String>;
    fn set_var(&mut self, name: &str, value: &str);
    /// Runs `source` and returns its stdout.
    fn command_output(&mut self, source: &str) -> Result<String, ShellError>;
    /// `$1`, `$2`, ...: what `$@` expands to.
    fn positional(&self) -> Vec<String> {
        Vec::new()
    }
    /// `set -u`: expanding an unset variable is an error.
    fn nounset(&self) -> bool {
        false
    }
}

/// Lets arithmetic read and assign shell variables.
struct ArithEnv<'a>(&'a mut dyn ExpandEnv);

impl ArithVars for ArithEnv<'_> {
    fn get(&self, name: &str) -> Option<String> {
        self.0.var(name)
    }

    fn set(&mut self, name: &str, value: i64) {
        self.0.set_var(name, &value.to_string());
    }
}

/// `$(( expr ))`: `$x` and `$(cmd)` inside are expanded first.
fn arithmetic(raw: &str, env: &mut dyn ExpandEnv) -> Result<String, ShellError> {
    let expanded = expand_joined(&lex_word(raw, true)?, env)?;
    evaluate(&expanded, &mut ArithEnv(env)).map(|value| value.to_string())
}

/// Evaluates the text of `(( expr ))`.
pub fn arithmetic_status(raw: &str, env: &mut dyn ExpandEnv) -> Result<i64, ShellError> {
    let expanded = expand_joined(&lex_word(raw, true)?, env)?;
    evaluate(&expanded, &mut ArithEnv(env))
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

/// The default `IFS`: splitting on it is the shell's normal behavior.
const DEFAULT_IFS: &str = " \t\n";

/// `IFS` when a script set it to something other than the default.
fn custom_ifs(env: &dyn ExpandEnv) -> Option<String> {
    env.var("IFS")
        .filter(|ifs| !ifs.is_empty() && ifs != DEFAULT_IFS)
}

/// `value` split on the characters of `ifs`. Runs of whitespace separators
/// count as one; each other separator ends a field, so `a::b` with `IFS=:`
/// gives `a`, ``, `b`.
fn split_ifs(value: &str, ifs: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut pending = false;
    for c in value.chars() {
        if !ifs.contains(c) {
            current.push(c);
            pending = true;
            continue;
        }
        if c.is_whitespace() {
            if pending {
                fields.push(std::mem::take(&mut current));
                pending = false;
            }
            continue;
        }
        fields.push(std::mem::take(&mut current));
        pending = false;
    }
    if pending {
        fields.push(current);
    }
    fields
}

impl Expansion {
    /// Adds `pieces` as separate fields, the first one joining the current
    /// field.
    fn push_split(&mut self, pieces: Vec<String>) {
        for (index, piece) in pieces.iter().enumerate() {
            if index > 0 {
                self.fields.push(Field::default());
            }
            self.current().push_quoted(piece);
        }
    }
}

fn tilde(text: &str, is_first: bool, env: &dyn ExpandEnv) -> Option<String> {
    if !is_first {
        return None;
    }
    let rest = text.strip_prefix('~')?;
    // `~+` is the current directory, `~-` the previous one.
    let (name, rest) = match rest.as_bytes().first() {
        Some(b'+') => ("PWD", &rest[1..]),
        Some(b'-') => ("OLDPWD", &rest[1..]),
        _ => ("HOME", rest),
    };
    if !(rest.is_empty() || rest.starts_with('/')) {
        return None;
    }
    let base = env.var(name)?;
    Some(format!("{base}{rest}"))
}

fn var_value(
    name: &str,
    op: Option<&VarOp>,
    env: &mut dyn ExpandEnv,
) -> Result<String, ShellError> {
    let value = env.var(name);
    let plain = matches!(op, None | Some(VarOp::Length));
    if plain && value.is_none() && env.nounset() {
        let message = format!("{name}: unbound variable");
        return Err(ShellError::new(VAR_UNBOUND, message));
    }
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

/// Expands the parts of a word. `split` divides unquoted `$(...)` (and,
/// with a custom `IFS`, variables) into fields; assignments and other
/// single-string contexts keep the text whole.
fn expand_parts(
    word: &Word,
    env: &mut dyn ExpandEnv,
    split: bool,
) -> Result<Expansion, ShellError> {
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
            Part::Var {
                name,
                op: None,
                quoted,
            } if name == "@" || (name == "*" && !quoted) => {
                // Each parameter is its own argument, never split further.
                let params = env.positional();
                expansion.keep_empty |= *quoted && !params.is_empty();
                for (index, param) in params.iter().enumerate() {
                    if index > 0 {
                        expansion.fields.push(Field::default());
                    }
                    expansion.current().push_quoted(param);
                }
            }
            Part::Arith(raw) => {
                expansion.keep_empty = true;
                let value = arithmetic(raw, env)?;
                expansion.current().push_quoted(&value);
            }
            Part::Var { name, op, quoted } => {
                expansion.keep_empty |= *quoted;
                let value = var_value(name, op.as_ref(), env)?;
                match custom_ifs(env).filter(|_| split && !*quoted) {
                    Some(ifs) => expansion.push_split(split_ifs(&value, &ifs)),
                    None => expansion.current().push_quoted(&value),
                }
            }
            Part::Cmd { source, quoted } => {
                let output = env.command_output(source)?;
                let output = output.trim_end_matches('\n');
                if *quoted || !split {
                    expansion.keep_empty |= *quoted;
                    expansion.current().push_quoted(output);
                    continue;
                }
                let ifs = custom_ifs(env).unwrap_or_else(|| DEFAULT_IFS.to_owned());
                expansion.push_split(split_ifs(output, &ifs));
            }
        }
    }
    Ok(expansion)
}

/// Expands a word to a single string (no field splitting, no globbing).
/// Used for assignments, redirection targets and `${X:-word}` operands.
pub fn expand_joined(word: &Word, env: &mut dyn ExpandEnv) -> Result<String, ShellError> {
    let expansion = expand_parts(word, env, false)?;
    let texts: Vec<String> = expansion.fields.into_iter().map(|f| f.text).collect();
    Ok(texts.join(" "))
}

/// Expands a `case` pattern: quoted parts and variable values match
/// literally, unquoted `*`, `?` and `[...]` are wildcards.
pub fn expand_pattern(word: &Word, env: &mut dyn ExpandEnv) -> Result<String, ShellError> {
    let expansion = expand_parts(word, env, false)?;
    let patterns: Vec<String> = expansion.fields.into_iter().map(|f| f.pattern).collect();
    Ok(patterns.join(" "))
}

/// Whether a pattern component asks for hidden names: it starts with a
/// literal dot, written or quoted (`.g*`, `'.'g*`).
fn wants_hidden(component: &str) -> bool {
    component.starts_with('.') || component.starts_with("[.]")
}

/// Hidden names match only components that ask for them; `*` and `?` never
/// match a leading dot. Done here because the glob library also hides them
/// from patterns that start with a dot. Components under `**` must not be
/// hidden.
fn visible_for(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    let hidden = |name: &str| name.starts_with('.') && name != "." && name != "..";
    let first_deep = pattern.iter().position(|c| *c == "**");
    let Some(first_deep) = first_deep else {
        return pattern.len() != path.len()
            || pattern
                .iter()
                .zip(&path)
                .all(|(p, n)| wants_hidden(p) || !hidden(n));
    };
    let last_deep = pattern
        .iter()
        .rposition(|c| *c == "**")
        .unwrap_or(first_deep);
    let tail = pattern.len() - last_deep - 1;
    if path.len() < first_deep + tail {
        return true;
    }
    let head_ok = pattern[..first_deep]
        .iter()
        .zip(&path)
        .all(|(p, n)| wants_hidden(p) || !hidden(n));
    let tail_ok = pattern[last_deep + 1..]
        .iter()
        .zip(&path[path.len() - tail..])
        .all(|(p, n)| wants_hidden(p) || !hidden(n));
    let middle_ok = path[first_deep..path.len() - tail]
        .iter()
        .all(|n| !hidden(n));
    head_ok && tail_ok && middle_ok
}

fn glob_field(field: Field, out: &mut Vec<String>) -> Result<(), ShellError> {
    if !field.has_glob {
        out.push(field.text);
        return Ok(());
    }
    let options = glob::MatchOptions {
        require_literal_leading_dot: false,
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
        .filter(|path| visible_for(&field.pattern, path))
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
        let expansion = expand_parts(word, env, true)?;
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

/// Builtins whose `name=value` arguments are assignments: their values are
/// not split, so `local x=$(cmd)` keeps the whole output.
const DECLARATIONS: [&str; 5] = ["export", "local", "declare", "typeset", "readonly"];

/// Whether a word starts with `name=`.
fn is_assignment(word: &Word) -> bool {
    let Some(Part::Lit(text)) = word.first() else {
        return false;
    };
    let Some((name, _)) = text.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Expands the words of a simple command: like [`expand_words`], except
/// that the `name=value` arguments of `export`, `local`, `declare`,
/// `typeset` and `readonly` stay one argument each.
pub fn expand_command(words: &[Word], env: &mut dyn ExpandEnv) -> Result<Vec<String>, ShellError> {
    let Some((first, rest)) = words.split_first() else {
        return Ok(Vec::new());
    };
    let mut args = expand_words(std::slice::from_ref(first), env)?;
    let declaration = matches!(args.as_slice(), [name] if DECLARATIONS.contains(&name.as_str()));
    if !declaration {
        args.extend(expand_words(rest, env)?);
        return Ok(args);
    }
    for word in rest {
        match is_assignment(word) {
            true => args.push(expand_joined(word, env)?),
            false => args.extend(expand_words(std::slice::from_ref(word), env)?),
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
        fn positional(&self) -> Vec<String> {
            vec!["a b".into(), String::new(), "c".into()]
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
        env.set_var("PWD", "/now");
        env.set_var("OLDPWD", "/before");
        assert_eq!(
            expand("~+ ~-/x ~+x", &mut env).unwrap(),
            ["/now", "/before/x", "~+x"]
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
        let hidden = expand(&format!("{base}/.h*"), &mut env).unwrap();
        assert_eq!(hidden, [format!("{base}/.hidden.rs")]);
        let quoted_dot = expand(&format!("{base}/'.'*.rs"), &mut env).unwrap();
        assert_eq!(quoted_dot, [format!("{base}/.hidden.rs")]);

        let quoted = expand(&format!("'{base}/*.rs'"), &mut env).unwrap();
        assert_eq!(quoted, [format!("{base}/*.rs")]);

        let missing = expand(&format!("{base}/*.go"), &mut env).unwrap_err();
        assert_eq!(missing.code, NO_MATCH);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn positional_parameters_stay_separate() {
        let mut env = env();
        assert_eq!(expand("\"$@\" x", &mut env).unwrap(), ["a b", "", "c", "x"]);
        assert_eq!(expand("p$@q", &mut env).unwrap(), ["pa b", "", "cq"]);
        assert_eq!(expand("\"$*\"", &mut env).unwrap(), [""]);
    }

    #[test]
    fn arithmetic_expands_variables_first() {
        let mut env = env();
        env.set_var("N", "4");
        assert_eq!(
            expand("$((N * 2)) $(( $N + 1 )) \"$((N++))\"", &mut env).unwrap(),
            ["8", "5", "4"]
        );
        assert_eq!(env.var("N").as_deref(), Some("5"));
    }

    #[test]
    fn case_patterns_keep_quoted_text_literal() {
        let mut env = env();
        env.set_var("STAR", "*");
        let word = |source: &str| match tokenize(source).unwrap().remove(0) {
            Token::Word(w) => w,
            _ => unreachable!(),
        };
        assert_eq!(expand_pattern(&word("*.rs"), &mut env).unwrap(), "*.rs");
        assert_eq!(expand_pattern(&word("'*'.rs"), &mut env).unwrap(), "[*].rs");
        assert_eq!(expand_pattern(&word("$STAR"), &mut env).unwrap(), "[*]");
    }

    #[test]
    fn hidden_names_follow_the_pattern() {
        assert!(visible_for("src/.g*", "src/.github"));
        assert!(!visible_for("src/*", "src/.github"));
        assert!(!visible_for("*/x", ".cache/x"));
        assert!(visible_for(".cache/*", ".cache/x"));
        assert!(!visible_for(".cache/*", ".cache/.y"));
        assert!(visible_for("a/**/*.rs", "a/b/c/d.rs"));
        assert!(!visible_for("a/**/*.rs", "a/.git/c/d.rs"));
        assert!(!visible_for("a/**/*.rs", "a/b/.d.rs"));
        assert!(visible_for("a/**/.d*", "a/b/.d.rs"));
    }

    #[test]
    fn a_custom_ifs_splits_unquoted_expansions() {
        let mut env = env();
        env.set_var("V", "a:b::c");
        assert_eq!(
            expand("$V", &mut env).unwrap(),
            ["a:b::c"],
            "default IFS: no split"
        );
        env.set_var("IFS", ":");
        assert_eq!(expand("$V", &mut env).unwrap(), ["a", "b", "", "c"]);
        assert_eq!(expand("\"$V\"", &mut env).unwrap(), ["a:b::c"]);
        assert_eq!(expand("x$(list)", &mut env).unwrap(), ["xa b\nc"]);
        assert_eq!(split_ifs("  a  b ", " \t\n"), ["a", "b"]);
    }

    #[test]
    fn single_string_contexts_do_not_split() {
        let mut env = env();
        let word = |source: &str| match tokenize(source).unwrap().remove(0) {
            Token::Word(w) => w,
            _ => unreachable!(),
        };
        assert_eq!(expand_joined(&word("$(list)"), &mut env).unwrap(), "a b\nc");
        env.set_var("IFS", ":");
        env.set_var("V", "a:b");
        assert_eq!(expand_joined(&word("$V"), &mut env).unwrap(), "a:b");
    }

    #[test]
    fn declaration_assignments_stay_whole() {
        let mut env = env();
        let words = |source: &str| -> Vec<Word> {
            tokenize(source)
                .unwrap()
                .into_iter()
                .filter_map(|t| match t {
                    Token::Word(w) => Some(w),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            expand_command(&words("local x=$(list) $(list)"), &mut env).unwrap(),
            ["local", "x=a b\nc", "a", "b", "c"]
        );
        assert_eq!(
            expand_command(&words("echo x=$(list)"), &mut env).unwrap(),
            ["echo", "x=a", "b", "c"]
        );
    }

    #[test]
    fn variable_values_are_not_globbed() {
        let mut env = env();
        env.set_var("PAT", "*");
        assert_eq!(expand("$PAT", &mut env).unwrap(), ["*"]);
    }
}
