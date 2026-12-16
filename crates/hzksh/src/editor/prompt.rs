//! Prompt drawn by reedline.
// shortcut: minimal prompt until the lean theme lands (step 7).

use std::borrow::Cow;

use reedline::{Prompt, PromptEditMode, PromptHistorySearch};

pub struct SimplePrompt {
    pub left: String,
    pub ok: bool,
}

impl Prompt for SimplePrompt {
    fn render_prompt_left(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.left)
    }

    fn render_prompt_right(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }

    fn render_prompt_indicator(&self, _: PromptEditMode) -> Cow<'_, str> {
        let color = if self.ok { 76 } else { 196 };
        Cow::Owned(format!("\x1b[38;5;{color}m❯\x1b[0m "))
    }

    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        Cow::Borrowed("∙ ")
    }

    fn render_prompt_history_search_indicator(&self, _: PromptHistorySearch) -> Cow<'_, str> {
        Cow::Borrowed("history: ")
    }
}
