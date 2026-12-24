//! Container and cluster pickers. With no arguments, at the terminal:
//!
//! - `dsh` opens a shell in a running container (bash when it has one, sh
//!   otherwise) and `dlogs` follows its logs; the last log lines show beside
//!   the list.
//! - `kctx` and `kns` switch the kubectl context and namespace, the current
//!   one marked and listed first.
//! - `kpod` picks a pod, then what to do with it: follow its logs, open a
//!   shell in it, or describe it.
//!
//! With arguments they run what the aliases they replace ran.

use std::io::IsTerminal;

use hzksh_api::{
    Candidate, Command, Completer, CompletionCtx, Io, Pick, PickItem, PluginError, Shell,
};

fn io_error(error: std::io::Error) -> PluginError {
    PluginError::new("IO_ERROR", error.to_string())
}

pub fn quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+=,".contains(c));
    match plain {
        true => text.to_owned(),
        false => format!("'{}'", text.replace('\'', r"'\''")),
    }
}

/// `program args` with the shell's environment: stdout, or the error it
/// printed (or why it could not start).
fn output(shell: &dyn Shell, program: &str, args: &[&str]) -> Result<String, String> {
    let ran = std::process::Command::new(program)
        .args(args)
        .current_dir(shell.cwd())
        .env_clear()
        .envs(shell.env())
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    if !ran.status.success() {
        let said = String::from_utf8_lossy(&ran.stderr).trim().to_owned();
        return Err(match said.is_empty() {
            true => format!("{program} {} failed", args.join(" ")),
            false => said,
        });
    }
    Ok(String::from_utf8_lossy(&ran.stdout).into_owned())
}

fn interactive(io: &Io<'_>) -> bool {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    std::io::stdin().is_terminal() && (io.color || (no_color && std::io::stdout().is_terminal()))
}

/// Runs `base` followed by `args`, each quoted.
fn passthrough(shell: &mut dyn Shell, base: &str, args: &[String]) -> i32 {
    let words: Vec<String> = args.iter().map(|arg| quote(arg)).collect();
    shell.run(format!("{base} {}", words.join(" ")).trim_end())
}

fn fail(io: &mut Io<'_>, name: &str, error: &str) -> Result<i32, PluginError> {
    writeln!(io.stderr, "{name}: {error}").map_err(io_error)?;
    Ok(1)
}

fn first(picked: Option<Vec<String>>) -> Option<String> {
    picked.and_then(|picked| picked.into_iter().next())
}

/// `(name, "image · status")` per line of `docker ps --format`.
pub fn containers(listing: &str) -> Vec<(String, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let name = fields.next().filter(|name| !name.is_empty())?;
            let image = fields.next().unwrap_or_default();
            let status = fields.next().unwrap_or_default();
            Some((name.to_owned(), format!("{image} · {status}")))
        })
        .collect()
}

const PS_FORMAT: &str = "{{.Names}}\t{{.Image}}\t{{.Status}}";

/// Picks a running container, its last log lines beside the list.
fn pick_container(
    shell: &mut dyn Shell,
    io: &mut Io<'_>,
    name: &str,
) -> Result<Option<String>, PluginError> {
    let listing = match output(shell, "docker", &["ps", "--format", PS_FORMAT]) {
        Ok(listing) => listing,
        Err(error) => {
            fail(io, name, &error)?;
            return Ok(None);
        }
    };
    let found = containers(&listing);
    if found.is_empty() {
        fail(io, name, &hzksh_api::ui::tr("no container is running"))?;
        return Ok(None);
    }
    let items = found
        .into_iter()
        .map(|(value, detail)| PickItem {
            value,
            detail,
            tags: 0,
        })
        .collect();
    let pick = Pick {
        title: hzksh_api::ui::tr("container"),
        items,
        ..Pick::default()
    };
    let env: Vec<(String, String)> = shell.env();
    let preview = |container: &str| -> Vec<String> {
        let ran = std::process::Command::new("docker")
            .args(["logs", "--tail", "40", container])
            .env_clear()
            .envs(env.iter().cloned())
            .stdin(std::process::Stdio::null())
            .output();
        let Ok(ran) = ran else {
            return Vec::new();
        };
        // Containers write their logs to both streams.
        let mut text = String::from_utf8_lossy(&ran.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&ran.stderr));
        text.lines()
            .map(|line| line.replace('\t', "    "))
            .collect()
    };
    Ok(first(shell.pick_with_preview(pick, &preview)))
}

