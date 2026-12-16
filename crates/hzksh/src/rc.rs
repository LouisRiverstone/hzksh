//! Startup files: `source`, `~/.hzkshrc`, and the first-run templates.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::ShellError;
use crate::config::DEFAULT_CONFIG;
use crate::exec::redirect::{StdIo, Streams};
use crate::exec::run_program;
use crate::parse::lexer::PARSE_INCOMPLETE;
use crate::parse::parse;
use crate::shell::{Flow, Shell};

pub const RC_LINE_FAILED: &str = "RC_LINE_FAILED";
pub const SOURCE_NOT_FOUND: &str = "SOURCE_NOT_FOUND";
pub const DEFAULT_RC: &str = include_str!("../assets/hzkshrc.default");

/// Runs a script's text. Commands spanning lines (open quotes, trailing
/// `|`, blocks) are collected first. A broken command is reported with its
/// line number and the rest still runs, as in zsh.
pub fn run_script(shell: &mut Shell, name: &str, text: &str) -> i32 {
    let mut pending = String::new();
    let mut start_line = 1;
    for (index, line) in text.lines().enumerate() {
        if pending.is_empty() {
            start_line = index + 1;
        }
        pending.push_str(line);
        pending.push('\n');
        let aliases = &shell.aliases;
        let parsed = parse(&pending, &|n: &str| aliases.get(n).cloned());
        let program = match parsed {
            Ok(program) => program,
            Err(error) if error.code == PARSE_INCOMPLETE => continue,
            Err(error) => {
                eprintln!("hzksh: {name}:{start_line}: {}", error.message);
                shell.last_status = 1;
                pending.clear();
                continue;
            }
        };
        pending.clear();
        run_program(shell, &program, &Streams::inherit());
        if shell.exit_requested.is_some() || crate::exec::jobs::interrupted() {
            return shell.last_status;
        }
        // `return` at the top of a sourced file leaves the file.
        if let Some(Flow::Return(status)) = shell.flow {
            shell.flow = None;
            shell.last_status = status;
            return status;
        }
    }
    if !pending.is_empty() {
        eprintln!("hzksh: {name}:{start_line}: unexpected end of file");
        shell.last_status = 1;
    }
    shell.last_status
}

/// Runs a file in the current shell.
pub fn source_file(shell: &mut Shell, path: &Path) -> Result<i32, ShellError> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        ShellError::new(SOURCE_NOT_FOUND, format!("{}: {error}", path.display()))
    })?;
    Ok(run_script(shell, &path.display().to_string(), &text))
}

/// `source file` / `. file`
pub fn source(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let Some(file) = args.get(1) else {
        return Err(ShellError::new(
            "BUILTIN_USAGE",
            "source: filename required",
        ));
    };
    let path = shell.cwd.join(file);
    source_file(shell, &path)
}

/// Lines of a `.zshrc` worth carrying over: top-level `export` and `alias`
/// lines that do not depend on oh-my-zsh or powerlevel10k.
pub fn import_zshrc(text: &str) -> Vec<&str> {
    const ZSH_ONLY: [&str; 5] = ["ZSH", "ZSH_THEME", "POWERLEVEL", "p10k", "oh-my-zsh"];
    text.lines()
        .filter(|line| line.starts_with("export ") || line.starts_with("alias "))
        .filter(|line| !ZSH_ONLY.iter().any(|word| line.contains(word)))
        .collect()
}

fn write_new(path: &Path, text: &str) -> Result<bool, ShellError> {
    if path.exists() {
        return Ok(false);
    }
    let failed = |error: std::io::Error| {
        ShellError::new("RC_CREATE_FAILED", format!("{}: {error}", path.display()))
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    let mut file = std::fs::File::create_new(path).map_err(failed)?;
    file.write_all(text.as_bytes()).map_err(failed)?;
    Ok(true)
}

/// On first run, creates `~/.hzkshrc` (with the exports and aliases of
/// `~/.zshrc`) and the config file. Returns the paths it created.
pub fn create_user_files(home: &Path, config_file: &Path) -> Result<Vec<PathBuf>, ShellError> {
    let mut created = Vec::new();
    let rc = home.join(".hzkshrc");
    let zshrc = std::fs::read_to_string(home.join(".zshrc")).unwrap_or_default();
    let imported = import_zshrc(&zshrc);
    let mut text = DEFAULT_RC.to_owned();
    if !imported.is_empty() {
        text.push_str("\n# Imported from ~/.zshrc\n");
        for line in imported {
            text.push_str(line);
            text.push('\n');
        }
    }
    if write_new(&rc, &text)? {
        created.push(rc);
    }
    if write_new(config_file, DEFAULT_CONFIG)? {
        created.push(config_file.to_owned());
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Vars;

    #[test]
    fn imports_only_portable_zshrc_lines() {
        let zshrc = "export ZSH=\"$HOME/.oh-my-zsh\"\nZSH_THEME=x\nexport PATH=\"$HOME/bin:$PATH\"\n  export INDENTED=1\nalias ll='ls -l'\nsource $ZSH/oh-my-zsh.sh\n";
        assert_eq!(
            import_zshrc(zshrc),
            ["export PATH=\"$HOME/bin:$PATH\"", "alias ll='ls -l'"]
        );
    }

    #[test]
    fn scripts_continue_after_errors_and_join_lines() {
        let mut shell = Shell::new(Vars::default(), std::env::temp_dir());
        crate::builtins::install(&mut shell);
        let script = "A=1\nB=$(echo \\\n two)\necho ) oops\nalias x='echo hi'\nC='multi\nline'\n";
        run_script(&mut shell, "test", script);
        assert_eq!(shell.vars.get("A"), Some("1"));
        assert_eq!(shell.vars.get("B"), Some("two"));
        assert_eq!(shell.vars.get("C"), Some("multi\nline"));
        assert_eq!(shell.aliases.get("x").map(String::as_str), Some("echo hi"));
    }

    #[test]
    fn exit_stops_the_script() {
        let mut shell = Shell::new(Vars::default(), std::env::temp_dir());
        crate::builtins::install(&mut shell);
        run_script(&mut shell, "test", "A=1\nexit 3\nA=2\n");
        assert_eq!(shell.vars.get("A"), Some("1"));
        assert_eq!(shell.exit_requested, Some(3));
    }

    #[test]
    fn first_run_creates_files_once() {
        let home = std::env::temp_dir().join(format!("hzksh-rc-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".zshrc"), "export FOO=bar\n").unwrap();
        let config = home.join(".config/hzksh/config.toml");

        let created = create_user_files(&home, &config).unwrap();
        assert_eq!(created.len(), 2);
        let rc = std::fs::read_to_string(home.join(".hzkshrc")).unwrap();
        assert!(rc.ends_with("export FOO=bar\n"));
        assert!(create_user_files(&home, &config).unwrap().is_empty());

        std::fs::remove_dir_all(home).unwrap();
    }
}
