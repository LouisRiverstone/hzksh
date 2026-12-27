//! Filters at the end of a glob: `*(.)` files only, `*(/)` directories,
//! `*(om[1,3])` the three newest. A group counts as filters only when all
//! of it reads as filters; anything else stays an extglob (`*(a|b)`).

use std::cmp::Ordering;
use std::fs::Metadata;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    Link,
    Executable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compare {
    Less,
    Equal,
    More,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Size,
    Modified,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Qualifiers {
    kinds: Vec<Kind>,
    /// Bytes.
    size: Option<(Compare, u64)>,
    /// Seconds ago.
    age: Option<(Compare, u64)>,
    sort: Option<(SortKey, bool)>,
    /// 1-based, inclusive; negative counts from the end.
    range: Option<(i64, i64)>,
    /// `N`: no matches gives nothing.
    pub nullglob: bool,
    /// `D`: hidden names match too.
    pub dotglob: bool,
}

/// Splits `pattern` into the glob and its filters, when it ends with a
/// group made only of filters.
pub fn split(pattern: &str) -> Option<(&str, Qualifiers)> {
    let body = pattern.strip_suffix(')')?;
    let open = body.rfind('(')?;
    let glob = &body[..open];
    // `\(` is a literal parenthesis, and `?(x)`, `+(x)`, `@(x)`, `!(x)`
    // stay extended patterns.
    if glob.is_empty() || glob.ends_with(['\\', '?', '+', '@', '!']) {
        return None;
    }
    let qualifiers = parse(&body[open + 1..])?;
    Some((glob, qualifiers))
}

fn parse(text: &str) -> Option<Qualifiers> {
    if text.is_empty() {
        return None;
    }
    let mut found = Qualifiers::default();
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        at += 1;
        match c {
            '.' => found.kinds.push(Kind::File),
            '/' => found.kinds.push(Kind::Dir),
            '@' => found.kinds.push(Kind::Link),
            '*' => found.kinds.push(Kind::Executable),
            'N' => found.nullglob = true,
            'D' => found.dotglob = true,
            'L' => {
                let unit = match chars.get(at) {
                    Some('k') => 1024,
                    Some('m') => 1024 * 1024,
                    Some('g') => 1024 * 1024 * 1024,
                    _ => 1,
                };
                at += usize::from(unit != 1);
                let (compare, number) = comparison(&chars, &mut at)?;
                found.size = Some((compare, number * unit));
            }
            'm' => {
                let unit = match chars.get(at) {
                    Some('s') => 1,
                    Some('m') => 60,
                    Some('h') => 3600,
                    Some('w') => 7 * 86400,
                    Some('M') => 30 * 86400,
                    _ => 0,
                };
                at += usize::from(unit != 0);
                let unit = if unit == 0 { 86400 } else { unit };
                let (compare, number) = comparison(&chars, &mut at)?;
                found.age = Some((compare, number * unit));
            }
            'o' | 'O' => {
                let key = match chars.get(at)? {
                    'n' => SortKey::Name,
                    'L' => SortKey::Size,
                    'm' => SortKey::Modified,
                    _ => return None,
                };
                at += 1;
                found.sort = Some((key, c == 'O'));
            }
            '[' => {
                let close = chars[at..].iter().position(|c| *c == ']')? + at;
                let inside: String = chars[at..close].iter().collect();
                at = close + 1;
                found.range = Some(match inside.split_once(',') {
                    Some((first, last)) => (first.trim().parse().ok()?, last.trim().parse().ok()?),
                    None => {
                        let one = inside.trim().parse().ok()?;
                        (one, one)
                    }
                });
            }
            _ => return None,
        }
    }
    Some(found)
}

/// `+10` more than, `-10` less than, `10` exactly.
fn comparison(chars: &[char], at: &mut usize) -> Option<(Compare, u64)> {
    let compare = match chars.get(*at) {
        Some('+') => Compare::More,
        Some('-') => Compare::Less,
        _ => Compare::Equal,
    };
    *at += usize::from(compare != Compare::Equal);
    let start = *at;
    while chars.get(*at).is_some_and(char::is_ascii_digit) {
        *at += 1;
    }
    let digits: String = chars[start..*at].iter().collect();
    Some((compare, digits.parse().ok()?))
}

