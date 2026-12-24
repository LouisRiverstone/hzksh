//! Builds the documentation site: `cargo run -p hzksh-docs -- <out dir>`.
//!
//! The pages are the HTML in `docs/pages/`. The parts that would go stale if
//! written by hand come from the code: the default config and rc files, the
//! builtins, every bundled plugin with what it registers, the key bindings
//! and the plugin template. The API reference is `cargo doc -p hzksh-api`,
//! copied to `<out dir>/api` by the workflow.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod changes;
mod demo;
mod examples;
mod man;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use hzksh_api::{PluginConfig, Registry};

const LAYOUT: &str = include_str!("../../../docs/layout.html");
const STYLE: &str = include_str!("../../../docs/style.css");
const SEARCH: &str = include_str!("../../../docs/search.js");
/// The pictures made by `hzksh-docs shots`, copied into the site.
const SHOTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/shots");

/// `(file, title, body)` of every page, in menu order.
const PAGES: &[(&str, &str, &str)] = &[
    (
        "index.html",
        "Overview",
        include_str!("../../../docs/pages/index.html"),
    ),
    (
        "guide.html",
        "User guide",
        include_str!("../../../docs/pages/guide.html"),
    ),
    (
        "tools.html",
        "Tools",
        include_str!("../../../docs/pages/tools.html"),
    ),
    (
        "projects.html",
        "Projects and machines",
        include_str!("../../../docs/pages/projects.html"),
    ),
    (
        "wsl.html",
        "WSL",
        include_str!("../../../docs/pages/wsl.html"),
    ),
    (
        "commands.html",
        "hzksh commands",
        include_str!("../../../docs/pages/commands.html"),
    ),
    (
        "reference.html",
        "Builtin reference",
        include_str!("../../../docs/pages/reference.html"),
    ),
    (
        "config.html",
        "Configuration",
        include_str!("../../../docs/pages/config.html"),
    ),
    (
        "plugins.html",
        "Writing plugins",
        include_str!("../../../docs/pages/plugins.html"),
    ),
    (
        "changes.html",
        "What changed",
        include_str!("../../../docs/pages/changes.html"),
    ),
    (
        "contributing.html",
        "Opening a pull request",
        include_str!("../../../docs/pages/contributing.html"),
    ),
];

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn code_list(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("<code>{}</code>", escape(name)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What one plugin registers with default options.
struct PluginFacts {
    name: &'static str,
    segments: Vec<String>,
    commands: Vec<String>,
    keys: Vec<String>,
    completes: Vec<String>,
    aliases: Vec<String>,
    abbreviations: Vec<String>,
}

fn facts() -> Vec<PluginFacts> {
    hzksh::bundled_plugins()
        .iter()
        .map(|plugin| {
            let mut registry = Registry::default();
            registry.set_owner(plugin.name());
            let failed = plugin.init(&mut registry, &PluginConfig::default());
            if let Err(error) = failed {
                eprintln!("hzksh-docs: {} init failed: {error}", plugin.name());
            }
            let sorted = |mut names: Vec<String>| {
                names.sort();
                names
            };
            PluginFacts {
                name: plugin.name(),
                segments: registry
                    .segments
                    .iter()
                    .map(|s| s.item.name().to_owned())
                    .collect(),
                commands: sorted(registry.commands.keys().cloned().collect()),
                // Pairs are keys too: `(` types `()`.
                keys: registry
                    .bindings
                    .iter()
                    .map(|b| b.item.0.to_string())
                    .chain(
                        registry
                            .pairs
                            .iter()
                            .map(|p| format!("{}{}", p.item.0, p.item.1)),
                    )
                    .collect(),
                completes: sorted(registry.completers.keys().cloned().collect()),
                aliases: registry.aliases.iter().map(|a| a.item.0.clone()).collect(),
                abbreviations: registry
                    .abbreviations
                    .iter()
                    .map(|a| a.item.0.clone())
                    .collect(),
            }
        })
        .collect()
}

/// More than a few aliases are summed up: `42 (g, ga, gaa…)`.
fn alias_cell(aliases: &[String]) -> String {
    const SHOWN: usize = 6;
    if aliases.len() <= SHOWN {
        return code_list(aliases);
    }
    format!("{} ({}…)", aliases.len(), code_list(&aliases[..SHOWN]))
}

fn plugins_table(facts: &[PluginFacts]) -> String {
    let mut rows = String::from(
        "<table>\n<thead><tr><th>Plugin</th><th>Segments</th><th>Commands</th><th>Keys</th>\
         <th>Completes</th><th>Aliases</th></tr></thead>\n<tbody>\n",
    );
    for plugin in facts {
        let aliases = [plugin.aliases.clone(), plugin.abbreviations.clone()].concat();
        rows.push_str(&format!(
            "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            plugin.name,
            code_list(&plugin.segments),
            code_list(&plugin.commands),
            code_list(&plugin.keys),
            code_list(&plugin.completes),
            alias_cell(&aliases),
        ));
    }
    rows.push_str("</tbody>\n</table>");
    rows
}

fn keys_table(facts: &[PluginFacts]) -> String {
    let mut rows =
        String::from("<table>\n<thead><tr><th>Key</th><th>Plugin</th></tr></thead>\n<tbody>\n");
    for plugin in facts {
        for key in &plugin.keys {
            rows.push_str(&format!(
                "<tr><td><kbd>{key}</kbd></td><td><code>{}</code></td></tr>\n",
                plugin.name
            ));
        }
    }
    rows.push_str("</tbody>\n</table>");
    rows
}

/// The list in the guide, each name a link to its reference entry.
fn builtin_links() -> String {
    let documented: Vec<&str> = hzksh::builtins::help_entries()
        .iter()
        .map(|(name, _, _)| *name)
        .collect();
    builtins()
        .iter()
        .map(
            |name| match documented.contains(&hzksh::builtins::help_name(name)) {
                true => format!(
                    "<a href=\"reference.html#{}\"><code>{}</code></a>",
                    anchor(hzksh::builtins::help_name(name)),
                    escape(name)
                ),
                false => format!("<code>{}</code>", escape(name)),
            },
        )
        .collect::<Vec<_>>()
        .join(", ")
}

fn builtins() -> Vec<String> {
    let mut shell = hzksh::shell::Shell::new(hzksh::shell::Vars::default(), PathBuf::from("/"));
    hzksh::builtins::install(&mut shell);
    let mut names: Vec<String> = shell
        .builtins
        .keys()
        .map(|name| (*name).to_owned())
        .collect();
    names.sort();
    names
}

/// The reference: each builtin's usage, description and example, with an
/// anchor (`reference.html#read`). Braces in examples are written as
/// entities, so a `{{blank}}` of a snippet is not read as a slot.
fn builtin_reference() -> String {
    let mut out = String::from("<dl class=\"reference\">\n");
    for (name, usage, description) in hzksh::builtins::help_entries() {
        let example = examples::EXAMPLES
            .iter()
            .find(|(builtin, _)| builtin == name)
            .map_or("", |(_, example)| example);
        let braces = |text: String| text.replace('{', "&#123;").replace('}', "&#125;");
        out.push_str(&format!(
            "<dt id=\"{}\"><code>{}</code></dt>\n<dd><p>{}</p><pre><code>{}</code></pre></dd>\n",
            anchor(name),
            braces(escape(usage)),
            braces(escape(description)),
            braces(escape(example)),
        ));
    }
    out.push_str("</dl>");
    out
}

/// An id for a builtin: `:` is not a name an anchor can carry.
fn anchor(name: &str) -> String {
    match name {
        ":" => "colon".to_owned(),
        name => name.to_owned(),
    }
}

/// `(plugin, what it adds)` for the manual page.
fn plugin_summaries(facts: &[PluginFacts]) -> Vec<(String, String)> {
    facts
        .iter()
        .map(|plugin| {
            let parts = [
                ("commands", &plugin.commands),
                ("prompt segments", &plugin.segments),
                ("keys", &plugin.keys),
                ("completes", &plugin.completes),
                ("aliases", &plugin.aliases),
                ("abbreviations", &plugin.abbreviations),
            ];
            let text: Vec<String> = parts
                .iter()
                .filter(|(_, names)| !names.is_empty())
                .map(|(what, names)| format!("{what}: {}", names.join(", ")))
                .collect();
            let text = match text.is_empty() {
                true => "hooks only".to_owned(),
                false => text.join("; "),
            };
            (plugin.name.to_owned(), text)
        })
        .collect()
}

/// The pages of the guide that go into the manual page, `(title, html)`.
fn guide_for_man(facts: &[PluginFacts]) -> Vec<(String, String)> {
    const GUIDE: &[&str] = &[
        "guide.html",
        "tools.html",
        "projects.html",
        "wsl.html",
        "commands.html",
    ];
    PAGES
        .iter()
        .filter(|(file, _, _)| GUIDE.contains(file))
        .map(|(_, title, body)| ((*title).to_owned(), fill(body, facts)))
        .collect()
}

/// `width` and `height` of an SVG file, for the `<img>` that shows it.
fn svg_size(file: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(file).ok()?;
    let attribute = |name: &str| {
        let tail = text.split(&format!(" {name}=\"")).nth(1)?;
        tail.split('"').next().map(str::to_owned)
    };
    Some((attribute("width")?, attribute("height")?))
}

/// A figure per picture: `kind` is `theme` or `design`. A name without its
/// picture shows a note to run `hzksh-docs shots`, and fails the docs test.
fn gallery(kind: &str, names: &[String]) -> String {
    let mut out = format!("<div class=\"gallery {kind}s\">\n");
    for name in names {
        let file = format!("{kind}-{name}.svg");
        let Some((width, height)) = svg_size(&Path::new(SHOTS).join(&file)) else {
            out.push_str(&format!(
                "<p>No picture of <code>{name}</code> yet: run <code>hzksh-docs shots</code>.</p>\n"
            ));
            continue;
        };
        let alt = match kind {
            "theme" => format!(
                "The {name} theme: the prompt, highlighted commands, a list and the palette"
            ),
            _ => format!("The {name} prompt design"),
        };
        out.push_str(&format!(
            "<figure><img src=\"shots/{file}\" width=\"{width}\" height=\"{height}\" loading=\"lazy\" alt=\"{alt}\"><figcaption><code>{name}</code></figcaption></figure>\n"
        ));
    }
    out.push_str("</div>");
    out
}

fn theme_names() -> Vec<String> {
    demo::themes()
        .into_iter()
        .map(|(name, _, _)| name)
        .collect()
}

fn design_names() -> Vec<String> {
    hzksh::prompt::style::DESIGNS
        .iter()
        .map(|name| (*name).to_owned())
        .collect()
}

/// The "What changed" page body, read from git once per run.
fn changes_once() -> String {
    static PAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PAGE.get_or_init(|| changes::page(env!("CARGO_PKG_REPOSITORY")))
        .clone()
}

/// Fills the `{{name}}` slots of a page.
fn fill(page: &str, facts: &[PluginFacts]) -> String {
    let segments: Vec<String> = facts.iter().flat_map(|p| p.segments.clone()).collect();
    let template = hzksh::PLUGIN_TEMPLATE
        .replace("{name}", "hello")
        .replace("{command}", "hello");
    page.replace("{{version}}", env!("CARGO_PKG_VERSION"))
        .replace("{{builtins}}", &builtin_links())
        .replace("{{builtin_reference}}", &builtin_reference())
        .replace("{{theme_gallery}}", &gallery("theme", &theme_names()))
        .replace("{{changes}}", &changes_once())
        .replace("{{design_gallery}}", &gallery("design", &design_names()))
        .replace("{{plugins_table}}", &plugins_table(facts))
        .replace("{{keys_table}}", &keys_table(facts))
        .replace("{{segment_names}}", &code_list(&segments))
        .replace("{{default_config}}", &escape(hzksh::config::DEFAULT_CONFIG))
        .replace("{{default_rc}}", &escape(hzksh::rc::DEFAULT_RC))
        .replace("{{plugin_template}}", &escape(&template))
}

fn menu(current: &str) -> String {
    let mut items: Vec<String> = PAGES
        .iter()
        .map(|(file, title, _)| match *file == current {
            true => format!("<a href=\"{file}\" aria-current=\"page\">{title}</a>"),
            false => format!("<a href=\"{file}\">{title}</a>"),
        })
        .collect();
    items.push("<a href=\"api/hzksh_api/index.html\">Plugin API</a>".to_owned());
    items.join("\n")
}

/// Every page of the site, as `(file, html)`.
fn render() -> Vec<(&'static str, String)> {
    let facts = facts();
    PAGES
        .iter()
        .map(|(file, title, body)| {
            let html = LAYOUT
                .replace("{{title}}", title)
                .replace("{{menu}}", &menu(file))
                .replace("{{content}}", &anchored(&fill(body, &facts)))
                .replace("{{version}}", env!("CARGO_PKG_VERSION"));
            (*file, html)
        })
        .collect()
}

/// `Running commands` → `running-commands`.
fn slug(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars() {
        match c.is_ascii_alphanumeric() {
            true => slug.push(c.to_ascii_lowercase()),
            false if !slug.is_empty() && !slug.ends_with('-') => slug.push('-'),
            false => {}
        }
    }
    slug.trim_end_matches('-').to_owned()
}

/// Text without its tags and entities, spaces collapsed. A block tag
/// (`<p>`, `<li>`, a cell…) leaves a space; an inline one (`<code>`) none,
/// so `<code>each</code>, ` stays `each,`.
fn plain(html: &str) -> String {
    const BLOCKS: &[&str] = &[
        "p", "li", "ul", "ol", "dt", "dd", "dl", "pre", "tr", "td", "th", "table", "br", "h1",
        "h2", "h3", "div",
    ];
    let mut text = String::new();
    let mut tag = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let name: String = tag
                    .trim_start_matches('/')
                    .chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect();
                if BLOCKS.contains(&name.as_str()) {
                    text.push(' ');
                }
            }
            c if in_tag => tag.push(c),
            c => text.push(c),
        }
    }
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&#123;", "{")
        .replace("&#125;", "}")
        .replace("&amp;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Gives each `<h2>` without an id one made from its text, and a link to
/// itself, so every section can be linked to.
fn anchored(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find("<h2") {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let (Some(open_end), Some(close)) = (rest.find('>'), rest.find("</h2>")) else {
            break;
        };
        let attributes = &rest[3..open_end];
        let inner = &rest[open_end + 1..close];
        let id = match attributes
            .split("id=\"")
            .nth(1)
            .and_then(|tail| tail.split('"').next())
        {
            Some(id) => id.to_owned(),
            None => slug(&plain(inner)),
        };
        out.push_str(&format!(
            "<h2 id=\"{id}\">{inner} <a class=\"self\" href=\"#{id}\" aria-label=\"Link to this section\">#</a></h2>"
        ));
        rest = &rest[close + "</h2>".len()..];
    }
    out.push_str(rest);
    out
}

/// One entry per section of every page: its link, its title, the page's
/// title and its text.
fn sections(pages: &[(&str, String)]) -> Vec<[String; 4]> {
    let mut entries = Vec::new();
    for (file, html) in pages {
        let page_title = PAGES
            .iter()
            .find(|(name, _, _)| name == file)
            .map_or("", |(_, title, _)| title);
        let Some(main) = html
            .split("<main>")
            .nth(1)
            .and_then(|m| m.split("</main>").next())
        else {
            continue;
        };
        let mut parts = main.split("<h2 id=\"");
        if let Some(lead) = parts.next() {
            entries.push([
                (*file).to_owned(),
                page_title.to_owned(),
                page_title.to_owned(),
                plain(lead),
            ]);
        }
        for section in parts {
            let Some((id, body)) = section.split_once('"') else {
                continue;
            };
            let (heading, text) = body.split_once("</h2>").unwrap_or((body, ""));
            let heading = plain(heading.trim_start_matches('>'));
            entries.push([
                format!("{file}#{id}"),
                heading.trim_end_matches(" #").to_owned(),
                page_title.to_owned(),
                plain(text),
            ]);
        }
    }
    entries
}

/// The index of the search box: `sections` as JSON, then the script. A
/// JSON string escapes quotes, backslashes and control characters.
fn search_index(pages: &[(&str, String)]) -> String {
    let json = |text: &str| {
        let mut out = String::from("\"");
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '<' => out.push_str("\\u003c"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    };
    let entries: Vec<String> = sections(pages)
        .iter()
        .map(|[url, title, page, text]| {
            format!(
                "{{\"u\":{},\"t\":{},\"p\":{},\"x\":{}}}",
                json(url),
                json(title),
                json(page),
                json(text)
            )
        })
        .collect();
    format!("const INDEX = [\n{}\n];\n{SEARCH}", entries.join(",\n"))
}

/// The same sections as tab-separated lines (link, title, page, text) for
/// `hzksh docs TOPIC`. `plain` leaves no tab or newline in a field.
fn topic_index(pages: &[(&str, String)]) -> String {
    sections(pages)
        .iter()
        .map(|fields| fields.join("\t") + "\n")
        .collect()
}

fn write_site(out: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(out)?;
    std::fs::write(out.join("style.css"), STYLE)?;
    let pages = render();
    std::fs::write(out.join("search.js"), search_index(&pages))?;
    std::fs::write(out.join("index.tsv"), topic_index(&pages))?;
    std::fs::create_dir_all(out.join("shots"))?;
    for entry in std::fs::read_dir(SHOTS)?.flatten() {
        if entry.path().extension().is_some_and(|ext| ext == "svg") {
            std::fs::copy(entry.path(), out.join("shots").join(entry.file_name()))?;
        }
    }
    for (file, html) in pages {
        std::fs::write(out.join(file), html)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    // `demo <hzksh binary> <out.svg>`: the animated capture in the README.
    if let [_, demo, binary, out] = args.as_slice()
        && demo == "demo"
    {
        return match demo::run(Path::new(binary), Path::new(out)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("hzksh-docs: {error}");
                ExitCode::FAILURE
            }
        };
    }
    // `shots <hzksh binary> <dir>`: the pictures of the themes and designs
    // on the configuration page, kept in docs/shots.
    if let [_, shots, binary, out] = args.as_slice()
        && shots == "shots"
    {
        return match demo::shots(Path::new(binary), Path::new(out)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("hzksh-docs: {error}");
                ExitCode::FAILURE
            }
        };
    }
    // `man <out.1>`: the manual page shipped in the packages.
    if let [_, man, out] = args.as_slice()
        && man == "man"
    {
        let facts = facts();
        let page = man::page_with_guide(
            env!("CARGO_PKG_VERSION"),
            &plugin_summaries(&facts),
            &guide_for_man(&facts),
        );
        return match std::fs::write(out, page) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("hzksh-docs: {out}: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let Some(out) = args.get(1) else {
        eprintln!(
            "usage: hzksh-docs <out dir> | hzksh-docs man <out.1> | hzksh-docs demo <hzksh binary> <out.svg>\n       \
             hzksh-docs shots <hzksh binary> docs/shots"
        );
        return ExitCode::from(2);
    };
    match write_site(Path::new(&out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hzksh-docs: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_slot_is_filled() {
        for (file, html) in render() {
            assert!(!html.contains("{{"), "{file} has an unfilled slot");
            assert!(html.contains("</html>"), "{file}");
        }
    }

    /// A builtin or a `hzksh` subcommand added without docs fails here (and
    /// so in scripts/gate.sh). Plugins need no check: their table is made
    /// from the code. Neither do config keys: a key missing from the
    /// default config, which the configuration page shows, is unknown.
    #[test]
    fn everything_the_shell_offers_is_documented() {
        let reference = hzksh::builtins::help_entries();
        for (name, _, _) in reference {
            assert!(
                examples::EXAMPLES
                    .iter()
                    .any(|(builtin, _)| builtin == name),
                "builtin `{name}` has no example in crates/hzksh-docs/src/examples.rs"
            );
        }
        for (name, _) in examples::EXAMPLES {
            assert!(
                reference.iter().any(|(builtin, _, _)| builtin == name),
                "example for `{name}`, which is not a builtin"
            );
        }
        let documented: Vec<&str> = reference.iter().map(|(name, _, _)| *name).collect();
        for name in builtins() {
            assert!(
                documented.contains(&hzksh::builtins::help_name(&name)),
                "builtin `{name}` has no entry in help"
            );
        }
        let pages: String = PAGES.iter().map(|(_, _, body)| *body).collect();
        let readme = include_str!("../../../README.md");
        for (command, _) in hzksh::SUBCOMMANDS {
            let written = format!("hzksh {command}");
            assert!(
                pages.contains(&written) || readme.contains(&written),
                "`{written}` is in neither docs/pages/ nor README.md"
            );
        }
    }

    #[test]
    fn every_section_has_an_anchor_and_is_in_the_search() {
        assert_eq!(slug("The <hzksh> commands!"), "the-hzksh-commands");
        let html = anchored("<h2>Running commands</h2><p>x</p><h2 id=\"tips\">A tip</h2>");
        assert!(html.contains("<h2 id=\"running-commands\">Running commands <a class=\"self\" href=\"#running-commands\""));
        assert!(html.contains("<h2 id=\"tips\">A tip"));
        let pages = render();
        let ids: Vec<String> = pages
            .iter()
            .flat_map(|(file, html)| {
                html.split("<h2 id=\"")
                    .skip(1)
                    .filter_map(|tail| tail.split('"').next())
                    .map(|id| format!("{file}#{id}"))
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(
            unique.len(),
            ids.len(),
            "two sections share an id on one page"
        );
        let index = search_index(&pages);
        assert!(index.contains("\"u\":\"tools.html#serve\""));
        assert!(index.contains("\"t\":\"Sharing a folder on the network\""));
        assert!(!index.contains("</"), "tags left in the index");
        let topics = topic_index(&pages);
        assert!(topics.lines().all(|line| line.split('\t').count() == 4));
        assert!(topics.contains("tools.html#serve\tSharing a folder on the network\tTools\t"));
        assert_eq!(
            plain("<p><code>each</code>, <code>t</code></p><p>next</p>"),
            "each, t next"
        );
        for (file, html) in &pages {
            for link in html
                .split("href=\"")
                .skip(1)
                .filter_map(|tail| tail.split('"').next())
            {
                let Some((page, id)) = link.split_once('#') else {
                    continue;
                };
                let page = match page.is_empty() {
                    true => *file,
                    false => page,
                };
                if page.starts_with("http") || page.starts_with("api/") {
                    continue;
                }
                assert!(
                    ids.contains(&format!("{page}#{id}")) || id.is_empty() || {
                        let target = pages.iter().find(|(name, _)| *name == page);
                        target.is_some_and(|(_, html)| html.contains(&format!("id=\"{id}\"")))
                    },
                    "{file} links to {link}, which does not exist"
                );
            }
        }
    }

    /// A theme or design added without its picture fails here: run
    /// `cargo run -p hzksh-docs -- shots target/release/hzksh docs/shots`.
    #[test]
    fn every_theme_and_design_has_a_picture() {
        for (kind, names) in [("theme", theme_names()), ("design", design_names())] {
            for name in names {
                let file = Path::new(SHOTS).join(format!("{kind}-{name}.svg"));
                assert!(svg_size(&file).is_some(), "no picture {}", file.display());
            }
        }
        assert!(gallery("theme", &["nord".to_owned()]).contains("width=\""));
        assert!(gallery("theme", &["nope".to_owned()]).contains("hzksh-docs shots"));
    }

    #[test]
    fn the_reference_has_an_entry_per_builtin_and_keeps_braces() {
        let html = builtin_reference();
        assert!(html.contains("<dt id=\"read\">"));
        assert!(html.contains("<dt id=\"colon\">"));
        assert!(
            html.contains("&#123;&#123;name&#125;&#125;"),
            "the snip example"
        );
        assert!(builtin_links().contains("href=\"reference.html#cd\""));
    }

    #[test]
    fn plugins_are_described_from_the_code() {
        let facts = facts();
        let git = facts.iter().find(|p| p.name == "git").unwrap();
        assert!(git.aliases.iter().any(|a| a == "gst"));
        let sudo = facts.iter().find(|p| p.name == "sudo").unwrap();
        assert_eq!(sudo.keys, ["esc"]);
        let table = plugins_table(&facts);
        assert!(table.contains("<code>node</code>"));
        assert_eq!(escape("<a & b>"), "&lt;a &amp; b&gt;");
    }
}
