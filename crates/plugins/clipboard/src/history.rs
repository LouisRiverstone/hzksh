//! What this shell copied, newest first: the last [`KEEP`] texts in
//! `<data>/hzksh/cliphist`, readable only by the user. A text the shell
//! takes for a secret (a token, a password) is never kept.
//!
//! `cliphist` picks one and copies it again; `cliphist -l` lists them,
//! `cliphist N` prints the Nth and `cliphist --clear` forgets them all.
//! Alt+Shift+V picks one and puts it in the line.

use std::io::IsTerminal;
use std::path::PathBuf;

use hzksh_api::{
    Command, Io, KeyAction, KeyOutcome, LineBuffer, Pick, PickItem, PluginError, Shell,
};

/// How many texts are kept.
pub const KEEP: usize = 50;
/// A longer text is not kept (a whole log copied once).
const MOST: usize = 64 * 1024;

fn file(shell: &dyn Shell) -> Option<PathBuf> {
    hzksh_api::paths::data_home(&|name| shell.var(name))
        .map(|data| data.join("hzksh").join("cliphist"))
}

/// One text per line: `\` and line breaks escaped.
fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn unescape(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

pub fn parse(text: &str) -> Vec<String> {
    text.lines().map(unescape).collect()
}

/// `texts` with `new` first, without its older copy, at most [`KEEP`].
pub fn with_new(mut texts: Vec<String>, new: &str) -> Vec<String> {
    texts.retain(|text| text != new);
    texts.insert(0, new.to_owned());
    texts.truncate(KEEP);
    texts
}

pub fn read(shell: &dyn Shell) -> Vec<String> {
    file(shell)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| parse(&text))
        .unwrap_or_default()
}

fn write(shell: &dyn Shell, texts: &[String]) -> std::io::Result<()> {
    let Some(path) = file(shell) else {
        return Ok(());
    };
    let body: String = texts.iter().map(|text| escape(text) + "\n").collect();
    use std::io::Write;
    hzksh_api::paths::open_private(&path, false)?.write_all(body.as_bytes())
}

/// A private key in PEM or PGP form.
fn private_key(text: &str) -> bool {
    text.find("-----BEGIN").is_some_and(|at| {
        let rest = &text[at..];
        rest.contains("PRIVATE KEY-----") || rest.contains("PRIVATE KEY BLOCK-----")
    })
}

/// A bare password or token: one word of 20 or more with small and capital
/// letters and digits, that is not a path or a URL.
fn random_token(text: &str) -> bool {
    let word = text.trim_end_matches(['\n', '\r']);
    let path = word.starts_with(['/', '~', '.'])
        || word.contains("://")
        || word
            .rsplit_once('/')
            .is_some_and(|(_, name)| name.contains('.'));
    word.len() >= 20
        && !path
        && !word.chars().any(char::is_whitespace)
        && word.chars().any(|c| c.is_ascii_lowercase())
        && word.chars().any(|c| c.is_ascii_uppercase())
        && word.chars().any(|c| c.is_ascii_digit())
}

/// Keeps `text`, unless it is blank, very long or looks like a secret.
pub fn record(shell: &dyn Shell, text: &str) {
    if text.trim().is_empty()
        || text.len() > MOST
        || private_key(text)
        || random_token(text)
        || shell.looks_secret(text)
    {
        return;
    }
    let _ = write(shell, &with_new(read(shell), text));
}

/// How a text shows in the list: one line, its breaks as `⏎`.
pub fn shown(text: &str) -> String {
    let line: String = text
        .trim_end_matches('\n')
        .replace('\n', " ⏎ ")
        .replace('\t', "  ");
    match line.chars().count() > 120 {
        true => line.chars().take(119).collect::<String>() + "…",
        false => line,
    }
}

/// Picks a kept text; `None` when there is none or the picker was closed.
fn pick(shell: &mut dyn Shell) -> Option<String> {
    let texts = read(shell);
    let lines = hzksh_api::ui::tr("lines");
    let items: Vec<PickItem> = texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let count = text.trim_end_matches('\n').lines().count();
            PickItem {
                // The number keeps two texts that show the same apart.
                value: format!("{}  {}", index + 1, shown(text)),
                detail: match count > 1 {
                    true => format!("{count} {lines}"),
                    false => String::new(),
                },
                tags: 0,
            }
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    let pick = Pick {
        title: hzksh_api::ui::tr("copied before"),
        items,
        ..Pick::default()
    };
    let picked = shell.pick(pick)?.into_iter().next()?;
    let number: usize = picked.split_whitespace().next()?.parse().ok()?;
    texts.into_iter().nth(number.checked_sub(1)?)
}

