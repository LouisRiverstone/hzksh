//! Shell patterns: `*`, `?`, `[...]` with ranges, negation and POSIX
//! classes (`[[:alpha:]]`), and `\x` for a literal character. Used by
//! filename globbing, `case`, `[[ == ]]` and `${X#pattern}`.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
enum ClassItem {
    Char(char),
    Range(char, char),
    Named(Named),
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
}

/// A compiled pattern. Compiling never fails: a `[` without its `]` is a
/// literal `[`, as in other shells.
#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    tokens: Vec<Token>,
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

impl Pattern {
    pub fn new(source: &str) -> Pattern {
        let chars: Vec<char> = source.chars().collect();
        let mut tokens = Vec::new();
        let mut index = 0;
        while let Some(&c) = chars.get(index) {
            index += 1;
            let token = match c {
                '*' => Token::Star,
                '?' => Token::Any,
                '\\' => match chars.get(index) {
                    Some(&escaped) => {
                        index += 1;
                        Token::Char(escaped)
                    }
                    None => Token::Char('\\'),
                },
                '[' => match class(&chars, index) {
                    Some((token, next)) => {
                        index = next;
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
        Pattern { tokens }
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
                Some(Token::Char(c)) => *c == text[t],
                Some(Token::Class { negated, items }) => {
                    items.iter().any(|item| item_matches(item, text[t])) != *negated
                }
                None => false,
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
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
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
pub fn glob(pattern: &str, cwd: &Path) -> Vec<String> {
    let absolute = pattern.starts_with('/');
    let components: Vec<&str> = pattern.split('/').filter(|c| !c.is_empty()).collect();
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
    walk(
        &root,
        &prefix,
        &components,
        pattern.ends_with('/'),
        &mut found,
    );
    found.sort();
    found.dedup();
    found
}

fn walk(dir: &Path, shown: &str, rest: &[&str], want_dir: bool, out: &mut Vec<String>) {
    let Some((component, tail)) = rest.split_first() else {
        if !want_dir || dir.is_dir() {
            let mut path = shown.trim_end_matches('/').to_owned();
            if path.is_empty() {
                path = shown.to_owned();
            }
            if want_dir {
                path.push('/');
            }
            out.push(path);
        }
        return;
    };
    let join = |name: &str| format!("{shown}{name}/");
    if *component == "**" {
        // Zero directories, then every visible directory below.
        walk(dir, shown, tail, want_dir, out);
        for (name, path) in entries(dir) {
            if name.starts_with('.') || !path.is_dir() || path.is_symlink() {
                continue;
            }
            walk(&path, &join(&name), rest, want_dir, out);
        }
        return;
    }
    let compiled = Pattern::new(component);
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
            walk(&path, &join(&name), tail, want_dir, out);
        }
        return;
    }
    let hidden_ok = wants_hidden(component);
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
        walk(&path, &join(&name), tail, want_dir, out);
    }
}

fn entries(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    read.filter_map(Result::ok)
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let dir = std::env::temp_dir().join(format!("hzksh-pattern-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for path in ["a/x.rs", "a/.hidden.rs", "b/c/y.rs", ".git/z", "B.md"] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        assert_eq!(glob("a/*.rs", &dir), ["a/x.rs"]);
        assert_eq!(glob("a/.*.rs", &dir), ["a/.hidden.rs"]);
        assert_eq!(glob("**/*.rs", &dir), ["a/x.rs", "b/c/y.rs"]);
        assert_eq!(glob("*/", &dir), ["a/", "b/"]);
        assert_eq!(glob(".g*", &dir), [".git"]);
        assert_eq!(glob("[[:upper:]]*", &dir), ["B.md"]);
        let absolute = format!("{}/a/*.rs", dir.display());
        assert_eq!(
            glob(&absolute, Path::new("/")),
            [format!("{}/a/x.rs", dir.display())]
        );
        assert!(glob("nope*", &dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
