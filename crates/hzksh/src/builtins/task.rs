//! `t [NAME [ARGS...]]`: the project's tasks (see `crate::tasks`). Without
//! a name, a list to pick from at the terminal; `t -l` prints them.

use std::io::{IsTerminal, Write};

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::editor::highlight::paint_code;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;
use crate::tasks::{self, Task};

const USAGE: &str = "usage: t [NAME [ARGS...]] | t -l";

pub fn t(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let found = tasks::all(&shell.cwd);
    match args.get(1).map(String::as_str) {
        Some("-l" | "--list") => list(&found, &colors(shell, io), io),
        Some("-h" | "--help") => Err(ShellError::new("T_USAGE", USAGE)),
        Some(flag) if flag.starts_with('-') => Err(ShellError::new("T_USAGE", USAGE)),
        Some(name) => {
            let Some(task) = found.iter().find(|task| task.name == name) else {
                return Err(ShellError::new(
                    "T_UNKNOWN",
                    crate::i18n::tr(&format!("t: no task called {name} here; `t -l` lists them"))
                        .into_owned(),
                ));
            };
            run(shell, task, &args[2..], io)
        }
        None if found.is_empty() => Err(ShellError::new(
            "T_NONE",
            crate::i18n::tr(
                "t: no tasks here: add [tasks] to .hzksh.toml, or use a package.json, Makefile, justfile, Taskfile or cargo aliases",
            )
            .into_owned(),
        )),
        None if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) => {
            list(&found, &colors(shell, io), io)
        }
        None => match pick(shell, &found) {
            Some(task) => run(shell, &task, &[], io),
            None => Ok(1),
        },
    }
}

fn colors(shell: &Shell, io: &StdIo) -> Colors {
    Colors::new(shell, io.tty() && crate::error::no_color_unset())
}

/// A line of `t -l`: the name in a column `width` wide, the command like a
/// command line and the file it comes from. The padding stays outside the
/// escapes.
fn row(task: &Task, width: usize, colors: &Colors) -> String {
    let pad = width.saturating_sub(task.name.chars().count());
    let name = colors.strong(None, &task.name);
    let command = match colors.enabled() {
        true => paint_code(&task.command, &crate::theme::current_theme()),
        false => task.command.clone(),
    };
    let from = colors.paint(Role::Muted, &format!("({})", task.source));
    format!("{name}{:pad$}  {command}  {from}", "")
}

fn list(found: &[Task], colors: &Colors, io: &mut StdIo) -> Result<i32, ShellError> {
    let width = found
        .iter()
        .map(|task| task.name.chars().count())
        .max()
        .unwrap_or(0);
    for task in found {
        writeln!(io.stdout, "{}", row(task, width, colors)).map_err(io_error)?;
    }
    Ok(0)
}

/// The list: each task with its command, and how its last run went.
fn pick(shell: &Shell, found: &[Task]) -> Option<Task> {
    let history = shell
        .history
        .as_ref()
        .map(|history| history.detailed(5000))
        .unwrap_or_default();
    let items = found
        .iter()
        .map(|task| {
            let last = tasks::last_run(&history, &task.name, &task.dir).map(tasks::last_run_text);
            let detail = [Some(task.command.clone()), task.description.clone(), last]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("  ");
            hzksh_api::PickItem {
                value: task.name.clone(),
                detail,
                tags: 0,
            }
        })
        .collect();
    let pick = hzksh_api::Pick {
        title: crate::i18n::tr("task").into_owned(),
        items,
        ..hzksh_api::Pick::default()
    };
    let name = crate::picker::run(pick, &shell.cwd)?.into_iter().next()?;
    found.iter().find(|task| task.name == name).cloned()
}

/// Runs `task` with `extra` arguments from its folder, then comes back.
/// The folder changes without the hooks of `cd`: the task did not move
/// the user anywhere.
fn run(
    shell: &mut Shell,
    task: &Task,
    extra: &[String],
    io: &mut StdIo,
) -> Result<i32, ShellError> {
    let mut line = task.command.clone();
    for arg in extra {
        line.push(' ');
        line.push_str(&super::core::quote(arg));
    }
    let aliases = &shell.aliases;
    let program = crate::parse::parse(&line, &|name: &str| aliases.get(name).cloned())?;
    io.stdout.flush().map_err(io_error)?;
    let back = shell.cwd.clone();
    let moved = task.dir != back;
    if moved {
        std::env::set_current_dir(&task.dir).map_err(io_error)?;
        shell.cwd = task.dir.clone();
        shell.vars.export("PWD", Some(&task.dir.to_string_lossy()));
    }
    let status = crate::error::from_here(|| {
        crate::exec::nested(shell, "t", |shell| {
            Ok(crate::exec::run_program(shell, &program, &io.streams))
        })
    });
    if moved && shell.cwd == task.dir {
        let _ = std::env::set_current_dir(&back);
        shell.cwd = back;
        shell.vars.export("PWD", Some(&shell.cwd.to_string_lossy()));
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(name: &str, command: &str) -> Task {
        Task {
            name: name.into(),
            command: command.into(),
            dir: std::path::PathBuf::new(),
            source: "Makefile",
            description: None,
        }
    }

    #[test]
    fn task_list_rows_keep_their_columns_with_color() {
        let (dev, build) = (task("dev", "npm run dev"), task("build", "make build"));
        let plain = Colors::default();
        assert_eq!(row(&dev, 5, &plain), "dev    npm run dev  (Makefile)");
        assert_eq!(row(&build, 5, &plain), "build  make build  (Makefile)");
        let colors = Colors::fallback();
        let line = row(&dev, 5, &colors);
        assert!(line.starts_with(&colors.strong(None, "dev")), "{line:?}");
        assert!(line.ends_with(&colors.paint(Role::Muted, "(Makefile)")));
        assert_eq!(crate::prompt::strip_sgr(&line), row(&dev, 5, &plain));
    }
}
