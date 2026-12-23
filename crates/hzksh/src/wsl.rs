//! Windows paths inside WSL: `C:\Users\me` is `/mnt/c/Users/me`, and
//! `\\wsl.localhost\<distro>\home\me` is `/home/me`.

/// The Linux form of a Windows path; None when `text` is not one.
/// `distro` is this WSL distribution: its own `\\wsl.localhost` paths
/// become Linux paths, another distribution's do not.
pub fn to_linux(text: &str, distro: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() >= 3
        && chars[0].is_ascii_alphabetic()
        && chars[1] == ':'
        && matches!(chars[2], '\\' | '/')
    {
        let rest: String = chars[3..].iter().collect();
        let rest = rest.replace('\\', "/");
        let drive = chars[0].to_ascii_lowercase();
        return Some(format!("/mnt/{drive}/{}", rest.trim_start_matches('/')));
    }
    let unc = text
        .strip_prefix("\\\\wsl.localhost\\")
        .or_else(|| text.strip_prefix("\\\\wsl$\\"))?;
    let (name, rest) = unc.split_once('\\').unwrap_or((unc, ""));
    if !name.eq_ignore_ascii_case(distro) {
        return None;
    }
    Some(format!("/{}", rest.replace('\\', "/")))
}

/// The distribution's name, when the shell runs inside WSL.
pub fn distro(var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    var("WSL_DISTRO_NAME").filter(|name| !name.is_empty())
}

/// `line` with each word that is a Windows path (bare, or wholly inside
/// quotes, as Windows' "copy as path" gives it) in its Linux form. None
/// when nothing changes, or when the command is a Windows program, which
/// wants Windows paths.
pub fn convert_line(line: &str, distro: &str) -> Option<String> {
    let words = words(line);
    let first = words.first()?;
    if first.text.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    let mut out = String::with_capacity(line.len());
    let mut last = 0;
    let mut changed = false;
    for word in &words {
        let Some(linux) = to_linux(&word.text, distro) else {
            continue;
        };
        out.push_str(&line[last..word.start]);
        out.push_str(&quoted(&linux));
        last = word.end;
        changed = true;
    }
    if !changed {
        return None;
    }
    out.push_str(&line[last..]);
    Some(out)
}

struct Word {
    text: String,
    start: usize,
    end: usize,
}

/// The words of `line` that are bare or wholly in one pair of quotes.
/// Words mixing both are left out: they are not pasted paths.
fn words(line: &str) -> Vec<Word> {
    let mut found = Vec::new();
    let bytes = line.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].is_ascii_whitespace() {
            at += 1;
            continue;
        }
        let start = at;
        let quote = matches!(bytes[at], b'"' | b'\'').then_some(bytes[at]);
        let (text, end) = match quote {
            Some(quote) => match line[start + 1..].find(char::from(quote)) {
                Some(close) => {
                    let end = start + 1 + close + 1;
                    (line[start + 1..end - 1].to_owned(), end)
                }
                None => (String::new(), bytes.len()),
            },
            None => {
                let end = line[start..]
                    .find(|c: char| c.is_whitespace() || "|;&<>()".contains(c))
                    .map_or(bytes.len(), |offset| start + offset.max(1));
                (line[start..end].to_owned(), end)
            }
        };
        let whole = end >= bytes.len()
            || bytes[end].is_ascii_whitespace()
            || b"|;&<>()".contains(&bytes[end]);
        let mixed = quote.is_none() && text.contains(['"', '\'']);
        if whole && !mixed && !text.is_empty() {
            found.push(Word { text, start, end });
        }
        // The rest of a word that mixes quoted and bare parts.
        at = match whole {
            true => end,
            false => line[end..]
                .find(|c: char| c.is_whitespace())
                .map_or(bytes.len(), |offset| end + offset),
        };
    }
    found
}

/// `path` as one shell word.
fn quoted(path: &str) -> String {
    let plain = path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c));
    match plain {
        true => path.to_owned(),
        false => format!("'{}'", path.replace('\'', r"'\''")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_and_distro_paths() {
        assert_eq!(
            to_linux(r"C:\Users\me\x.txt", "Ubuntu").as_deref(),
            Some("/mnt/c/Users/me/x.txt")
        );
        assert_eq!(
            to_linux("d:/data", "Ubuntu").as_deref(),
            Some("/mnt/d/data")
        );
        assert_eq!(to_linux(r"C:\", "Ubuntu").as_deref(), Some("/mnt/c/"));
        assert_eq!(
            to_linux(r"\\wsl.localhost\Ubuntu\home\me", "Ubuntu").as_deref(),
            Some("/home/me")
        );
        assert_eq!(to_linux(r"\\wsl$\Debian\home", "Ubuntu"), None);
        assert_eq!(to_linux("C:", "Ubuntu"), None);
        assert_eq!(to_linux("a:b", "Ubuntu"), None);
        assert_eq!(to_linux("/home/me", "Ubuntu"), None);
    }

    #[test]
    fn pasted_paths_in_a_line() {
        let convert = |line: &str| convert_line(line, "Ubuntu");
        assert_eq!(
            convert(r"cd C:\Users\me").as_deref(),
            Some("cd /mnt/c/Users/me")
        );
        assert_eq!(
            convert(r#"cat "C:\Program Files\app\log.txt" | less"#).as_deref(),
            Some("cat '/mnt/c/Program Files/app/log.txt' | less")
        );
        assert_eq!(
            convert(r"cp 'D:\a.txt' .").as_deref(),
            Some("cp /mnt/d/a.txt .")
        );
        assert_eq!(convert(r"explorer.exe C:\Users"), None);
        assert_eq!(convert("ls -la /tmp"), None);
        assert_eq!(convert(r#"echo "x"C:\y"#), None);
    }
}
