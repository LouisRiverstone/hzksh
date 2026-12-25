//! Options and subcommands of any other installed command, read from its
//! man page, or from `cmd --help` when there is none. `--help` is only run
//! for programs installed in system or tool directories, never for a
//! project's own scripts, which might not treat `--help` as a request for
//! help. What is found is cached per program in `~/.cache/hzksh/help`, and
//! read again when the program changes.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError, find_program};

/// The longest description kept.
const MAX_DESCRIPTION: usize = 70;
/// How long `man` and `--help` may take.
const HELP_TIMEOUT: Duration = Duration::from_secs(2);
/// Directories, under `/` or the home directory, whose programs are run
/// with `--help`.
const SYSTEM_DIRS: &[&str] = &["/usr/", "/bin/", "/sbin/", "/opt/", "/snap/", "/nix/"];
const HOME_DIRS: &[&str] = &[
    ".cargo/bin/",
    ".local/bin/",
    ".bun/bin/",
    ".nvm/",
    ".deno/bin/",
    "go/bin/",
    ".volta/bin/",
];
/// Never run, even with `--help`.
const NEVER_RUN: &[&str] = &["reboot", "poweroff", "halt", "shutdown", "init", "telinit"];

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub options: Vec<Candidate>,
    pub subcommands: Vec<Candidate>,
    /// The values an option takes, when its help lists them.
    pub values: Vec<(String, Vec<String>)>,
}

/// Whether `text` looks like one value of a list (`json`, `no-color`).
fn is_value(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 24
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
}

/// Two or more values from one list, else nothing.
fn listed<'a>(items: impl Iterator<Item = &'a str>) -> Option<Vec<String>> {
    let values: Vec<String> = items
        .map(|item| item.trim().trim_matches(['\'', '"', '`']))
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect();
    (values.len() >= 2 && values.iter().all(|value| is_value(value))).then_some(values)
}

/// The values an option takes, from its help text: `{json,yaml}`,
/// `<json|yaml>`, `(json|yaml)`, `=json|yaml`, `[possible values: json,
/// yaml]` or `one of: json, yaml`.
pub fn option_values(spec: &str, description: &str) -> Vec<String> {
    let inside = |text: &str, open: char, close: char| -> Option<String> {
        let start = text.find(open)? + 1;
        let end = start + text[start..].find(close)?;
        Some(text[start..end].to_owned())
    };
    let from_spec = inside(spec, '{', '}')
        .and_then(|list| listed(list.split(',')))
        .or_else(|| {
            [('<', '>'), ('(', ')'), ('[', ']')]
                .iter()
                .filter_map(|(open, close)| inside(spec, *open, *close))
                .find_map(|list| listed(list.trim_start_matches('=').split('|')))
        })
        .or_else(|| {
            let after = spec.split_once('=')?.1;
            listed(after.split_whitespace().next()?.split('|'))
        });
    // ASCII only: its offsets must stay those of `description`.
    let lower = description.to_ascii_lowercase();
    // `--color[=WHEN]` ... `WHEN is never, always, or auto`.
    let placeholder = spec
        .split(['=', '<', ' '])
        .nth(1)
        .map(|word| {
            let end = word
                .find(|c: char| !(c.is_ascii_uppercase() || c == '_'))
                .unwrap_or(word.len());
            &word[..end]
        })
        .filter(|word| word.len() > 1);
    let from_description = || {
        let named = placeholder.and_then(|word| {
            let at = description.find(&format!("{word} is "))?;
            Some(at + word.len() + " is ".len())
        });
        let at = named
            .or_else(|| {
                lower
                    .find("possible values:")
                    .map(|at| at + "possible values:".len())
            })
            .or_else(|| lower.find("one of:").map(|at| at + "one of:".len()))?;
        let rest = &description[at..];
        let rest = rest.split([']', ')', ';']).next()?;
        let rest = rest.split(". ").next()?.trim_end_matches('.');
        listed(
            rest.split([',', '|', '•'])
                .flat_map(|part| part.split(" or ")),
        )
    };
    from_spec.or_else(from_description).unwrap_or_default()
}

/// Text without terminal formatting: `b\x08b` (bold) and `_\x08b`
/// (underline) overstrikes and `\x1b[...m` color sequences.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x08' => {
                out.pop();
            }
            '\x1b' if chars.peek() == Some(&'[') => {
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            c => out.push(c),
        }
    }
    out
}

