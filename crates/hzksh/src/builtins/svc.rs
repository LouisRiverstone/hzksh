//! `svc`: the system's services in a picker, with their state and the last
//! lines of their log beside the list. Enter shows the status, then offers
//! start, stop, restart, enable, disable and the log; `sudo` comes in only
//! for a system service when you are not root.
//!
//! `svc ACTION NAME [--user]` does the same without the picker, and `svc`
//! outside a terminal lists them. systemd first (the system's services and
//! yours, `--user`), else OpenRC's `rc-service`; under WSL without systemd
//! it says what to turn on in `/etc/wsl.conf`.

use std::io::{IsTerminal, Write};
use std::process::{Command, Stdio};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str =
    "usage: svc [status|start|stop|restart|enable|disable|logs NAME [--user]] | svc list";
const ACTIONS: [&str; 7] = [
    "status", "start", "stop", "restart", "enable", "disable", "logs",
];
/// The prefix of a user service's value in the list.
const USER: &str = "user:";

fn usage() -> ShellError {
    ShellError::new("BUILTIN_USAGE", USAGE)
}

/// Who runs the services.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Systemd,
    OpenRc,
}

/// One service: its name, whether it is yours (`systemctl --user`), its
/// state and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    pub user: bool,
    pub state: String,
    pub description: String,
}

impl Service {
    fn value(&self) -> String {
        match self.user {
            true => format!("{USER}{}", self.name),
            false => self.name.clone(),
        }
    }
}

/// The manager that runs here: systemd when it is PID 1 and `systemctl`
/// is there, else OpenRC when `rc-service` is.
pub fn manager(systemd_up: bool, has: &dyn Fn(&str) -> bool) -> Option<Manager> {
    if systemd_up && has("systemctl") {
        return Some(Manager::Systemd);
    }
    has("rc-service").then_some(Manager::OpenRc)
}

fn systemd_up() -> bool {
    std::path::Path::new("/run/systemd/system").is_dir()
        || std::fs::read_to_string("/proc/1/comm").is_ok_and(|name| name.trim() == "systemd")
}

/// `systemctl list-units --plain --no-legend` lines: UNIT LOAD ACTIVE SUB
/// DESCRIPTION.
pub fn systemd_units(listing: &str, user: bool) -> Vec<Service> {
    listing
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let name = words.next().filter(|name| name.ends_with(".service"))?;
            let _load = words.next()?;
            let active = words.next()?;
            let sub = words.next()?;
            let description = words.collect::<Vec<_>>().join(" ");
            Some(Service {
                name: name.to_owned(),
                user,
                state: format!("{active}/{sub}"),
                description,
            })
        })
        .collect()
}

