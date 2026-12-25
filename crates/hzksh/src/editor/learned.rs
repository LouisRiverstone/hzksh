//! Completion order that learns: each argument of a command that worked is
//! counted, and a command's candidates come out most used first. Kept in
//! `completion-use` next to the history, at most `KEPT` pairs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// Pairs (command, argument) kept; the least used go first.
const KEPT: usize = 3000;

#[derive(Default)]
struct Counts {
    file: Option<PathBuf>,
    loaded: bool,
    uses: HashMap<(String, String), u32>,
}

static COUNTS: std::sync::LazyLock<Mutex<Counts>> =
    std::sync::LazyLock::new(|| Mutex::new(Counts::default()));

/// `command\targument\tcount` lines.
fn parse(text: &str) -> HashMap<(String, String), u32> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (command, argument) = (fields.next()?, fields.next()?);
            let count = fields.next()?.parse().ok()?;
            Some(((command.to_owned(), argument.to_owned()), count))
        })
        .collect()
}

fn load(counts: &mut Counts) {
    if counts.loaded {
        return;
    }
    counts.loaded = true;
    let home = std::env::var("HOME").ok();
    counts.file =
        super::history_path(home.as_deref()).map(|db| db.with_file_name("completion-use"));
    if let Some(text) = counts
        .file
        .as_ref()
        .and_then(|file| std::fs::read_to_string(file).ok())
    {
        counts.uses = parse(&text);
    }
}

/// The words of `line` worth counting: the arguments of a plain command
/// (`git checkout main` → `git`, `checkout`, `main`). Lines with pipes,
/// `;` or redirections, and words with `$` or quotes, count nothing.
pub fn arguments(line: &str) -> Option<(String, Vec<String>)> {
    if line.contains(['|', ';', '&', '<', '>', '`', '$', '"', '\'', '\n']) {
        return None;
    }
    let mut words = line.split_whitespace();
    let command = match words.next()? {
        "sudo" => words.next()?,
        command => command,
    };
    let arguments: Vec<String> = words.map(str::to_owned).collect();
    (!arguments.is_empty()).then(|| (command.to_owned(), arguments))
}

/// Counts the arguments of a command line that worked.
pub fn record(line: &str) {
    let Some((command, arguments)) = arguments(line) else {
        return;
    };
    let Ok(mut counts) = COUNTS.lock() else {
        return;
    };
    load(&mut counts);
    count(&mut counts.uses, &command, arguments);
    if counts.uses.len() > KEPT {
        let mut all: Vec<_> = counts.uses.drain().collect();
        all.sort_by_key(|a| std::cmp::Reverse(a.1));
        all.truncate(KEPT * 9 / 10);
        counts.uses = all.into_iter().collect();
    }
    let Some(file) = counts.file.clone() else {
        return;
    };
    let text: String = counts
        .uses
        .iter()
        .map(|((command, argument), count)| format!("{command}\t{argument}\t{count}\n"))
        .collect();
    // Whole or not at all, and yours alone, like the history it comes from.
    let _ = crate::fsx::write_atomic(&file, text.as_bytes());
}

fn count(uses: &mut HashMap<(String, String), u32>, command: &str, arguments: Vec<String>) {
    for argument in arguments {
        let count = uses.entry((command.to_owned(), argument)).or_default();
        *count = count.saturating_add(1);
    }
}

/// `values` of `command`'s completion, most used first; the others keep
/// their order.
pub fn order<T>(command: &str, items: &mut [T], value: impl Fn(&T) -> &str) {
    let Ok(mut counts) = COUNTS.lock() else {
        return;
    };
    load(&mut counts);
    if counts.uses.is_empty() {
        return;
    }
    let key = |item: &T| {
        let pair = (command.to_owned(), value(item).to_owned());
        std::cmp::Reverse(counts.uses.get(&pair).copied().unwrap_or(0))
    };
    items.sort_by_cached_key(key);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_counter_stays_full() {
        let mut uses = parse("git\tpush\t4294967295\n");
        count(&mut uses, "git", vec!["push".to_owned()]);
        assert_eq!(uses.values().copied().max(), Some(u32::MAX));
    }

    #[test]
    fn only_plain_commands_count() {
        assert_eq!(
            arguments("sudo apt install vim"),
            Some((
                "apt".to_owned(),
                vec!["install".to_owned(), "vim".to_owned()]
            ))
        );
        assert_eq!(arguments("ls | head"), None);
        assert_eq!(arguments("echo $HOME"), None);
        assert_eq!(arguments("ls"), None);
        let counts = parse("git\tcheckout\t3\nbad line\ngit\tpush\tx\n");
        assert_eq!(counts.len(), 1);
    }
}
