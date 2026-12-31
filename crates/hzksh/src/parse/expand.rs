//! Word expansion: tilde, parameters, command substitution and globs.
//!
//! Defaults: unquoted variables are not split into fields nor
//! globbed, unquoted `$(...)` output is split on whitespace, and a glob with
//! no match is an error (`NO_MATCH`). A script that sets `IFS` to something
//! else (`IFS=:`) asks for splitting: unquoted variables and `$(...)` are
//! then split on its characters.

use super::arith::{ArithVars, Value, evaluate};
use super::ast::{Part, ReplaceMode, VarOp, Word};
use super::lexer::lex_word;
use super::pattern::Pattern;
use crate::ShellError;
use std::path::Path;

pub const NO_MATCH: &str = "NO_MATCH";
pub const VAR_UNBOUND: &str = "VAR_UNBOUND";

/// What expansion needs from the shell.
/// What filename globbing does, from the shell's options.
#[derive(Debug, Clone, Copy, Default)]
pub struct GlobSettings {
    pub options: super::pattern::GlobOptions,
    /// A glob without matches expands to nothing instead of an error.
    pub nullglob: bool,
    /// A glob without matches is an error; off, it stays as written (the
    /// default in scripts, so `for f in *.txt` in an empty directory runs).
    pub failglob: bool,
    /// `set -f`: words are never globbed.
    pub noglob: bool,
}

pub trait ExpandEnv {
    /// How filename globs expand.
    fn glob_settings(&self) -> GlobSettings {
        GlobSettings::default()
    }
    fn var(&self, name: &str) -> Option<String>;
    fn set_var(&mut self, name: &str, value: &str);
    /// Runs `source` and returns its stdout.
    fn command_output(&mut self, source: &str) -> Result<String, ShellError>;
    /// `$1`, `$2`, ...: what `$@` expands to.
    fn positional(&self) -> Vec<String> {
        Vec::new()
    }
    /// `set -u`: expanding an unset variable is an error.
    /// `set -o posix`: unquoted expansions split on the default `IFS`
    /// too, and their values are globbed.
    fn posix(&self) -> bool {
        false
    }

    fn nounset(&self) -> bool {
        false
    }
    /// Every element of `name`, in order: one for a plain variable, `None`
    /// when unset.
    fn values(&self, name: &str) -> Option<Vec<String>> {
        self.var(name).map(|value| vec![value])
    }
    /// How many elements `values(name)` has, without copying them.
    fn count(&self, name: &str) -> usize {
        self.values(name).map_or(0, |values| values.len())
    }
    /// `${#@}`: how many positional parameters there are.
    fn positional_count(&self) -> usize {
        self.positional().len()
    }
    /// Keys of `name`'s elements (`${!a[@]}`).
    fn keys(&self, name: &str) -> Vec<String> {
        self.var(name)
            .map(|_| vec!["0".to_owned()])
            .unwrap_or_default()
    }
    /// `${name[key]}`; a plain variable is element 0.
    fn element(&self, name: &str, key: &str) -> Option<String> {
        self.var(name).filter(|_| key == "0")
    }
    fn set_element(&mut self, name: &str, key: &str, value: &str) {
        if key == "0" {
            self.set_var(name, value);
        }
    }
    /// `declare -A`: subscripts are strings, not arithmetic.
    fn is_assoc(&self, _name: &str) -> bool {
        false
    }
    /// `${name@a}`: the variable's attribute letters, empty without any.
    fn attributes(&self, _name: &str) -> String {
        String::new()
    }
    /// Names of every set variable (`${!prefix*}`).
    fn var_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// Starts `<(source)` (or `>(source)`) and returns the path that
    /// reaches it.
    fn process_substitution(&mut self, _source: &str, _output: bool) -> Result<String, ShellError> {
        Err(ShellError::new(
            PROC_SUB_UNSUPPORTED,
            "process substitution is not available here",
        ))
    }
}

pub const PROC_SUB_UNSUPPORTED: &str = "PROC_SUB_UNSUPPORTED";

/// `name[sub]` → `("name", Some("sub"))`; other names have no subscript.
pub fn split_subscript(name: &str) -> (&str, Option<&str>) {
    match name.find('[') {
        Some(open) if name.ends_with(']') => (&name[..open], Some(&name[open + 1..name.len() - 1])),
        _ => (name, None),
    }
}

/// The key that `sub` names in `base`: the expanded text for an
/// associative array, else an arithmetic index, negative counting from the
/// end. `None` when a negative index falls before the start.
pub fn element_key(
    base: &str,
    sub: &str,
    env: &mut dyn ExpandEnv,
) -> Result<Option<String>, ShellError> {
    if env.is_assoc(base) {
        return expand_joined(&lex_word(sub, true)?, env).map(Some);
    }
    let index = arithmetic_status(sub, env)?;
    if index >= 0 {
        return Ok(Some(index.to_string()));
    }
    let end = env
        .keys(base)
        .iter()
        .filter_map(|key| key.parse::<i64>().ok())
        .max()
        .map_or(0, |last: i64| last.saturating_add(1));
    Ok((end + index >= 0).then(|| (end + index).to_string()))
}

/// The value of `name`, which may carry a subscript (`a[1]`, `a[@]`).
pub fn lookup(name: &str, env: &mut dyn ExpandEnv) -> Result<Option<String>, ShellError> {
    let (base, sub) = split_subscript(name);
    let Some(sub) = sub else {
        return Ok(env.var(name));
    };
    if sub == "@" {
        return Ok(env.values(base).map(|values| values.join(" ")));
    }
    if sub == "*" {
        let separator = star_separator(env);
        return Ok(env.values(base).map(|values| values.join(&separator)));
    }
    let Some(key) = element_key(base, sub, env)? else {
        return Ok(None);
    };
    Ok(env.element(base, &key))
}

/// What `"$*"` and `"${a[*]}"` put between items: the first `IFS`
/// character, a space when `IFS` is unset, nothing when it is empty.
fn star_separator(env: &dyn ExpandEnv) -> String {
    match env.var("IFS") {
        Some(ifs) => ifs.chars().next().map(String::from).unwrap_or_default(),
        None => " ".to_owned(),
    }
}

/// Assigns `name`, which may carry a subscript.
fn store(name: &str, value: &str, env: &mut dyn ExpandEnv) -> Result<(), ShellError> {
    let (base, sub) = split_subscript(name);
    let Some(sub) = sub else {
        env.set_var(name, value);
        return Ok(());
    };
    if let Some(key) = element_key(base, sub, env)? {
        env.set_element(base, &key, value);
    }
    Ok(())
}

/// Lets arithmetic read and assign shell variables.
struct ArithEnv<'a>(&'a mut dyn ExpandEnv);

impl ArithVars for ArithEnv<'_> {
    fn get(&mut self, name: &str) -> Option<String> {
        // A bad subscript reads as unset, which arithmetic takes as 0.
        lookup(name, self.0).ok().flatten()
    }

    fn set(&mut self, name: &str, value: &str) {
        // shortcut: a bad subscript drops the assignment silently.
        let _ = store(name, value, self.0);
    }
}

/// `$(( expr ))`: `$x` and `$(cmd)` inside are expanded first.
fn arithmetic(raw: &str, env: &mut dyn ExpandEnv) -> Result<String, ShellError> {
    let expanded = expand_joined(&lex_word(raw, true)?, env)?;
    evaluate(&expanded, &mut ArithEnv(env)).map(|value| value.to_string())
}

/// Evaluates `raw` as a number: an index, an offset, `let`. A decimal is
/// cut toward zero.
pub fn arithmetic_status(raw: &str, env: &mut dyn ExpandEnv) -> Result<i64, ShellError> {
    arithmetic_value(raw, env).map(Value::as_int)
}

