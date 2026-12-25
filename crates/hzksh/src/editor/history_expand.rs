//! History expansion of a typed line: `!!`, `!$`, `!^`, `!*`, `!n`, `!-n`,
//! `!text`, `!?text?`, with an optional word (`!!:1`, `!git:$`).
//!
//! Only unquoted `!` expands; `!` before a space, `=`, `(` or the end of
//! the line stays, as do `$!` and `${!name}`.

/// Expands `line` against `history` (oldest first, without `line`).
/// `Ok(None)` when nothing was expanded; `Err` names the event not found.
pub fn expand(line: &str, history: &[String]) -> Result<Option<String>, String> {
    if !line.contains('!') {
        return Ok(None);
    }
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut expanded = false;
    let (mut single, mut double) = (false, false);
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        match c {
            '\\' if !single => {
                out.push(c);
                if let Some(next) = chars.get(index + 1) {
                    out.push(*next);
                }
                index += 2;
                continue;
            }
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '!' if !single && !double && expands_at(&chars, index) => {
                let (text, used) = event(&chars[index + 1..], history)?;
                out.push_str(&text);
                index += 1 + used;
                expanded = true;
                continue;
            }
            _ => {}
        }
        out.push(c);
        index += 1;
    }
    Ok(expanded.then_some(out))
}

/// Whether the `!` at `index` starts an event.
fn expands_at(chars: &[char], index: usize) -> bool {
    let after = chars.get(index + 1);
    let before = index.checked_sub(1).map(|i| chars[i]);
    let literal_after =
        after.is_none_or(|c| c.is_whitespace() || matches!(c, '=' | '(' | ')' | ';' | '|' | '&'));
    let literal_before = matches!(before, Some('$' | '{' | '['));
    !literal_after && !literal_before
}

/// Ends of a `!text` search or of a word designator.
fn ends_text(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ':' | ';' | '|' | '&' | '(' | ')' | '<' | '>' | '"' | '\''
        )
}

/// The text of the event after a `!`, and how many chars it took.
fn event(rest: &[char], history: &[String]) -> Result<(String, usize), String> {
    let previous = || {
        history
            .last()
            .cloned()
            .ok_or_else(|| "!!: event not found".to_owned())
    };
    let (entry, used) = match rest.first() {
        Some('!') => (previous()?, 1),
        // `!$`, `!^`, `!*`: words of the previous command.
        Some(designator @ ('$' | '^' | '*')) => {
            let words = split_words(&previous()?);
            let word = pick(&words, &designator.to_string())
                .ok_or_else(|| format!(":{designator}: bad word specifier"))?;
            return Ok((word, 1));
        }
        Some('?') => {
            let end = rest[1..]
                .iter()
                .position(|c| *c == '?')
                .map_or(rest.len(), |p| p + 1);
            let needle: String = rest[1..end].iter().collect();
            let found = history.iter().rev().find(|entry| entry.contains(&needle));
            let found = found
                .cloned()
                .ok_or_else(|| format!("!?{needle}: event not found"))?;
            (found, (end + 1).min(rest.len()))
        }
        Some(c) if c.is_ascii_digit() || *c == '-' => {
            let digits = rest[1..].iter().take_while(|c| c.is_ascii_digit()).count() + 1;
            let spec: String = rest[..digits].iter().collect();
            let number: i64 = spec
                .parse()
                .map_err(|_| format!("!{spec}: event not found"))?;
            let index = match number {
                n if n < 0 => history.len() as i64 + n,
                n => n - 1,
            };
            let found = usize::try_from(index).ok().and_then(|i| history.get(i));
            (
                found
                    .cloned()
                    .ok_or_else(|| format!("!{spec}: event not found"))?,
                digits,
            )
        }
        _ => {
            let len = rest.iter().take_while(|c| !ends_text(**c)).count();
            let prefix: String = rest[..len].iter().collect();
            let found = history
                .iter()
                .rev()
                .find(|entry| entry.starts_with(&prefix));
            (
                found
                    .cloned()
                    .ok_or_else(|| format!("!{prefix}: event not found"))?,
                len,
            )
        }
    };
    // `:1`, `:$`, `:^`, `:*`: one word (or the arguments) of the event.
    if rest.get(used) != Some(&':') {
        return Ok((entry, used));
    }
    let len = rest[used + 1..]
        .iter()
        .take_while(|c| !ends_text(**c))
        .count();
    let designator: String = rest[used + 1..used + 1 + len].iter().collect();
    let words = split_words(&entry);
    let word =
        pick(&words, &designator).ok_or_else(|| format!(":{designator}: bad word specifier"))?;
    Ok((word, used + 1 + len))
}

/// The word(s) a designator names: a number, `$` (last), `^` (first
/// argument) or `*` (all arguments).
fn pick(words: &[String], designator: &str) -> Option<String> {
    match designator {
        "$" => words.last().cloned(),
        "^" => words.get(1).cloned(),
        "*" => Some(words.get(1..).unwrap_or_default().join(" ")),
        number => words.get(number.parse::<usize>().ok()?).cloned(),
    }
}

/// Splits a command line on unquoted blanks, keeping quotes in the words.
fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let (mut single, mut double, mut escaped) = (false, false, false);
    for c in line.chars() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' if !single => escaped = true,
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            c if c.is_whitespace() && !single && !double => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history() -> Vec<String> {
        [
            "git status",
            "cargo build --release",
            "ls -la 'my dir' /tmp",
        ]
        .map(String::from)
        .to_vec()
    }

    fn run(line: &str) -> Option<String> {
        expand(line, &history()).unwrap()
    }

    #[test]
    fn events_and_words() {
        assert_eq!(run("sudo !!").as_deref(), Some("sudo ls -la 'my dir' /tmp"));
        assert_eq!(run("cd !$").as_deref(), Some("cd /tmp"));
        assert_eq!(
            run("echo !^ !*").as_deref(),
            Some("echo -la -la 'my dir' /tmp")
        );
        assert_eq!(run("!1").as_deref(), Some("git status"));
        assert_eq!(run("!-2").as_deref(), Some("cargo build --release"));
        assert_eq!(run("!car").as_deref(), Some("cargo build --release"));
        assert_eq!(run("!?stat?").as_deref(), Some("git status"));
        assert_eq!(run("echo !ls:2").as_deref(), Some("echo 'my dir'"));
        assert_eq!(run("!!:0 x").as_deref(), Some("ls x"));
    }

    #[test]
    fn literal_bangs_stay() {
        for line in [
            "echo hi",
            "[ a != b ]",
            "echo $!",
            "echo ${!ref}",
            "[[ ! -f x ]]",
            "echo 'no !!'",
            "echo \"no !!\"",
            "echo \\!!",
            "echo !",
            "f() (!(x))",
        ] {
            assert_eq!(run(line), None, "{line}");
        }
    }

    #[test]
    fn missing_events_are_errors() {
        assert_eq!(
            expand("!nope", &history()),
            Err("!nope: event not found".into())
        );
        assert_eq!(expand("!!", &[]), Err("!!: event not found".into()));
        assert_eq!(
            expand("!99", &history()),
            Err("!99: event not found".into())
        );
        assert!(expand("!!:9", &history()).is_err());
        let bare = ["ls".to_owned()];
        assert_eq!(
            expand("echo !^", &bare),
            Err(":^: bad word specifier".into())
        );
        assert_eq!(expand("echo !$", &bare), Ok(Some("echo ls".into())));
    }
}