/// What `dsh` runs inside: bash when the container has it.
const ENTER: &str = "command -v bash >/dev/null 2>&1 && exec bash || exec sh";

pub struct DockerShell;

impl Command for DockerShell {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if let Some(container) = args.get(1) {
            let rest: Vec<String> = args[2..].iter().map(|arg| quote(arg)).collect();
            let inside = match rest.is_empty() {
                true => format!("sh -c {}", quote(ENTER)),
                false => rest.join(" "),
            };
            return Ok(shell.run(&format!("docker exec -it {} {inside}", quote(container))));
        }
        if !interactive(io) {
            return fail(io, "dsh", "usage: dsh CONTAINER [COMMAND...]");
        }
        let Some(container) = pick_container(shell, io, "dsh")? else {
            return Ok(1);
        };
        Ok(shell.run(&format!(
            "docker exec -it {} sh -c {}",
            quote(&container),
            quote(ENTER)
        )))
    }
}

pub struct DockerLogs;

impl Command for DockerLogs {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return Ok(passthrough(shell, "docker logs -f --tail 200", &args[1..]));
        }
        let Some(container) = pick_container(shell, io, "dlogs")? else {
            return Ok(1);
        };
        Ok(shell.run(&format!("docker logs -f --tail 200 {}", quote(&container))))
    }
}

/// `dsh <Tab>` and `dlogs <Tab>`: the running containers.
pub struct ContainerCompleter;

impl Completer for ContainerCompleter {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current != 1 {
            return Ok(Vec::new());
        }
        let listing = std::process::Command::new("docker")
            .args(["ps", "--format", PS_FORMAT])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .map(|ran| String::from_utf8_lossy(&ran.stdout).into_owned())
            .unwrap_or_default();
        Ok(containers(&listing)
            .into_iter()
            .map(|(name, detail)| Candidate::described(name, detail))
            .collect())
    }
}

/// The names, the current one first and marked.
pub fn with_current(names: &str, current: &str, word: &str) -> Vec<PickItem> {
    let mut items: Vec<PickItem> = names
        .lines()
        .map(|line| line.trim().trim_start_matches("namespace/"))
        .filter(|name| !name.is_empty())
        .map(|name| PickItem {
            value: name.to_owned(),
            detail: match name == current {
                true => word.to_owned(),
                false => String::new(),
            },
            tags: 0,
        })
        .collect();
    items.sort_by_key(|item| item.value != current);
    items
}

pub struct KubeContext;

impl Command for KubeContext {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return Ok(passthrough(shell, "kubectl config use-context", &args[1..]));
        }
        let names = match output(shell, "kubectl", &["config", "get-contexts", "-o", "name"]) {
            Ok(names) => names,
            Err(error) => return fail(io, "kctx", &error),
        };
        let current = output(shell, "kubectl", &["config", "current-context"]).unwrap_or_default();
        let items = with_current(&names, current.trim(), &hzksh_api::ui::tr("current"));
        if items.is_empty() {
            return fail(
                io,
                "kctx",
                &hzksh_api::ui::tr("no contexts in the kubeconfig"),
            );
        }
        let pick = Pick {
            title: hzksh_api::ui::tr("context"),
            items,
            ..Pick::default()
        };
        let Some(context) = first(shell.pick(pick)) else {
            return Ok(1);
        };
        Ok(shell.run(&format!("kubectl config use-context {}", quote(&context))))
    }
}

pub struct KubeNamespace;