/// `rc-status --all` lines: ` sshd   [  started  ]`, each service once.
pub fn openrc_services(listing: &str) -> Vec<Service> {
    let mut found: Vec<Service> = Vec::new();
    for line in listing.lines() {
        let Some((name, rest)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let Some(state) = rest
            .trim()
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        else {
            continue;
        };
        if found.iter().any(|service| service.name == name) {
            continue;
        }
        found.push(Service {
            name: name.to_owned(),
            user: false,
            state: state.trim().to_owned(),
            description: String::new(),
        });
    }
    found
}

/// Whether `action` changes a service that only root may change.
pub fn needs_sudo(manager: Manager, user: bool, action: &str, root: bool) -> bool {
    let changes = !matches!(action, "status" | "logs");
    let system = manager == Manager::OpenRc || !user;
    changes && system && !root
}

/// The command line for `action` on a service.
pub fn command_line(manager: Manager, name: &str, user: bool, action: &str, root: bool) -> String {
    let quoted = super::core::quote(name);
    let sudo = match needs_sudo(manager, user, action, root) {
        true => "sudo ",
        false => "",
    };
    let scope = match user {
        true => " --user",
        false => "",
    };
    match (manager, action) {
        (Manager::Systemd, "logs") => format!("journalctl{scope} -u {quoted} -n 200 -f"),
        (Manager::Systemd, "status") => format!("systemctl{scope} status --no-pager {quoted}"),
        (Manager::Systemd, _) => format!("{sudo}systemctl{scope} {action} {quoted}"),
        (Manager::OpenRc, "enable") => format!("{sudo}rc-update add {quoted}"),
        (Manager::OpenRc, "disable") => format!("{sudo}rc-update del {quoted}"),
        (Manager::OpenRc, "logs") => "tail -n 200 -f /var/log/messages".to_owned(),
        (Manager::OpenRc, _) => format!("{sudo}rc-service {quoted} {action}"),
    }
}

/// A program of the shell's PATH, run with the shell's environment.
fn program(shell: &Shell, name: &str) -> Command {
    let path = shell.var("PATH").unwrap_or_default();
    let mut command = Command::new(hzksh_api::find_program(&path, name).unwrap_or(name.into()));
    command
        .current_dir(&shell.cwd)
        .env_clear()
        .envs(shell.vars.exported())
        .stdin(Stdio::null());
    command
}

fn stdout_of(mut command: Command) -> Option<String> {
    let ran = command.stderr(Stdio::null()).output().ok()?;
    ran.status
        .success()
        .then(|| String::from_utf8_lossy(&ran.stdout).into_owned())
}

/// Every service: the system's, then yours.
fn services(shell: &Shell, manager: Manager) -> Vec<Service> {
    let list = |user: bool| {
        let mut command = program(shell, "systemctl");
        if user {
            command.arg("--user");
        }
        command.args([
            "list-units",
            "--type=service",
            "--all",
            "--plain",
            "--no-legend",
            "--no-pager",
        ]);
        stdout_of(command)
            .map(|text| systemd_units(&text, user))
            .unwrap_or_default()
    };
    match manager {
        Manager::Systemd => {
            let mut all = list(false);
            all.extend(list(true));
            all
        }
        Manager::OpenRc => {
            let mut command = program(shell, "rc-status");
            command.arg("--all");
            stdout_of(command)
                .map(|text| openrc_services(&text))
                .unwrap_or_default()
        }
    }
}

/// The last lines of a service's log, for the preview.
fn log_tail(shell: &Shell, manager: Manager, value: &str) -> Vec<String> {
    let (name, user) = split_value(value);
    let text = match manager {
        Manager::Systemd => {
            let mut command = program(shell, "journalctl");
            if user {
                command.arg("--user");
            }
            command.args(["-u", name, "-n", "40", "--no-pager", "-o", "short"]);
            stdout_of(command)
        }
        Manager::OpenRc => {
            let mut command = program(shell, "rc-service");
            command.args([name, "status"]);
            stdout_of(command)
        }
    };
    text.unwrap_or_default()
        .lines()
        .map(|line| line.replace('\t', "    "))
        .collect()
}

fn split_value(value: &str) -> (&str, bool) {
    match value.strip_prefix(USER) {
        Some(name) => (name, true),
        None => (value, false),
    }
}

/// Runs `source` with the builtin's own streams, as `eval` does.
fn run_here(shell: &mut Shell, source: &str, io: &mut StdIo) -> Result<i32, ShellError> {
    let aliases = &shell.aliases;
    let program = crate::parse::parse(source, &|n: &str| aliases.get(n).cloned())?;
    io.stdout.flush().map_err(io_error)?;
    crate::error::from_here(|| {
        crate::exec::nested(shell, "svc", |shell| {
            Ok(crate::exec::run_program(shell, &program, &io.streams))
        })
    })
}

/// Says why there is nothing to manage: under WSL, what to turn on.
fn no_manager(shell: &Shell, up: bool, io: &mut StdIo) -> Result<i32, ShellError> {
    let wsl = crate::wsl::distro(&|name| shell.var(name)).is_some();
    let lines = match (up, wsl) {
        (true, _) => vec![tr("svc: systemd runs, but systemctl is not in PATH").into_owned()],
        (false, true) => vec![
            tr("systemd is off: services such as docker do not start by themselves").into_owned(),
            tr("add `systemd=true` under [boot] in /etc/wsl.conf, then run `wsl.exe --shutdown` and open the terminal again").into_owned(),
        ],
        (false, false) => vec![tr("svc: no service manager here: neither systemd nor OpenRC (rc-service) was found").into_owned()],
    };
    for line in lines {
        writeln!(io.stderr, "{line}").map_err(io_error)?;
    }
    Ok(1)
}

fn root() -> bool {
    nix::unistd::geteuid().is_root()
}

/// `svc ACTION NAME [--user]`.
fn act(
    shell: &mut Shell,
    manager: Manager,
    action: &str,
    value: &str,
    io: &mut StdIo,
) -> Result<i32, ShellError> {
    let (name, user) = split_value(value);
    let line = command_line(manager, name, user, action, root());
    run_here(shell, &line, io)
}

fn list(shell: &Shell, manager: Manager, io: &mut StdIo) -> Result<i32, ShellError> {
    for service in services(shell, manager) {
        writeln!(
            io.stdout,
            "{}\t{}\t{}",
            service.value(),
            service.state,
            service.description
        )
        .map_err(io_error)?;
    }
    Ok(0)
}

fn pick(shell: &mut Shell, manager: Manager, io: &mut StdIo) -> Result<i32, ShellError> {
    let found = services(shell, manager);
    if found.is_empty() {
        writeln!(io.stderr, "{}", tr("svc: no services found")).map_err(io_error)?;
        return Ok(1);
    }
    let items = found
        .iter()
        .map(|service| hzksh_api::PickItem {
            value: service.value(),
            detail: match service.description.is_empty() {
                true => service.state.clone(),
                false => format!("{} · {}", service.state, service.description),
            },
            tags: 0,
        })
        .collect();
    let picked = {
        let view = &*shell;
        let preview = |value: &str| log_tail(view, manager, value);
        let pick = hzksh_api::Pick {
            title: tr("service").into_owned(),
            items,
            ..hzksh_api::Pick::default()
        };
        crate::picker::run_with_preview(pick, &view.cwd, &preview)
    };
    let Some(value) = picked.and_then(|values| values.into_iter().next()) else {
        return Ok(1);
    };
    act(shell, manager, "status", &value, io)?;
    let (name, user) = split_value(&value);
    let actions = ACTIONS[1..]
        .iter()
        .map(|action| hzksh_api::PickItem {
            value: (*action).to_owned(),
            detail: match needs_sudo(manager, user, action, root()) {
                true => "sudo".to_owned(),
                false => String::new(),
            },
            tags: 0,
        })
        .collect();
    let pick = hzksh_api::Pick {
        title: name.to_owned(),
        items: actions,
        ..hzksh_api::Pick::default()
    };
    let Some(action) = crate::picker::run(pick, &shell.cwd).and_then(|v| v.into_iter().next())
    else {
        return Ok(0);
    };
    act(shell, manager, &action, &value, io)
}

pub fn svc(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let path = shell.var("PATH").unwrap_or_default();
    let has = |name: &str| hzksh_api::find_program(&path, name).is_some();
    let up = systemd_up();
    let Some(manager) = manager(up, &has) else {
        return no_manager(shell, up, io);
    };
    run(shell, manager, args, io)
}

/// `svc` once the manager is known.
fn run(
    shell: &mut Shell,
    manager: Manager,
    args: &[String],
    io: &mut StdIo,
) -> Result<i32, ShellError> {
    let user = args.iter().any(|arg| arg == "--user");
    let words: Vec<&str> = args[1..]
        .iter()
        .map(String::as_str)
        .filter(|arg| *arg != "--user")
        .collect();
    match words.as_slice() {
        [] if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() => {
            pick(shell, manager, io)
        }
        [] | ["list"] => list(shell, manager, io),
        [action, name] if ACTIONS.contains(action) => {
            let value = match user && !name.starts_with(USER) {
                true => format!("{USER}{name}"),
                false => (*name).to_owned(),
            };
            act(shell, manager, action, &value, io)
        }
        _ => Err(usage()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_and_openrc_services_are_read() {
        let listing = "\
cron.service      loaded active   running Regular background program processing daemon
nginx.service     loaded inactive dead    A high performance web server
dev-sda.device    loaded active   plugged disk
";
        let units = systemd_units(listing, false);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].state, "active/running");
        assert_eq!(units[1].description, "A high performance web server");
        assert_eq!(systemd_units(listing, true)[0].value(), "user:cron.service");
        let rc = "\
Runlevel: default
 sshd                                                     [  started  ]
 crond                                                    [  stopped  ]
Dynamic Runlevel: hotplugged
 sshd                                                     [  started  ]
";
        let services = openrc_services(rc);
        assert_eq!(
            services
                .iter()
                .map(|s| (s.name.as_str(), s.state.as_str()))
                .collect::<Vec<_>>(),
            [("sshd", "started"), ("crond", "stopped")]
        );
    }

    #[test]
    fn sudo_only_when_root_is_needed() {
        let systemd = Manager::Systemd;
        assert_eq!(
            command_line(systemd, "nginx.service", false, "restart", false),
            "sudo systemctl restart nginx.service"
        );
        assert_eq!(
            command_line(systemd, "nginx.service", false, "restart", true),
            "systemctl restart nginx.service"
        );
        assert_eq!(
            command_line(systemd, "pipewire.service", true, "stop", false),
            "systemctl --user stop pipewire.service"
        );
        assert_eq!(
            command_line(systemd, "nginx.service", false, "status", false),
            "systemctl status --no-pager nginx.service"
        );
        assert_eq!(
            command_line(systemd, "a b", true, "logs", false),
            "journalctl --user -u 'a b' -n 200 -f"
        );
        let rc = Manager::OpenRc;
        assert_eq!(
            command_line(rc, "sshd", false, "start", false),
            "sudo rc-service sshd start"
        );
        assert_eq!(
            command_line(rc, "sshd", false, "enable", true),
            "rc-update add sshd"
        );
        assert!(!needs_sudo(rc, false, "status", false));
    }

    #[test]
    fn systemd_then_openrc_then_nothing() {
        let all = |_: &str| true;
        let rc_only = |name: &str| name == "rc-service";
        assert_eq!(manager(true, &all), Some(Manager::Systemd));
        // WSL without systemd still ships systemctl.
        assert_eq!(manager(false, &all), Some(Manager::OpenRc));
        assert_eq!(manager(false, &|name| name == "systemctl"), None);
        assert_eq!(manager(true, &rc_only), Some(Manager::OpenRc));
    }

    /// Fake `systemctl`, `journalctl` and `rc-status` in a PATH of their
    /// own: they print what they were asked.
    #[test]
    fn the_list_and_the_actions_run_the_fakes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::fsx::private_temp_dir("hzksh-svc").unwrap();
        let fake = |name: &str, body: &str| {
            let file = dir.join(name);
            std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        fake(
            "systemctl",
            r#"case "$*" in
  *--user*list-units*) echo "pipewire.service loaded active running Sound";;
  *list-units*) echo "nginx.service loaded active running Web server";;
  *) echo "systemctl $*";;
esac"#,
        );
        fake("journalctl", r#"echo "journalctl $*""#);
        fake("sudo", r#"echo "sudo $*""#);
        let mut shell = Shell::new(crate::shell::Vars::default(), dir.clone());
        crate::builtins::install(&mut shell);
        shell
            .vars
            .set("PATH", &format!("{}:/usr/bin:/bin", dir.display()));
        let found = services(&shell, Manager::Systemd);
        assert_eq!(
            found.iter().map(Service::value).collect::<Vec<_>>(),
            ["nginx.service", "user:pipewire.service"]
        );
        assert_eq!(
            log_tail(&shell, Manager::Systemd, "user:pipewire.service"),
            ["journalctl --user -u pipewire.service -n 40 --no-pager -o short"]
        );
        shell.builtins.insert("svc-test", |shell, args, io| {
            run(shell, Manager::Systemd, args, io)
        });
        let out = crate::exec::capture(
            &mut shell,
            "svc-test list; svc-test restart nginx.service; svc-test stop pipewire.service --user",
        )
        .unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "nginx.service\tactive/running\tWeb server");
        assert_eq!(lines[1], "user:pipewire.service\tactive/running\tSound");
        // `sudo` (a fake one too) only for the system's service.
        assert!(
            lines[2].ends_with("systemctl restart nginx.service"),
            "{out}"
        );
        assert_eq!(lines[3], "systemctl --user stop pipewire.service");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
