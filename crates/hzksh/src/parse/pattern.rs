//! Shell patterns: `*`, `?`, `[...]` with ranges, negation and POSIX
//! classes (`[[:alpha:]]`), `\x` for a literal character, and the extended
//! groups `@(a|b)`, `?(a)`, `*(a)`, `+(a)` and `!(a)`. Used by filename
//! globbing, `case`, `[[ == ]]` and `${X#pattern}`.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
enum ClassItem {
    Char(char),
    Range(char, char),
    Named(Named),
}

/// How many times an extended group repeats.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Repeat {
    /// `@(...)`: exactly once.
    Once,
    /// `?(...)`: zero or one time.
    Optional,
    /// `*(...)`: any number of times.
    Any,
    /// `+(...)`: at least once.
    Some,
    /// `!(...)`: anything the group does not match.
    Not,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Char(char),
    Any,
    Star,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
    Group {
        repeat: Repeat,
        alternatives: Vec<Vec<Token>>,
    },
}

/// A compiled pattern. Compiling never fails: a `[` without its `]`, or a
/// group without its `)`, is literal text, as in other shells.
#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    tokens: Vec<Token>,
    nocase: bool,
}

/// Options of filename globbing (`shopt`).
#[derive(Debug, Clone, Copy, Default)]
pub struct GlobOptions {
    /// `dotglob`: wildcards match hidden names too.
    pub dotglob: bool,
    /// `nocaseglob`: letters match either case.
    pub nocase: bool,
}

/// A POSIX class such as `[:alpha:]`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Named {
    Alpha,
    Digit,
    Alnum,
    Upper,
    Lower,
    Space,
    Blank,
    Punct,
    Xdigit,
    Cntrl,
    Print,
    Graph,
    Word,
}

impl Named {
    fn parse(name: &str) -> Option<Named> {
        Some(match name {
            "alpha" => Named::Alpha,
            "digit" => Named::Digit,
            "alnum" => Named::Alnum,
            "upper" => Named::Upper,
            "lower" => Named::Lower,
            "space" => Named::Space,
            "blank" => Named::Blank,
            "punct" => Named::Punct,
            "xdigit" => Named::Xdigit,
            "cntrl" => Named::Cntrl,
            "print" => Named::Print,
            "graph" => Named::Graph,
            "word" => Named::Word,
            _ => return None,
        })
    }

    fn contains(self, c: char) -> bool {
        match self {
            Named::Alpha => c.is_alphabetic(),
            Named::Digit => c.is_ascii_digit(),
            Named::Alnum => c.is_alphanumeric(),
            Named::Upper => c.is_uppercase(),
            Named::Lower => c.is_lowercase(),
            Named::Space => c.is_whitespace(),
            Named::Blank => c == ' ' || c == '\t',
            Named::Punct => c.is_ascii_punctuation(),
            Named::Xdigit => c.is_ascii_hexdigit(),
            Named::Cntrl => c.is_control(),
            Named::Print => !c.is_control(),
            Named::Graph => !c.is_control() && !c.is_whitespace(),
            Named::Word => c.is_alphanumeric() || c == '_',
        }
    }
}

/// Parses `[...]` starting after the `[`; `None` when it has no closing `]`.
fn class(chars: &[char], start: usize) -> Option<(Token, usize)> {
    let mut index = start;
    let negated = matches!(chars.get(index), Some('!' | '^'));
    if negated {
        index += 1;
    }
    let mut items = Vec::new();
    let mut first = true;
    loop {
        let c = *chars.get(index)?;
        if c == ']' && !first {
            return Some((Token::Class { negated, items }, index + 1));
        }
        first = false;
        if c == '[' && chars.get(index + 1) == Some(&':') {
            let rest: String = chars[index + 2..].iter().collect();
            if let Some(end) = rest.find(":]") {
                let name: String = rest[..end].to_owned();
                if let Some(named) = Named::parse(&name) {
                    items.push(ClassItem::Named(named));
                    index += 2 + name.chars().count() + 2;
                    continue;
                }
            }
        }
        let (c, width) = match c {
            '\\' => (*chars.get(index + 1)?, 2),
            c => (c, 1),
        };
        index += width;
        if chars.get(index) == Some(&'-') && chars.get(index + 1).is_some_and(|e| *e != ']') {
            let (end, end_width) = match chars[index + 1] {
                '\\' => (*chars.get(index + 2)?, 2),
                e => (e, 1),
            };
            items.push(ClassItem::Range(c, end));
            index += 1 + end_width;
            continue;
        }
        items.push(ClassItem::Char(c));
    }
}