fn short(text: &str) -> Option<String> {
    let text = text.trim();
    let sentence = match text.find(". ") {
        Some(end) => &text[..end],
        None => text.trim_end_matches('.').trim_end(),
    };
    let sentence: String = match sentence.chars().count() > MAX_DESCRIPTION {
        true => format!(
            "{}…",
            sentence
                .chars()
                .take(MAX_DESCRIPTION - 1)
                .collect::<String>()
        ),
        false => sentence.to_owned(),
    };
    (!sentence.is_empty()).then_some(sentence)
}

/// `--color[=WHEN]` as `--color`; `None` unless it looks like an option.
fn option_name(token: &str) -> Option<&str> {
    // `--verbose...` repeats.
    let name = token.split(['=', '[', '<']).next()?.trim_end_matches('.');
    let body = name.strip_prefix("--").or_else(|| name.strip_prefix('-'))?;
    let mut chars = body.chars();
    let first = chars.next()?;
    let valid = (first.is_ascii_alphanumeric() || first == '?')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    valid.then_some(name)
}

/// Splits `spec   description` at the first run of two spaces or a tab.
fn split_columns(text: &str) -> (&str, &str) {
    let at = text.find("  ").into_iter().chain(text.find('\t')).min();
    match at {
        Some(at) => (&text[..at], text[at..].trim()),
        None => (text, ""),
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Whether `line` heads a list of subcommands (`Commands:`, `Available
/// Commands:`, `COMMANDS`).
fn is_commands_header(line: &str) -> bool {
    let trimmed = line.trim().trim_end_matches(':');
    indent(line) <= 2
        && trimmed.split_whitespace().count() <= 3
        && trimmed.to_lowercase().ends_with("commands")
}

/// The description on `lines[next]`, when it is indented under the item.
fn description_below(lines: &[&str], next: usize, item_indent: usize) -> Option<String> {
    let line = lines.get(next)?;
    let below = !line.trim().is_empty() && indent(line) > item_indent;
    let is_item = line.trim_start().starts_with('-');
    (below && !is_item).then(|| short(line)).flatten()
}

/// Options and subcommands in `--help` output or a rendered man page.
pub fn parse(text: &str) -> Parsed {
    let lines: Vec<&str> = text.lines().collect();
    let mut parsed = Parsed::default();
    let mut in_commands = false;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        if is_commands_header(line) {
            in_commands = true;
            continue;
        }
        if in_commands && indent(line) == 0 {
            in_commands = false;
        }
        if trimmed.starts_with('-') && indent(line) <= 16 {
            let (spec, text) = split_columns(trimmed);
            let description =
                short(text).or_else(|| description_below(&lines, index + 1, indent(line)));
            // The lines under the option belong to its description too, blank
            // ones included: a man page lists `Possible values:` as bullets
            // between empty lines.
            let below: Vec<String> = lines[index + 1..]
                .iter()
                .take_while(|next| {
                    next.trim().is_empty()
                        || (indent(next) > indent(line) && !next.trim_start().starts_with('-'))
                })
                .filter(|next| !next.trim().is_empty())
                .take(12)
                .map(|next| {
                    // A bullet (`•`, or `o` and `·` in the C locale) is one
                    // more item of a list.
                    let next = next.trim();
                    ["• ", "o ", "· ", "* "]
                        .iter()
                        .find_map(|bullet| next.strip_prefix(bullet))
                        .map_or(next.to_owned(), |item| format!(", {item}"))
                })
                .collect();
            let values = option_values(spec, &format!("{text} {}", below.join(" ")));
            for token in spec.split([',', ' ']).filter(|t| t.starts_with('-')) {
                let Some(name) = option_name(token) else {
                    continue;
                };
                if !values.is_empty() && parsed.values.iter().all(|(n, _)| n != name) {
                    parsed.values.push((name.to_owned(), values.clone()));
                }
                if parsed.options.iter().all(|o| o.value != name) {
                    parsed.options.push(Candidate {
                        value: name.to_owned(),
                        description: description.clone(),
                        icon: None,
                    });
                }
            }
            continue;
        }
        if !in_commands {
            continue;
        }
        let (name, description) = split_columns(trimmed);
        let valid = name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid || parsed.subcommands.iter().any(|s| s.value == name) {
            continue;
        }
        let description =
            short(description).or_else(|| description_below(&lines, index + 1, indent(line)));
        parsed.subcommands.push(Candidate {
            value: name.to_owned(),
            description,
            icon: None,
        });
    }
    parsed
}

/// Whether running `path --help` is safe enough: an installed program.
pub fn may_run(path: &Path, home: Option<&Path>) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if NEVER_RUN.contains(&name) {
        return false;
    }
    let text = path.to_string_lossy();
    let in_home = home.is_some_and(|home| {
        HOME_DIRS
            .iter()
            .any(|dir| path.starts_with(home) && text.contains(&format!("/{dir}")))
    });
    in_home || SYSTEM_DIRS.iter().any(|dir| text.starts_with(dir))
}

