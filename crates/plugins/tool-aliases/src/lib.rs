//! `tool-aliases`: short aliases for `kubectl`, `docker`, `npm`, `systemctl`
//! and the distro's package manager. Each group can be turned off:
//!
//! ```toml
//! [plugins.tool-aliases]
//! kubectl = false
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use hzksh_api::{Plugin, PluginConfig, PluginError, Registry};

const KUBECTL: &[(&str, &str)] = &[
    ("k", "kubectl"),
    ("kaf", "kubectl apply -f"),
    ("kga", "kubectl get all"),
    ("kgp", "kubectl get pods"),
    ("kgpw", "kubectl get pods --watch"),
    ("kgpwide", "kubectl get pods -o wide"),
    ("kgs", "kubectl get svc"),
    ("kgd", "kubectl get deployment"),
    ("kgi", "kubectl get ingress"),
    ("kgn", "kubectl get nodes"),
    ("kgns", "kubectl get namespaces"),
    ("kgcm", "kubectl get configmaps"),
    ("kgsec", "kubectl get secret"),
    ("kd", "kubectl describe"),
    ("kdp", "kubectl describe pods"),
    ("kds", "kubectl describe svc"),
    ("kdd", "kubectl describe deployment"),
    ("kdel", "kubectl delete"),
    ("kdelp", "kubectl delete pods"),
    ("kl", "kubectl logs"),
    ("klf", "kubectl logs -f"),
    ("keti", "kubectl exec -t -i"),
    ("kpf", "kubectl port-forward"),
    ("kctx", "kubectl config use-context"),
    ("kcgc", "kubectl config get-contexts"),
    ("kccc", "kubectl config current-context"),
    ("kns", "kubectl config set-context --current --namespace"),
    ("krr", "kubectl rollout restart"),
    ("krs", "kubectl rollout status"),
    ("ksd", "kubectl scale deployment"),
    ("ktop", "kubectl top pods"),
];

const DOCKER: &[(&str, &str)] = &[
    ("dps", "docker ps"),
    ("dpsa", "docker ps -a"),
    ("di", "docker images"),
    ("dex", "docker exec -it"),
    ("dl", "docker logs"),
    ("dlf", "docker logs -f"),
    ("drit", "docker run -it --rm"),
    ("dst", "docker stop"),
    ("drm", "docker rm"),
    ("drmi", "docker rmi"),
    ("dpu", "docker pull"),
    ("dsp", "docker system prune"),
    ("dvls", "docker volume ls"),
    ("dnls", "docker network ls"),
    ("dcup", "docker compose up"),
    ("dcupd", "docker compose up -d"),
    ("dcupb", "docker compose up --build"),
    ("dcdn", "docker compose down"),
    ("dcbuild", "docker compose build"),
    ("dce", "docker compose exec"),
    ("dcr", "docker compose run --rm"),
    ("dcps", "docker compose ps"),
    ("dcl", "docker compose logs"),
    ("dclf", "docker compose logs -f"),
    ("dcrestart", "docker compose restart"),
    ("dcpull", "docker compose pull"),
];

const NPM: &[(&str, &str)] = &[
    ("ni", "npm install"),
    ("nid", "npm install --save-dev"),
    ("nig", "npm install --global"),
    ("nun", "npm uninstall"),
    ("nr", "npm run"),
    ("nrd", "npm run dev"),
    ("nrb", "npm run build"),
    ("nrs", "npm run start"),
    ("nt", "npm test"),
    ("nup", "npm update"),
    ("nout", "npm outdated"),
    ("nls", "npm ls --depth=0"),
    ("nci", "npm ci"),
];

const SYSTEMCTL: &[(&str, &str)] = &[
    ("sc", "systemctl"),
    ("scs", "systemctl status"),
    ("scl", "systemctl list-units"),
    ("scf", "systemctl --failed"),
    ("scstart", "sudo systemctl start"),
    ("scstop", "sudo systemctl stop"),
    ("scr", "sudo systemctl restart"),
    ("scre", "sudo systemctl reload"),
    ("sce", "sudo systemctl enable --now"),
    ("scd", "sudo systemctl disable --now"),
    ("scdr", "sudo systemctl daemon-reload"),
    ("scu", "systemctl --user"),
    ("jf", "journalctl -f"),
    ("jfu", "journalctl -f -u"),
];

