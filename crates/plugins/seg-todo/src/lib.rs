//! `todo` prompt segment: how many open tasks a todo.txt file holds (lines
//! not marked done with `x `). The file is `TODO_FILE`, else `todo.txt` in
//! `TODO_DIR`, `~/.todo` or `~`. Hidden when there is none.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use std::path::PathBuf;

use hzksh_seg_common::{env, home};

pub struct Todo;

fn todo_file(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    if let Some(file) = env(ctx, "TODO_FILE") {
        return Some(PathBuf::from(file));
    }
    let home = home(ctx);
    let dirs = [
        env(ctx, "TODO_DIR").map(PathBuf::from),
        home.as_ref().map(|h| h.join(".todo")),
        home,
    ];
    dirs.into_iter()
        .flatten()
        .map(|dir| dir.join("todo.txt"))
        .find(|file| file.is_file())
}

/// Lines that are tasks and not done.
pub fn open_tasks(text: &str) -> usize {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("x "))
        .count()
}

impl Segment for Todo {
    fn name(&self) -> &'static str {
        "todo"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        todo_file(ctx).is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let count = todo_file(ctx)
            .and_then(|file| std::fs::read_to_string(file).ok())
            .map(|text| open_tasks(&text))
            .filter(|count| *count > 0);
        Ok(count.map(|count| SegmentOut::new(count.to_string(), 110).icon("\u{f046}")))
    }
}

hzksh_seg_common::segment_plugin!("todo", Todo);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::{render, temp};

    use super::*;

    #[test]
    fn counts_open_tasks() {
        let text = "(A) call mom\nx 2024-01-02 pay rent\n\nbuy milk +home\n";
        assert_eq!(open_tasks(text), 2);
        let dir = temp("todo");
        std::fs::write(dir.join("todo.txt"), text).unwrap();
        let dir_text = dir.display().to_string();
        assert_eq!(
            render(&Todo, &[("TODO_DIR", &dir_text)]).as_deref(),
            Some("2")
        );
        assert_eq!(render(&Todo, &[("HOME", "/nonexistent")]), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