fn cache_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("hzksh/help"))
}

/// `path` and its modification time: a changed program is read again.
fn stamp(path: &Path) -> String {
    let modified = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    // `2`: the format with option values; older caches are read again.
    format!("2\t{}\t{modified}", path.display())
}

fn serialize(stamp: &str, parsed: &Parsed) -> String {
    let mut out = format!("{stamp}\n");
    let rows = [("o", &parsed.options), ("s", &parsed.subcommands)];
    for (kind, list) in rows {
        for item in list {
            let description = item.description.as_deref().unwrap_or_default();
            out.push_str(&format!("{kind}\t{}\t{description}\n", item.value));
        }
    }
    for (name, values) in &parsed.values {
        out.push_str(&format!("v\t{name}\t{}\n", values.join(",")));
    }
    out
}

fn deserialize(stamp: &str, text: &str) -> Option<Parsed> {
    let mut lines = text.lines();
    if lines.next()? != stamp {
        return None;
    }
    let mut parsed = Parsed::default();
    for line in lines {
        let mut fields = line.splitn(3, '\t');
        let (kind, value) = (fields.next()?, fields.next()?);
        let description = fields.next().filter(|d| !d.is_empty()).map(String::from);
        if kind == "v" {
            let values = description.unwrap_or_default();
            let values = values.split(',').map(str::to_owned).collect();
            parsed.values.push((value.to_owned(), values));
            continue;
        }
        let item = Candidate {
            value: value.to_owned(),
            description,
            icon: None,
        };
        match kind {
            "s" => parsed.subcommands.push(item),
            _ => parsed.options.push(item),
        }
    }
    Some(parsed)
}

/// Reads the man page of `name`, then (if allowed) `path --help`.
fn read_help(name: &str, path: &Path, home: Option<&Path>, cwd: &Path) -> Parsed {
    let man = super::output_within(
        "env",
        &[
            "MANPAGER=cat",
            "PAGER=cat",
            "MANWIDTH=120",
            "MAN_KEEP_FORMATTING=",
            "man",
            name,
        ],
        cwd,
        HELP_TIMEOUT,
    );
    let parsed = parse(&plain(&man));
    if !parsed.options.is_empty() || !may_run(path, home) {
        return parsed;
    }
    let help = super::output_within(&path.to_string_lossy(), &["--help"], cwd, HELP_TIMEOUT);
    parse(&plain(&help))
}

#[derive(Default)]
pub struct Help {
    cache: Mutex<HashMap<String, Arc<Parsed>>>,
}

impl Help {
    fn parsed(&self, name: &str, path: &Path, cwd: &Path) -> Arc<Parsed> {
        let stamp = stamp(path);
        if let Some(found) = self.cache.lock().ok().and_then(|c| c.get(&stamp).cloned()) {
            return found;
        }
        let file = cache_dir().map(|dir| dir.join(name));
        let cached = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|text| deserialize(&stamp, &text));
        let parsed = Arc::new(cached.unwrap_or_else(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let parsed = read_help(name, path, home.as_deref(), cwd);
            if let Some(file) = &file {
                let _ = file.parent().map(std::fs::create_dir_all);
                let _ = std::fs::File::create(file)
                    .and_then(|mut f| f.write_all(serialize(&stamp, &parsed).as_bytes()));
            }
            parsed
        }));
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(stamp, Arc::clone(&parsed));
        }
        parsed
    }
}

impl Completer for Help {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let Some(name) = ctx.words.first().filter(|n| !n.contains('/')) else {
            return Ok(Vec::new());
        };
        let word = ctx.current_word();
        let options = word.starts_with('-');
        let previous = ctx.current.checked_sub(1).and_then(|i| ctx.words.get(i));
        let after_option = !options && previous.is_some_and(|p| p.starts_with('-'));
        if !options && ctx.current != 1 && !after_option {
            return Ok(Vec::new());
        }
        let path_var = std::env::var("PATH").unwrap_or_default();
        let Some(path) = find_program(&path_var, name) else {
            return Ok(Vec::new());
        };
        let parsed = self.parsed(name, &path, ctx.cwd);
        let values_of = |option: &str| {
            parsed
                .values
                .iter()
                .find(|(name, _)| name == option)
                .map(|(_, values)| values.clone())
        };
        // `--format=<Tab>` and `--format <Tab>`: the values it takes.
        if let Some((option, _)) = word.split_once('=').filter(|_| options) {
            let values = values_of(option).unwrap_or_default();
            return Ok(values
                .into_iter()
                .map(|value| Candidate::new(format!("{option}={value}")))
                .collect());
        }
        if after_option {
            let values = previous.and_then(|option| values_of(option));
            return Ok(values
                .unwrap_or_default()
                .into_iter()
                .map(Candidate::new)
                .collect());
        }
        Ok(match options {
            true => parsed.options.clone(),
            false => parsed.subcommands.clone(),
        })
    }
}