/// The tokens of a sequence, up to its end or, inside a group, up to the
/// `|` or `)` that ends the alternative.
fn sequence(chars: &[char], index: &mut usize, in_group: bool) -> Vec<Token> {
    let mut tokens = Vec::new();
    while let Some(&c) = chars.get(*index) {
        if in_group && matches!(c, '|' | ')') {
            break;
        }
        *index += 1;
        if matches!(c, '?' | '*' | '+' | '@' | '!') && chars.get(*index) == Some(&'(') {
            let start = *index;
            if let Some(group) = group(chars, index, c) {
                tokens.push(group);
                continue;
            }
            *index = start;
        }
        let token = match c {
            '*' => Token::Star,
            '?' => Token::Any,
            '\\' => match chars.get(*index) {
                Some(&escaped) => {
                    *index += 1;
                    Token::Char(escaped)
                }
                None => Token::Char('\\'),
            },
            '[' => match class(chars, *index) {
                Some((token, next)) => {
                    *index = next;
                    token
                }
                None => Token::Char('['),
            },
            c => Token::Char(c),
        };
        // `**` matches the same as `*` inside one name.
        if token == Token::Star && tokens.last() == Some(&Token::Star) {
            continue;
        }
        tokens.push(token);
    }
    tokens
}

/// `X(a|b)` with `index` on the `(`; `None` when the `)` is missing.
fn group(chars: &[char], index: &mut usize, kind: char) -> Option<Token> {
    let repeat = match kind {
        '@' => Repeat::Once,
        '?' => Repeat::Optional,
        '*' => Repeat::Any,
        '+' => Repeat::Some,
        _ => Repeat::Not,
    };
    *index += 1;
    let mut alternatives = Vec::new();
    loop {
        alternatives.push(sequence(chars, index, true));
        match chars.get(*index) {
            Some('|') => *index += 1,
            Some(')') => {
                *index += 1;
                return Some(Token::Group {
                    repeat,
                    alternatives,
                });
            }
            _ => return None,
        }
    }
}

fn same_char(a: char, b: char, nocase: bool) -> bool {
    a == b || (nocase && a.to_lowercase().eq(b.to_lowercase()))
}

fn in_class(negated: bool, items: &[ClassItem], c: char, nocase: bool) -> bool {
    let hit = |c: char| items.iter().any(|item| item_matches(item, c));
    let found = match nocase {
        true => hit(c) || c.to_lowercase().any(hit) || c.to_uppercase().any(hit),
        false => hit(c),
    };
    found != negated
}

/// Positions of `text` (as a set: `true` at each index) where `tokens`
/// can end when they start at any position of `starts`.
fn ends(tokens: &[Token], text: &[char], starts: Vec<bool>, nocase: bool) -> Vec<bool> {
    let mut current = starts;
    for token in tokens {
        let mut next = vec![false; text.len() + 1];
        let positions: Vec<usize> = (0..=text.len()).filter(|p| current[*p]).collect();
        let Some(&first) = positions.first() else {
            return next;
        };
        match token {
            Token::Star => next[first..].iter_mut().for_each(|slot| *slot = true),
            Token::Group {
                repeat,
                alternatives,
            } => {
                for p in positions {
                    let reached = group_ends(*repeat, alternatives, text, p, nocase);
                    for (slot, hit) in next.iter_mut().zip(reached) {
                        *slot |= hit;
                    }
                }
            }
            single => {
                for p in positions.into_iter().filter(|p| *p < text.len()) {
                    let c = text[p];
                    let hit = match single {
                        Token::Any => true,
                        Token::Char(x) => same_char(*x, c, nocase),
                        Token::Class { negated, items } => in_class(*negated, items, c, nocase),
                        Token::Star | Token::Group { .. } => false,
                    };
                    next[p + 1] |= hit;
                }
            }
        }
        current = next;
    }
    current
}

