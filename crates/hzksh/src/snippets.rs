//! Snippets: saved commands with blanks, `{{image}}` or `{{cmd:bash}}`
//! with a default. `snip add` keeps them in `snippets.toml` next to
//! `config.toml`; a project's `.hzksh.toml` adds its own under
//! `[snippets]`. Alt+S picks one and puts it in the line with the first
//! blank selected, so typing replaces its default; Tab goes to the next.
//!
//! The editor knows nothing of blanks once the text is in the line, so a
//! [`Session`] keeps the text around them and finds each blank again from
//! the cursor. Editing that text ends it: Tab completes again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::ShellError;

pub const SNIP_IO: &str = "SNIP_IO";

/// A template split around its blanks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// The text before each blank, then the text after the last one: one
    /// more than `defaults`.
    pub literals: Vec<String>,
    /// What each blank starts with.
    pub defaults: Vec<String>,
}

impl Template {
    /// `{{name}}` and `{{name:default}}` are blanks; an unclosed `{{` is
    /// text.
    pub fn parse(template: &str) -> Template {
        let mut literals = Vec::new();
        let mut defaults = Vec::new();
        let mut literal = String::new();
        let mut rest = template;
        while let Some(open) = rest.find("{{") {
            let inside = &rest[open + 2..];
            let Some(close) = inside.find("}}") else {
                break;
            };
            literal.push_str(&rest[..open]);
            let blank = &inside[..close];
            let default = blank.split_once(':').map_or("", |(_, default)| default);
            literals.push(std::mem::take(&mut literal));
            defaults.push(default.to_owned());
            rest = &inside[close + 2..];
        }
        literal.push_str(rest);
        literals.push(literal);
        Template { literals, defaults }
    }

    /// The text that goes in the line: each blank holds its default.
    pub fn text(&self) -> String {
        let mut text = self.literals[0].clone();
        for (default, literal) in self.defaults.iter().zip(&self.literals[1..]) {
            text.push_str(default);
            text.push_str(literal);
        }
        text
    }
}

/// A snippet put in the line whose blanks Tab still walks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    literals: Vec<String>,
    /// What each blank started with.
    defaults: Vec<String>,
    /// The line after the snippet when it went in.
    tail: String,
    /// The blank the cursor is in.
    blank: usize,
}

/// Where Tab puts the cursor.
#[derive(Debug, PartialEq, Eq)]
pub enum Jump {
    /// Select this span: the next blank, its default in it.
    Blank(usize, usize),
    /// Past the last blank: the cursor goes to the end of the snippet.
    Done(usize),
    /// The text around the blanks changed: Tab completes as usual.
    Lost,
}

/// `text` with a snippet inserted at `cursor`: the new line, the span of
/// its first blank (or the end of the snippet when it has none) and the
/// session that walks the rest.
pub fn insert(
    text: &str,
    cursor: usize,
    template: &Template,
) -> (String, (usize, usize), Option<Session>) {
    let (before, after) = text.split_at(cursor);
    let snippet = template.text();
    let line = format!("{before}{snippet}{after}");
    let Some(default) = template.defaults.first() else {
        let end = cursor + snippet.len();
        return (line, (end, end), None);
    };
    let start = cursor + template.literals[0].len();
    let session = Session {
        literals: template.literals.clone(),
        defaults: template.defaults.clone(),
        tail: after.to_owned(),
        blank: 0,
    };
    (line, (start, start + default.len()), Some(session))
}

impl Session {
    /// The text after blank `blank`; the last one runs into the rest of the
    /// line.
    fn after(&self, blank: usize) -> String {
        let literal = &self.literals[blank + 1];
        match blank + 2 == self.literals.len() {
            true => format!("{literal}{}", self.tail),
            false => literal.clone(),
        }
    }

    /// Where `after(blank)` starts in `text`, from `from` on. The end of the
    /// line when nothing follows the snippet. A blank right against the next
    /// one ends where the cursor is, or after its default while it holds it.
    fn find(&self, text: &str, from: usize, blank: usize) -> Option<usize> {
        let after = self.after(blank);
        let rest = text.get(from..)?;
        let last = blank + 2 == self.literals.len();
        match after.is_empty() {
            true if last => Some(text.len()),
            true => Some(from),
            false => rest.find(&after).map(|at| from + at),
        }
    }