/// The options of an installed program, from the same cache Tab reads;
/// `None` when it is not in `PATH`. Used by `explain`.
pub fn options_of(name: &str, cwd: &Path) -> Option<Arc<Parsed>> {
    static HELP: std::sync::OnceLock<Help> = std::sync::OnceLock::new();
    let path_var = std::env::var("PATH").unwrap_or_default();
    let path = find_program(&path_var, name)?;
    Some(HELP.get_or_init(Help::default).parsed(name, &path, cwd))
}

/// The options of `name sub` from its own man page, `name-sub`
/// (`git-push`), for programs whose subcommands have one. Kept for the
/// session.
pub fn options_of_subcommand(name: &str, sub: &str, cwd: &Path) -> Option<Arc<Parsed>> {
    type Pages = Mutex<HashMap<String, Option<Arc<Parsed>>>>;
    static PAGES: std::sync::OnceLock<Pages> = std::sync::OnceLock::new();
    let plain_word = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if !plain_word(name) || !plain_word(sub) {
        return None;
    }
    let page = format!("{name}-{sub}");
    let pages = PAGES.get_or_init(Pages::default);
    if let Some(found) = pages
        .lock()
        .ok()
        .and_then(|pages| pages.get(&page).cloned())
    {
        return found;
    }
    let man = super::output_within(
        "env",
        &[
            "MANPAGER=cat",
            "PAGER=cat",
            "MANWIDTH=120",
            "MAN_KEEP_FORMATTING=",
            "man",
            &page,
        ],
        cwd,
        HELP_TIMEOUT,
    );
    let parsed = parse(&plain(&man));
    let found = (!parsed.options.is_empty()).then(|| Arc::new(parsed));
    if let Ok(mut pages) = pages.lock() {
        pages.insert(page, found.clone());
    }
    found
}

/// The one-line summary `whatis` gives for `name` (`an archiving
/// utility`), when there is a man page.
pub fn summary(name: &str, cwd: &Path) -> Option<String> {
    let out = super::output_within("whatis", &[name], cwd, HELP_TIMEOUT);
    summary_in(&out, name)
}

/// The summary of `name` in `whatis` output: `tar (1) - an archiving
/// utility`, section 1 first.
fn summary_in(out: &str, name: &str) -> Option<String> {
    let entries: Vec<(&str, &str)> = out
        .lines()
        .filter_map(|line| {
            let (left, summary) = line.split_once(" - ")?;
            let mut left = left.split_whitespace();
            (left.next()? == name).then(|| (left.next().unwrap_or_default(), summary.trim()))
        })
        .collect();
    let first = entries
        .iter()
        .find(|(section, _)| section.starts_with("(1") || section.starts_with("(8"))
        .or(entries.first())?;
    Some(first.1.to_owned())
}