pub struct ClipHistory;

impl Command for ClipHistory {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let texts = read(shell);
        match args.get(1).map(String::as_str) {
            Some("--clear") => {
                let _ = file(shell).map(std::fs::remove_file);
                return Ok(0);
            }
            Some("-l") => {
                for (index, text) in texts.iter().enumerate() {
                    writeln!(io.stdout, "{:>3}  {}", index + 1, shown(text))
                        .map_err(PluginError::from)?;
                }
                return Ok(0);
            }
            Some(number) => {
                let Some(text) = number
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| texts.get(n.checked_sub(1)?))
                else {
                    writeln!(io.stderr, "usage: cliphist [-l | N | --clear]")
                        .map_err(PluginError::from)?;
                    return Ok(2);
                };
                write!(io.stdout, "{text}").map_err(PluginError::from)?;
                return Ok(0);
            }
            None => {}
        }
        if texts.is_empty() {
            writeln!(
                io.stderr,
                "{}",
                hzksh_api::ui::tr("cliphist: nothing copied yet")
            )
            .map_err(PluginError::from)?;
            return Ok(1);
        }
        if !std::io::stdin().is_terminal() {
            writeln!(io.stderr, "usage: cliphist [-l | N | --clear]").map_err(PluginError::from)?;
            return Ok(2);
        }
        let Some(text) = pick(shell) else {
            return Ok(1);
        };
        super::copy(shell, &text)?;
        let line = hzksh_api::ui::tr(&format!("copied {}", shown(&text)));
        let colors = hzksh_api::ui::Colors::new(shell, io.color);
        hzksh_api::ui::confirm(
            io.stdout,
            &line,
            &colors,
            hzksh_api::ui::motion(shell, io.color),
        )
        .map_err(PluginError::from)?;
        Ok(0)
    }
}

/// The key: a kept text into the line at the cursor.
pub struct PasteFromHistory;

impl KeyAction for PasteFromHistory {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
        let Some(text) = pick(shell) else {
            return Ok(KeyOutcome::Redraw);
        };
        let text = text.trim_end_matches('\n');
        let at = buffer.cursor.min(buffer.text.len());
        buffer.text.insert_str(at, text);
        buffer.cursor = at + text.len();
        Ok(KeyOutcome::Redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_bare_passwords_are_told_from_ordinary_text() {
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3Blbn\n-----END OPENSSH PRIVATE KEY-----";
        assert!(private_key(key));
        assert!(!private_key("-----BEGIN CERTIFICATE-----"));
        for secret in ["Xk9#mP2$vL8qR4!nT6wZ", "aB3dE6gH9jK2mN5pQ8sT\n"] {
            assert!(random_token(secret), "{secret}");
        }
        for plain in [
            "https://example.com/A1/page",
            "/home/me/Projects2/AppConfig",
            "src/Components/Button2.tsx",
            "A sentence with 20 Characters in it",
            "3f2c9a1b7d4e5f60718293a4b5c6d7e8f9012345",
            "Short1a",
        ] {
            assert!(!random_token(plain), "{plain}");
        }
    }

    #[test]
    fn texts_survive_the_file_and_stay_unique_and_few() {
        let texts = vec!["a\nb\\c".to_owned(), "plain".to_owned()];
        let file: String = texts.iter().map(|text| escape(text) + "\n").collect();
        assert_eq!(parse(&file), texts);
        let kept = with_new(texts, "plain");
        assert_eq!(kept, ["plain", "a\nb\\c"]);
        let many = (0..60).fold(Vec::new(), |kept, n| with_new(kept, &n.to_string()));
        assert_eq!(many.len(), KEEP);
        assert_eq!(many[0], "59");
        assert_eq!(shown("one\ntwo\n"), "one ⏎ two");
    }
}
