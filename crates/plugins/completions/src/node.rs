//! npm, bun, pnpm, yarn: subcommands and the `scripts` of the nearest
//! `package.json` after `run` (or directly, where the manager allows it).

use std::path::Path;

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

pub const MANAGERS: [&str; 4] = ["npm", "bun", "pnpm", "yarn"];

const NPM: &[(&str, &str)] = &[
    ("ci", "Clean install from the lockfile"),
    ("exec", "Run a command from a package"),
    ("init", "Create a package.json"),
    ("install", "Install dependencies"),
    ("link", "Symlink a package folder"),
    ("ls", "List installed packages"),
    ("outdated", "Check for outdated packages"),
    ("publish", "Publish a package"),
    ("run", "Run a script"),
    ("start", "Run the start script"),
    ("test", "Run the test script"),
    ("uninstall", "Remove a package"),
    ("update", "Update packages"),
];

const BUN: &[(&str, &str)] = &[
    ("add", "Add a dependency"),
    ("build", "Bundle files"),
    ("install", "Install dependencies"),
    ("remove", "Remove a dependency"),
    ("run", "Run a script or file"),
    ("test", "Run tests"),
    ("update", "Update dependencies"),
    ("x", "Run a package binary (bunx)"),
];

const PNPM_YARN: &[(&str, &str)] = &[
    ("add", "Add a dependency"),
    ("install", "Install dependencies"),
    ("remove", "Remove a dependency"),
    ("run", "Run a script"),
    ("update", "Update dependencies"),
];

/// `scripts` of the first `package.json` found from `dir` upwards, each
/// with its command as description.
pub fn scripts(dir: &Path) -> Vec<Candidate> {
    let Some(text) = dir
        .ancestors()
        .find_map(|d| std::fs::read_to_string(d.join("package.json")).ok())
    else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(scripts) = json.get("scripts").and_then(|s| s.as_object()) else {
        return Vec::new();
    };
    scripts
        .iter()
        .map(|(name, command)| {
            Candidate::described(name, command.as_str().unwrap_or_default())
                .icon(hzksh_api::icons::KIND_SCRIPT)
        })
        .collect()
}

pub struct PackageManager(pub &'static str);

impl Completer for PackageManager {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current_word().starts_with('-') {
            return Ok(Vec::new());
        }
        if ctx.current == 1 {
            let subcommands = match self.0 {
                "npm" => NPM,
                "bun" => BUN,
                _ => PNPM_YARN,
            };
            let mut found = super::described(subcommands);
            // bun, pnpm and yarn run scripts without `run`.
            if self.0 != "npm" {
                found.extend(scripts(ctx.cwd));
            }
            return Ok(found);
        }
        match ctx.words[1].as_str() {
            "run" | "run-script" if ctx.current == 2 => Ok(scripts(ctx.cwd)),
            _ => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_from_the_nearest_package_json() {
        let dir = std::env::temp_dir().join(format!("hzksh-npmcomp-{}", std::process::id()));
        let inner = dir.join("src/deep");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{"name":"x","scripts":{"dev":"vite","test":"bun test"}}"#,
        )
        .unwrap();
        let words: Vec<String> = ["npm", "run", ""].map(String::from).to_vec();
        let ctx = CompletionCtx {
            words: &words,
            current: 2,
            cwd: &inner,
        };
        let found = PackageManager("npm").complete(&ctx).unwrap();
        assert_eq!(
            found,
            [
                Candidate::described("dev", "vite").icon(hzksh_api::icons::KIND_SCRIPT),
                Candidate::described("test", "bun test").icon(hzksh_api::icons::KIND_SCRIPT)
            ]
        );

        let words: Vec<String> = ["bun", "d"].map(String::from).to_vec();
        let ctx = CompletionCtx {
            words: &words,
            current: 1,
            cwd: &inner,
        };
        let found = PackageManager("bun").complete(&ctx).unwrap();
        assert!(
            found.iter().any(|c| c.value == "dev"),
            "bun runs scripts directly"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
