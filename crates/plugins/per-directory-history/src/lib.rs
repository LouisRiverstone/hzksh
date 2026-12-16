//! `per_directory_history`: a key (`[plugins.per_directory_history] key`,
//! default Ctrl+G) switches the history that Up/Down and the fzf history
//! search walk between every command and those run in the current
//! directory. The `per_directory_history` segment shows `local` while the
//! directory history is on.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{
    HISTORY_SCOPE_VAR, Key, KeyAction, KeyOutcome, LineBuffer, Plugin, PluginConfig, PluginError,
    PromptCtx, Registry, Segment, SegmentOut, Shell, Side,
};

/// Value of [`HISTORY_SCOPE_VAR`] for the directory history.
pub const DIRECTORY: &str = "directory";

pub struct PerDirectoryHistory;

impl Plugin for PerDirectoryHistory {
    fn name(&self) -> &'static str {
        "per_directory_history"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let key = config.str("key", "ctrl-g").parse::<Key>()?;
        registry.bind(key, Toggle);
        registry.segment(Scope);
        Ok(())
    }
}

/// Switches between the two histories.
struct Toggle;

/// The scope after a toggle from `current`.
pub fn toggled(current: Option<&str>) -> Option<&'static str> {
    match current {
        Some(DIRECTORY) => None,
        _ => Some(DIRECTORY),
    }
}

impl KeyAction for Toggle {
    fn act(&self, _: &mut LineBuffer, shell: &mut dyn Shell) -> Result<KeyOutcome, PluginError> {
        match toggled(shell.var(HISTORY_SCOPE_VAR).as_deref()) {
            Some(scope) => shell.set_var(HISTORY_SCOPE_VAR, scope, false),
            None => shell.unset_var(HISTORY_SCOPE_VAR),
        }
        Ok(KeyOutcome::Redraw)
    }
}

/// `local` while the directory history is on.
struct Scope;

impl Segment for Scope {
    fn name(&self) -> &'static str {
        "per_directory_history"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        (ctx.env)(HISTORY_SCOPE_VAR).as_deref() == Some(DIRECTORY)
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok(Some(SegmentOut::new("local", 135).icon("\u{f02d}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_between_the_two_scopes() {
        assert_eq!(toggled(None), Some(DIRECTORY));
        assert_eq!(toggled(Some(DIRECTORY)), None);
        assert_eq!(toggled(Some("global")), Some(DIRECTORY));
    }
}