fn compares(value: u64, (compare, limit): (Compare, u64)) -> bool {
    match compare {
        Compare::Less => value < limit,
        Compare::Equal => value == limit,
        Compare::More => value > limit,
    }
}

impl Qualifiers {
    /// The matches (relative to `base`) these filters keep, sorted and cut.
    pub fn apply(&self, matches: Vec<String>, base: &Path) -> Vec<String> {
        let now = SystemTime::now();
        let mut kept: Vec<(String, Option<Metadata>)> = matches
            .into_iter()
            .map(|name| {
                let meta = std::fs::metadata(base.join(&name)).ok();
                (name, meta)
            })
            .filter(|(name, meta)| self.keeps(&base.join(name), meta.as_ref(), now))
            .collect();
        if let Some((key, reversed)) = self.sort {
            kept.sort_by(|(a_name, a), (b_name, b)| {
                let order = match key {
                    SortKey::Name => a_name.cmp(b_name),
                    SortKey::Size => size(a).cmp(&size(b)),
                    // Newest first, as "by modification time" reads.
                    SortKey::Modified => modified(b).cmp(&modified(a)),
                };
                if reversed { order.reverse() } else { order }
            });
        }
        let mut names: Vec<String> = kept.into_iter().map(|(name, _)| name).collect();
        if let Some((first, last)) = self.range {
            names = slice(names, first, last);
        }
        names
    }

    fn keeps(&self, path: &Path, meta: Option<&Metadata>, now: SystemTime) -> bool {
        let kind_ok = self.kinds.is_empty()
            || self.kinds.iter().any(|kind| match kind {
                Kind::File => meta.is_some_and(Metadata::is_file),
                Kind::Dir => meta.is_some_and(Metadata::is_dir),
                Kind::Link => path.is_symlink(),
                Kind::Executable => {
                    meta.is_some_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                }
            });
        let size_ok = self
            .size
            .is_none_or(|limit| meta.is_some_and(|m| compares(m.len(), limit)));
        let age_ok = self.age.is_none_or(|limit| {
            meta.and_then(|m| m.modified().ok())
                .and_then(|time| now.duration_since(time).ok().or(Some(Duration::ZERO)))
                .is_some_and(|age| compares(age.as_secs(), limit))
        });
        kind_ok && size_ok && age_ok
    }
}

fn size(meta: &Option<Metadata>) -> u64 {
    meta.as_ref().map_or(0, Metadata::len)
}

fn modified(meta: &Option<Metadata>) -> SystemTime {
    meta.as_ref()
        .and_then(|m| m.modified().ok())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

/// `[first,last]`, 1-based and inclusive, negatives from the end.
fn slice(names: Vec<String>, first: i64, last: i64) -> Vec<String> {
    let len = names.len() as i64;
    let index = |n: i64| if n < 0 { len + n } else { n - 1 };
    let (from, to) = (index(first).max(0), index(last).min(len - 1));
    match from.cmp(&to) {
        Ordering::Greater => Vec::new(),
        _ => names[from as usize..=to as usize].to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_groups_of_filters_are_filters() {
        assert!(split("*(.)").is_some());
        assert!(split("**/*.log(om[1,5])").is_some());
        assert!(split("*(Lm+10)").is_some());
        assert!(split("*(a|b)").is_none());
        assert!(split("@(x)").is_none());
        assert!(split("?(N)").is_none());
        assert!(split("a+(D)").is_none());
        assert!(split("*.rs").is_none());
        assert!(split("\\(.)").is_none());
    }

    #[test]
    fn filters_sort_and_cut() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-qualifier-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("small"), "a").unwrap();
        std::fs::write(dir.join("big"), "a".repeat(5000)).unwrap();
        let names = || vec!["big".to_owned(), "small".to_owned(), "sub".to_owned()];
        let keep = |text: &str| parse(text).unwrap().apply(names(), &dir);
        assert_eq!(keep("."), ["big", "small"]);
        assert_eq!(keep("/"), ["sub"]);
        assert_eq!(keep(".Lk+3"), ["big"]);
        assert_eq!(keep(".oL"), ["small", "big"]);
        assert_eq!(keep(".OL[1]"), ["big"]);
        assert_eq!(keep("[-1]"), ["sub"]);
        assert_eq!(keep(".mh-1"), ["big", "small"]);
        assert!(keep("[5,6]").is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
