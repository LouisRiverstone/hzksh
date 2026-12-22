//! `vagrant` prompt segment: in a directory with a `Vagrantfile`, the
//! machines Vagrant has created (`.vagrant/machines/<name>/<provider>/id`),
//! read without running `vagrant`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Vagrant;

/// Names of the machines under `project` that have an id: created, running
/// or halted.
pub fn created(project: &Path) -> Vec<String> {
    let Ok(machines) = std::fs::read_dir(project.join(".vagrant/machines")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = machines
        .flatten()
        .filter(|machine| {
            std::fs::read_dir(machine.path())
                .into_iter()
                .flatten()
                .flatten()
                .any(|provider| provider.path().join("id").is_file())
        })
        .map(|machine| machine.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

impl Segment for Vagrant {
    fn name(&self) -> &'static str {
        "vagrant"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.find_up("Vagrantfile").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let names = ctx
            .dir
            .find_up("Vagrantfile")
            .map(created)
            .unwrap_or_default();
        Ok((!names.is_empty()).then(|| SegmentOut::new(names.join(","), 33).icon("\u{2371}")))
    }
}

hzksh_seg_common::segment_plugin!("vagrant", Vagrant);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::temp;

    use super::*;

    #[test]
    fn only_machines_with_an_id_count() {
        let dir = temp("vagrant");
        assert!(created(&dir).is_empty());
        let web = dir.join(".vagrant/machines/web/virtualbox");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("id"), "abc").unwrap();
        std::fs::create_dir_all(dir.join(".vagrant/machines/db/virtualbox")).unwrap();
        assert_eq!(created(&dir), ["web"]);
    }
}