    /// Tab with the cursor at `cursor` in `text`.
    pub fn next(&mut self, text: &str, cursor: usize) -> Jump {
        let Some(end) = self.find(text, cursor, self.blank) else {
            return Jump::Lost;
        };
        let literal = self.literals[self.blank + 1].len();
        if self.blank + 2 == self.literals.len() {
            return Jump::Done(end + literal);
        }
        let start = end + literal;
        let Some(mut stop) = self.find(text, start, self.blank + 1) else {
            return Jump::Lost;
        };
        let default = &self.defaults[self.blank + 1];
        if stop == start && text.get(start..).is_some_and(|r| r.starts_with(default)) {
            stop += default.len();
        }
        self.blank += 1;
        Jump::Blank(start, stop)
    }
}

/// Where `snip add` keeps snippets.
pub fn file(config_dir: &Path) -> PathBuf {
    config_dir.join("snippets.toml")
}

/// The snippets in `path`, by name; none when it does not exist yet.
pub fn load(path: &Path) -> Result<Vec<(String, String)>, ShellError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(ShellError::new(
                SNIP_IO,
                format!("{}: {error}", path.display()),
            ));
        }
    };
    let table: toml::Table = text.parse().map_err(|error: toml::de::Error| {
        ShellError::new(SNIP_IO, format!("{}: {}", path.display(), error.message()))
    })?;
    let mut snippets: Vec<(String, String)> = table
        .into_iter()
        .filter_map(|(name, value)| Some((name, value.as_str()?.to_owned())))
        .collect();
    snippets.sort_unstable();
    Ok(snippets)
}

/// Adds or replaces (`Some`) or removes (`None`) the snippet `name` in
/// `path`. The rest of the file stays as written: comments, order and what
/// is not a snippet.
pub fn put(path: &Path, name: &str, template: Option<&str>) -> Result<(), ShellError> {
    let fail = |error: &dyn std::fmt::Display| {
        ShellError::new(SNIP_IO, format!("{}: {error}", path.display()))
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            "# Saved by `snip add`. {{name}} is a blank, {{name:default}} starts with a value.\n"
                .to_owned()
        }
        Err(error) => return Err(fail(&error)),
    };
    let edited = edit(&text, name, template).ok_or_else(|| {
        ShellError::new(
            SNIP_IO,
            format!(
                "snip: cannot change `{name}` in {}: edit the file",
                path.display()
            ),
        )
    })?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|error| fail(&error))?;
    }
    crate::fsx::write_atomic(path, edited.as_bytes()).map_err(|error| fail(&error))
}

