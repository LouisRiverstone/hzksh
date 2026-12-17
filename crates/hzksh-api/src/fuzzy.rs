//! Matching words that are close: typos in a command or a config key.

/// Edits to turn `a` into `b`, a swap of two neighbors counting as one.
pub fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

/// The candidate closest to `word`, when it is near enough to be a typo:
/// one edit for short words, up to a third of the word for longer ones.
pub fn closest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (word.chars().count() / 3).max(1);
    candidates
        .into_iter()
        .map(|candidate| (distance(word, candidate), candidate))
        .filter(|(edits, _)| *edits <= limit)
        .min_by_key(|(edits, _)| *edits)
        .map(|(_, candidate)| candidate)
}

/// How `typed` matches a candidate, best first. A completer keeps the
/// candidates of the best level any of them reaches, so typing the start of
/// a name works as always and the looser levels only fill an empty list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// The candidate starts with `typed`.
    Prefix,
    /// It starts with `typed`, ignoring case.
    PrefixNoCase,
    /// `typed` is inside it, ignoring case (`out` in `checkout`).
    Inside,
    /// Its letters appear in order, ignoring case (`chk` in `checkout`).
    Letters,
}

/// Where `typed` matches `candidate`: the level and the positions (in
/// characters) of the matched characters, for highlighting. Only the
/// prefix levels apply when fewer than 2 characters are typed.
pub fn rank(candidate: &str, typed: &str) -> Option<(Level, Vec<usize>)> {
    let count = typed.chars().count();
    let span = |start: usize| (start..start + count).collect::<Vec<usize>>();
    if candidate.starts_with(typed) {
        return Some((Level::Prefix, span(0)));
    }
    let lower = candidate.to_lowercase();
    let typed_lower = typed.to_lowercase();
    // Lowercasing keeps the character count for the names completed here.
    let same_count = lower.chars().count() == candidate.chars().count();
    if same_count && lower.starts_with(&typed_lower) {
        return Some((Level::PrefixNoCase, span(0)));
    }
    if count < 2 || !same_count {
        return None;
    }
    if let Some(at) = lower.find(&typed_lower) {
        return Some((Level::Inside, span(lower[..at].chars().count())));
    }
    let mut positions = Vec::with_capacity(count);
    let mut wanted = typed_lower.chars().peekable();
    for (index, c) in lower.chars().enumerate() {
        if wanted.peek() == Some(&c) {
            positions.push(index);
            wanted.next();
        }
    }
    wanted
        .peek()
        .is_none()
        .then_some((Level::Letters, positions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typos_are_close() {
        assert_eq!(distance("gti", "git"), 1, "a swap counts once");
        assert_eq!(closest("desing", ["design", "lines"]), Some("design"));
        assert_eq!(closest("thme", ["theme", "title"]), Some("theme"));
        assert_eq!(closest("xyz", ["design", "theme"]), None);
    }

    #[test]
    fn ranks_from_prefix_to_letters() {
        assert_eq!(
            rank("checkout", "che"),
            Some((Level::Prefix, vec![0, 1, 2]))
        );
        assert_eq!(
            rank("Makefile", "make"),
            Some((Level::PrefixNoCase, vec![0, 1, 2, 3]))
        );
        assert_eq!(
            rank("checkout", "out"),
            Some((Level::Inside, vec![5, 6, 7]))
        );
        assert_eq!(
            rank("checkout", "chk"),
            Some((Level::Letters, vec![0, 1, 4]))
        );
        assert_eq!(
            rank("checkout", "o"),
            None,
            "one letter only matches a start"
        );
        assert_eq!(rank("checkout", "xz"), None);
        assert_eq!(rank("anything", ""), Some((Level::Prefix, vec![])));
    }
}
