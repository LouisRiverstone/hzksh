//! `hzksh.1`, the manual page: the options and commands of `hzksh --help`,
//! every builtin with its usage, the files hzksh reads and the plugins.

/// `text` safe in a man page line: backslashes and leading dots or quotes
/// would be read as requests.
fn escape(text: &str) -> String {
    let text = text.replace('\\', "\\e").replace('-', "\\-");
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

/// The whole page, in man(7) format.
pub fn page(version: &str, plugins: &[(String, String)]) -> String {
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
The full documentation is in the README of https://github.com/LouisRiverstone/hzksh\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_has_every_part() {
        let plugins = vec![("git".to_owned(), "git aliases".to_owned())];
        let page = page("1.2.3", &plugins);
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
    fn requests_in_text_are_escaped() {
        assert_eq!(escape(".hidden"), "\\&.hidden");
        assert_eq!(escape("a\\b-c"), "a\\eb\\-c");
    }
}
