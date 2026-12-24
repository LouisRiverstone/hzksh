//! Builds the documentation site: `cargo run -p hzksh-docs -- <out dir>`.
//!
//! The pages are the HTML in `docs/pages/`. The parts that would go stale if
//! written by hand come from the code: the default config and rc files, the
//! builtins, every bundled plugin with what it registers, the key bindings
//! and the plugin template. The API reference is `cargo doc -p hzksh-api`,
//! copied to `<out dir>/api` by the workflow.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod demo;
mod examples;
mod man;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use hzksh_api::{PluginConfig, Registry};

const LAYOUT: &str = include_str!("../../../docs/layout.html");
const STYLE: &str = include_str!("../../../docs/style.css");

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
    let documented: Vec<&str> = hzksh::builtins::reference()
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
    for (name, usage, description) in hzksh::builtins::reference() {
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

/// Fills the `{{name}}` slots of a page.
fn fill(page: &str, facts: &[PluginFacts]) -> String {
    let segments: Vec<String> = facts.iter().flat_map(|p| p.segments.clone()).collect();
    let template = hzksh::PLUGIN_TEMPLATE
        .replace("{name}", "hello")
        .replace("{command}", "hello");
    page.replace("{{version}}", env!("CARGO_PKG_VERSION"))
        .replace("{{builtins}}", &builtin_links())
        .replace("{{builtin_reference}}", &builtin_reference())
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
                .replace("{{content}}", &fill(body, &facts))
                .replace("{{version}}", env!("CARGO_PKG_VERSION"));
            (*file, html)
        })
        .collect()
}

fn write_site(out: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(out)?;
    std::fs::write(out.join("style.css"), STYLE)?;
    for (file, html) in render() {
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
    // `man <out.1>`: the manual page shipped in the packages.
    if let [_, man, out] = args.as_slice()
        && man == "man"
    {
        let page = man::page(env!("CARGO_PKG_VERSION"), &plugin_summaries(&facts()));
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
            "usage: hzksh-docs <out dir> | hzksh-docs man <out.1> | hzksh-docs demo <hzksh binary> <out.svg>"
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
        let reference = hzksh::builtins::reference();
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
        let guide = include_str!("../../../docs/pages/guide.html");
        let readme = include_str!("../../../README.md");
        for (command, _) in hzksh::SUBCOMMANDS {
            let written = format!("hzksh {command}");
            assert!(
                guide.contains(&written) || readme.contains(&written),
                "`{written}` is in neither docs/pages/guide.html nor README.md"
            );
        }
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