/// Seconds since the epoch, for tests that need a fresh name.
#[cfg(test)]
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {

    #[test]
    fn values_after_letters_that_grow_when_lowercased() {
        let description = "İİİİİİİİİ. Possible values: yes, no";
        assert_eq!(option_values("--x", description), ["yes", "no"]);
    }

    #[test]
    fn values_listed_under_the_option_are_found() {
        let help = "Options:\n      --color[=<color>]\n          Color output based on file type. [possible values: always, auto, never]\n      --indicator-style <indicator-style>\n          Append indicator\n";
        let man = "OPTIONS\n       --color\n              Color output based on file type.\n\n              Possible values:\n\n                     \u{2022} always\n\n                     \u{2022} auto\n\n                     \u{2022} never\n\n       --indicator-style\n              Append indicator\n";
        let want = vec![(
            "--color".to_owned(),
            vec!["always".to_owned(), "auto".to_owned(), "never".to_owned()],
        )];
        assert_eq!(parse(help).values, want);
        assert_eq!(parse(man).values, want);
        assert_eq!(parse(&man.replace('\u{2022}', "o")).values, want);
    }

    #[test]
    fn whatis_summary_prefers_commands() {
        let out = "printf (3)           - formatted output conversion\nprintf (1)           - format and print data\n";
        assert_eq!(
            super::summary_in(out, "printf").as_deref(),
            Some("format and print data")
        );
        assert_eq!(
            super::summary_in("tar: nothing appropriate.\n", "tar"),
            None
        );
    }

    use super::*;

    const CLAP: &str = "\
Usage: tool [OPTIONS] <COMMAND>

Commands:
  build  Compile the project. Slow
  serve  Run the dev server
  help   Print this message

Options:
  -v, --verbose...        More output
  -o, --output <FILE>     Where to write
      --color[=WHEN]      Colorize
  -h, --help              Print help
";

    const MAN: &str = "\
NAME
       ls - list directory contents

DESCRIPTION
       -a, --all
              do not ignore entries starting with .

       --block-size=SIZE
              with -l, scale sizes by SIZE when printing them
";

    #[test]
    fn option_values_from_the_help_line() {
        assert_eq!(
            option_values("--format {json,yaml,text}", ""),
            ["json", "yaml", "text"]
        );
        assert_eq!(
            option_values(
                "--color <WHEN>",
                "Coloring [possible values: auto, always, never]"
            ),
            ["auto", "always", "never"]
        );
        assert_eq!(
            option_values("-o, --output=(json|yaml)", "output"),
            ["json", "yaml"]
        );
        assert_eq!(option_values("--mode=fast|safe", ""), ["fast", "safe"]);
        assert_eq!(
            option_values("--level LEVEL", "One of: debug, info or warn."),
            ["debug", "info", "warn"]
        );
        assert!(option_values("--file <PATH>", "the file to read, like a.txt").is_empty());
        assert_eq!(
            option_values(
                "--color[=WHEN], --colour[=WHEN]",
                "use markers.  WHEN is never, always, or auto."
            ),
            ["never", "always", "auto"]
        );
        let text = "Options:\n      --color <WHEN>  When to color\n                      [possible values: auto, always]\n  -v  verbose\n";
        let parsed = parse(text);
        assert_eq!(
            parsed.values,
            [(
                "--color".to_owned(),
                vec!["auto".to_owned(), "always".to_owned()]
            )]
        );
        let back = deserialize("s", &serialize("s", &parsed)).unwrap();
        assert_eq!(back.values, parsed.values);
    }

    fn values(list: &[Candidate]) -> Vec<&str> {
        list.iter().map(|c| c.value.as_str()).collect()
    }

    #[test]
    fn clap_style_help() {
        let parsed = parse(CLAP);
        assert_eq!(values(&parsed.subcommands), ["build", "serve", "help"]);
        assert_eq!(
            parsed.subcommands[0].description.as_deref(),
            Some("Compile the project")
        );
        assert_eq!(
            values(&parsed.options),
            [
                "-v",
                "--verbose",
                "-o",
                "--output",
                "--color",
                "-h",
                "--help"
            ]
        );
        assert_eq!(
            parsed.options[3].description.as_deref(),
            Some("Where to write")
        );
    }

    #[test]
    fn man_pages_with_descriptions_below() {
        let parsed = parse(MAN);
        assert_eq!(values(&parsed.options), ["-a", "--all", "--block-size"]);
        assert_eq!(
            parsed.options[0].description.as_deref(),
            Some("do not ignore entries starting with")
        );
        assert!(parsed.subcommands.is_empty());
    }

    #[test]
    fn formatting_is_removed() {
        assert_eq!(plain("-\x08--\x08-a\x08al\x08ll\x08l"), "--all");
        assert_eq!(plain("_\x08f_\x08i\x1b[1mle\x1b[0m"), "file");
    }

    #[test]
    fn only_installed_programs_run() {
        let home = Path::new("/home/me");
        assert!(may_run(Path::new("/usr/bin/rg"), Some(home)));
        assert!(may_run(Path::new("/home/me/.cargo/bin/just"), Some(home)));
        assert!(!may_run(
            Path::new("/home/me/project/deploy.sh"),
            Some(home)
        ));
        assert!(!may_run(Path::new("/usr/sbin/reboot"), Some(home)));
    }

    #[test]
    fn cache_round_trip_checks_the_stamp() {
        let parsed = parse(CLAP);
        let stamp = format!("/usr/bin/tool\t{}", now());
        let text = serialize(&stamp, &parsed);
        assert_eq!(deserialize(&stamp, &text).unwrap(), parsed);
        assert_eq!(deserialize("/usr/bin/tool\t1", &text), None);
    }
}
