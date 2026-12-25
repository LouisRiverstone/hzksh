//! Shared pieces of the language segments (`seg-node`, `seg-rust`, ...):
//! a language as data ([`Lang`]), the plugin that registers it, version
//! managers, and helpers that read a version from files or run the tool.
//!
//! A language crate declares its plugin with [`lang_plugin!`]:
//!
//! ```ignore
//! hzksh_lang_common::lang_plugin!("go", "\u{e627}", 37, ["go.mod"], ["go"], go_version);
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod managers;
pub mod testing;
mod tools;

use std::path::{Path, PathBuf};

use hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};
pub use tools::{first_version, package_version, run_version, run_version_with};

/// A language segment as data: when it applies and how to read the version.
pub struct Lang {
    pub name: &'static str,
    pub icon: &'static str,
    pub color: u8,
    /// Files whose presence in the cwd or a parent marks a project.
    pub markers: &'static [&'static str],
    /// File extensions in the cwd that also mark a project.
    pub extensions: &'static [&'static str],
    pub version: fn(&PromptCtx<'_>) -> Option<String>,
}

impl Segment for Lang {
    fn name(&self) -> &'static str {
        self.name
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        self.markers.iter().any(|m| ctx.dir.find_up(m).is_some())
            || self.extensions.iter().any(|e| ctx.dir.has_ext_in_cwd(e))
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let version = (self.version)(ctx);
        Ok(version.map(|v| SegmentOut::new(v, self.color).icon(self.icon)))
    }
}

/// Registers one [`Lang`] as a plugin, so each language can be turned off.
pub struct LangPlugin {
    pub lang: fn() -> Lang,
    pub name: &'static str,
}

impl Plugin for LangPlugin {
    fn name(&self) -> &'static str {
        self.name
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.segment((self.lang)());
        Ok(())
    }
}

/// Declares `pub fn plugin() -> LangPlugin` for a language: name, icon,
/// color, project marker files, project file extensions, version reader.
#[macro_export]
macro_rules! lang_plugin {
    ($name:literal, $icon:literal, $color:literal, [$($marker:literal),* $(,)?], [$($ext:literal),* $(,)?], $version:path $(,)?) => {
        /// The plugin of this language's segment.
        pub fn plugin() -> $crate::LangPlugin {
            fn lang() -> $crate::Lang {
                $crate::Lang {
                    name: $name,
                    icon: $icon,
                    color: $color,
                    markers: &[$($marker),*],
                    extensions: &[$($ext),*],
                    version: $version,
                }
            }
            $crate::LangPlugin { lang, name: $name }
        }
    };
}

/// A non-empty environment variable.
pub fn env(ctx: &PromptCtx<'_>, name: &str) -> Option<String> {
    (ctx.env)(name).filter(|value| !value.is_empty())
}

/// `name` on the prompt's `$PATH`. Relative entries (`node_modules/.bin`)
/// are skipped: drawing the prompt must not run a program that came with
/// the folder just entered.
pub fn binary(ctx: &PromptCtx<'_>, name: &str) -> Option<PathBuf> {
    let path = (ctx.env)("PATH")?;
    let absolute: Vec<&str> = path.split(':').filter(|d| d.starts_with('/')).collect();
    hzksh_api::find_program(&absolute.join(":"), name)
}

/// Version of the `name` on `$PATH`: the one its version manager pins when
/// it is a shim, else what `name args` prints (cached per binary).
pub fn managed_version(
    ctx: &PromptCtx<'_>,
    name: &str,
    manager: Option<&managers::Manager>,
    asdf_tool: &str,
    args: &[&str],
) -> Option<String> {
    let path = binary(ctx, name)?;
    if let Some(pin) = managers::pinned(ctx, &path, manager, asdf_tool) {
        return Some(pin);
    }
    ctx.versions
        .get_or_compute(name, &path, &|| first_version(&run_version(&path, args)?))
}

pub fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::managers::{install_dir_version, tool_versions_entry};
    use super::*;

    #[test]
    fn version_extraction() {
        assert_eq!(
            first_version("go version go1.23.4 linux/amd64").as_deref(),
            Some("1.23.4")
        );
        assert_eq!(
            first_version("PHP 8.3.6 (cli) (built: x)").as_deref(),
            Some("8.3.6")
        );
        assert_eq!(
            first_version("rustc 1.99.0 (5f94df478 2026-08-27)").as_deref(),
            Some("1.99.0")
        );
        assert_eq!(first_version("build 42 then 2.0.").as_deref(), Some("2.0"));
        assert_eq!(first_version("no numbers"), None);
    }

    #[test]
    fn package_json_version() {
        let dir = testing::temp("package-version");
        let file = dir.join("package.json");
        std::fs::write(&file, "{\n  \"name\": \"x\",\n  \"version\" : \"5.6.3\"\n}").unwrap();
        assert_eq!(package_version(&file).as_deref(), Some("5.6.3"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn install_paths_name_the_version() {
        assert_eq!(
            install_dir_version(
                Path::new("/h/.rvm/rubies/ruby-3.3.0/bin/ruby"),
                "rubies",
                "ruby-"
            )
            .as_deref(),
            Some("3.3.0")
        );
        assert_eq!(
            install_dir_version(Path::new("/usr/bin/ruby"), "rubies", "ruby-"),
            None
        );
    }

    #[test]
    fn tool_versions_lines() {
        let text = "# pins\nnodejs 20.11.0\npython 3.12.1\n";
        assert_eq!(
            tool_versions_entry(text, "python").as_deref(),
            Some("3.12.1")
        );
        assert_eq!(tool_versions_entry(text, "golang"), None);
    }

    #[test]
    fn a_relative_path_entry_is_not_searched() {
        let dir = testing::temp("relative-path");
        testing::fake_binary(&dir.join("node"));
        let here = std::env::current_dir().unwrap();
        let up = "../".repeat(here.components().count() - 1);
        let relative = format!("{up}{}", dir.to_str().unwrap().trim_start_matches('/'));
        assert!(Path::new(&relative).join("node").is_file());
        let found = |path: &str| {
            testing::with_ctx(&testing::dir_ctx(&[]), &[("PATH", path)], |ctx| {
                binary(ctx, "node")
            })
        };
        assert_eq!(found(&relative), None);
        assert_eq!(found(dir.to_str().unwrap()), Some(dir.join("node")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