fn group_ends(
    repeat: Repeat,
    alternatives: &[Vec<Token>],
    text: &[char],
    start: usize,
    nocase: bool,
) -> Vec<bool> {
    let once = |from: &[bool]| -> Vec<bool> {
        let mut reached = vec![false; text.len() + 1];
        for alternative in alternatives {
            let hits = ends(alternative, text, from.to_vec(), nocase);
            for (slot, hit) in reached.iter_mut().zip(hits) {
                *slot |= hit;
            }
        }
        reached
    };
    let mut origin = vec![false; text.len() + 1];
    origin[start] = true;
    match repeat {
        Repeat::Once => once(&origin),
        Repeat::Optional => {
            let mut reached = once(&origin);
            reached[start] = true;
            reached
        }
        Repeat::Not => {
            let matched = once(&origin);
            (0..=text.len())
                .map(|q| q >= start && !matched[q])
                .collect()
        }
        Repeat::Any | Repeat::Some => {
            // Repeats until no new position is reached.
            let mut reached = match repeat {
                Repeat::Any => origin.clone(),
                _ => vec![false; text.len() + 1],
            };
            let mut frontier = origin;
            loop {
                let step = once(&frontier);
                let fresh: Vec<bool> = step.iter().zip(&reached).map(|(s, r)| *s && !r).collect();
                if !fresh.iter().any(|f| *f) {
                    return reached;
                }
                for (slot, hit) in reached.iter_mut().zip(&fresh) {
                    *slot |= hit;
                }
                frontier = fresh;
            }
        }
    }
}

impl Pattern {
    pub fn new(source: &str) -> Pattern {
        Pattern::with_case(source, false)
    }

    /// With `nocase`, letters match either case (`nocaseglob`,
    /// `nocasematch`).
    pub fn with_case(source: &str, nocase: bool) -> Pattern {
        let chars: Vec<char> = source.chars().collect();
        let mut index = 0;
        let tokens = sequence(&chars, &mut index, false);
        Pattern { tokens, nocase }
    }

    /// Where a match of the pattern can end when it starts at `start` of
    /// `text` (char indices, ascending), in one pass over the text.
    pub fn ends_from(&self, text: &[char], start: usize) -> Vec<usize> {
        let mut starts = vec![false; text.len() + 1];
        starts[start] = true;
        let reached = ends(&self.tokens, text, starts, self.nocase);
        (0..reached.len()).filter(|end| reached[*end]).collect()
    }

    /// Where a match of the pattern can start when it ends at the end of
    /// `text` (char indices, ascending): the same pass over the reversed
    /// text with the reversed pattern.
    pub fn starts_to_end(&self, text: &[char]) -> Vec<usize> {
        let tokens = reversed(&self.tokens);
        let backwards: Vec<char> = text.iter().rev().copied().collect();
        let mut starts = vec![false; text.len() + 1];
        starts[0] = true;
        let reached = ends(&tokens, &backwards, starts, self.nocase);
        let mut found: Vec<usize> = (0..reached.len())
            .filter(|length| reached[*length])
            .map(|length| text.len() - length)
            .collect();
        found.reverse();
        found
    }

    /// Whether the pattern has a wildcard (false for plain or escaped text).
    pub fn is_literal(&self) -> bool {
        self.tokens.iter().all(|t| matches!(t, Token::Char(_)))
    }

    /// The text a literal pattern matches.
    fn literal(&self) -> String {
        self.tokens
            .iter()
            .filter_map(|t| match t {
                Token::Char(c) => Some(*c),
                _ => None,
            })
            .collect()
    }