/// `text` with the top-level key `name` set to `template`; `None` when that
/// cannot be done without touching anything else.
fn edit(text: &str, name: &str, template: Option<&str>) -> Option<String> {
    type Spans = BTreeMap<toml::Spanned<String>, toml::Spanned<toml::Value>>;
    let mut wanted: toml::Table = text.parse().ok()?;
    let spans: Spans = toml::from_str(text).ok()?;
    let mut rest = text.to_owned();
    if wanted.remove(name).is_some() {
        let (key, value) = spans.iter().find(|(key, _)| key.get_ref() == name)?;
        let start = text
            .get(..key.span().start)?
            .rfind('\n')
            .map_or(0, |at| at + 1);
        let end = value.span().end;
        let end = text
            .get(end..)?
            .find('\n')
            .map_or(text.len(), |at| end + at + 1);
        rest.replace_range(start..end, "");
    }
    let Some(template) = template else {
        return (rest.parse::<toml::Table>().ok()? == wanted).then_some(rest);
    };
    let entry: toml::Table = [(name.to_owned(), toml::Value::String(template.to_owned()))]
        .into_iter()
        .collect();
    let entry = toml::to_string(&entry).ok()?;
    wanted.insert(name.to_owned(), toml::Value::String(template.to_owned()));
    // At the end, or before the first `[section]`: a key after one is its.
    let headers = rest
        .match_indices('\n')
        .map(|(at, _)| at + 1)
        .chain([0])
        .filter(|&at| rest[at..].trim_start_matches([' ', '\t']).starts_with('['));
    let mut places: Vec<usize> = headers.collect();
    places.sort_unstable();
    places.push(rest.len());
    places.into_iter().find_map(|at| {
        let (before, after) = rest.split_at(at);
        let gap = if before.is_empty() || before.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let edited = format!("{before}{gap}{entry}{after}");
        (edited.parse::<toml::Table>().ok()? == wanted).then_some(edited)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blanks_are_found_with_their_defaults() {
        let template = Template::parse("docker run --rm -it {{image}} {{cmd:bash}}");
        assert_eq!(template.literals, ["docker run --rm -it ", " ", ""]);
        assert_eq!(template.defaults, ["", "bash"]);
        assert_eq!(template.text(), "docker run --rm -it  bash");
        let plain = Template::parse("echo {{ not closed");
        assert_eq!(
            (plain.literals.len(), plain.text().as_str()),
            (1, "echo {{ not closed")
        );
        assert_eq!(Template::parse("{{a:x:y}}").defaults, ["x:y"]);
    }

    /// Types `typed` over the selection `span` of `line`.
    fn type_over(line: &str, span: (usize, usize), typed: &str) -> (String, usize) {
        let line = format!("{}{typed}{}", &line[..span.0], &line[span.1..]);
        (line, span.0 + typed.len())
    }

    #[test]
    fn tab_walks_the_blanks_after_typing_in_them() {
        let template = Template::parse("docker run {{image}} {{cmd:bash}} --rm");
        let (line, span, session) = insert("sudo  | tee log", 5, &template);
        let mut session = session.unwrap();
        assert_eq!(line, "sudo docker run  bash --rm | tee log");
        assert_eq!(span, (16, 16));
        let (line, cursor) = type_over(&line, span, "alpine");
        let Jump::Blank(start, end) = session.next(&line, cursor) else {
            panic!("no next blank")
        };
        assert_eq!(&line[start..end], "bash");
        let (line, cursor) = type_over(&line, (start, end), "sh");
        assert_eq!(line, "sudo docker run alpine sh --rm | tee log");
        assert_eq!(session.next(&line, cursor), Jump::Done(30));
        assert_eq!(&line[..30], "sudo docker run alpine sh --rm");
    }

    #[test]
    fn a_snippet_at_the_end_of_the_line_and_one_without_blanks() {
        let template = Template::parse("ssh {{host}}");
        let (line, span, session) = insert("", 0, &template);
        assert_eq!((line.as_str(), span), ("ssh ", (4, 4)));
        let mut session = session.unwrap();
        assert_eq!(session.next("ssh box", 7), Jump::Done(7));
        let (line, span, session) = insert("x", 1, &Template::parse(" && ls"));
        assert_eq!((line.as_str(), span, session), ("x && ls", (7, 7), None));
    }

    #[test]
    fn changing_the_text_around_the_blanks_ends_the_walk() {
        let template = Template::parse("kubectl -n {{ns}} logs {{pod}}");
        let (_, _, session) = insert("", 0, &template);
        let mut session = session.unwrap();
        assert_eq!(session.next("kubectl -n prod log x", 15), Jump::Lost);
    }

    #[test]
    fn adjacent_blanks_are_walked_one_by_one() {
        let template = Template::parse("docker run {{img}}{{tag::latest}}");
        let (line, span, session) = insert("", 0, &template);
        let mut session = session.unwrap();
        let (line, cursor) = type_over(&line, span, "nginx");
        assert_eq!(line, "docker run nginx:latest");
        assert_eq!(session.next(&line, cursor), Jump::Blank(16, 23));
        assert_eq!(session.next(&line, 23), Jump::Done(23));
    }

    #[test]
    fn snippets_are_saved_without_losing_the_rest_of_the_file() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-snip-{}", std::process::id())),
        );
        let path = file(&dir);
        assert_eq!(load(&path).unwrap(), []);
        put(&path, "dr", Some("docker run {{image}}")).unwrap();
        put(&path, "k", Some("kubectl \"{{ns:default}}\"")).unwrap();
        let both = vec![
            ("dr".to_owned(), "docker run {{image}}".to_owned()),
            ("k".to_owned(), "kubectl \"{{ns:default}}\"".to_owned()),
        ];
        assert_eq!(load(&path).unwrap(), both);

        let mine = "# mine\nold = \"ls\" # list\nn = 3\n\n# meta\n[meta]\nx = \"y\"\n";
        std::fs::write(&path, mine).unwrap();
        put(&path, "new", Some("echo hi")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "# mine\nold = \"ls\" # list\nn = 3\n\n# meta\nnew = \"echo hi\"\n[meta]\nx = \"y\"\n"
        );
        put(&path, "old", Some("ls -l")).unwrap();
        put(&path, "new", None).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "# mine\nn = 3\n\n# meta\nold = \"ls -l\"\n[meta]\nx = \"y\"\n"
        );
        assert_eq!(put(&path, "meta", None).unwrap_err().code, SNIP_IO);

        std::fs::write(&path, "x = [").unwrap();
        assert_eq!(load(&path).unwrap_err().code, SNIP_IO);
        let _ = std::fs::remove_dir_all(dir);
    }
}
