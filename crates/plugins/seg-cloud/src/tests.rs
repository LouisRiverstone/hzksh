use std::collections::HashMap;
use std::path::PathBuf;

use hzksh_api::{DirCtx, PromptCtx, Segment, VersionCache};

use super::*;

struct NoCache;

impl VersionCache for NoCache {
    fn get_or_compute(
        &self,
        _: &str,
        _: &std::path::Path,
        compute: &dyn Fn() -> Option<String>,
    ) -> Option<String> {
        compute()
    }
}

fn render(segment: &dyn Segment, vars: &[(&str, &str)]) -> Option<String> {
    let vars: HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let env = move |name: &str| vars.get(name).cloned();
    let ctx = PromptCtx {
        dir: &DirCtx::default(),
        env: &env,
        last_status: 0,
        last_duration: None,
        jobs: 0,
        versions: &NoCache,
    };
    if !segment.applies(&ctx) {
        return None;
    }
    segment.render(&ctx).unwrap().map(|out| out.text)
}

fn temp_home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hzksh-cloud-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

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
    let home = temp_home("kube");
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
fn aws_profile_and_region() {
    let home = temp_home("aws");
    std::fs::create_dir_all(home.join(".aws")).unwrap();
    std::fs::write(
        home.join(".aws/config"),
        "[default]\nregion = us-east-1\n\n[profile work]\n# comment\nregion = sa-east-1\noutput = json\n",
    )
    .unwrap();
    let home_text = home.display().to_string();
    assert_eq!(render(&Aws, &[("HOME", &home_text)]), None);
    assert_eq!(
        render(&Aws, &[("HOME", &home_text), ("AWS_PROFILE", "work")]).as_deref(),
        Some("work sa-east-1")
    );
    assert_eq!(
        render(
            &Aws,
            &[("HOME", &home_text), ("AWS_DEFAULT_PROFILE", "default")]
        )
        .as_deref(),
        Some("default us-east-1")
    );
    assert_eq!(
        render(
            &Aws,
            &[
                ("AWS_VAULT", "vault"),
                ("AWS_PROFILE", "work"),
                ("AWS_REGION", "eu-west-1")
            ]
        )
        .as_deref(),
        Some("vault eu-west-1")
    );
    assert_eq!(render(&Aws, &[("AWS_PROFILE", "x")]).as_deref(), Some("x"));
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn gcloud_project_of_active_config() {
    let home = temp_home("gcloud");
    let dir = home.join(".config/gcloud");
    std::fs::create_dir_all(dir.join("configurations")).unwrap();
    std::fs::write(dir.join("active_config"), "work\n").unwrap();
    std::fs::write(
        dir.join("configurations/config_work"),
        "[core]\naccount = me@example.com\nproject = billing-prod\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("configurations/config_other"),
        "[core]\nproject = other\n",
    )
    .unwrap();
    let home_text = home.display().to_string();
    assert_eq!(
        render(&Gcloud, &[("HOME", &home_text)]).as_deref(),
        Some("billing-prod")
    );
    assert_eq!(
        render(
            &Gcloud,
            &[
                ("HOME", &home_text),
                ("CLOUDSDK_ACTIVE_CONFIG_NAME", "other")
            ]
        )
        .as_deref(),
        Some("other")
    );
    assert_eq!(
        render(&Gcloud, &[("CLOUDSDK_CORE_PROJECT", "env-proj")]).as_deref(),
        Some("env-proj")
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn shown_only_on_their_commands() {
    assert!(Kube.show_on_command().contains(&"kubectl"));
    assert!(Aws.show_on_command().contains(&"terraform"));
    assert!(Gcloud.show_on_command().contains(&"gsutil"));
}
