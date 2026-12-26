//! `envs [QUERY]`: the exported variables in a picker, each value beside
//! its name; values that look like secrets (by the patterns that keep them
//! out of the history) are masked. Enter edits one with `vared`, Alt+C
//! copies its value and Del unsets it.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;
use hzksh_api::{PickAction, PickActionKey};

const USAGE: &str = "usage: envs [QUERY]";
pub(crate) const MASK: &str = "••••••";
/// Variables whose value is a list of folders, shown one a line.
const LISTS: [&str; 6] = [
    "PATH",
    "MANPATH",
    "LD_LIBRARY_PATH",
    "PYTHONPATH",
    "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
];

/// Whether the value of `name` should not be shown: the same test the
/// history uses on `NAME=value`.
pub fn secret(secrets: &crate::secrets::Secrets, name: &str, value: &str) -> bool {
    secrets.found_in(&format!("{name}={value}"))
}

/// What shows for a value in the list: one line, masked when secret.
pub fn shown(secrets: &crate::secrets::Secrets, name: &str, value: &str) -> String {
    match secret(secrets, name, value) {
        true => MASK.to_owned(),
        false => value.replace(['\n', '\r', '\t'], " "),
    }
}

/// What shows beside the list: the whole value, a folder a line for the
/// path lists.
pub fn preview(secrets: &crate::secrets::Secrets, name: &str, value: &str) -> Vec<String> {
    if secret(secrets, name, value) {
        return vec![
            MASK.to_owned(),
            String::new(),
            crate::i18n::tr(&format!(
                "masked: it looks like a secret ({count} characters)",
                count = value.chars().count()
            ))
            .into_owned(),
        ];
    }
    match LISTS.contains(&name) {
        true => value.split(':').map(str::to_owned).collect(),
        false => value.lines().map(str::to_owned).collect(),
    }
}

fn exported(shell: &Shell) -> Vec<(String, String)> {
    let mut vars: Vec<(String, String)> = shell
        .vars
        .exported()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    vars.sort();
    vars
}

pub fn envs(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args
        .get(1)
        .is_some_and(|arg| arg.starts_with('-') && arg != "--")
    {
        return Err(ShellError::new("BUILTIN_USAGE", USAGE));
    }
    let query = args[1..]
        .iter()
        .filter(|arg| *arg != "--")
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    if !crate::picker::at_terminal(io) {
        for (name, value) in exported(shell) {
            writeln!(io.stdout, "{name}={}", shown(&shell.secrets, &name, &value))
                .map_err(io_error)?;
        }
        return Ok(0);
    }
    let actions = [
        PickAction::new(
            PickActionKey::Alt('c'),
            crate::i18n::tr("copy the value").into_owned(),
        ),
        PickAction::new(PickActionKey::Delete, "unset"),
    ];
    let mut query = query;
    loop {
        let vars = exported(shell);
        let items = vars
            .iter()
            .map(|(name, value)| hzksh_api::PickItem {
                value: name.clone(),
                detail: shown(&shell.secrets, name, value),
                tags: 0,
            })
            .collect();
        let pick = hzksh_api::Pick {
            title: "envs".to_owned(),
            query: query.clone(),
            items,
            ..hzksh_api::Pick::default()
        };
        let secrets = shell.secrets.clone();
        let beside = |name: &str| -> Vec<String> {
            vars.iter()
                .find(|(own, _)| own == name)
                .map(|(_, value)| preview(&secrets, name, value))
                .unwrap_or_default()
        };
        let cwd = shell.cwd.clone();
        let Some(chosen) = crate::picker::run_with_actions(pick, &cwd, Some(&beside), &actions)
        else {
            return Ok(1);
        };
        let Some(name) = chosen.values.into_iter().next() else {
            return Ok(1);
        };
        match chosen.action {
            None => {
                let args = ["vared".to_owned(), name];
                return super::vars::vared(shell, &args, io);
            }
            Some(0) => {
                let value = shell.vars.get(&name).unwrap_or_default().to_owned();
                if !crate::calc::copy(shell, &value) {
                    writeln!(
                        io.stderr,
                        "{}",
                        crate::i18n::tr("envs: could not copy: the clipboard plugin is off")
                    )
                    .map_err(io_error)?;
                    return Ok(1);
                }
                writeln!(
                    io.stderr,
                    "{}",
                    crate::i18n::tr(&format!("copied the value of {name}"))
                )
                .map_err(io_error)?;
                return Ok(0);
            }
            Some(_) => {
                let status =
                    crate::exec::run_line(shell, &format!("unset -v -- {}", super::quote(&name)));
                if status != 0 {
                    return Ok(status);
                }
                // Back to the whole list, without the one just unset.
                query = String::new();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked_by_name_or_by_value_and_the_rest_shown() {
        let secrets = crate::secrets::Secrets::default();
        assert_eq!(shown(&secrets, "GITHUB_TOKEN", "abc"), MASK);
        assert_eq!(shown(&secrets, "DB_PASSWORD", "hunter2"), MASK);
        assert_eq!(
            shown(
                &secrets,
                "SOME_ID",
                "ghp_0123456789abcdefghijklmnopqrstuvwxyz"
            ),
            MASK
        );
        assert_eq!(shown(&secrets, "EDITOR", "nvim"), "nvim");
        assert_eq!(shown(&secrets, "MULTI", "a\nb"), "a b");
        let hidden = preview(&secrets, "API_KEY", "12345");
        assert_eq!(hidden[0], MASK);
        assert!(!hidden.concat().contains("12345"));
    }

    #[test]
    fn path_lists_show_a_folder_a_line() {
        let secrets = crate::secrets::Secrets::default();
        assert_eq!(
            preview(&secrets, "PATH", "/usr/bin:/bin"),
            ["/usr/bin", "/bin"]
        );
        assert_eq!(preview(&secrets, "LANG", "C.UTF-8"), ["C.UTF-8"]);
    }

    #[test]
    fn without_a_terminal_the_list_is_printed_masked() {
        let mut shell = Shell::new(crate::shell::Vars::default(), std::env::temp_dir());
        super::super::install(&mut shell);
        crate::exec::run_line(&mut shell, "export HZ_PLAIN=1 HZ_TOKEN=s3cr3t");
        let out = crate::exec::capture(&mut shell, "envs < /dev/null").unwrap();
        assert!(out.contains("HZ_PLAIN=1\n"), "{out}");
        assert!(out.contains(&format!("HZ_TOKEN={MASK}\n")), "{out}");
        assert!(!out.contains("s3cr3t"));
    }
}
