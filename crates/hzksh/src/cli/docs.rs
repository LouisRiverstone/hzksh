//! `hzksh docs [TOPIC...] [--text] [--path]`: the documentation installed
//! with hzksh, without the internet. With a topic it opens the section that
//! matches best, using the same rule as the site's search box. Where no
//! browser can open (an SSH session, a console), or with `--text`, it
//! prints that section instead.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ShellError;
use crate::i18n::tr;

const USAGE: &str = "usage: hzksh docs [TOPIC...] [--text] [--path]";

/// One section of the docs: link, title, page and text.
#[derive(Debug, PartialEq)]
pub struct Section {
    pub url: String,
    pub title: String,
    pub page: String,
    pub text: String,
}

/// Where the docs can be, first found wins: `$HZKSH_DOC_DIR`, beside the
/// binary (`<prefix>/share/doc/hzksh/html`), install.sh's folder, then the
/// packages' one.
fn candidates(var: &dyn Fn(&str) -> Option<String>, exe: Option<&Path>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Some(dir) = var("HZKSH_DOC_DIR") {
        found.push(PathBuf::from(dir));
    }
    if let Some(prefix) = exe.and_then(Path::parent).and_then(Path::parent) {
        found.push(prefix.join("share/doc/hzksh/html"));
    }
    if let Some(data) = hzksh_api::paths::data_home(var) {
        found.push(data.join("doc/hzksh/html"));
    }
    found.push(PathBuf::from("/usr/share/doc/hzksh/html"));
    found.push(PathBuf::from("/usr/local/share/doc/hzksh/html"));
    found
}

pub fn find(var: &dyn Fn(&str) -> Option<String>, exe: Option<&Path>) -> Option<PathBuf> {
    candidates(var, exe)
        .into_iter()
        .find(|dir| dir.join("index.html").is_file())
}

pub fn read_index(text: &str) -> Vec<Section> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(4, '\t');
            Some(Section {
                url: fields.next()?.to_owned(),
                title: fields.next()?.to_owned(),
                page: fields.next()?.to_owned(),
                text: fields.next()?.to_owned(),
            })
        })
        .collect()
}

/// The section for `words`: each word must be in its title or text; a
/// word in the title or the section's id counts ten, then each time a word
/// appears in the text (five at most). As the site's search box does.
pub fn best<'a>(sections: &'a [Section], words: &[String]) -> Option<&'a Section> {
    let words: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
    let score = |section: &Section| {
        let title = section.title.to_lowercase();
        let id = section
            .url
            .split_once('#')
            .map_or(String::new(), |(_, id)| id.replace('-', " "));
        let text = section.text.to_lowercase();
        let found = words
            .iter()
            .all(|word| title.contains(word.as_str()) || text.contains(word.as_str()));
        found.then(|| {
            words
                .iter()
                .map(|word| {
                    let named = title.contains(word.as_str()) || id.contains(word.as_str());
                    usize::from(named) * 10 + text.matches(word.as_str()).take(5).count()
                })
                .sum::<usize>()
        })
    };
    let mut ranked: Vec<(usize, usize, &Section)> = sections
        .iter()
        .enumerate()
        .filter_map(|(order, section)| score(section).map(|rank| (rank, order, section)))
        .collect();
    // The highest rank; between equals, the one earlier in the docs.
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    ranked.first().map(|(_, _, section)| *section)
}

