//! Tab inside a snippet goes to its next blank (see [`crate::snippets`]).
//!
//! Tab is bound to [`NextBlank`], a menu that never shows, then to the
//! completion menu. With a snippet in the line, `NextBlank` selects the
//! next blank and stays open, so the completion menu does not open; the
//! `MenuNext` that follows reaches it and closes it. Without one it closes
//! at once and Tab completes as always.

use std::sync::{Arc, Mutex};

use crate::snippets::{Jump, Session};

/// The name of [`NextBlank`].
pub const SNIPPET_MENU: &str = "hzksh_snippet";

/// The snippet being filled in, shared by Alt+S and Tab.
pub type Slot = Arc<Mutex<Option<Session>>>;

pub struct NextBlank {
    settings: reedline::MenuSettings,
    active: bool,
    slot: Slot,
}

impl NextBlank {
    pub fn new(slot: Slot) -> NextBlank {
        NextBlank {
            settings: reedline::MenuSettings::default().with_name(SNIPPET_MENU),
            active: false,
            slot,
        }
    }

    /// Selects the next blank; `false` when there is no snippet to walk.
    fn jump(&self, editor: &mut reedline::Editor) -> bool {
        let Ok(mut slot) = self.slot.lock() else {
            return false;
        };
        let Some(session) = slot.as_mut() else {
            return false;
        };
        let cursor = editor.line_buffer().insertion_point();
        let (start, end) = match session.next(editor.get_buffer(), cursor) {
            Jump::Lost => {
                *slot = None;
                return false;
            }
            Jump::Done(at) => {
                *slot = None;
                (at, at)
            }
            Jump::Blank(start, end) => (start, end),
        };
        editor.edit_buffer(
            |buffer| {
                buffer.set_insertion_point(end);
                buffer.set_selection_anchor((start < end).then_some(start));
            },
            reedline::UndoBehavior::CreateUndoPoint,
        );
        true
    }
}

impl reedline::Menu for NextBlank {
    fn settings(&self) -> &reedline::MenuSettings {
        &self.settings
    }
    fn is_active(&self) -> bool {
        self.active
    }
    fn set_active(&mut self, active: bool) {
        self.active = active;
    }
    fn clear_input(&mut self) {}
    fn menu_event(&mut self, event: reedline::MenuEvent) {
        match event {
            // The `MenuNext` after it in the Tab binding.
            reedline::MenuEvent::NextElement => self.active = false,
            event => self.handle_menu_event(&event),
        }
    }
    fn can_quick_complete(&self) -> bool {
        true
    }
    fn can_partially_complete(
        &mut self,
        _: bool,
        _: &mut reedline::Editor,
        _: &mut dyn reedline::Completer,
    ) -> bool {
        false
    }
    fn update_values(&mut self, editor: &mut reedline::Editor, _: &mut dyn reedline::Completer) {
        self.active = self.jump(editor);
    }
    fn reset_position(&mut self) {}
    fn update_working_details(
        &mut self,
        _: &mut reedline::Editor,
        _: &mut dyn reedline::Completer,
        _: &reedline::Painter,
    ) {
    }
    fn replace_in_buffer(&self, _: &mut reedline::Editor) {}
    fn menu_required_lines(&self, _: u16) -> u16 {
        0
    }
    fn menu_string(&self, _: u16, _: bool) -> String {
        String::new()
    }
    fn min_rows(&self) -> u16 {
        0
    }
    fn get_values(&self) -> &[reedline::Suggestion] {
        &[]
    }
}