/// Evaluates the text of `(( expr ))`.
pub fn arithmetic_value(raw: &str, env: &mut dyn ExpandEnv) -> Result<Value, ShellError> {
    // `i < 10`, `i++`: nothing to expand first, the common case in loops.
    if !raw.contains(['$', '`', '\\', '"']) {
        return evaluate(raw, &mut ArithEnv(env));
    }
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
        self.pattern.push_str(&super::pattern::escape(text));
    }

    fn push_unquoted(&mut self, text: &str) {
        self.text.push_str(text);
        self.pattern.push_str(text);
        self.has_glob |= text.contains(['*', '?', '['])
            || text.contains("+(")
            || text.contains("@(")
            || text.contains("!(");
    }
}

struct Expansion {
    fields: Vec<Field>,
    /// False when the word was only unquoted expansions: an empty result then
    /// yields no argument at all.
    keep_empty: bool,
    /// A separator ended the last field: the next text starts a new one.
    pending_cut: bool,
    /// IFS whitespace at the end of a split value made that cut: a non-space
    /// separator opening the next split value belongs to the same one.
    cut_by_space: bool,
}

impl Expansion {
    /// Ends the current field, if there is one (an empty `""` counts).
    fn cut(&mut self) {
        self.pending_cut = !self.fields.is_empty();
    }

    fn current(&mut self) -> &mut Field {
        self.cut_by_space = false;
        if std::mem::take(&mut self.pending_cut) || self.fields.is_empty() {
            self.fields.push(Field::default());
        }
        let last = self.fields.len() - 1;
        &mut self.fields[last]
    }
}

/// The default `IFS`: splitting on it is the shell's normal behavior.
const DEFAULT_IFS: &str = " \t\n";

/// `IFS` when a script set it to something other than the default. In
/// posix mode the default splits too (an unset `IFS` counts as default).
fn custom_ifs(env: &dyn ExpandEnv) -> Option<String> {
    if env.posix() {
        let ifs = env.var("IFS").unwrap_or_else(|| DEFAULT_IFS.to_owned());
        return Some(ifs).filter(|ifs| !ifs.is_empty());
    }
    env.var("IFS")
        .filter(|ifs| !ifs.is_empty() && ifs != DEFAULT_IFS)
}

/// `value` split on the characters of `ifs`. Runs of whitespace separators
/// count as one; each other separator ends a field, so `a::b` with `IFS=:`
/// gives `a`, ``, `b`. Whitespace around such a separator is part of it.
fn split_ifs(value: &str, ifs: &str) -> Split {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut pending = false;
    // Whitespace ended the last field: a separator right after it adds none.
    let mut spaced = false;
    for c in value.chars() {
        if !ifs.contains(c) {
            current.push(c);
            pending = true;
            spaced = false;
            continue;
        }
        if c.is_whitespace() {
            if pending {
                fields.push(std::mem::take(&mut current));
                pending = false;
                spaced = true;
            }
            continue;
        }
        if !std::mem::take(&mut spaced) {
            fields.push(std::mem::take(&mut current));
        }
        pending = false;
    }
    if pending {
        fields.push(current);
    }
    let separator = |c: char| ifs.contains(c);
    let trimmed = value.trim_start_matches(|c: char| separator(c) && c.is_whitespace());
    Split {
        fields,
        // Before another separator, the empty first field already ends the
        // text in front.
        leading: trimmed.len() < value.len() && !trimmed.starts_with(separator),
        trailing: value.ends_with(separator),
        trailing_space: spaced,
        opens_with_separator: trimmed.starts_with(separator),
    }
}

/// The fields of a value, and whether separators at its ends part it from
/// the text around it.
struct Split {
    fields: Vec<String>,
    leading: bool,
    trailing: bool,
    /// The last field was ended by whitespace alone.
    trailing_space: bool,
    /// Past its leading whitespace, the value starts with a separator.
    opens_with_separator: bool,
}

impl Expansion {
    /// Adds the fields of a split expansion, joined to the text around it
    /// unless a separator stands between; with `glob` (posix mode) their
    /// wildcards match files.
    fn push_split(&mut self, split: Split, glob: bool) {
        let open = !self.fields.is_empty() && !self.pending_cut;
        // `a ` then `:b` has one separator between them, not two.
        let joined = usize::from(self.cut_by_space && split.opens_with_separator);
        // A separator yields a field, even an empty one: the word stays.
        self.keep_empty |= !split.fields.is_empty();
        if split.leading {
            self.cut();
        }
        for (index, piece) in split.fields.iter().enumerate().skip(joined) {
            if index > 0 {
                self.cut();
            }
            match glob {
                true => self.current().push_unquoted(piece),
                false => self.current().push_quoted(piece),
            }
        }
        if split.trailing {
            self.cut();
        }
        self.cut_by_space = match split.fields.is_empty() {
            // Empty or blank: blanks end an open field.
            true => self.cut_by_space || (open && split.trailing),
            false => split.trailing_space,
        };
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
        return user_home(rest);
    }
    let base = env.var(name)?;
    Some(format!("{base}{rest}"))
}

/// `~name/rest`: the home directory of user `name`; `None` (the text stays
/// as written) when there is no such user.
fn user_home(text: &str) -> Option<String> {
    let (user, rest) = text.split_at(text.find('/').unwrap_or(text.len()));
    let valid = user
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid {
        return None;
    }
    let found = nix::unistd::User::from_name(user).ok()??;
    Some(format!("{}{rest}", found.dir.display()))
}

/// A pattern operand (`${X#pattern}`) as a glob. Quoted parts match
/// literally; an invalid pattern matches itself.
fn glob_pattern(word: &Word, env: &mut dyn ExpandEnv) -> Result<Pattern, ShellError> {
    Ok(Pattern::new(&expand_pattern(word, env)?))
}

/// Every char boundary of `value`, `0` and `len` included.
fn boundaries(value: &str) -> Vec<usize> {
    value
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(value.len()))
        .collect()
}

fn trim_prefix(value: &str, pattern: &Pattern, longest: bool) -> String {
    let chars: Vec<char> = value.chars().collect();
    let ends = pattern.ends_from(&chars, 0);
    let end = match longest {
        true => ends.last(),
        false => ends.first(),
    };
    let bounds = boundaries(value);
    end.map_or_else(|| value.to_owned(), |end| value[bounds[*end]..].to_owned())
}

fn trim_suffix(value: &str, pattern: &Pattern, longest: bool) -> String {
    let chars: Vec<char> = value.chars().collect();
    let starts = pattern.starts_to_end(&chars);
    let start = match longest {
        true => starts.first(),
        false => starts.last(),
    };
    let bounds = boundaries(value);
    start.map_or_else(
        || value.to_owned(),
        |start| value[..bounds[*start]].to_owned(),
    )
}

/// `${X/pattern/with}`: replaces the longest match at the first (or every)
/// position where one starts.
fn replace(value: &str, pattern: &Pattern, with: &str, mode: ReplaceMode) -> String {
    let bounds = boundaries(value);
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let matches_empty_at = |at: usize| pattern.ends_from(&chars, at).contains(&at);
    // `${X/#/with}` inserts at the start: no longer match begins there.
    if mode == ReplaceMode::Prefix
        && matches_empty_at(0)
        && !pattern.ends_from(&chars, 0).iter().any(|end| *end > 0)
    {
        return format!("{with}{value}");
    }
    let mut index = 0;
    while index < chars.len() {
        let anchored_out = mode == ReplaceMode::Prefix && index > 0;
        // The longest non-empty match starting here.
        let end = match anchored_out {
            true => None,
            false => pattern
                .ends_from(&chars, index)
                .into_iter()
                .rev()
                .filter(|end| mode != ReplaceMode::Suffix || *end == chars.len())
                .find(|end| *end > index),
        };
        let Some(end) = end else {
            out.push_str(&value[bounds[index]..bounds[index + 1]]);
            index += 1;
            continue;
        };
        out.push_str(with);
        if mode != ReplaceMode::All {
            out.push_str(&value[bounds[end]..]);
            return out;
        }
        index = end;
    }
    if mode == ReplaceMode::Suffix && matches_empty_at(chars.len()) {
        out.push_str(with);
    }
    out
}

