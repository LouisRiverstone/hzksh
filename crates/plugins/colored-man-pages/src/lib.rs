//! `colored-man-pages`: colors for bold, underline and standout in `man`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::ui::{Colors, Role};
use hzksh_api::{Plugin, PluginConfig, PluginError, Registry};

/// Colors for bold, underline and standout in `less`, which is how `man`
/// shows pages: headings and options in the theme's accent, arguments in
/// its string color, the status line on its selection background. Read
/// from the shell's `HZKSH_COLOR_*` when `man` runs, so a theme change
/// shows on the next page.
fn man_env() -> String {
    let sgr = |role: Role, extra: &str| {
        format!(
            "$'\\e['\"{extra}${{{}:-{}}}\"m",
            role.var(),
            Colors::fallback().sgr(role)
        )
    };
    let reset = "$'\\e[0m'";
    format!(
        "LESS_TERMCAP_mb={} LESS_TERMCAP_md={} LESS_TERMCAP_me={reset} \
         LESS_TERMCAP_so={}{} LESS_TERMCAP_se={reset} LESS_TERMCAP_us={} \
         LESS_TERMCAP_ue={reset} GROFF_NO_SGR=1 PAGER=less",
        sgr(Role::Error, "1;"),
        sgr(Role::Accent, "1;"),
        sgr(Role::Accent, ""),
        sgr(Role::Selection, ""),
        sgr(Role::String, ""),
    )
}

pub struct ColoredManPages;

impl Plugin for ColoredManPages {
    fn name(&self) -> &'static str {
        "colored-man-pages"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        for command in ["man", "dman", "debman"] {
            registry.alias(command, &format!("{} {command}", man_env()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn man_reads_the_theme_variables() {
        let env = man_env();
        assert!(env.contains("LESS_TERMCAP_md=$'\\e['\"1;${HZKSH_COLOR_ACCENT:-38;5;39}\"m"));
        assert!(env.contains("${HZKSH_COLOR_SELECTION:-48;5;236}"));
        assert!(env.ends_with("PAGER=less"));
    }
}