    pub fn matches(&self, text: &str) -> bool {
        let text: Vec<char> = text.chars().collect();
        if self.tokens.iter().any(|t| matches!(t, Token::Group { .. })) {
            let mut starts = vec![false; text.len() + 1];
            starts[0] = true;
            return ends(&self.tokens, &text, starts, self.nocase)[text.len()];
        }
        // Classic wildcard matching with one backtrack point per `*`.
        let (mut t, mut p) = (0usize, 0usize);
        let mut star: Option<(usize, usize)> = None;
        while t < text.len() {
            let step = match self.tokens.get(p) {
                Some(Token::Star) => {
                    star = Some((p, t));
                    p += 1;
                    continue;
                }
                Some(Token::Any) => true,
                Some(Token::Char(c)) => same_char(*c, text[t], self.nocase),
                Some(Token::Class { negated, items }) => {
                    in_class(*negated, items, text[t], self.nocase)
                }
                Some(Token::Group { .. }) | None => false,
            };
            if step {
                t += 1;
                p += 1;
                continue;
            }
            let Some((star_p, star_t)) = star else {
                return false;
            };
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, star_t + 1));
        }
        self.tokens[p..].iter().all(|t| *t == Token::Star)
    }
}

/// The pattern read right to left: it matches the reverse of every text
/// the original matches.
fn reversed(tokens: &[Token]) -> Vec<Token> {
    tokens
        .iter()
        .rev()
        .map(|token| match token {
            Token::Group {
                repeat,
                alternatives,
            } => Token::Group {
                repeat: *repeat,
                alternatives: alternatives.iter().map(|a| reversed(a)).collect(),
            },
            other => other.clone(),
        })
        .collect()
}

fn item_matches(item: &ClassItem, c: char) -> bool {
    match item {
        ClassItem::Char(x) => *x == c,
        ClassItem::Range(a, b) => (*a..=*b).contains(&c),
        ClassItem::Named(named) => named.contains(c),
    }
}

/// `text` with every pattern character escaped, so it matches itself.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '*' | '?' | '[' | ']' | '\\' | '(' | ')' | '|' | '@' | '+' | '!'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Whether the source has an unescaped wildcard.
pub fn has_wildcard(source: &str) -> bool {
    !Pattern::new(source).is_literal()
}

/// A pattern component asks for hidden names when it starts with a literal
/// dot (`.g*`, `\.g*`).
fn wants_hidden(component: &str) -> bool {
    component.starts_with('.') || component.starts_with("\\.")
}

/// Expands a filename pattern into the existing paths it matches, sorted.
/// Wildcards never match a leading dot unless the component starts with
/// one, and `**` as a whole component descends into subdirectories.
pub fn glob(pattern: &str, cwd: &Path, options: GlobOptions) -> Vec<String> {
    let absolute = pattern.starts_with('/');
    let mut components: Vec<&str> = pattern.split('/').filter(|c| !c.is_empty()).collect();
    components.dedup_by(|a, b| *a == "**" && *b == "**");
    let root = if absolute {
        PathBuf::from("/")
    } else {
        cwd.to_path_buf()
    };
    let prefix = if absolute {
        "/".to_owned()
    } else {
        String::new()
    };
    let mut found = Vec::new();
    let want_dir = pattern.ends_with('/');
    walk(&root, &prefix, &components, want_dir, options, &mut found);
    found.sort();
    found.dedup();
    found
}