/// `${X:offset:length}` over characters; negative values count from the end.
fn slice<T: Clone>(items: &[T], offset: i64, length: Option<i64>) -> Vec<T> {
    let len = items.len() as i64;
    let start = match offset {
        // Before the first item: nothing.
        o if o < 0 && len + o < 0 => return Vec::new(),
        o if o < 0 => len + o,
        o => o.min(len),
    };
    let end = match length {
        None => len,
        Some(l) if l < 0 => (len + l).max(start),
        Some(l) => start.saturating_add(l).min(len),
    };
    items[start as usize..end.max(start) as usize].to_vec()
}

fn slice_bounds(
    offset: &str,
    length: Option<&String>,
    env: &mut dyn ExpandEnv,
) -> Result<(i64, Option<i64>), ShellError> {
    let offset = arithmetic_status(offset, env)?;
    let length = length.map(|raw| arithmetic_status(raw, env)).transpose()?;
    Ok((offset, length))
}

fn change_case(value: &str, upper: bool, all: bool) -> String {
    let convert = |text: &str| match upper {
        true => text.to_uppercase(),
        false => text.to_lowercase(),
    };
    if all {
        return convert(value);
    }
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    format!("{}{}", convert(&first.to_string()), chars.as_str())
}

fn toggle_case(value: &str, all: bool) -> String {
    let toggle = |c: char| -> String {
        match c.is_uppercase() {
            true => c.to_lowercase().collect(),
            false => c.to_uppercase().collect(),
        }
    };
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    match all {
        true => value.chars().map(toggle).collect(),
        false => format!("{}{}", toggle(first), chars.as_str()),
    }
}

