//! `kube` prompt segment: the current kubeconfig context (its cluster name
//! when it is a GKE or EKS one) and namespace, while a Kubernetes tool is
//! typed. Read from the kubeconfig files, never from running `kubectl`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::PathBuf;

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::{env, home};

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

/// `kube`: the current kubeconfig context (its cluster name when it is a
/// GKE/EKS one) and namespace when not `default`.
pub struct Kube;

fn kubeconfigs(ctx: &PromptCtx<'_>) -> Vec<PathBuf> {
    match env(ctx, "KUBECONFIG") {
        Some(list) => std::env::split_paths(&list).collect(),
        None => home(ctx)
            .map(|h| vec![h.join(".kube/config")])
            .unwrap_or_default(),
    }
}

impl Segment for Kube {
    fn name(&self) -> &'static str {
        "kube"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "KUBECONFIG").is_some() || env(ctx, "HOME").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let texts: Vec<String> = kubeconfigs(ctx)
            .iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect();
        let Some(context) = kube_context(&texts) else {
            return Ok(None);
        };
        let mut text = context
            .cluster
            .as_deref()
            .and_then(short_cluster)
            .unwrap_or(context.name);
        if let Some(namespace) = context.namespace.filter(|ns| ns != "default") {
            text = format!("{text}/{namespace}");
        }
        Ok(Some(SegmentOut::new(text, 134).icon("\u{2388}")))
    }
    fn show_on_command(&self) -> &'static [&'static str] {
        &[
            "kubectl",
            "helm",
            "kubens",
            "kubectx",
            "oc",
            "istioctl",
            "kogito",
            "k9s",
            "helmfile",
            "flux",
            "fluxctl",
            "stern",
            "kubeseal",
            "skaffold",
            "kubent",
            "kubecolor",
            "cmctl",
            "sparkctl",
        ]
    }
}

hzksh_seg_common::segment_plugin!("kube", Kube);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::{render, temp};

    use super::*;

    const KUBECONFIG: &str = r#"apiVersion: v1
clusters:
- cluster:
    server: https://1.2.3.4
  name: gke_my-project_us-east1-b_prod-cluster
contexts:
- context:
    cluster: gke_my-project_us-east1-b_prod-cluster
    namespace: payments
    user: me
  name: prod
- name: "dev"   # kind cluster
  context:
    cluster: kind-dev
    namespace: default
current-context: prod
kind: Config
users:
- name: me
  user:
    token: secret
"#;

    #[test]
    fn kube_context_from_kubeconfig() {
        let context = kube_context(&[KUBECONFIG.to_owned()]).unwrap();
        assert_eq!(context.name, "prod");
        assert_eq!(context.namespace.as_deref(), Some("payments"));

        let dev = KUBECONFIG.replace("current-context: prod", "current-context: dev");
        let context = kube_context(&[dev]).unwrap();
        assert_eq!(context.cluster.as_deref(), Some("kind-dev"));

        // The first file with a current context wins; contexts merge.
        let only_current = "current-context: dev\n".to_owned();
        let context = kube_context(&[only_current, KUBECONFIG.to_owned()]).unwrap();
        assert_eq!(context.name, "dev");
        assert!(kube_context(&["apiVersion: v1\n".to_owned()]).is_none());
    }

    #[test]
    fn kube_segment_text() {
        let home = temp("kube");
        std::fs::create_dir_all(home.join(".kube")).unwrap();
        std::fs::write(home.join(".kube/config"), KUBECONFIG).unwrap();
        let home_text = home.display().to_string();
        assert_eq!(
            render(&Kube, &[("HOME", &home_text)]).as_deref(),
            Some("prod-cluster/payments")
        );
        let dev = home.join("dev.yaml");
        std::fs::write(
            &dev,
            KUBECONFIG.replace("current-context: prod", "current-context: dev"),
        )
        .unwrap();
        let list = format!("{}:/nonexistent", dev.display());
        assert_eq!(
            render(&Kube, &[("KUBECONFIG", &list)]).as_deref(),
            Some("dev")
        );
        assert_eq!(render(&Kube, &[("HOME", "/nonexistent")]), None);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn cluster_names() {
        assert_eq!(
            short_cluster("gke_proj_zone_my_cluster").as_deref(),
            Some("my_cluster")
        );
        assert_eq!(
            short_cluster("arn:aws:eks:us-east-1:123:cluster/api").as_deref(),
            Some("api")
        );
        assert_eq!(short_cluster("kind-dev"), None);
    }

    #[test]
    fn shown_on_kubernetes_tools() {
        assert!(Kube.show_on_command().contains(&"kubectl"));
    }
}
