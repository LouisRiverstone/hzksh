//! kubectl (and its `k` alias): subcommands, resource types, then the
//! names of resources in the current context and namespace, asked of the
//! cluster with a short timeout; contexts after `config use-context`,
//! namespaces after `-n`.

use std::path::Path;

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

const SUBCOMMANDS: &[(&str, &str)] = &[
    ("apply", "Apply a configuration from a file"),
    ("config", "Contexts and kubeconfig"),
    ("create", "Create a resource"),
    ("delete", "Delete resources"),
    ("describe", "Show details of resources"),
    ("edit", "Edit a resource"),
    ("exec", "Run a command in a container"),
    ("explain", "Documentation of a resource"),
    ("get", "List resources"),
    ("label", "Update labels"),
    ("logs", "Print a container's logs"),
    ("port-forward", "Forward local ports to a pod"),
    ("rollout", "Manage rollouts"),
    ("scale", "Set the number of replicas"),
    ("top", "Resource usage"),
];

const RESOURCES: &[&str] = &[
    "configmaps",
    "cronjobs",
    "daemonsets",
    "deployments",
    "events",
    "ingresses",
    "jobs",
    "namespaces",
    "nodes",
    "persistentvolumeclaims",
    "persistentvolumes",
    "pods",
    "replicasets",
    "secrets",
    "serviceaccounts",
    "services",
    "statefulsets",
];

/// Subcommands that take a resource type, then names.
const TAKE_RESOURCES: &[&str] = &[
    "delete", "describe", "edit", "explain", "get", "label", "rollout", "scale", "top",
];
/// Subcommands that take a pod directly.
const TAKE_PODS: &[&str] = &["attach", "exec", "logs", "port-forward"];

/// Options whose value is the next word.
const WITH_VALUE: &[&str] = &[
    "-n",
    "--namespace",
    "--context",
    "-o",
    "--output",
    "-l",
    "-f",
    "-c",
];

fn kubectl(args: &[&str], cwd: &Path) -> Vec<String> {
    let mut all = vec!["--request-timeout=2s"];
    all.extend_from_slice(args);
    super::lines_within("kubectl", &all, cwd, super::SLOW_TOOL)
}

/// `pod/web-1` as `web-1`.
fn strip_kind(lines: Vec<String>) -> Vec<Candidate> {
    lines
        .into_iter()
        .map(|line| Candidate::new(line.rsplit('/').next().unwrap_or(&line).to_owned()))
        .collect()
}

/// The words before the current one with options and their values left
/// out, plus `-n`'s namespace if given.
fn positional<'a>(ctx: &'a CompletionCtx<'_>) -> (Vec<&'a str>, Option<&'a str>) {
    let mut words = ctx.words[1..ctx.current.min(ctx.words.len())].iter();
    let mut found = Vec::new();
    let mut namespace = None;
    while let Some(word) = words.next() {
        if WITH_VALUE.contains(&word.as_str()) {
            let value = words.next().map(String::as_str);
            if matches!(word.as_str(), "-n" | "--namespace") {
                namespace = value;
            }
            continue;
        }
        if !word.starts_with('-') {
            found.push(word.as_str());
        }
    }
    (found, namespace)
}

pub struct Kubectl;

impl Completer for Kubectl {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current_word().starts_with('-') {
            return Ok(Vec::new());
        }
        let previous = ctx.current.checked_sub(1).and_then(|i| ctx.words.get(i));
        if previous.is_some_and(|p| matches!(p.as_str(), "-n" | "--namespace")) {
            return Ok(strip_kind(kubectl(
                &["get", "namespaces", "-o", "name"],
                ctx.cwd,
            )));
        }
        if previous.is_some_and(|p| WITH_VALUE.contains(&p.as_str())) {
            return Ok(Vec::new());
        }
        let (words, namespace) = positional(ctx);
        let scope: Vec<&str> = namespace.map(|n| vec!["-n", n]).unwrap_or_default();
        let names = |kind: &str| {
            let mut args = vec!["get", kind, "-o", "name"];
            args.extend(&scope);
            strip_kind(kubectl(&args, ctx.cwd))
        };
        match words.as_slice() {
            [] => Ok(super::described(SUBCOMMANDS)),
            ["config"] => Ok(super::described(&[
                ("current-context", "Show the current context"),
                ("get-contexts", "List contexts"),
                ("use-context", "Switch context"),
                ("view", "Show the kubeconfig"),
            ])),
            [
                "config",
                "use-context" | "delete-context" | "rename-context",
            ] => Ok(kubectl(&["config", "get-contexts", "-o", "name"], ctx.cwd)
                .into_iter()
                .map(Candidate::new)
                .collect()),
            [sub] if TAKE_PODS.contains(sub) => Ok(names("pods")),
            [sub] if TAKE_RESOURCES.contains(sub) => {
                Ok(RESOURCES.iter().map(|r| Candidate::new(*r)).collect())
            }
            [sub, kind] if TAKE_RESOURCES.contains(sub) && *sub != "explain" => Ok(names(kind)),
            _ => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_and_namespace_are_skipped() {
        let words: Vec<String> = ["kubectl", "-n", "prod", "get", "pods", ""]
            .map(String::from)
            .to_vec();
        let ctx = CompletionCtx {
            words: &words,
            current: 5,
            cwd: Path::new("/"),
        };
        assert_eq!(positional(&ctx), (vec!["get", "pods"], Some("prod")));
        assert_eq!(
            strip_kind(vec!["pod/web-1".into()]),
            [Candidate::new("web-1")]
        );
    }
}