/// `${v@P}`: `value` with the prompt escapes replaced (`\u` user, `\h`
/// host, `\w` directory with `~`, `\W` its last part, `\$` `#` for root,
/// `\t` time...). `\[` and `\]` only mark invisible text: dropped.
fn prompt_escapes(value: &str, env: &mut dyn ExpandEnv) -> String {
    let var = |name: &str| env.var(name).unwrap_or_default();
    let host = var("HOSTNAME");
    let pwd = var("PWD");
    let home = var("HOME");
    let tilde = match pwd.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => pwd.clone(),
    };
    let now =
        |format: &str| jiff::fmt::strtime::format(format, &jiff::Zoned::now()).unwrap_or_default();
    let mut out = String::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(code) = chars.next() else {
            out.push('\\');
            break;
        };
        match code {
            'u' => out.push_str(&var("USER")),
            'h' => out.push_str(host.split('.').next().unwrap_or_default()),
            'H' => out.push_str(&host),
            'w' => out.push_str(&tilde),
            'W' => match tilde.as_str() {
                "/" | "~" => out.push_str(&tilde),
                _ => out.push_str(tilde.rsplit('/').next().unwrap_or_default()),
            },
            '$' => out.push(if var("EUID") == "0" { '#' } else { '$' }),
            's' => out.push_str("hzksh"),
            'v' | 'V' => out.push_str(env!("CARGO_PKG_VERSION")),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            'a' => out.push('\x07'),
            'e' => out.push('\x1b'),
            't' => out.push_str(&now("%H:%M:%S")),
            'T' => out.push_str(&now("%I:%M:%S")),
            '@' => out.push_str(&now("%I:%M %p")),
            'A' => out.push_str(&now("%H:%M")),
            'd' => out.push_str(&now("%a %b %d")),
            '[' | ']' => {}
            '\\' => out.push('\\'),
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// The operators applied to each element of a list (`${a[@]#x}`).
fn transform(
    value: &str,
    op: &VarOp,
    env: &mut dyn ExpandEnv,
) -> Result<Option<String>, ShellError> {
    let result = match op {
        VarOp::TrimPrefix { pattern, longest } => {
            trim_prefix(value, &glob_pattern(pattern, env)?, *longest)
        }
        VarOp::TrimSuffix { pattern, longest } => {
            trim_suffix(value, &glob_pattern(pattern, env)?, *longest)
        }
        VarOp::Replace {
            pattern,
            with,
            mode,
        } => {
            let pattern = glob_pattern(pattern, env)?;
            let with = expand_joined(with, env)?;
            replace(value, &pattern, &with, *mode)
        }
        VarOp::Case { upper, all } => change_case(value, *upper, *all),
        VarOp::ToggleCase { all } => toggle_case(value, *all),
        VarOp::Transform('P') => prompt_escapes(value, env),
        VarOp::Transform('Q') => quote_for_input(value),
        VarOp::Transform('E') => super::lexer::decode_escapes(value),
        VarOp::Transform('U') => value.to_uppercase(),
        VarOp::Transform('u') => change_case(value, true, false),
        VarOp::Transform('L') => value.to_lowercase(),
        _ => return Ok(None),
    };
    Ok(Some(result))
}

/// `value` in single quotes, ready to be read back as one word.
fn quote_for_input(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Variables whose name starts with `prefix`, sorted.
fn names_with(prefix: &str, env: &dyn ExpandEnv) -> Vec<String> {
    let mut names: Vec<String> = env
        .var_names()
        .into_iter()
        .filter(|name| name.starts_with(prefix))
        .collect();
    names.sort();
    names
}

/// `${X@A}`: an assignment that recreates X.
fn assignment_for(name: &str, env: &dyn ExpandEnv) -> String {
    let (base, _) = split_subscript(name);
    let Some(values) = env.values(base) else {
        return String::new();
    };
    let keys = env.keys(base);
    let is_array = env.is_assoc(base) || keys.len() != 1 || keys.first().is_some_and(|k| k != "0");
    if !is_array {
        let value = values.into_iter().next().unwrap_or_default();
        return format!("{base}={}", quote_for_input(&value));
    }
    let flag = match env.is_assoc(base) {
        true => "-A",
        false => "-a",
    };
    let items: Vec<String> = keys
        .iter()
        .zip(&values)
        .map(|(key, value)| format!("[{key}]={}", quote_for_input(value)))
        .collect();
    format!("declare {flag} {base}=({})", items.join(" "))
}

/// Whether `name` stands for a list of words: `$@`, `${a[@]}`, or `$*` /
/// `${a[*]}` outside quotes (inside them they join into one word).
fn is_list(name: &str, quoted: bool) -> bool {
    match split_subscript(name) {
        (_, Some("@")) => true,
        (_, Some("*")) => !quoted,
        ("@", None) => true,
        ("*", None) => !quoted,
        _ => false,
    }
}

/// The words of a list (`"$@"`, `"${a[@]}"`, `"${!a[@]}"`), with a slice
/// or a per-element operator applied. In quotes, `*` with such an operator
/// gives one word: the changed items, joined. `None` when `name` is not a
/// list or the operator works on the joined text (`${a[@]:-x}`).
fn list_items(
    name: &str,
    op: Option<&VarOp>,
    quoted: bool,
    env: &mut dyn ExpandEnv,
) -> Result<Option<Vec<String>>, ShellError> {
    let joined = matches!(
        op,
        Some(
            VarOp::Length
                | VarOp::Default { .. }
                | VarOp::Assign { .. }
                | VarOp::Alternative { .. }
                | VarOp::Error { .. }
        )
    );
    if let Some(VarOp::Names { at }) = op {
        let names = names_with(name, env);
        return Ok(Some(match *at || !quoted {
            true => names,
            false => vec![names.join(" ")],
        }));
    }
    // `"${*#a}"`, `"${a[*]@Q}"`: item by item, then one word.
    let (base, sub) = split_subscript(name);
    // `"${s[*]:1}"` of a plain variable cuts characters, not items.
    // shortcut: an array holding only element 0 looks the same here.
    let scalar_slice = matches!(op, Some(VarOp::Slice { .. }))
        && sub == Some("*")
        && !env.is_assoc(base)
        && env.keys(base) == ["0"];
    let star = quoted
        && (sub == Some("*") || name == "*")
        && !scalar_slice
        && !matches!(op, None | Some(VarOp::Transform('A')));
    if joined || !(star || is_list(name, quoted)) {
        return Ok(None);
    }
    if let Some(VarOp::Transform('A')) = op {
        return Ok(Some(vec![assignment_for(name, env)]));
    }
    if let (Some(_), Some(VarOp::Transform('a'))) = (sub, op) {
        // One per element; a declared array without elements still says
        // what it is, and a variable without attributes gives no word.
        let letters = env.attributes(base);
        let count = match letters.is_empty() {
            true => 0,
            false => env.count(base).max(1),
        };
        let items = vec![letters; count];
        return Ok(Some(match star {
            true => vec![items.join(&star_separator(env))],
            false => items,
        }));
    }
    let mut items = match (sub, op) {
        (None, _) => env.positional(),
        (Some(_), Some(VarOp::Indirect)) => env.keys(base),
        (Some(_), _) => env.values(base).unwrap_or_default(),
    };
    match op {
        None | Some(VarOp::Indirect) => {}
        // Positional parameters have no attributes.
        Some(VarOp::Transform('a')) => items.iter_mut().for_each(String::clear),
        Some(VarOp::Slice { offset, length }) => {
            let (offset, length) = slice_bounds(offset, length.as_ref(), env)?;
            // `${@:0}` starts at `$0`.
            if sub.is_none() {
                items.insert(0, env.var("0").unwrap_or_default());
            }
            items = slice(&items, offset, length);
        }
        Some(op) => {
            let mut changed = Vec::with_capacity(items.len());
            for item in &items {
                changed.extend(transform(item, op, env)?);
            }
            items = changed;
        }
    }
    if star {
        return Ok(Some(vec![items.join(&star_separator(env))]));
    }
    Ok(Some(items))
}

fn var_value(
    name: &str,
    op: Option<&VarOp>,
    env: &mut dyn ExpandEnv,
) -> Result<String, ShellError> {
    // `${#@}` and `${#a[@]}` only count: the list is never joined.
    if let Some(VarOp::Length) = op {
        if matches!(name, "@" | "*") {
            return Ok(env.positional_count().to_string());
        }
        if let (base, Some("@" | "*")) = split_subscript(name) {
            return Ok(env.count(base).to_string());
        }
    }
    let value = lookup(name, env)?;
    let tests_value = matches!(
        op,
        Some(
            VarOp::Default { .. }
                | VarOp::Assign { .. }
                | VarOp::Alternative { .. }
                | VarOp::Error { .. }
        )
    );
    let (_, sub) = split_subscript(name);
    let whole_list = matches!(sub, Some("@" | "*"));
    // `${#!}` without a background job is 0, even under `set -u`.
    let empty_job = name == "!" && matches!(op, Some(VarOp::Length));
    if !tests_value && !whole_list && !empty_job && value.is_none() && env.nounset() {
        let message = format!("{name}: unbound variable");
        return Err(ShellError::new(VAR_UNBOUND, message));
    }
    let Some(op) = op else {
        return Ok(value.unwrap_or_default());
    };
    if let Some(changed) = transform(value.as_deref().unwrap_or_default(), op, env)? {
        return Ok(changed);
    }
    // With the colon, an empty value counts as unset.
    let present = |colon: bool| value.as_deref().is_some_and(|v| !colon || !v.is_empty());
    match op {
        VarOp::Length => Ok(value.unwrap_or_default().chars().count().to_string()),
        VarOp::Default { colon, .. } | VarOp::Assign { colon, .. } if present(*colon) => {
            Ok(value.unwrap_or_default())
        }
        VarOp::Default { word, .. } => expand_joined(word, env),
        VarOp::Assign { word, .. } => {
            let fallback = expand_joined(word, env)?;
            store(name, &fallback, env)?;
            Ok(fallback)
        }
        VarOp::Alternative { word, colon } if present(*colon) => expand_joined(word, env),
        VarOp::Alternative { .. } => Ok(String::new()),
        VarOp::Error { colon, .. } if present(*colon) => Ok(value.unwrap_or_default()),
        VarOp::Error { word, .. } => {
            let message = expand_joined(word, env)?;
            let message = match message.is_empty() {
                true => "parameter null or not set".to_owned(),
                false => message,
            };
            Err(ShellError::new(VAR_UNBOUND, format!("{name}: {message}")))
        }
        VarOp::Slice { offset, length } => {
            let (offset, length) = slice_bounds(offset, length.as_ref(), env)?;
            let chars: Vec<char> = value.unwrap_or_default().chars().collect();
            Ok(slice(&chars, offset, length).into_iter().collect())
        }
        VarOp::Indirect => {
            let target = value.unwrap_or_default();
            Ok(lookup(&target, env)?.unwrap_or_default())
        }
        VarOp::Names { .. } => Ok(names_with(name, env).join(" ")),
        VarOp::Transform('A') => Ok(match value {
            Some(_) => assignment_for(name, env),
            None => String::new(),
        }),
        // An unset variable may still have attributes (`declare -i n`).
        VarOp::Transform('a') => Ok(env.attributes(split_subscript(name).0)),
        VarOp::Transform(_) => Ok(value.unwrap_or_default()),
        // Handled by `transform`.
        VarOp::TrimPrefix { .. }
        | VarOp::ToggleCase { .. }
        | VarOp::TrimSuffix { .. }
        | VarOp::Replace { .. }
        | VarOp::Case { .. } => Ok(value.unwrap_or_default()),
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
        pending_cut: false,
        cut_by_space: false,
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
            Part::Arith(raw) => {
                expansion.keep_empty = true;
                let value = arithmetic(raw, env)?;
                expansion.current().push_quoted(&value);
            }
            Part::ProcSub { source, output } => {
                expansion.keep_empty = true;
                let path = env.process_substitution(source, *output)?;
                expansion.current().push_quoted(&path);
            }
            Part::Var { name, op, quoted } => {
                // Each word of a list is its own argument, never split
                // further.
                if let Some(items) = list_items(name, op.as_ref(), *quoted, env)? {
                    expansion.keep_empty |= *quoted && !items.is_empty();
                    // posix: unquoted `$@` splits and globs each item.
                    if split && !*quoted && env.posix() {
                        let ifs = custom_ifs(env);
                        // Items are joined by the first `IFS` character: when
                        // it is a blank, a separator opening the next item
                        // belongs to the same boundary.
                        let blank_join = ifs
                            .as_deref()
                            .is_some_and(|ifs| ifs.starts_with(char::is_whitespace));
                        for (index, item) in items.iter().enumerate() {
                            if index > 0 && !expansion.pending_cut {
                                expansion.cut();
                                expansion.cut_by_space |= blank_join;
                            }
                            match &ifs {
                                Some(ifs) => expansion.push_split(split_ifs(item, ifs), true),
                                None => expansion.current().push_unquoted(item),
                            }
                        }
                        continue;
                    }
                    for (index, item) in items.iter().enumerate() {
                        if index > 0 {
                            expansion.fields.push(Field::default());
                        }
                        expansion.current().push_quoted(item);
                    }
                    continue;
                }
                expansion.keep_empty |= *quoted;
                let value = var_value(name, op.as_ref(), env)?;
                // posix: the value's wildcards are live, in globs and in
                // `case` patterns alike (the text itself does not change).
                let glob = !*quoted && env.posix();
                match custom_ifs(env).filter(|_| split && !*quoted) {
                    Some(ifs) => expansion.push_split(split_ifs(&value, &ifs), glob),
                    // Unquoted and empty: it adds no field.
                    None if !*quoted && value.is_empty() => {}
                    None if glob => expansion.current().push_unquoted(&value),
                    None => expansion.current().push_quoted(&value),
                }
            }
            Part::Cmd { source, quoted } => {
                let mut output = env.command_output(source)?;
                // A NUL in a word would make every program run with it
                // fail ("nul byte found"): dropped, as bash does.
                output.retain(|c| c != '\0');
                let output = output.trim_end_matches('\n');
                if *quoted || !split {
                    expansion.keep_empty |= *quoted;
                    expansion.current().push_quoted(output);
                    continue;
                }
                let glob = env.posix();
                match custom_ifs(env) {
                    Some(ifs) => expansion.push_split(split_ifs(output, &ifs), glob),
                    None if output.is_empty() => {}
                    // `IFS=` in posix mode: one field, still globbed.
                    None if glob && env.var("IFS").is_some_and(|ifs| ifs.is_empty()) => {
                        expansion.current().push_unquoted(output);
                    }
                    None => expansion.push_split(split_ifs(output, DEFAULT_IFS), glob),
                }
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

/// The operand of `=~` as a regular expression: quoted pieces (and quoted
/// variables) match literally, the rest is regex syntax.
pub fn expand_regex(word: &Word, env: &mut dyn ExpandEnv) -> Result<String, ShellError> {
    let mut regex = String::new();
    for part in word {
        let literal = match part {
            Part::Lit(text) => {
                regex.push_str(text);
                continue;
            }
            Part::Quoted(text) => {
                regex.push_str(&regex::escape(text));
                continue;
            }
            Part::Var { quoted, .. } | Part::Cmd { quoted, .. } => *quoted,
            Part::Arith(_) | Part::ProcSub { .. } => false,
        };
        let text = expand_joined(&vec![part.clone()], env)?;
        match literal {
            true => regex.push_str(&regex::escape(&text)),
            false => regex.push_str(&text),
        }
    }
    Ok(regex)
}

fn glob_field(
    field: Field,
    out: &mut Vec<String>,
    settings: GlobSettings,
) -> Result<(), ShellError> {
    if settings.noglob {
        out.push(field.text);
        return Ok(());
    }
    if !field.has_glob {
        out.push(field.text);
        return Ok(());
    }
    if !super::pattern::has_wildcard(&field.pattern) {
        out.push(field.text);
        return Ok(());
    }
    // `*(.)`, `*(om[1,3])`: the files kept, in what order.
    let (pattern, qualifiers) = match super::qualifier::split(&field.pattern) {
        Some((glob, qualifiers)) if super::pattern::has_wildcard(glob) => (glob, Some(qualifiers)),
        _ => (field.pattern.as_str(), None),
    };
    let mut settings = settings;
    if let Some(qualifiers) = &qualifiers {
        settings.nullglob |= qualifiers.nullglob;
        settings.options.dotglob |= qualifiers.dotglob;
    }
    // Relative patterns resolve against the shell's directory, which is
    // also the process's.
    let mut matches = super::pattern::glob(pattern, Path::new("."), settings.options);
    if let Some(qualifiers) = &qualifiers {
        matches = qualifiers.apply(matches, Path::new("."));
    }
    if matches.is_empty() && settings.nullglob {
        return Ok(());
    }
    if matches.is_empty() && !settings.failglob {
        out.push(field.text);
        return Ok(());
    }
    if matches.is_empty() {
        return Err(ShellError::new(
            NO_MATCH,
            format!("no matches found: {}", field.text),
        ));
    }
    out.extend(matches);
    Ok(())
}

/// A word cut into unquoted characters, where brace expansion looks for
/// `{`, `,`, `..` and `}`, and the other parts, which it keeps whole.
#[derive(Clone)]
enum Atom<'a> {
    Char(char),
    Part(&'a Part),
}

/// Brace expansions produce at most this many words; past it the braces
/// stay as written.
const MAX_BRACE_WORDS: usize = 100_000;

fn atoms(word: &Word) -> Vec<Atom<'_>> {
    let mut atoms = Vec::new();
    for part in word {
        match part {
            Part::Lit(text) => atoms.extend(text.chars().map(Atom::Char)),
            other => atoms.push(Atom::Part(other)),
        }
    }
    atoms
}

fn to_word(atoms: &[Atom<'_>]) -> Word {
    let mut word = Word::new();
    for atom in atoms {
        match (atom, word.last_mut()) {
            (Atom::Char(c), Some(Part::Lit(text))) => text.push(*c),
            (Atom::Char(c), _) => word.push(Part::Lit(c.to_string())),
            (Atom::Part(part), _) => word.push((*part).clone()),
        }
    }
    word
}

/// The words of `{1..5}`, `{01..10}`, `{10..1..2}`, `{a..e}`.
fn sequence(text: &str) -> Option<Vec<String>> {
    let mut pieces = text.split("..");
    let (start, end) = (pieces.next()?, pieces.next()?);
    let step = match pieces.next() {
        Some(step) => step.parse::<i64>().ok()?.unsigned_abs().max(1),
        None => 1,
    };
    if pieces.next().is_some() {
        return None;
    }
    let as_letter = |text: &str| {
        let mut chars = text.chars();
        let c = chars.next()?;
        (chars.next().is_none() && c.is_ascii_alphabetic()).then_some(c as i64)
    };
    if let (Some(first), Some(last)) = (as_letter(start), as_letter(end)) {
        return Some(
            range(first, last, step)?
                .iter()
                .filter_map(|c| u8::try_from(*c).ok())
                .map(|c| (c as char).to_string())
                .collect(),
        );
    }
    let (first, last) = (start.parse::<i64>().ok()?, end.parse::<i64>().ok()?);
    let padded = |text: &str| {
        text.trim_start_matches('-').len() > 1 && text.trim_start_matches('-').starts_with('0')
    };
    let width = match padded(start) || padded(end) {
        true => start.len().max(end.len()),
        false => 0,
    };
    Some(
        range(first, last, step)?
            .iter()
            .map(|n| format!("{n:0width$}"))
            .collect(),
    )
}

/// `first` to `last` (either direction) by `step`, bounded in size.
fn range(first: i64, last: i64, step: u64) -> Option<Vec<i64>> {
    let count = (first.abs_diff(last) / step).checked_add(1)?;
    if count > MAX_BRACE_WORDS as u64 {
        return None;
    }
    // Every value lies between `first` and `last`, so wrapping is exact.
    let step = (step as i64).wrapping_mul(if last < first { -1 } else { 1 });
    let value = |i: i64| first.wrapping_add(i.wrapping_mul(step));
    Some((0..count as i64).map(value).collect())
}

/// The alternatives of the brace group opening at `open`, and where it
/// closes. `None` when it is not a group (`{}`, `{a}`, no closing brace).
fn brace_group<'a>(atoms: &[Atom<'a>], open: usize) -> Option<(Vec<Vec<Atom<'a>>>, usize)> {
    let mut depth = 0;
    let mut commas = Vec::new();
    let mut close = None;
    for (index, atom) in atoms.iter().enumerate().skip(open) {
        match atom {
            Atom::Char('{') => depth += 1,
            Atom::Char('}') => {
                depth -= 1;
                if depth == 0 {
                    close = Some(index);
                    break;
                }
            }
            Atom::Char(',') if depth == 1 => commas.push(index),
            _ => {}
        }
    }
    let close = close?;
    if !commas.is_empty() {
        let mut bounds = vec![open];
        bounds.extend(&commas);
        bounds.push(close);
        let alternatives = bounds
            .windows(2)
            .map(|pair| atoms[pair[0] + 1..pair[1]].to_vec())
            .collect();
        return Some((alternatives, close));
    }
    let inner: Option<String> = atoms[open + 1..close]
        .iter()
        .map(|atom| match atom {
            Atom::Char(c) => Some(*c),
            Atom::Part(_) => None,
        })
        .collect();
    let words = sequence(&inner?)?;
    let alternatives = words
        .into_iter()
        .map(|word| word.chars().map(Atom::Char).collect())
        .collect();
    Some((alternatives, close))
}

fn expand_braces<'a>(atoms: Vec<Atom<'a>>, out: &mut Vec<Vec<Atom<'a>>>) {
    let group = (0..atoms.len())
        .filter(|index| matches!(atoms[*index], Atom::Char('{')))
        .find_map(|open| {
            brace_group(&atoms, open).map(|(alternatives, close)| (open, alternatives, close))
        });
    let Some((open, alternatives, close)) = group else {
        out.push(atoms);
        return;
    };
    for alternative in alternatives {
        if out.len() >= MAX_BRACE_WORDS {
            return;
        }
        let mut combined = atoms[..open].to_vec();
        combined.extend(alternative);
        combined.extend_from_slice(&atoms[close + 1..]);
        expand_braces(combined, out);
    }
}

/// `pre{a,b}post` → `prea`, `preb`... and `{1..3}` → `1`, `2`, `3`. Only
/// unquoted braces count.
pub fn brace_expand(word: &Word) -> Vec<Word> {
    let mut out = Vec::new();
    expand_braces(atoms(word), &mut out);
    out.iter().map(|atoms| to_word(atoms)).collect()
}

fn has_braces(word: &Word) -> bool {
    word.iter()
        .any(|part| matches!(part, Part::Lit(text) if text.contains('{')))
}

/// Expands command words into arguments.
pub fn expand_words(words: &[Word], env: &mut dyn ExpandEnv) -> Result<Vec<String>, ShellError> {
    let mut args = Vec::with_capacity(words.len());
    for word in words {
        if has_braces(word) {
            for expanded in brace_expand(word) {
                expand_word(&expanded, env, &mut args)?;
            }
            continue;
        }
        expand_word(word, env, &mut args)?;
    }
    Ok(args)
}

/// Expands one word (after brace expansion) into `args`.
fn expand_word(
    word: &Word,
    env: &mut dyn ExpandEnv,
    args: &mut Vec<String>,
) -> Result<(), ShellError> {
    let expansion = expand_parts(word, env, true)?;
    let is_empty = expansion.fields.iter().all(|f| f.text.is_empty());
    if is_empty && !expansion.keep_empty {
        return Ok(());
    }
    if expansion.fields.is_empty() {
        args.push(String::new());
        return Ok(());
    }
    let settings = env.glob_settings();
    for field in expansion.fields {
        glob_field(field, args, settings)?;
    }
    Ok(())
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
    let name = name.strip_suffix('+').unwrap_or(name);
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Expands the words of a simple command: like [`expand_words`], except
/// that the `name=value` arguments of `export`, `local`, `declare`,
/// `typeset` and `readonly` stay one argument each, and so do the
/// expressions of `let`.
pub fn expand_command(words: &[Word], env: &mut dyn ExpandEnv) -> Result<Vec<String>, ShellError> {
    let Some((first, rest)) = words.split_first() else {
        return Ok(Vec::new());
    };
    let mut args = expand_words(std::slice::from_ref(first), env)?;
    // `let a=5*3`: expressions, neither split nor globbed.
    if matches!(args.as_slice(), [name] if name == "let") {
        for word in rest {
            args.push(expand_joined(word, env)?);
        }
        return Ok(args);
    }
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
        posix: bool,
        args: Option<Vec<String>>,
        /// The one array, `a`.
        array: Option<Vec<String>>,
    }

    impl ExpandEnv for Env {
        fn var(&self, name: &str) -> Option<String> {
            self.vars.get(name).cloned()
        }
        fn set_var(&mut self, name: &str, value: &str) {
            self.vars.insert(name.into(), value.into());
        }
        fn positional(&self) -> Vec<String> {
            self.args
                .clone()
                .unwrap_or_else(|| vec!["a b".into(), String::new(), "c".into()])
        }
        fn posix(&self) -> bool {
            self.posix
        }
        fn values(&self, name: &str) -> Option<Vec<String>> {
            self.array.clone().filter(|_| name == "a")
        }
        fn keys(&self, name: &str) -> Vec<String> {
            let len = self.values(name).map_or(0, |values| values.len());
            (0..len).map(|key| key.to_string()).collect()
        }
        fn command_output(&mut self, source: &str) -> Result<String, ShellError> {
            match source {
                "colon" => Ok(":".into()),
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
    fn lengths_of_lists_count_the_items() {
        let mut env = env();
        env.array = Some(vec!["x y".into(), "z".into()]);
        env.set_var("@", "a b  c");
        env.set_var("*", "a b  c");
        assert_eq!(
            expand("${#a[@]} \"${#a[*]}\" ${#u[@]} ${#@} \"${#*}\"", &mut env).unwrap(),
            ["2", "2", "0", "3", "3"]
        );
    }

    #[test]
    fn quoted_star_applies_the_operator_to_each_item() {
        let mut env = env();
        env.args = Some(vec!["ab".into(), "ab".into()]);
        env.set_var("0", "sh");
        env.set_var("*", "ab ab");
        env.set_var("#", "2");
        for (source, expected) in [
            ("\"${*/a/X}\"", "Xb Xb"),
            ("\"${*//b/Y}\"", "aY aY"),
            ("\"${*#a}\"", "b b"),
            ("\"${*##a}\"", "b b"),
            ("\"${*%b}\"", "a a"),
            ("\"${*%%b}\"", "a a"),
            ("\"${*^}\"", "Ab Ab"),
            ("\"${*^^}\"", "AB AB"),
            ("\"${*,,}\"", "ab ab"),
            ("\"${*~}\"", "Ab Ab"),
            ("\"${*~~}\"", "AB AB"),
            ("\"${*@Q}\"", "'ab' 'ab'"),
            ("\"${*@U}\"", "AB AB"),
            ("\"${*:2}\"", "ab"),
            ("\"${*:1:1}\"", "ab"),
            ("\"${*:0}\"", "sh ab ab"),
            ("\"${*: -1}\"", "ab"),
            ("\"${*:5}\"", ""),
            ("\"${*}\"", "ab ab"),
            ("\"${*:-z}\"", "ab ab"),
            ("\"${*:+y}\"", "y"),
            ("\"${#*}\"", "2"),
        ] {
            assert_eq!(expand(source, &mut env).unwrap(), [expected], "{source}");
        }
        assert_eq!(
            expand("${*/a/X} \"${@/a/X}\"", &mut env).unwrap(),
            ["Xb", "Xb", "Xb", "Xb"]
        );
        for (ifs, replaced, sliced) in [("-", "Xb-Xb", "ab-ab"), ("", "XbXb", "abab")] {
            env.set_var("IFS", ifs);
            assert_eq!(expand("\"${*/a/X}\"", &mut env).unwrap(), [replaced]);
            assert_eq!(expand("\"${*:1}\"", &mut env).unwrap(), [sliced]);
        }
        env.vars.remove("IFS");
        env.args = Some(Vec::new());
        for source in ["\"${*@Q}\"", "\"${*/a/b}\"", "\"${*#a}\""] {
            assert_eq!(expand(source, &mut env).unwrap(), [""], "{source}");
        }
    }

    #[test]
    fn attributes_of_an_environment_without_any_are_empty() {
        let mut env = env();
        env.array = Some(vec!["x".into()]);
        for source in ["\"${NAME@a}\"", "\"${unset@a}\"", "\"${a[*]@a}\""] {
            assert_eq!(expand(source, &mut env).unwrap(), [""], "{source}");
        }
        assert!(expand("\"${a[@]@a}\"", &mut env).unwrap().is_empty());
    }

    #[test]
    fn quoted_array_star_applies_the_operator_to_each_item() {
        let mut env = env();
        env.array = Some(vec!["ab".into(), "ab".into()]);
        for (source, expected) in [
            ("\"${a[*]/a/X}\"", "Xb Xb"),
            ("\"${a[*]#a}\"", "b b"),
            ("\"${a[*]^}\"", "Ab Ab"),
            ("\"${a[*]@Q}\"", "'ab' 'ab'"),
            ("\"${a[*]:1}\"", "ab"),
            ("\"${a[*]:0:1}\"", "ab"),
            ("\"${!a[*]}\"", "0 1"),
            ("\"${a[*]}\"", "ab ab"),
            ("\"${a[*]:-z}\"", "ab ab"),
            ("\"${#a[*]}\"", "2"),
        ] {
            assert_eq!(expand(source, &mut env).unwrap(), [expected], "{source}");
        }
        assert_eq!(expand("\"${!a[@]}\"", &mut env).unwrap(), ["0", "1"]);
        env.set_var("IFS", "-");
        assert_eq!(expand("\"${!a[*]}\"", &mut env).unwrap(), ["0-1"]);
        env.array = Some(vec!["abc".into()]);
        assert_eq!(expand("\"${a[*]:1}\"", &mut env).unwrap(), ["bc"]);
        env.array = None;
        for source in ["\"${a[*]@Q}\"", "\"${!a[*]}\"", "\"${a[*]:1}\""] {
            assert_eq!(expand(source, &mut env).unwrap(), [""], "{source}");
        }
    }

    #[test]
    fn special_parameter_length() {
        let mut env = env();
        for (name, value) in [("#", "3"), ("?", "1"), ("$", "4321"), ("-", "hB")] {
            env.set_var(name, value);
        }
        assert_eq!(
            expand("${##} ${#?} ${#$} ${#-} ${#!}", &mut env).unwrap(),
            ["1", "1", "4", "2", "0"]
        );
        assert_eq!(
            expand("${#-x} ${#?msg} ${##3} ${#:+y}", &mut env).unwrap(),
            ["3", "3", "y"]
        );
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
        // Another user's home, from the system's user database.
        assert_eq!(expand("~root/x", &mut env).unwrap(), ["/root/x"]);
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
    fn globs_match_sorted_and_keep_or_fail_without_match() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-glob-{}", std::process::id())),
        );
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

        // No match: the word as written, or an error with `failglob`.
        let missing = expand(&format!("{base}/*.go"), &mut env).unwrap();
        assert_eq!(missing, [format!("{base}/*.go")]);
        let settings = GlobSettings {
            failglob: true,
            ..GlobSettings::default()
        };
        let mut field = Vec::new();
        let failed = glob_field(
            Field {
                text: format!("{base}/*.go"),
                pattern: format!("{base}/*.go"),
                has_glob: true,
            },
            &mut field,
            settings,
        )
        .unwrap_err();
        assert_eq!(failed.code, NO_MATCH);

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
        assert_eq!(expand_pattern(&word("'*'.rs"), &mut env).unwrap(), "\\*.rs");
        assert_eq!(expand_pattern(&word("$STAR"), &mut env).unwrap(), "\\*");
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
        assert_eq!(split_ifs("  a  b ", " \t\n").fields, ["a", "b"]);
    }

    /// Expected values are what bash prints for the same words.
    #[test]
    fn separators_at_the_ends_of_a_value_part_it_from_adjacent_text() {
        let mut env = env();
        env.set_var("IFS", " :");
        let cases: [(&str, &str, &[&str]); 17] = [
            (" a ", "p${x}q", &["p", "a", "q"]),
            (":a:", "p${x}q", &["p", "a", "q"]),
            (" : a", "p${x}q", &["p", "aq"]),
            (" : a", "$x", &["", "a"]),
            ("  ", "p${x}q", &["p", "q"]),
            (":", "p${x}q", &["p", "q"]),
            (" b", "\"\"$x", &["", "b"]),
            ("b ", "$x\"\"", &["b", ""]),
            (" b", "$EMPTY$x", &["b"]),
            ("b ", "$x$EMPTY", &["b"]),
            ("  ", "\"\"$x", &[""]),
            ("  ", "$x", &[]),
            (" a ", "$x$x", &["a", "a"]),
            (" a ", "p$x$x", &["p", "a", "a"]),
            ("a ", "$x\"$EMPTY\"", &["a", ""]),
            (" a ", "p\"$x\"q", &["p a q"]),
            ("a", "p${x}q", &["paq"]),
        ];
        for (value, word, expected) in cases {
            env.set_var("x", value);
            assert_eq!(
                expand(word, &mut env).unwrap(),
                expected,
                "{value:?} {word}"
            );
        }
    }

    #[test]
    fn command_output_and_positional_parameters_keep_their_edges() {
        let mut env = env();
        // `list` prints `a b\nc\n`; the trailing newline is dropped first.
        assert_eq!(expand("x$(list)y", &mut env).unwrap(), ["xa", "b", "cy"]);
        env.set_var("IFS", "a");
        assert_eq!(expand("x$(list)y", &mut env).unwrap(), ["x", " b\ncy"]);
        env.vars.remove("IFS");
        env.posix = true;
        assert_eq!(expand("p$@q", &mut env).unwrap(), ["pa", "b", "cq"]);
        env.set_var("IFS", " ");
        env.set_var("x", " ");
        assert_eq!(expand("p$x$@", &mut env).unwrap(), ["p", "a", "b", "c"]);
    }

    /// Expected fields are the ones `bash --posix` gives.
    #[test]
    fn a_blank_first_ifs_character_joins_unquoted_list_items() {
        let mut env = env();
        env.posix = true;
        let cases: [(&str, &[&str], &str, &[&str]); 19] = [
            (" :", &["a", ":b"], "$@", &["a", "b"]),
            (" :", &["a", " :b"], "$@", &["a", "b"]),
            (" :", &["a", "::b"], "$@", &["a", "", "b"]),
            (" :", &["a", ":b"], "x$@", &["xa", "b"]),
            (" :", &["a", ":b"], "$*", &["a", "b"]),
            (" :", &["a", "", ":b"], "$@", &["a", "b"]),
            (" :", &["", ":b"], "$@", &["b"]),
            (" :", &["a ", ":b"], "$@", &["a", "b"]),
            (" :", &["a:", ":b"], "$@", &["a", "", "b"]),
            (" :", &["a :", ":b"], "$@", &["a", "", "b"]),
            (" :", &["a", "b"], "x$@y", &["xa", "by"]),
            (" \t:", &["a", ":b"], "$@", &["a", "b"]),
            (": ", &["a", ":b"], "$@", &["a", "", "b"]),
            (":", &["a", ":b"], "$@", &["a", "", "b"]),
            (":\t", &["a", ":b"], "$@", &["a", "", "b"]),
            (":", &[":"], "$@", &[""]),
            (" ", &["a", "b c"], "$@", &["a", "b", "c"]),
            (" :", &["a", "b"], "$@", &["a", "b"]),
            (" :", &["a", ":b"], "\"$@\"", &["a", ":b"]),
        ];
        for (ifs, args, word, expected) in cases {
            env.set_var("IFS", ifs);
            env.args = Some(args.iter().map(|a| a.to_string()).collect());
            assert_eq!(
                expand(word, &mut env).unwrap(),
                expected,
                "{ifs:?} {args:?} {word}"
            );
        }
    }

    /// Expected fields are the ones bash gives.
    #[test]
    fn non_space_separators_yield_their_fields() {
        let mut env = env();
        let check = |env: &mut _, word: &str, fields: &[&str]| {
            assert_eq!(expand(word, env).unwrap(), fields, "{word}");
        };
        env.set_var("IFS", ":");
        env.set_var("one", ":");
        env.set_var("two", "::");
        env.set_var("lead", ":a");
        env.set_var("tail", "a:");
        env.set_var("a", "a");
        env.set_var("none", "");
        check(&mut env, "$one", &[""]);
        check(&mut env, "$two", &["", ""]);
        check(&mut env, "$none", &[]);
        check(&mut env, "$lead", &["", "a"]);
        check(&mut env, "$tail", &["a"]);
        check(&mut env, "$a\":b\"", &["a:b"]);
        check(&mut env, "${a}:b", &["a:b"]);
        env.set_var("IFS", " :");
        env.set_var("x", "a ");
        env.set_var("y", ":b");
        env.set_var("sy", " :b");
        env.set_var("yy", "::b");
        env.set_var("s", " ");
        env.set_var("c", ":");
        env.set_var("blank", "  ");
        env.set_var("mid", "a : b");
        env.set_var("edge", " : a");
        check(&mut env, "$x$y", &["a", "b"]);
        check(&mut env, "$x$sy", &["a", "b"]);
        check(&mut env, "$x$none$s$y", &["a", "b"]);
        check(&mut env, "$a$s$y", &["a", "b"]);
        check(&mut env, "a$s$y", &["a", "b"]);
        check(&mut env, "$x$yy", &["a", "", "b"]);
        check(&mut env, "$x$c", &["a"]);
        check(&mut env, "$x$c$y", &["a", "", "b"]);
        check(&mut env, "$tail$y", &["a", "", "b"]);
        check(&mut env, "$tail$s$y", &["a", "", "b"]);
        check(&mut env, "$s$y", &["", "b"]);
        check(&mut env, "$x\"\"$y", &["a", "", "b"]);
        check(&mut env, "$x\"c\"$y", &["a", "c", "b"]);
        check(&mut env, "$x\":b\"", &["a", ":b"]);
        check(&mut env, "$blank", &[]);
        check(&mut env, "$mid", &["a", "b"]);
        check(&mut env, "$edge", &["", "a"]);
        env.set_var("IFS", ":");
        env.posix = true;
        env.set_var("one", ":");
        check(&mut env, "$one", &[""]);
    }

    #[test]
    fn a_separator_only_command_output_is_one_empty_field() {
        let mut env = env();
        env.set_var("IFS", ":");
        assert_eq!(expand("$(colon)", &mut env).unwrap(), [""]);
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
    fn trim_and_replace_operators() {
        let mut env = env();
        env.set_var("F", "/a/b/file.tar.gz");
        assert_eq!(
            expand("${F#*/} ${F##*/} ${F%.*} ${F%%.*}", &mut env).unwrap(),
            [
                "a/b/file.tar.gz",
                "file.tar.gz",
                "/a/b/file.tar",
                "/a/b/file"
            ]
        );
        assert_eq!(
            expand(
                "${F/a/X} ${F//\\//_} ${F/#\\/a/R} ${F/%gz/bz2} ${F/nope/x}",
                &mut env
            )
            .unwrap(),
            [
                "/X/b/file.tar.gz",
                "_a_b_file.tar.gz",
                "R/b/file.tar.gz",
                "/a/b/file.tar.bz2",
                "/a/b/file.tar.gz"
            ]
        );
        assert_eq!(expand("\"${F##*/}\"", &mut env).unwrap(), ["file.tar.gz"]);
        env.set_var("P", "*.gz");
        assert_eq!(
            expand("${F%\"$P\"}", &mut env).unwrap(),
            ["/a/b/file.tar.gz"]
        );
    }

    #[test]
    fn slice_case_and_indirect_operators() {
        let mut env = env();
        env.set_var("S", "Hello");
        assert_eq!(
            expand("${S:1} ${S:1:3} ${S: -3} ${S:0:-1} ${S:9}x", &mut env).unwrap(),
            ["ello", "ell", "llo", "Hell", "x"]
        );
        assert_eq!(
            expand("${S^^} ${S,,} ${S,} ${EMPTY^}x", &mut env).unwrap(),
            ["HELLO", "hello", "hello", "x"]
        );
        env.set_var("REF", "S");
        assert_eq!(expand("${!REF}", &mut env).unwrap(), ["Hello"]);
        assert_eq!(
            expand("\"${@:2}\" ${#@}", &mut env).unwrap(),
            ["", "c", "3"]
        );
    }

    #[test]
    fn operators_without_colon_only_test_unset() {
        let mut env = env();
        assert_eq!(
            expand(
                "'[' ${UNSET-d} ']' '[' \"${EMPTY-d}\" ']' ${EMPTY+a} ${UNSET+a}.",
                &mut env
            )
            .unwrap(),
            ["[", "d", "]", "[", "", "]", "a", "."]
        );
        assert_eq!(
            expand("${EMPTY:?is empty}", &mut env).unwrap_err().message,
            "EMPTY: is empty"
        );
        let error = expand("${UNSET?}", &mut env).unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str()),
            (VAR_UNBOUND, "UNSET: parameter null or not set")
        );
    }

    #[test]
    fn braces_expand_lists_and_sequences() {
        let mut env = env();
        assert_eq!(
            expand("x{a,b}y {a,b{1,2}} a{,b}", &mut env).unwrap(),
            ["xay", "xby", "a", "b1", "b2", "a", "ab"]
        );
        assert_eq!(
            expand("{1..3} {03..1} {a..c} {9..1..4}", &mut env).unwrap(),
            [
                "1", "2", "3", "03", "02", "01", "a", "b", "c", "9", "5", "1"
            ]
        );
        assert_eq!(
            expand("{} {a} '{a,b}' {a..3} {1..2}{x,y}", &mut env).unwrap(),
            ["{}", "{a}", "{a,b}", "{a..3}", "1x", "1y", "2x", "2y"]
        );
        env.set_var("V", "q");
        assert_eq!(expand("{$V,b}-", &mut env).unwrap(), ["q-", "b-"]);
        assert_eq!(
            expand("{1..999999999}", &mut env).unwrap(),
            ["{1..999999999}"]
        );
    }

    #[test]
    fn variable_values_are_not_globbed() {
        let mut env = env();
        env.set_var("PAT", "*");
        assert_eq!(expand("$PAT", &mut env).unwrap(), ["*"]);
    }
}