impl Command for KubeNamespace {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return Ok(passthrough(
                shell,
                "kubectl config set-context --current --namespace",
                &args[1..],
            ));
        }
        let names = match output(shell, "kubectl", &["get", "namespaces", "-o", "name"]) {
            Ok(names) => names,
            Err(error) => return fail(io, "kns", &error),
        };
        let current = output(
            shell,
            "kubectl",
            &["config", "view", "--minify", "-o", "jsonpath={..namespace}"],
        )
        .unwrap_or_default();
        let current = match current.trim() {
            "" => "default",
            name => name,
        };
        let items = with_current(&names, current, &hzksh_api::ui::tr("current"));
        let pick = Pick {
            title: hzksh_api::ui::tr("namespace"),
            items,
            ..Pick::default()
        };
        let Some(namespace) = first(shell.pick(pick)) else {
            return Ok(1);
        };
        Ok(shell.run(&format!(
            "kubectl config set-context --current --namespace {}",
            quote(&namespace)
        )))
    }
}

/// `(pod, "Running · 2/2 ready · 0 restarts · 3d")` per line of
/// `kubectl get pods --no-headers`.
pub fn pods(listing: &str) -> Vec<(String, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (name, ready, status) = (fields.first()?, fields.get(1)?, fields.get(2)?);
            let restarts = fields.get(3).copied().unwrap_or("0");
            let age = fields.last().copied().unwrap_or_default();
            Some((
                (*name).to_owned(),
                format!("{status} · {ready} ready · {restarts} restarts · {age}"),
            ))
        })
        .collect()
}

const POD_ACTIONS: [(&str, &str); 3] = [
    ("logs", "follows its logs"),
    ("shell", "opens a shell in it"),
    ("describe", "shows its details and events"),
];

pub struct KubePod;

impl Command for KubePod {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        if args.len() > 1 || !interactive(io) {
            return Ok(passthrough(shell, "kubectl get pods", &args[1..]));
        }
        let listing = match output(shell, "kubectl", &["get", "pods", "--no-headers"]) {
            Ok(listing) => listing,
            Err(error) => return fail(io, "kpod", &error),
        };
        let found = pods(&listing);
        if found.is_empty() {
            return fail(io, "kpod", &hzksh_api::ui::tr("no pods in this namespace"));
        }
        let items = found
            .into_iter()
            .map(|(value, detail)| PickItem {
                value,
                detail,
                tags: 0,
            })
            .collect();
        let pick = Pick {
            title: hzksh_api::ui::tr("pod"),
            items,
            ..Pick::default()
        };
        let Some(pod) = first(shell.pick(pick)) else {
            return Ok(1);
        };
        let actions = POD_ACTIONS
            .iter()
            .map(|(action, what)| PickItem {
                value: (*action).to_owned(),
                detail: hzksh_api::ui::tr(what),
                tags: 0,
            })
            .collect();
        let pick = Pick {
            title: pod.clone(),
            items: actions,
            ..Pick::default()
        };
        let Some(action) = first(shell.pick(pick)) else {
            return Ok(1);
        };
        let pod = quote(&pod);
        let command = match action.as_str() {
            "shell" => format!("kubectl exec -it {pod} -- sh -c {}", quote(ENTER)),
            "describe" => format!("kubectl describe pod {pod}"),
            _ => format!("kubectl logs -f --tail 200 {pod}"),
        };
        Ok(shell.run(&command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_become_items() {
        assert_eq!(
            containers("web\tnginx:1.27\tUp 2 hours\n")[0],
            ("web".to_owned(), "nginx:1.27 · Up 2 hours".to_owned())
        );
        let items = with_current("namespace/default\nnamespace/prod\n", "prod", "current");
        assert_eq!(items[0].value, "prod");
        assert_eq!(items[0].detail, "current");
        assert_eq!(items[1].detail, "");
        assert_eq!(
            pods("api-7d9f 1/1 Running 2 (3h ago) 4d\n")[0],
            (
                "api-7d9f".to_owned(),
                "Running · 1/1 ready · 2 restarts · 4d".to_owned()
            )
        );
        assert_eq!(quote("it's"), r"'it'\''s'");
    }
}
