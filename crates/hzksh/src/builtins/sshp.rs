//! `sshp [QUERY]`: the ssh hosts in a picker, the ones connected to most
//! (by the history) first. They are the hosts Tab offers after `ssh`,
//! `scp` and `rsync`: `~/.ssh/config` with its `Include` files, the
//! unhashed names of `~/.ssh/known_hosts`, and the hosts the history
//! connected to. Enter runs `ssh HOST`, Alt+S `hzksh ssh HOST`.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use hzksh_plugin_completions::ssh::{self, Host};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;
use hzksh_api::{PickAction, PickActionKey};

const USAGE: &str = "usage: sshp [QUERY]";
/// History lines looked at for how often each host was used.
const HISTORY: usize = 5000;

/// The hosts, most used first; then in the order ssh's files give them.
/// Hosts only the history knows (known_hosts hashed) come after the
/// files' ones of the same count.
pub fn ranked(mut hosts: Vec<Host>, commands: &[String]) -> Vec<(Host, usize)> {
    let mut uses: HashMap<String, usize> = HashMap::new();
    for line in commands {
        if let Some(host) = ssh::host_in(line) {
            *uses.entry(host).or_default() += 1;
        }
    }
    let mut seen: Vec<&String> = uses.keys().collect();
    seen.sort();
    for name in seen {
        if !hosts.iter().any(|host| &host.name == name) {
            hosts.push(Host {
                name: name.clone(),
                ..Host::default()
            });
        }
    }
    let mut ranked: Vec<(usize, Host)> = hosts
        .into_iter()
        .map(|host| (uses.get(&host.name).copied().unwrap_or(0), host))
        .collect();
    // Stable: equal counts keep the files' order.
    ranked.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
    ranked
        .into_iter()
        .map(|(count, host)| (host, count))
        .collect()
}

fn detail(host: &Host, count: usize) -> String {
    let target = host.target();
    let used = match count {
        0 => String::new(),
        1 => crate::i18n::tr("used once").into_owned(),
        n => crate::i18n::tr(&format!("used {n} times")).into_owned(),
    };
    [target, used]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("  ")
}

/// The hosts `sshp` offers, most used first.
pub(super) fn known_hosts(shell: &Shell) -> Vec<(Host, usize)> {
    let home = hzksh_api::Shell::var(shell, "HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let commands: Vec<String> = shell
        .history
        .as_ref()
        .map(|history| history.detailed(HISTORY))
        .unwrap_or_default()
        .into_iter()
        .map(|entry| entry.command)
        .collect();
    ranked(ssh::host_list(&home), &commands)
}

pub(super) fn no_host() -> ShellError {
    ShellError::new(
        "SSHP_NONE",
        crate::i18n::tr(
            "sshp: no host known: add Host lines to ~/.ssh/config, or connect once with ssh",
        )
        .into_owned(),
    )
}

/// A picker of `hosts` titled `title`.
pub(super) fn host_pick(title: &str, query: String, hosts: &[(Host, usize)]) -> hzksh_api::Pick {
    let items = hosts
        .iter()
        .map(|(host, count)| hzksh_api::PickItem {
            value: host.name.clone(),
            detail: detail(host, *count),
            tags: 0,
        })
        .collect();
    hzksh_api::Pick {
        title: title.to_owned(),
        query,
        items,
        ..hzksh_api::Pick::default()
    }
}

pub fn sshp(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.get(1).is_some_and(|arg| arg.starts_with('-')) {
        return Err(ShellError::new("BUILTIN_USAGE", USAGE));
    }
    let query = args[1..].join(" ");
    let hosts = known_hosts(shell);
    if !crate::picker::at_terminal(io) {
        for (host, count) in &hosts {
            writeln!(io.stdout, "{}\t{}", host.name, detail(host, *count)).map_err(io_error)?;
        }
        return Ok(0);
    }
    if hosts.is_empty() {
        return Err(no_host());
    }
    let pick = host_pick("ssh", query, &hosts);
    let actions = [PickAction::new(PickActionKey::Alt('s'), "hzksh ssh")];
    let cwd = shell.cwd.clone();
    let Some(chosen) = crate::picker::run_with_actions(pick, &cwd, None, &actions) else {
        return Ok(1);
    };
    let Some(host) = chosen.values.into_iter().next() else {
        return Ok(1);
    };
    let host = super::quote(&host);
    let line = match chosen.action {
        Some(_) => {
            let binary = super::current_binary().map_err(io_error)?;
            format!("{} ssh -- {host}", super::quote(&binary.to_string_lossy()))
        }
        None => format!("ssh -- {host}"),
    };
    io.stdout.flush().map_err(io_error)?;
    Ok(crate::exec::run_line(shell, &line))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str) -> Host {
        Host {
            name: name.to_owned(),
            ..Host::default()
        }
    }

    #[test]
    fn the_most_used_come_first_and_the_history_adds_hosts() {
        let commands: Vec<String> = [
            "ssh pi",
            "ssh -p 2 me@work",
            "scp a pi:/tmp",
            "hzksh ssh hashed.example",
            "ls",
        ]
        .map(str::to_owned)
        .to_vec();
        let order: Vec<(String, usize)> =
            ranked(vec![host("work"), host("box"), host("pi")], &commands)
                .into_iter()
                .map(|(host, count)| (host.name, count))
                .collect();
        assert_eq!(
            order,
            [
                ("pi".to_owned(), 2),
                ("work".to_owned(), 1),
                ("hashed.example".to_owned(), 1),
                ("box".to_owned(), 0),
            ]
        );
    }

    #[test]
    fn the_detail_says_where_it_goes_and_how_often() {
        let mut work = host("work");
        work.user = Some("me".into());
        work.hostname = Some("10.0.0.1".into());
        assert_eq!(detail(&work, 3), "me@10.0.0.1  used 3 times");
        assert_eq!(detail(&host("pi"), 0), "");
    }
}
