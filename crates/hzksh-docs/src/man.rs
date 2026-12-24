//! `hzksh.1`, the manual page: the options and commands of `hzksh --help`,
//! every builtin with its usage, the files hzksh reads, the plugins and the
//! pages of the user guide, converted from their HTML.

/// `text` safe in a man page line: backslashes and leading dots or quotes
/// would be read as requests.
fn escape(text: &str) -> String {
    let text = inline(text);
    match text.starts_with(['.', '\'']) {
        true => format!("\\&{text}"),
        false => text,
    }
}

/// `(usage, description)` of each line under `section:` in the help text.
fn help_section(help: &str, section: &str) -> Vec<(String, String)> {
    let header = format!("{section}:");
    help.lines()
        .skip_while(|line| *line != header)
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .map(|line| {
            let text = line.trim_start();
            match text.split_once("  ") {
                Some((usage, description)) => (usage.to_owned(), description.trim().to_owned()),
                None => (text.to_owned(), String::new()),
            }
        })
        .collect()
}

fn items(out: &mut String, entries: &[(String, String)]) {
    for (usage, description) in entries {
        out.push_str(&format!(
            ".TP\n.B {}\n{}\n",
            escape(usage),
            escape(description)
        ));
    }
}

/// Text inside a line: backslashes and hyphens escaped, a no-break space
/// as `\~`, and every other character past ASCII as `\[uXXXX]`, which groff
/// draws in any locale.
fn inline(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\e"),
            '-' => out.push_str("\\-"),
            '\u{a0}' => out.push_str("\\~"),
            c if c.is_ascii() => out.push(c),
            c => out.push_str(&format!("\\[u{:04X}]", c as u32)),
        }
    }
    out
}

/// A line of output: one starting with `.` or `'` would be a request.
fn line(text: &str) -> String {
    match text.starts_with(['.', '\'']) {
        true => format!("\\&{text}"),
        false => text.to_owned(),
    }
}

fn decode(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", "\u{a0}")
        .replace("&#123;", "{")
        .replace("&#125;", "}")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

#[derive(PartialEq)]
enum Block {
    None,
    Paragraph,
    Item,
    Row,
    Heading,
}

/// One page of the guide as man(7): `<h2>` is a subsection, `<p>` a
/// paragraph, `<li>` a bullet, a table row a tagged paragraph (the first
/// cell is the tag), `<pre>` kept as written. `<code>` and `<kbd>` are
/// bold, `<var>` italic; other tags only leave their text.
pub fn guide_page(title: &str, html: &str) -> String {
    let mut out = format!(".SH {}\n", inline(&title.to_uppercase()));
    let mut text = String::new();
    let mut block = Block::None;
    let mut in_pre = false;
    let mut skip = false;
    let mut cells = 0;
    let flush = |out: &mut String, text: &mut String, block: &Block| {
        let body = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let body = body.replace(" \u{1}", "\u{1}").replace("\u{1} ", "\u{1}");
        text.clear();
        if body.is_empty() {
            return;
        }
        match block {
            Block::Heading => out.push_str(&format!(".SS {body}\n")),
            Block::Item => out.push_str(&format!(".IP \\(bu 2\n{}\n", line(&body))),
            Block::Row => {
                let (tag, rest) = body.split_once('\u{1}').unwrap_or((&body, ""));
                out.push_str(&format!(".TP\n{}\n{}\n", line(tag), line(rest)));
            }
            Block::Paragraph | Block::None => out.push_str(&format!(".PP\n{}\n", line(&body))),
        }
    };
    let mut rest = html;
    while !rest.is_empty() {
        let Some(start) = rest.find('<') else {
            if !skip {
                text.push_str(&inline(&decode(rest)));
            }
            break;
        };
        let chunk = decode(&rest[..start]);
        if !skip {
            text.push_str(&inline(&chunk));
        }
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + end];
        rest = &rest[start + end + 1..];
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        match (name.as_str(), closing) {
            ("h1", false) => skip = true,
            ("h1", true) => skip = false,
            ("h2", false) => {
                flush(&mut out, &mut text, &block);
                block = Block::Heading;
            }
            ("p" | "li" | "tr" | "h2" | "ul" | "ol" | "table", true) => {
                flush(&mut out, &mut text, &block);
                block = Block::None;
            }
            ("p", false) => {
                flush(&mut out, &mut text, &block);
                block = Block::Paragraph;
            }
            ("li", false) => {
                flush(&mut out, &mut text, &block);
                block = Block::Item;
            }
            ("tr", false) => {
                flush(&mut out, &mut text, &block);
                block = Block::Row;
                cells = 0;
            }
            ("td" | "th", false) => {
                if cells > 0 {
                    text.push('\u{1}');
                }
                cells += 1;
            }
            ("pre", false) => {
                flush(&mut out, &mut text, &block);
                in_pre = true;
                let close = rest.find("</pre>").unwrap_or(rest.len());
                let raw = &rest[..close];
                let mut plain = String::new();
                let mut in_tag = false;
                for c in raw.chars() {
                    match c {
                        '<' => in_tag = true,
                        '>' => in_tag = false,
                        c if !in_tag => plain.push(c),
                        _ => {}
                    }
                }
                out.push_str(".PP\n.nf\n");
                for code in decode(&plain).trim_matches('\n').lines() {
                    out.push_str(&line(&inline(code)));
                    out.push('\n');
                }
                out.push_str(".fi\n");
                rest = &rest[close..];
            }
            ("pre", true) => in_pre = false,
            ("code" | "kbd" | "strong" | "b", false) if !in_pre => text.push_str("\\fB"),
            ("var" | "em" | "i", false) if !in_pre => text.push_str("\\fI"),
            ("code" | "kbd" | "strong" | "b" | "var" | "em" | "i", true) if !in_pre => {
                text.push_str("\\fR")
            }
            _ => {}
        }
    }
    flush(&mut out, &mut text, &block);
    out
}