/// Words wrapped to `width` columns.
fn wrap(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut column = 0;
    for word in text.split_whitespace() {
        let length = word.chars().count();
        if column > 0 && column + 1 + length > width {
            out.push('\n');
            column = 0;
        }
        if column > 0 {
            out.push(' ');
            column += 1;
        }
        out.push_str(word);
        column += length;
    }
    out.push('\n');
    out
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

fn spawn(program: &str, argument: &str) -> bool {
    on_path(program)
        && Command::new(program)
            .arg(argument)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
}

/// Opens `file` (with its `#section`) in a browser. `false` when nothing
/// here can show a page: then the text is printed instead.
fn open(file: &Path, section: Option<&str>) -> bool {
    let url = format!(
        "file://{}{}",
        file.display(),
        section.map(|id| format!("#{id}")).unwrap_or_default()
    );
    if let Ok(browser) = std::env::var("BROWSER")
        && spawn(&browser, &url)
    {
        return true;
    }
    if std::env::var_os("WSL_DISTRO_NAME").is_some() {
        if spawn("wslview", &url) {
            return true;
        }
        // explorer.exe takes the Windows path and drops the #section.
        let windows = Command::new("wslpath")
            .arg("-w")
            .arg(file)
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
        return windows.is_some_and(|windows| spawn("explorer.exe", &windows));
    }
    if cfg!(target_os = "macos") {
        return spawn("open", &url);
    }
    let graphical =
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    graphical && spawn("xdg-open", &url)
}

pub fn run(args: &[String]) -> Result<(), ShellError> {
    let mut text_only = false;
    let mut path_only = false;
    let mut words = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--text" => text_only = true,
            "--path" => path_only = true,
            flag if flag.starts_with("--") => return Err(ShellError::new("USAGE", USAGE)),
            word => words.push(word.to_owned()),
        }
    }
    let var = |name: &str| std::env::var(name).ok();
    let exe = std::env::current_exe().ok();
    let Some(dir) = find(&var, exe.as_deref()) else {
        return Err(ShellError::new(
            "DOCS_MISSING",
            tr(
                "the documentation is not installed here: it comes with the packages and with \
                install.sh; `help NAME` and `man hzksh` work without it",
            )
            .into_owned(),
        ));
    };
    if path_only {
        println!("{}", dir.display());
        return Ok(());
    }
    if words.is_empty() {
        if text_only || !open(&dir.join("index.html"), None) {
            println!("{}", dir.join("index.html").display());
        }
        return Ok(());
    }
    let index = std::fs::read_to_string(dir.join("index.tsv")).unwrap_or_default();
    let sections = read_index(&index);
    let Some(section) = best(&sections, &words) else {
        return Err(ShellError::new(
            "DOCS_NO_MATCH",
            tr(&format!("nothing in the docs matches {}", words.join(" "))).into_owned(),
        ));
    };
    let (page, id) = match section.url.split_once('#') {
        Some((page, id)) => (page, Some(id)),
        None => (section.url.as_str(), None),
    };
    let file = dir.join(page);
    if !text_only && open(&file, id) {
        println!("{} · {}", section.title, section.page);
        return Ok(());
    }
    let width = crossterm::terminal::size()
        .map_or(80, |(columns, _)| usize::from(columns))
        .clamp(40, 100);
    let bold = crate::error::stderr_color() && std::env::var_os("NO_COLOR").is_none();
    let title = match bold {
        true => format!("\x1b[1m{}\x1b[0m", section.title),
        false => section.title.clone(),
    };
    println!("{title} · {}\n", section.page);
    print!("{}", wrap(&section.text, width));
    println!("\n{}", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Vec<Section> {
        read_index(
            "tools.html\tTools\tTools\tCommands: serve and each.\n\
             tools.html#serve\tSharing a folder on the network\tTools\tserve serves the folder; serve --port 3000.\n\
             guide.html#builtins\tBuiltins\tUser guide\tcd, serve, set, qr\n\
             broken line without tabs\n",
        )
    }

    #[test]
    fn the_best_section_is_named_by_title_or_id_then_by_count() {
        let sections = index();
        assert_eq!(sections.len(), 3);
        let pick = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
            best(&sections, &words).map(|section| section.url.clone())
        };
        assert_eq!(pick(&["serve"]).as_deref(), Some("tools.html#serve"));
        assert_eq!(
            pick(&["SERVE", "qr"]).as_deref(),
            Some("guide.html#builtins")
        );
        assert_eq!(pick(&["network"]).as_deref(), Some("tools.html#serve"));
        assert_eq!(pick(&["zzz"]), None);
    }

    #[test]
    fn the_docs_are_found_in_the_first_folder_that_has_them() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-docs-{}", std::process::id())),
        );
        let html = dir.join("custom");
        std::fs::create_dir_all(&html).unwrap();
        let var = |name: &str| match name {
            "HZKSH_DOC_DIR" => Some(html.display().to_string()),
            _ => None,
        };
        assert_eq!(find(&var, None), None, "no index.html yet");
        std::fs::write(html.join("index.html"), "<html>").unwrap();
        assert_eq!(find(&var, None), Some(html.clone()));
        let beside = candidates(&|_| None, Some(Path::new("/opt/hzksh/bin/hzksh")));
        assert_eq!(beside[0], PathBuf::from("/opt/hzksh/share/doc/hzksh/html"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_wraps_at_the_width() {
        assert_eq!(wrap("one two three four", 9), "one two\nthree\nfour\n");
    }
}
