//! `bat`: `cat` runs `bat` when it is installed (`batcat` on Debian and
//! Ubuntu), for syntax highlighting, line numbers and git marks. bat itself
//! prints plain text into pipes and files, so `cat a | grep x` still works
//! the same. Without bat, `cat` stays `cat`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{Plugin, PluginConfig, PluginError, Registry, find_program};

/// Debian and Ubuntu ship bat as `batcat`.
const NAMES: [&str; 2] = ["bat", "batcat"];

pub struct Bat;

/// The alias for `cat`, given the bat found in `path_var`. No pager: `cat`
/// prints and returns, as always.
pub fn cat_alias(path_var: &str) -> Option<String> {
    let found = NAMES
        .iter()
        .find(|name| find_program(path_var, name).is_some())?;
    Some(format!("{found} --paging=never"))
}

impl Plugin for Bat {
    fn name(&self) -> &'static str {
        "bat"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        let path_var = std::env::var("PATH").unwrap_or_default();
        if let Some(alias) = cat_alias(&path_var) {
            registry.alias("cat", &alias);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn prefers_bat_then_batcat() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-bat-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.display().to_string();
        assert_eq!(cat_alias(&path), None);
        let make = |name: &str| {
            let file = dir.join(name);
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        make("batcat");
        assert_eq!(cat_alias(&path).as_deref(), Some("batcat --paging=never"));
        make("bat");
        assert_eq!(cat_alias(&path).as_deref(), Some("bat --paging=never"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
