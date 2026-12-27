//! npm, bun, pnpm, yarn: subcommands and the `scripts` of the nearest
//! `package.json` after `run` (or directly, where the manager allows it).
//! npx, bunx, pnpx and `pnpm dlx`: the programs in `node_modules/.bin`.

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

pub const RUNNERS: [&str; 3] = ["npx", "bunx", "pnpx"];

/// Names in every `node_modules/.bin` from `dir` upwards.
fn bins(dir: &Path) -> Vec<Candidate> {
    let mut names: Vec<String> = dir
        .ancestors()
        .filter_map(|d| std::fs::read_dir(d.join("node_modules/.bin")).ok())
        .flat_map(|entries| entries.flatten())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    names.dedup();
    names.into_iter().map(Candidate::new).collect()
}

/// The program to run is the first word that is not an option.
fn first_argument(ctx: &CompletionCtx<'_>, from: usize) -> bool {
    !ctx.current_word().starts_with('-')
        && ctx
            .words
            .get(from..ctx.current)
            .is_some_and(|before| before.iter().all(|w| w.starts_with('-')))
}

pub struct Runner;

impl Completer for Runner {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        Ok(match first_argument(ctx, 1) {
            true => bins(ctx.cwd),
            false => Vec::new(),
        })
    }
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
        if self.0 == "pnpm" && ctx.words[1] == "dlx" && first_argument(ctx, 2) {
            return Ok(bins(ctx.cwd));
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
    fn runners_offer_the_local_programs() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-npxcomp-{}", std::process::id())),
        );
        let inner = dir.join("src/deep");
        std::fs::create_dir_all(&inner).unwrap();
        for bin in ["node_modules/.bin/tsc", "src/node_modules/.bin/vite"] {
            std::fs::create_dir_all(dir.join(bin).parent().unwrap()).unwrap();
            std::fs::write(dir.join(bin), "").unwrap();
        }
        let complete = |completer: &dyn Completer, words: &[&str]| -> Vec<String> {
            let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
            let ctx = CompletionCtx {
                words: &words,
                current: words.len() - 1,
                cwd: &inner,
            };
            completer
                .complete(&ctx)
                .unwrap()
                .into_iter()
                .map(|c| c.value)
                .collect()
        };
        assert_eq!(complete(&Runner, &["npx", ""]), ["tsc", "vite"]);
        assert_eq!(complete(&Runner, &["bunx", "--bun", "t"]), ["tsc", "vite"]);
        assert!(complete(&Runner, &["npx", "tsc", ""]).is_empty());
        let pnpm = PackageManager("pnpm");
        assert_eq!(complete(&pnpm, &["pnpm", "dlx", ""]), ["tsc", "vite"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scripts_from_the_nearest_package_json() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-npmcomp-{}", std::process::id())),
        );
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
