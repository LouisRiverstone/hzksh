//! docker, podman and nerdctl: subcommands, container names for commands that act on running
//! containers, image names for those that take an image. Lists come from
//! the program itself, only when Tab is pressed.

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

const SUBCOMMANDS: &[(&str, &str)] = &[
    ("attach", "Attach to a running container"),
    ("build", "Build an image from a Dockerfile"),
    ("compose", "Define and run multi-container applications"),
    ("cp", "Copy files between a container and the host"),
    ("exec", "Run a command in a running container"),
    ("image", "Manage images"),
    ("images", "List images"),
    ("inspect", "Low-level information on objects"),
    ("kill", "Kill running containers"),
    ("login", "Log in to a registry"),
    ("logs", "Fetch the logs of a container"),
    ("network", "Manage networks"),
    ("ps", "List containers"),
    ("pull", "Download an image"),
    ("push", "Upload an image"),
    ("restart", "Restart containers"),
    ("rm", "Remove containers"),
    ("rmi", "Remove images"),
    ("run", "Create and run a new container"),
    ("start", "Start stopped containers"),
    ("stats", "Live resource usage of containers"),
    ("stop", "Stop running containers"),
    ("system", "Manage Docker"),
    ("tag", "Tag an image"),
    ("volume", "Manage volumes"),
];

const COMPOSE: &[(&str, &str)] = &[
    ("build", "Build services"),
    ("down", "Stop and remove containers, networks"),
    ("exec", "Run a command in a service container"),
    ("logs", "View output from containers"),
    ("ps", "List containers"),
    ("pull", "Pull service images"),
    ("restart", "Restart services"),
    ("run", "Run a one-off command on a service"),
    ("start", "Start services"),
    ("stop", "Stop services"),
    ("up", "Create and start containers"),
];

pub const PROGRAMS: [&str; 3] = ["docker", "podman", "nerdctl"];

pub struct Docker {
    program: &'static str,
    /// podman and nerdctl had their scripts' or man page's flags: kept.
    others: Option<crate::Installed>,
}

impl Docker {
    pub fn new(program: &'static str) -> Self {
        Docker {
            program,
            others: (program != "docker").then(crate::Installed::default),
        }
    }
}

fn containers(program: &str, ctx: &CompletionCtx<'_>, all: bool) -> Vec<Candidate> {
    let mut args = vec!["ps", "--format", "{{.Names}}\t{{.Image}}"];
    if all {
        args.push("-a");
    }
    super::lines_of(program, &args, ctx.cwd)
        .into_iter()
        .map(|line| match line.split_once('\t') {
            Some((name, image)) => Candidate::described(name, image),
            None => Candidate::new(line),
        })
        .collect()
}

fn images(program: &str, ctx: &CompletionCtx<'_>) -> Vec<Candidate> {
    super::lines_of(
        program,
        &["images", "--format", "{{.Repository}}:{{.Tag}}"],
        ctx.cwd,
    )
    .into_iter()
    .filter(|image| !image.starts_with("<none>"))
    .map(Candidate::new)
    .collect()
}

impl Completer for Docker {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current <= 1 {
            return Ok(super::described(SUBCOMMANDS));
        }
        if ctx.current_word().starts_with('-') {
            return match &self.others {
                Some(others) => others.complete(ctx),
                None => Ok(Vec::new()),
            };
        }
        let found = match ctx.words[1].as_str() {
            "compose" if ctx.current == 2 => super::described(COMPOSE),
            "exec" | "attach" | "logs" | "stop" | "kill" | "restart" | "stats" => {
                containers(self.program, ctx, false)
            }
            "start" | "rm" | "inspect" => containers(self.program, ctx, true),
            "run" | "rmi" | "push" | "tag" | "pull" => images(self.program, ctx),
            _ => Vec::new(),
        };
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn podman_and_nerdctl_complete_like_docker() {
        for program in PROGRAMS {
            let words: Vec<String> = [program, ""].map(String::from).to_vec();
            let ctx = CompletionCtx {
                words: &words,
                current: 1,
                cwd: std::path::Path::new("/"),
            };
            let found = Docker::new(program).complete(&ctx).unwrap();
            assert!(found.iter().any(|c| c.value == "logs"), "{program}");
        }
    }
}
