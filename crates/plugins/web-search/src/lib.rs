//! `web-search`: `search text` opens a web search in the browser;
//! `search -e github text` picks another engine.
//!
//! ```toml
//! [plugins.web-search]
//! engine = "duckduckgo"
//! ```
//!
//! The browser is `$BROWSER`, else `xdg-open`, else `wslview` or
//! `explorer.exe` under WSL, else `open`. Without one the URL is printed.
//!
//! `open file|dir|url...` opens each in its program: under WSL in the
//! Windows one. Only where no `open` program exists already (macOS has one).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::process::Stdio;

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

/// `(name, URL the encoded query is appended to)`.
const ENGINES: &[(&str, &str)] = &[
    ("duckduckgo", "https://duckduckgo.com/?q="),
    ("google", "https://www.google.com/search?q="),
    ("bing", "https://www.bing.com/search?q="),
    ("brave", "https://search.brave.com/search?q="),
    ("github", "https://github.com/search?q="),
    ("stackoverflow", "https://stackoverflow.com/search?q="),
    ("wikipedia", "https://en.wikipedia.org/w/index.php?search="),
    ("youtube", "https://www.youtube.com/results?search_query="),
    ("crates", "https://crates.io/search?q="),
    ("npm", "https://www.npmjs.com/search?q="),
    ("docsrs", "https://docs.rs/releases/search?query="),
    ("mdn", "https://developer.mozilla.org/search?q="),
];

const SEARCH_USAGE: &str = "SEARCH_USAGE";

pub struct WebSearch;

impl Plugin for WebSearch {
    fn name(&self) -> &'static str {
        "web-search"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.command(
            "search",
            Search {
                engine: config.str("engine", "duckduckgo").to_owned(),
            },
        );
        let path = std::env::var("PATH").unwrap_or_default();
        // Not looked for in Windows folders under WSL: dozens of slow looks.
        let has_open = hzksh_api::find_program(&path, "open").is_some();
        if !has_open {
            registry.command("open", Open);
        }
        Ok(())
    }
}

/// Percent-encodes `text` for a query string; spaces become `+`.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The URL for `query` on `engine`; `None` when the engine is unknown.
pub fn url(engine: &str, query: &str) -> Option<String> {
    ENGINES
        .iter()
        .find(|(name, _)| *name == engine)
        .map(|(_, base)| format!("{base}{}", encode(query)))
}

struct Search {
    engine: String,
}

/// Programs that open a URL, in the order tried.
fn openers(shell: &dyn Shell) -> Vec<String> {
    let mut openers: Vec<String> = shell.var("BROWSER").into_iter().collect();
    openers.push("xdg-open".into());
    if shell.var("WSL_DISTRO_NAME").is_some() {
        openers.extend(["wslview".into(), "explorer.exe".into()]);
    }
    openers.push("open".into());
    openers
}

fn open(shell: &dyn Shell, url: &str) -> bool {
    openers(shell).iter().any(|program| {
        let Some(mut command) = hzksh_api::process(shell, program) else {
            return false;
        };
        // `explorer.exe` exits 1 even when it opened the page.
        launch(command.arg(url))
    })
}

/// Starts `command` with no streams and reaps it from a thread, so it does
/// not stay a zombie. `false` when it cannot start.
fn launch(command: &mut std::process::Command) -> bool {
    let started = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = started else {
        return false;
    };
    std::thread::spawn(move || child.wait());
    true
}

/// `open`: files and directories in their program, URLs in the browser.
struct Open;

/// Opens `path` (absolute): under WSL with `wslview`, else `explorer.exe`
/// given its Windows path; elsewhere with `xdg-open`.
fn open_path(shell: &dyn Shell, path: &std::path::Path) -> bool {
    if shell.var("WSL_DISTRO_NAME").is_none() {
        return hzksh_api::process(shell, "xdg-open").is_some_and(|mut c| launch(c.arg(path)));
    }
    if let Some(mut wslview) = hzksh_api::process(shell, "wslview") {
        return launch(wslview.arg(path));
    }
    let windows = hzksh_api::process(shell, "wslpath")
        .and_then(|mut wslpath| {
            wslpath
                .arg("-w")
                .arg(path)
                .stderr(Stdio::null())
                .output()
                .ok()
        })
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
    match (windows, hzksh_api::process(shell, "explorer.exe")) {
        // `explorer.exe` exits 1 even when it opened the file.
        (Some(windows), Some(mut explorer)) => launch(explorer.arg(windows)),
        _ => false,
    }
}

impl Command for Open {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let targets = match args.len() {
            1 => vec![".".to_owned()],
            _ => args[1..].to_vec(),
        };
        let mut status = 0;
        for target in &targets {
            let url = target.contains("://") || target.starts_with("mailto:");
            let opened = match url {
                true => open(shell, target),
                false => {
                    let path = shell.cwd().join(target);
                    if !path.exists() {
                        writeln!(io.stderr, "open: {target}: no such file or directory")
                            .map_err(PluginError::from)?;
                        status = 1;
                        continue;
                    }
                    open_path(shell, &path)
                }
            };
            if !opened {
                let hint = match shell.var("WSL_DISTRO_NAME") {
                    Some(_) => "explorer.exe or wslview",
                    None => "xdg-open (xdg-utils)",
                };
                writeln!(
                    io.stderr,
                    "open: nothing to open {target} with: install {hint}"
                )
                .map_err(PluginError::from)?;
                status = 1;
            }
        }
        Ok(status)
    }
}

impl Command for Search {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let mut words = &args[1..];
        let mut engine = self.engine.as_str();
        if words.first().is_some_and(|w| w == "-e") {
            let Some(name) = words.get(1) else {
                return Err(PluginError::new(
                    SEARCH_USAGE,
                    "usage: search [-e engine] text",
                ));
            };
            engine = name;
            words = &words[2..];
        }
        if words.is_empty() {
            let names: Vec<&str> = ENGINES.iter().map(|(name, _)| *name).collect();
            return Err(PluginError::new(
                SEARCH_USAGE,
                format!(
                    "usage: search [-e engine] text; engines: {}",
                    names.join(", ")
                ),
            ));
        }
        let Some(url) = url(engine, &words.join(" ")) else {
            return Err(PluginError::new(
                "SEARCH_ENGINE",
                format!("search: unknown engine {engine}"),
            ));
        };
        if !open(shell, &url) {
            writeln!(io.stdout, "{url}")
                .map_err(|e| PluginError::new("SEARCH_WRITE", e.to_string()))?;
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_are_encoded() {
        assert_eq!(encode("rust & c++ ação"), "rust+%26+c%2B%2B+a%C3%A7%C3%A3o");
        assert_eq!(
            url("github", "hzksh shell").as_deref(),
            Some("https://github.com/search?q=hzksh+shell")
        );
        assert!(url("nope", "x").is_none());
    }

    #[test]
    fn the_browser_is_reaped() {
        use std::os::unix::fs::PermissionsExt;
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-reap-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("browser");
        let pid_file = dir.join("pid");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\necho $$ > {}\n", pid_file.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let shell =
            hzksh_api::testing::FakeShell::new(&dir, &[("BROWSER", fake.to_str().unwrap())]);
        assert!(open(&shell, "https://example.invalid/"));
        let gone = (0..500).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
                .is_some_and(|pid| !std::path::Path::new(&format!("/proc/{pid}")).exists())
        });
        assert!(gone, "left as a zombie");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
