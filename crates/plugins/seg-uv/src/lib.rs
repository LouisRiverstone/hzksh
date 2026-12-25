//! `uv` prompt segment: the name and version of a Python project managed by
//! uv (it has `uv.lock`), read from `pyproject.toml`. No program is run.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_seg_common::{ini_value, toml_string};

/// `name version` of the project in `pyproject.toml`, from `[project]` or
/// `[tool.poetry]`; just the name when there is no version.
pub fn project(text: &str, sections: &[&str]) -> Option<String> {
    let field = |key: &str| {
        sections.iter().find_map(|section| {
            let value = ini_value(text, section, key)?;
            let value = toml_string(&value)?;
            (!value.is_empty()).then_some(value)
        })
    };
    let name = field("name")?;
    Some(match field("version") {
        Some(version) => format!("{name} {version}"),
        None => name,
    })
}

fn read_project(ctx: &PromptCtx<'_>, sections: &[&str], tool: &str) -> Option<String> {
    let text = ctx
        .dir
        .find_up("pyproject.toml")
        .and_then(|root| std::fs::read_to_string(root.join("pyproject.toml")).ok());
    Some(
        text.and_then(|text| project(&text, sections))
            .unwrap_or_else(|| tool.to_owned()),
    )
}

fn uv_project(ctx: &PromptCtx<'_>) -> Option<String> {
    read_project(ctx, &["project"], "uv")
}

hzksh_lang_common::lang_plugin!("uv", "\u{e73c}", 135, ["uv.lock"], [], uv_project);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn name_and_version_from_pyproject() {
        let text = "[project]\nname = \"api\"\nversion = \"0.3.1\"\n[tool.ruff]\nname = \"x\"\n";
        assert_eq!(project(text, &["project"]).as_deref(), Some("api 0.3.1"));
        assert_eq!(
            project("[project]\nname = 'api'\n", &["project"]).as_deref(),
            Some("api")
        );
        assert!(applies_with(&plugin(), &["uv.lock"]));
        assert!(!applies_with(&plugin(), &["poetry.lock"]));
    }

    #[test]
    fn comments_after_values_are_dropped() {
        let text = "[project]\nname = 'web' # app\nversion = \"1.2.0\"  # bump \"it\"\n";
        assert_eq!(project(text, &["project"]).as_deref(), Some("web 1.2.0"));
    }
}
