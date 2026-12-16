//! Argument completion for git, docker and the JavaScript package managers
//! (npm, bun, pnpm, yarn). An empty answer lets the shell complete paths.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod docker;
mod git;
mod node;

use hzksh_api::{Candidate, Plugin, PluginConfig, PluginError, Registry};

pub struct Completions;

impl Plugin for Completions {
    fn name(&self) -> &'static str {
        "completions"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.completer("git", git::Git);
        registry.completer("docker", docker::Docker);
        for manager in node::MANAGERS {
            registry.completer(manager, node::PackageManager(manager));
        }
        Ok(())
    }
}

fn described(list: &[(&str, &str)]) -> Vec<Candidate> {
    list.iter()
        .map(|(name, about)| Candidate::described(*name, *about))
        .collect()
}

/// Output lines of a command run in `cwd`, or nothing if it fails.
fn lines_of(program: &str, args: &[&str], cwd: &std::path::Path) -> Vec<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}
