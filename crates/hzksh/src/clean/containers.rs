//! Docker and Podman: what their own `system df` says no container uses,
//! and, where that does not answer, what their folders take.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::{Action, Group, Item, MIN_BYTES, Scan, docker_size, json_field, size_of, words};

impl Scan<'_> {
    pub(super) fn containers(&self, hints: &mut Vec<String>) -> Vec<Item> {
        let data = self.data_home();
        let mut items = self.docker(&data, hints);
        items.extend(self.podman(&data));
        items.extend(self.container_logs(&data));
        items
    }

    /// `docker system df`: what no container uses.
    fn docker(&self, data: &Path, hints: &mut Vec<String>) -> Vec<Item> {
        // `podman-docker` answers as `docker` too: Podman's lines cover it.
        if !(self.has)("docker")
            || ((self.has)("podman")
                && (self.output)(&["docker", "--version"])
                    .is_some_and(|text| text.contains("podman")))
        {
            return Vec::new();
        }
        let Some(text) = (self.output)(&["docker", "system", "df", "--format", "{{json .}}"])
        else {
            // The reason is on stderr, which only a shell hands over.
            if (self.output)(&["sh", "-c", "docker version 2>&1; true"])
                .is_some_and(|text| text.contains("permission denied"))
            {
                let sudo = self.elevator_word();
                hints.push(format!(
                    "Docker needs {sudo} here: `{sudo} hzksh clean` or add yourself to the docker group"
                ));
            }
            return [
                ("Docker's data in /var/lib/docker", self.root.join("var/lib/docker")),
                ("rootless Docker's data in ~/.local/share/docker", data.join("docker")),
            ]
            .into_iter()
            .filter_map(|(what, folder)| {
                unanswered(
                    what,
                    &folder,
                    "with the daemon running, `docker system df` says what can go; never delete this folder by hand",
                )
            })
            .collect();
        };
        let mut items = Vec::new();
        for line in text.lines() {
            let (Some(kind), Some(reclaimable)) =
                (json_field(line, "Type"), json_field(line, "Reclaimable"))
            else {
                continue;
            };
            let Some(bytes) = docker_size(&reclaimable) else {
                continue;
            };
            let (what, command, note): (&str, &[&str], Option<&str>) = match kind.as_str() {
                "Images" => (
                    "images no container uses",
                    &["docker", "image", "prune", "-a", "-f"],
                    None,
                ),
                "Containers" => (
                    "stopped containers",
                    &["docker", "container", "prune", "-f"],
                    None,
                ),
                "Local Volumes" => (
                    "volumes no container uses",
                    &["docker", "volume", "prune", "-a", "-f"],
                    Some("their data goes with them"),
                ),
                "Build Cache" => ("build cache", &["docker", "builder", "prune", "-f"], None),
                _ => continue,
            };
            items.push(line_item(what.to_owned(), bytes, command, note));
        }
        items
    }

    fn podman(&self, data: &Path) -> Vec<Item> {
        if !(self.has)("podman") {
            return Vec::new();
        }
        let Some(text) = (self.output)(&[
            "podman",
            "system",
            "df",
            "--format",
            "{{.Type}}\t{{.Reclaimable}}",
        ]) else {
            return unanswered(
                "Podman's storage in ~/.local/share/containers/storage",
                &data.join("containers/storage"),
                "`podman system df` did not answer; `podman system prune` removes what no container uses",
            )
            .into_iter()
            .collect();
        };
        text.lines()
            .filter_map(|line| {
                let (kind, reclaimable) = line.split_once('\t')?;
                let (what, command, note): (&str, &[&str], Option<&str>) = match kind.trim() {
                    "Images" => (
                        "images no container uses (podman)",
                        &["podman", "image", "prune", "-a", "-f"],
                        None,
                    ),
                    "Containers" => (
                        "stopped containers (podman)",
                        &["podman", "container", "prune", "-f"],
                        None,
                    ),
                    "Local Volumes" => (
                        "volumes no container uses (podman)",
                        &["podman", "volume", "prune", "-f"],
                        Some("their data goes with them"),
                    ),
                    _ => return None,
                };
                Some(line_item(
                    what.to_owned(),
                    docker_size(reclaimable)?,
                    command,
                    note,
                ))
            })
            .collect()
    }

    /// Big `*-json.log` files of containers; only said, never truncated.
    fn container_logs(&self, data: &Path) -> Option<Item> {
        if !(self.has)("docker") {
            return None;
        }
        let bytes: u64 = [
            self.root.join("var/lib/docker/containers"),
            data.join("docker/containers"),
        ]
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten())
        .filter_map(|container| std::fs::read_dir(container.path()).ok())
        .flat_map(|files| files.flatten())
        .filter(|file| file.file_name().to_string_lossy().ends_with("-json.log"))
        .filter_map(|file| Some(file.metadata().ok()?.blocks() * 512))
        .filter(|bytes| *bytes >= MIN_BYTES)
        .sum();
        Some(advice(
            "container logs",
            bytes,
            r#"rotate them: add {"log-opts": {"max-size": "10m"}} to /etc/docker/daemon.json and restart Docker; containers made after that use it"#,
        ))
    }
}

/// A folder of a tool that did not say what of it can go.
fn unanswered(what: &str, folder: &Path, steps: &str) -> Option<Item> {
    std::fs::read_dir(folder).ok()?;
    Some(advice(what, size_of(folder).0, steps))
}

fn advice(what: &str, bytes: u64, steps: &str) -> Item {
    Item {
        group: Group::Docker,
        what: what.to_owned(),
        bytes,
        idle_days: None,
        action: Action::Advice(steps.to_owned()),
        note: None,
        current: false,
    }
}

fn line_item(what: String, bytes: u64, command: &[&str], note: Option<&str>) -> Item {
    Item {
        group: Group::Docker,
        what,
        bytes,
        idle_days: None,
        action: Action::Run(words(command)),
        note: note.map(str::to_owned),
        current: false,
    }
}
