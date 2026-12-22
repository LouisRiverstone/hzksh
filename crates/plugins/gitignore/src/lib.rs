//! `gitignore`: `gi rust,node > .gitignore` writes `.gitignore` rules from
//! templates built into the shell, without the network. `gi list` names
//! them.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod templates;


use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};
pub use templates::TEMPLATES;

pub struct Gitignore;

impl Plugin for Gitignore {
    fn name(&self) -> &'static str {
        "gitignore"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("gi", Gi);
        Ok(())
    }
}

struct Gi;

/// The rules for `names` (`rust,node` or `rust node`), each under its name;
/// `Err` with the names there is no template for.
pub fn rules(names: &[String]) -> Result<String, Vec<String>> {
    let wanted: Vec<String> = names
        .iter()
        .flat_map(|name| name.split(','))
        .map(|name| name.trim().to_lowercase())
        .filter(|name| !name.is_empty())
        .collect();
    let unknown: Vec<String> = wanted
        .iter()
        .filter(|name| !TEMPLATES.iter().any(|(known, _)| known == name))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        return Err(unknown);
    }
    let mut out = String::new();
    for name in &wanted {
        if let Some((_, rules)) = TEMPLATES.iter().find(|(known, _)| known == name) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("### {name} ###\n{rules}"));
        }
    }
    Ok(out)
}

impl Command for Gi {
    fn run(&self, args: &[String], io: &mut Io<'_>, _: &mut dyn Shell) -> Result<i32, PluginError> {
        let names = &args[1.min(args.len())..];
        if names.is_empty() || names == ["list"] {
            let list: Vec<&str> = TEMPLATES.iter().map(|(name, _)| *name).collect();
            writeln!(io.stdout, "{}", list.join(" "))?;
            return Ok(0);
        }
        match rules(names) {
            Ok(text) => io.stdout.write_all(text.as_bytes())?,
            Err(unknown) => {
                writeln!(
                    io.stderr,
                    "gi: no template for {}; `gi list` shows the ones there are",
                    unknown.join(", ")
                )?;
                return Ok(1);
            }
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_are_sorted_and_combine() {
        let names: Vec<&str> = TEMPLATES.iter().map(|(name, _)| *name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
        let text = rules(&["rust,Node".to_owned()]).unwrap();
        assert!(text.starts_with("### rust ###\n/target/\n"));
        assert!(text.contains("\n### node ###\nnode_modules/\n"));
        assert_eq!(
            rules(&["rust".to_owned(), "cobol".to_owned()]),
            Err(vec!["cobol".to_owned()])
        );
    }
}
