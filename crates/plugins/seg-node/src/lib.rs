//! `node` prompt segment: the Node.js version inside a JS project, read from
//! the nvm install path, a nodenv/asdf pin, or `node --version` (cached).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use hzksh_api::PromptCtx;
use hzksh_lang_common::managers::NODENV;
use hzksh_lang_common::{binary, managed_version};

/// `~/.nvm/versions/node/v22.1.0/bin/node` → `22.1.0`.
pub fn nvm_version(node: &Path) -> Option<String> {
    let dir = node.parent()?.parent()?;
    let is_nvm = dir.parent()?.ends_with("versions/node");
    let name = dir.file_name()?.to_string_lossy();
    is_nvm.then(|| name.trim_start_matches('v').to_owned())
}

fn node_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let node = binary(ctx, "node")?;
    if let Some(version) = nvm_version(&node) {
        return Some(version);
    }
    managed_version(ctx, "node", Some(&NODENV), "nodejs", &["--version"])
}

hzksh_lang_common::lang_plugin!(
    "node",
    "\u{e718}",
    70,
    ["package.json", ".nvmrc", ".node-version"],
    [],
    node_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, fake_binary, segment_text, temp};

    use super::*;

    #[test]
    fn nvm_versions_come_from_the_install_path() {
        let node = Path::new("/home/u/.nvm/versions/node/v22.1.0/bin/node");
        assert_eq!(nvm_version(node).as_deref(), Some("22.1.0"));
        assert_eq!(nvm_version(Path::new("/usr/bin/node")), None);
    }

    #[test]
    fn asdf_shims_read_tool_versions() {
        let root = temp("node-asdf");
        let home = root.join("home");
        let shims = home.join(".asdf/shims");
        fake_binary(&shims.join("node"));
        let project = root.join("web");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join(".tool-versions"),
            "# pins\nnodejs 20.11.0\npython 3.12.1\n",
        )
        .unwrap();
        let path = shims.display().to_string();
        let home_text = home.display().to_string();
        let env = [("PATH", path.as_str()), ("HOME", home_text.as_str())];
        let dir = dir_ctx(&[(&project, &["package.json", ".tool-versions"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &env).as_deref(),
            Some("20.11.0")
        );
        let mut with_env = env.to_vec();
        with_env.push(("ASDF_NODEJS_VERSION", "18.0.0"));
        assert_eq!(
            segment_text(&plugin(), &dir, &with_env).as_deref(),
            Some("18.0.0")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_only_in_js_projects() {
        assert!(!applies_with(&plugin(), &["notes.txt"]));
        assert!(applies_with(&plugin(), &["package.json"]));
    }
}