const APT: &[(&str, &str)] = &[
    ("agi", "sudo apt install"),
    ("agr", "sudo apt remove"),
    ("agp", "sudo apt purge"),
    ("agu", "sudo apt update"),
    ("agug", "sudo apt upgrade"),
    ("agud", "sudo apt update && sudo apt full-upgrade"),
    ("aga", "sudo apt autoremove"),
    ("acs", "apt search"),
    ("apsh", "apt show"),
    ("alu", "apt list --upgradable"),
];

const DNF: &[(&str, &str)] = &[
    ("dnfi", "sudo dnf install"),
    ("dnfr", "sudo dnf remove"),
    ("dnfu", "sudo dnf upgrade"),
    ("dnfs", "dnf search"),
    ("dnfp", "dnf info"),
    ("dnfl", "dnf list"),
    ("dnfli", "dnf list --installed"),
    ("dnfc", "sudo dnf clean all"),
];

const PACMAN: &[(&str, &str)] = &[
    ("pacin", "sudo pacman -S"),
    ("pacrem", "sudo pacman -Rns"),
    ("pacupg", "sudo pacman -Syu"),
    ("pacss", "pacman -Ss"),
    ("pacsi", "pacman -Si"),
    ("pacqs", "pacman -Qs"),
    ("pacown", "pacman -Qo"),
    ("pacorphans", "pacman -Qtdq"),
];

/// The aliases of the package manager installed under `root` (`/` normally):
/// apt, dnf or pacman, in that order.
pub fn package_manager(
    root: &Path,
) -> Option<(&'static str, &'static [(&'static str, &'static str)])> {
    [("apt", APT), ("dnf", DNF), ("pacman", PACMAN)]
        .into_iter()
        .find(|(name, _)| root.join("usr/bin").join(name).is_file())
}

pub struct ToolAliases;

impl Plugin for ToolAliases {
    fn name(&self) -> &'static str {
        "tool-aliases"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let mut groups: Vec<(&str, &[(&str, &str)])> = vec![
            ("kubectl", KUBECTL),
            ("docker", DOCKER),
            ("npm", NPM),
            ("systemctl", SYSTEMCTL),
        ];
        groups.extend(
            package_manager(Path::new("/")).map(|(_, aliases)| ("package_manager", aliases)),
        );
        for (group, aliases) in groups {
            if !config.bool(group, true) {
                continue;
            }
            for (name, value) in aliases {
                registry.alias(name, value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_turn_off_one_by_one() {
        let table: toml::Table = "kubectl = false".parse().unwrap();
        let mut registry = Registry::default();
        ToolAliases
            .init(&mut registry, &PluginConfig::new(table))
            .unwrap();
        let names: Vec<&str> = registry
            .aliases
            .iter()
            .map(|alias| alias.item.0.as_str())
            .collect();
        assert!(names.contains(&"dps"));
        assert!(!names.contains(&"kgp"));
    }

    #[test]
    fn picks_the_installed_package_manager() {
        let root = std::env::temp_dir().join(format!("hzksh-pm-{}", std::process::id()));
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        assert!(package_manager(&root).is_none());
        std::fs::write(root.join("usr/bin/pacman"), "").unwrap();
        assert_eq!(package_manager(&root).map(|(name, _)| name), Some("pacman"));
        std::fs::write(root.join("usr/bin/dnf"), "").unwrap();
        assert_eq!(package_manager(&root).map(|(name, _)| name), Some("dnf"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn names_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for (name, _) in [KUBECTL, DOCKER, NPM, SYSTEMCTL, APT, DNF, PACMAN].concat() {
            assert!(seen.insert(name), "{name} twice");
        }
    }
}