fn walk(
    dir: &Path,
    shown: &str,
    rest: &[&str],
    want_dir: bool,
    options: GlobOptions,
    out: &mut Vec<String>,
) {
    let Some((component, tail)) = rest.split_first() else {
        // The current folder is not a result (`**/` with no folder above).
        if !shown.is_empty() && (!want_dir || dir.is_dir()) {
            let mut path = shown.trim_end_matches('/').to_owned();
            if path.is_empty() {
                path = shown.to_owned();
            }
            if want_dir && !path.ends_with('/') {
                path.push('/');
            }
            out.push(path);
        }
        return;
    };
    let join = |name: &str| format!("{shown}{name}/");
    if *component == "**" {
        // A final `**` is the folder it starts in and everything below.
        if tail.is_empty() && !want_dir {
            if !shown.is_empty() {
                out.push(shown.to_owned());
            }
            below(dir, shown, options, out);
            return;
        }
        // Zero directories, then every visible directory below.
        walk(dir, shown, tail, want_dir, options, out);
        for (name, path) in entries(dir) {
            let hidden = name.starts_with('.') && !options.dotglob;
            if hidden || !path.is_dir() || path.is_symlink() {
                continue;
            }
            walk(&path, &join(&name), rest, want_dir, options, out);
        }
        return;
    }
    let compiled = Pattern::with_case(component, options.nocase);
    if compiled.is_literal() {
        let name = compiled.literal();
        let path = dir.join(&name);
        if tail.is_empty() && !want_dir {
            if path.symlink_metadata().is_ok() {
                out.push(join(&name).trim_end_matches('/').to_owned());
            }
            return;
        }
        if path.is_dir() {
            walk(&path, &join(&name), tail, want_dir, options, out);
        }
        return;
    }
    let hidden_ok = options.dotglob || wants_hidden(component);
    for (name, path) in entries(dir) {
        if name.starts_with('.') && !hidden_ok {
            continue;
        }
        if !compiled.matches(&name) {
            continue;
        }
        if !tail.is_empty() && !path.is_dir() {
            continue;
        }
        walk(&path, &join(&name), tail, want_dir, options, out);
    }
}

/// Every visible file, folder and link under `dir`; links are not followed.
fn below(dir: &Path, shown: &str, options: GlobOptions, out: &mut Vec<String>) {
    for (name, path) in entries(dir) {
        if name.starts_with('.') && !options.dotglob {
            continue;
        }
        out.push(format!("{shown}{name}"));
        if path.is_dir() && !path.is_symlink() {
            below(&path, &format!("{shown}{name}/"), options, out);
        }
    }
}