/// The whole page, in man(7) format, with the guide's pages after the
/// plugins: `(title, html)`.
pub fn page_with_guide(
    version: &str,
    plugins: &[(String, String)],
    guide: &[(String, String)],
) -> String {
    let help = hzksh::USAGE;
    let mut out = String::new();
    out.push_str(&format!(
        ".TH HZKSH 1 \"\" \"hzksh {}\" \"User Commands\"\n",
        escape(version)
    ));
    out.push_str(".SH NAME\nhzksh \\- a fast interactive shell with a two\\-line prompt and native plugins\n");
    out.push_str(".SH SYNOPSIS\n.B hzksh\n[\\fIoptions\\fR] [\\fIscript\\fR [\\fIargs\\fR...]]\n.br\n.B hzksh\n\\fIcommand\\fR [\\fIargs\\fR...]\n");
    out.push_str(
        ".SH DESCRIPTION\nhzksh runs POSIX shell scripts and adds an interactive editor with \
syntax highlighting, autosuggestions from history and completions, a prompt with git, \
language and cloud segments, and plugins written in Rust and compiled into the binary.\n",
    );
    out.push_str(".SH OPTIONS\n");
    items(&mut out, &help_section(help, "options"));
    out.push_str(".SH COMMANDS\n");
    items(&mut out, &help_section(help, "commands"));
    out.push_str(".SH BUILTINS\n");
    let builtins: Vec<(String, String)> = hzksh::builtins::help_entries()
        .iter()
        .map(|(_, usage, description)| ((*usage).to_owned(), (*description).to_owned()))
        .collect();
    items(&mut out, &builtins);
    out.push_str(
        ".SH PLUGINS\nEvery plugin is on by default; turn one off with \
\\fIname\\fR = false under [plugins] in config.toml.\n",
    );
    items(&mut out, plugins);
    for (title, html) in guide {
        out.push_str(&guide_page(title, html));
    }
    out.push_str(
        ".SH FILES\n\
.TP\n.I ~/.hzkshrc\nRead by every interactive shell: environment, PATH, aliases, functions, key bindings.\n\
.TP\n.I ~/.config/hzksh/config.toml\nPrompt, colors, icons, terminal and plugins. Saved changes apply at the next prompt.\n\
.TP\n.I /etc/hzkshrc\nRead before ~/.hzkshrc.\n\
.TP\n.IR /etc/profile \", \" ~/.profile\nRead first by a login shell.\n\
.TP\n.I ~/.local/share/hzksh/history.db\nThe history, readable by you alone.\n",
    );
    out.push_str(
        ".SH ENVIRONMENT\n\
.TP\n.B XDG_CONFIG_HOME\nWhere the hzksh directory with config.toml is (default ~/.config).\n\
.TP\n.B XDG_DATA_HOME\nWhere the history is kept (default ~/.local/share).\n\
.TP\n.B NO_COLOR\nWhen set, nothing is colored and nothing moves.\n\
.TP\n.B SHLVL\nHow many shells deep this one is.\n",
    );
    out.push_str(
        ".SH SEE ALSO\n\
\\fBhzksh doctor\\fR checks the setup; \\fBhzksh configure\\fR picks the prompt's look.\n\
\\fBhzksh docs\\fR opens the documentation installed with hzksh, which also covers the \
configuration and writing plugins.\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_has_every_part() {
        let plugins = vec![("git".to_owned(), "git aliases".to_owned())];
        let page = page_with_guide("1.2.3", &plugins, &[]);
        assert!(page.starts_with(".TH HZKSH 1"));
        for part in [
            ".SH OPTIONS",
            ".SH COMMANDS",
            ".SH BUILTINS",
            ".SH PLUGINS",
            ".SH FILES",
        ] {
            assert!(page.contains(part), "{part}");
        }
        assert!(page.contains(".B \\-\\-login") || page.contains("\\-l, \\-\\-login"));
        assert!(page.contains("compgen"));
        assert!(page.contains("history import"));
        assert!(
            !page
                .lines()
                .any(|line| line.starts_with('.') && line.starts_with(".."))
        );
    }

    #[test]
    fn guide_pages_become_sections() {
        let html = "<h1>Tools</h1>\n<p>Runs <code>serve</code> on a <var>port</var>.</p>\n\
<h2 id=\"x\">Lists</h2>\n<ul>\n  <li>one -a</li>\n  <li>.dot first</li>\n</ul>\n\
<pre><code>each -j4 'x {}' *.png\n.hidden</code></pre>\n\
<table><tr><td><code>0</code></td><td>Success.</td></tr></table>";
        let page = guide_page("Tools", html);
        assert_eq!(
            page,
            ".SH TOOLS\n.PP\nRuns \\fBserve\\fR on a \\fIport\\fR.\n.SS Lists\n\
.IP \\(bu 2\none \\-a\n.IP \\(bu 2\n\\&.dot first\n\
.PP\n.nf\neach \\-j4 'x {}' *.png\n\\&.hidden\n.fi\n\
.TP\n\\fB0\\fR\nSuccess.\n"
        );
    }

    #[test]
    fn requests_in_text_are_escaped() {
        assert_eq!(escape(".hidden"), "\\&.hidden");
        assert_eq!(escape("a\\b-c"), "a\\eb\\-c");
        assert_eq!(inline("ok ✓ — 1\u{a0}ms"), "ok \\[u2713] \\[u2014] 1\\~ms");
    }
}
