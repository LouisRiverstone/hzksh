//! Reading the tools' config files: INI (aws, gcloud) and the subset of
//! YAML that `kubectl` writes in a kubeconfig.

use std::path::Path;

/// `key` in `[section]` of an INI file.
pub fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut in_section = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with(['#', ';']) || line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_section = name.trim() == section;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() == key {
            return Some(value.trim().to_owned()).filter(|v| !v.is_empty());
        }
    }
    None
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KubeContext {
    pub name: String,
    pub cluster: Option<String>,
    pub namespace: Option<String>,
}

/// A YAML scalar without quotes or a trailing comment.
fn scalar(value: &str) -> String {
    let value = value.trim();
    if let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\''))
        && let Some(end) = value[1..].find(quote)
    {
        return value[1..=end].to_owned();
    }
    let value = value.find(" #").map_or(value, |index| &value[..index]);
    value.trim().to_owned()
}

/// `current-context` and the `contexts` of one kubeconfig.
fn parse_kubeconfig(text: &str) -> (Option<String>, Vec<KubeContext>) {
    let mut current = None;
    let mut contexts: Vec<KubeContext> = Vec::new();
    let mut in_contexts = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let top_level = trimmed.len() == line.len() && !trimmed.starts_with('-');
        if top_level {
            in_contexts = trimmed.starts_with("contexts:");
            if let Some(value) = trimmed.strip_prefix("current-context:") {
                current = Some(scalar(value)).filter(|v| !v.is_empty());
            }
            continue;
        }
        if !in_contexts {
            continue;
        }
        let entry = match trimmed.strip_prefix("- ") {
            Some(rest) => {
                contexts.push(KubeContext::default());
                rest.trim_start()
            }
            None => trimmed,
        };
        let (Some(context), Some((key, value))) = (contexts.last_mut(), entry.split_once(':'))
        else {
            continue;
        };
        let value = scalar(value);
        match key.trim() {
            "name" => context.name = value,
            "cluster" if !value.is_empty() => context.cluster = Some(value),
            "namespace" if !value.is_empty() => context.namespace = Some(value),
            _ => {}
        }
    }
    (current, contexts)
}

/// The current context across kubeconfig files merged as kubectl does:
/// the first `current-context` set wins, and so does the first definition
/// of each context.
pub fn kube_context(files: &[String]) -> Option<KubeContext> {
    let parsed: Vec<_> = files.iter().map(|text| parse_kubeconfig(text)).collect();
    let current = parsed.iter().find_map(|(current, _)| current.clone())?;
    let defined = parsed
        .iter()
        .flat_map(|(_, contexts)| contexts)
        .find(|context| context.name == current)
        .cloned();
    Some(defined.unwrap_or(KubeContext {
        name: current,
        ..KubeContext::default()
    }))
}

/// Cluster name inside a GKE or EKS cluster id:
/// `gke_project_zone_name` and `arn:aws:eks:region:account:cluster/name`.
pub fn short_cluster(cluster: &str) -> Option<String> {
    if let Some(rest) = cluster.strip_prefix("gke_") {
        let parts: Vec<&str> = rest.splitn(3, '_').collect();
        return parts.get(2).map(|name| (*name).to_owned());
    }
    if cluster.starts_with("arn:aws:eks:") {
        return cluster
            .rsplit_once("cluster/")
            .map(|(_, name)| name.to_owned());
    }
    None
}

/// Project of the active gcloud configuration: `active` (from
/// `CLOUDSDK_ACTIVE_CONFIG_NAME`), else `active_config`, else `default`.
pub fn gcloud_project(dir: &Path, active: Option<String>) -> Option<String> {
    let name = active
        .or_else(|| {
            let text = std::fs::read_to_string(dir.join("active_config")).ok()?;
            Some(text.trim().to_owned()).filter(|n| !n.is_empty())
        })
        .unwrap_or_else(|| "default".to_owned());
    let config = std::fs::read_to_string(dir.join(format!("configurations/config_{name}"))).ok()?;
    ini_value(&config, "core", "project")
}