fn entries(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    read.filter_map(Result::ok)
        .map(|entry| (crate::bytes::from_os(&entry.file_name()), entry.path()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glob_default(pattern: &str, cwd: &Path) -> Vec<String> {
        glob(pattern, cwd, GlobOptions::default())
    }

    #[test]
    fn extended_groups() {
        assert!(m("@(a|b).rs", "b.rs"));
        assert!(!m("@(a|b).rs", "ab.rs"));
        assert!(m("?(x)y", "y"));
        assert!(m("?(x)y", "xy"));
        assert!(!m("?(x)y", "xxy"));
        assert!(m("*(ab)c", "ababc"));
        assert!(m("*(ab)c", "c"));
        assert!(m("+(ab)c", "abc"));
        assert!(!m("+(ab)c", "c"));
        assert!(m("!(*.rs)", "main.c"));
        assert!(!m("!(*.rs)", "main.rs"));
        assert!(m("!(crates|docs)", "README.md"));
        assert!(!m("!(crates|docs)", "docs"));
        assert!(m("x@(1|2)*", "x2abc"));
        assert!(m("*(a|b)", ""));
        assert!(m("@(a|*(b))", "bbb"));
        assert!(m("@(", "@("));
        assert!(m("!", "!"));
        assert!(m(&escape("@(a|b)"), "@(a|b)"));
    }

    #[test]
    fn case_insensitive() {
        let p = |source: &str| Pattern::with_case(source, true);
        assert!(p("readme*").matches("README.md"));
        assert!(p("[a-c]x").matches("BX"));
        assert!(p("@(foo|bar)").matches("FOO"));
        assert!(!Pattern::new("readme*").matches("README.md"));
    }

    fn m(pattern: &str, text: &str) -> bool {
        Pattern::new(pattern).matches(text)
    }

    #[test]
    fn wildcards() {
        assert!(m("*.rs", "main.rs"));
        assert!(!m("*.rs", "main.rsx"));
        assert!(m("a?c", "abc"));
        assert!(m("*", ""));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(!m("a*b*c", "aXXbYY"));
        assert!(m("ação*", "ação.txt"));
    }

    #[test]
    fn classes() {
        assert!(m("[abc]x", "bx"));
        assert!(m("[!abc]x", "dx"));
        assert!(m("[^abc]x", "dx"));
        assert!(m("[a-z]", "q"));
        assert!(!m("[a-z]", "Q"));
        assert!(m("[]]", "]"));
        assert!(m("[a-]", "-"));
        assert!(m("[[:alpha:]][[:digit:]]", "a1"));
        assert!(!m("[[:alpha:]][[:digit:]]", "11"));
        assert!(m("[[:upper:]]*", "README"));
        assert!(!m("[[:upper:]]*", "readme"));
        assert!(m("[![:space:]]", "x"));
        assert!(m("[[:alnum:]_]", "_"));
        assert!(m("[[:punct:]]", "!"));
        assert!(m("[[:xdigit:]]", "F"));
    }

    #[test]
    fn literals_and_escapes() {
        assert!(m("[", "["));
        assert!(m("a[b", "a[b"));
        assert!(m("\\*", "*"));
        assert!(!m("\\*", "x"));
        assert!(m(&escape("a*[b]?"), "a*[b]?"));
        assert!(!m(&escape("a*"), "ab"));
        assert!(!has_wildcard(&escape("*?[")));
        assert!(has_wildcard("x*"));
    }

    #[test]
    fn globbing_hides_dotfiles_unless_asked() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-pattern-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        for path in ["a/x.rs", "a/.hidden.rs", "b/c/y.rs", ".git/z", "B.md"] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        assert_eq!(glob_default("a/*.rs", &dir), ["a/x.rs"]);
        assert_eq!(glob_default("a/.*.rs", &dir), ["a/.hidden.rs"]);
        assert_eq!(glob_default("**/*.rs", &dir), ["a/x.rs", "b/c/y.rs"]);
        assert_eq!(glob_default("*/", &dir), ["a/", "b/"]);
        assert_eq!(glob_default(".g*", &dir), [".git"]);
        assert_eq!(glob_default("[[:upper:]]*", &dir), ["B.md"]);
        let absolute = format!("{}/a/*.rs", dir.display());
        assert_eq!(
            glob_default(&absolute, Path::new("/")),
            [format!("{}/a/x.rs", dir.display())]
        );
        assert!(glob_default("nope*", &dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn globstar_like_bash() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-globstar-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
        assert_eq!(glob_default("**/", &dir), ["a/", "a/b/", "a/b/c/"]);
        for path in ["a/x.txt", "a/b/y.txt", "a/b/c/z.txt", "a/.hidden"] {
            std::fs::write(dir.join(path), "").unwrap();
        }
        let all = ["a", "a/b", "a/b/c", "a/b/c/z.txt", "a/b/y.txt", "a/x.txt"];
        assert_eq!(glob_default("**", &dir), all);
        assert_eq!(glob_default("**/**", &dir), all);
        let mut under_a = vec!["a/"];
        under_a.extend(&all[1..]);
        assert_eq!(glob_default("a/**", &dir), under_a);
        assert_eq!(glob_default("*/**", &dir), under_a);
        assert_eq!(glob_default("a/**/", &dir), ["a/", "a/b/", "a/b/c/"]);
        assert_eq!(
            glob_default("**/*.txt", &dir),
            ["a/b/c/z.txt", "a/b/y.txt", "a/x.txt"]
        );
        std::fs::create_dir(dir.join("e")).unwrap();
        assert_eq!(glob_default("e/**", &dir), ["e/"]);
        assert!(glob_default("**", &dir.join("e")).is_empty());
        assert!(glob_default("**/", &dir.join("e")).is_empty());
        std::os::unix::fs::symlink("../a", dir.join("e/link")).unwrap();
        assert_eq!(glob_default("**", &dir.join("e")), ["link"]);
        let dotglob = GlobOptions {
            dotglob: true,
            ..GlobOptions::default()
        };
        assert!(glob("**", &dir, dotglob).contains(&"a/.hidden".to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
