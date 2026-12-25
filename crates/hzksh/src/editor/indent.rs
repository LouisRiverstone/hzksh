//! Enter inside an unfinished `if`, `for`, `while`, `case` or `{` opens the
//! next line indented by the blocks still open, and a line that starts
//! with `fi`, `done`, `else` and the like moves one level out.
//!
//! The editor inserts a bare newline when the line is incomplete and has
//! no hook to change it. So Enter is bound to a [`LineFix`] that moves the
//! line out, then Enter, then a [`LineFix`] that indents the new line.
//! These are menus that never show: they read the line as it is at that
//! moment. When Enter runs the line the editor stops before the second;
//! when Enter picks from the completion menu, the first is skipped (a
//! menu is open) and the second finds no newline before the cursor.

/// The name of the [`LineFix`] run before Enter.
pub const DEDENT_MENU: &str = "hzksh_dedent";
/// The name of the [`LineFix`] run after Enter.
pub const INDENT_MENU: &str = "hzksh_indent";

/// One level of indentation.
const INDENT: &str = "  ";

/// How many `if`, `case`, `do` and `{` blocks are still open in `text`.
/// Quotes, escapes, comments and heredoc bodies are skipped; a word counts
/// only where a command starts (`echo if` opens nothing). `None` when
/// `text` ends inside a quote or a heredoc body, where spaces are content.
///
/// shortcut: words, not the parser. Upgrade to the parser's own nesting if
/// it ever misleads.
pub fn block_depth(text: &str) -> Option<usize> {
    let mut depth: usize = 0;
    // Open `((`, where `<<` is a shift, not a heredoc.
    let mut arithmetic: usize = 0;
    // Delimiters of the heredocs whose bodies start at the next line, each
    // with whether leading tabs are stripped (`<<-`).
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    let mut at_command = true;
    let mut word = String::new();
    let mut chars = text.chars().peekable();
    let mut finish = |word: &mut String, at_command: &mut bool| {
        if word.is_empty() {
            return;
        }
        let keyword = *at_command;
        match word.as_str() {
            "if" | "case" | "do" | "{" if keyword => depth += 1,
            "fi" | "esac" | "done" | "}" if keyword => depth = depth.saturating_sub(1),
            _ => {}
        }
        // After these the next word starts a command too.
        *at_command = keyword
            && matches!(
                word.as_str(),
                "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "{" | "!" | "time"
            );
        word.clear();
    };
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                word.push(c);
                chars.next();
            }
            '\'' | '"' | '`' => {
                // `$'it\'s'` has escapes, a plain `'...'` has none.
                let escapes = c != '\'' || word.ends_with('$');
                word.push(c);
                let mut escaped = false;
                loop {
                    let inner = chars.next()?;
                    if escapes && !escaped && inner == '\\' {
                        escaped = true;
                        continue;
                    }
                    if inner == c && !escaped {
                        break;
                    }
                    escaped = false;
                }
            }
            '<' if arithmetic == 0 && chars.peek() == Some(&'<') => {
                chars.next();
                finish(&mut word, &mut at_command);
                if chars.next_if_eq(&'<').is_none() {
                    let strip = chars.next_if_eq(&'-').is_some();
                    heredocs.extend(delimiter(&mut chars).map(|word| (word, strip)));
                }
            }
            '(' if chars.next_if_eq(&'(').is_some() => {
                arithmetic += 1;
                finish(&mut word, &mut at_command);
                at_command = true;
            }
            ')' if arithmetic > 0 && chars.next_if_eq(&')').is_some() => {
                arithmetic -= 1;
                finish(&mut word, &mut at_command);
                at_command = true;
            }
            '#' if word.is_empty() => while chars.next_if(|&inner| inner != '\n').is_some() {},
            ' ' | '\t' => finish(&mut word, &mut at_command),
            '\n' | ';' | '&' | '|' | '(' | ')' => {
                finish(&mut word, &mut at_command);
                at_command = true;
                if c == '\n' {
                    for (end, strip) in heredocs.drain(..) {
                        skip_body(&mut chars, &end, strip)?;
                    }
                }
            }
            _ => word.push(c),
        }
    }
    finish(&mut word, &mut at_command);
    heredocs.is_empty().then_some(depth)
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// The word after `<<`, without its quotes and escapes.
fn delimiter(chars: &mut Chars<'_>) -> Option<String> {
    while chars.next_if(|&c| c == ' ' || c == '\t').is_some() {}
    let mut word = String::new();
    while let Some(c) = chars.next_if(|&c| !" \t\n;&|<>()".contains(c)) {
        match c {
            '\'' | '"' => {}
            '\\' => word.extend(chars.next()),
            _ => word.push(c),
        }
    }
    (!word.is_empty()).then_some(word)
}

/// Moves past a heredoc body and its terminator line; `None` when the text
/// ends first.
fn skip_body(chars: &mut Chars<'_>, end: &str, strip: bool) -> Option<()> {
    loop {
        let mut line = String::new();
        let ended = loop {
            match chars.next() {
                Some('\n') => break true,
                Some(c) => line.push(c),
                None => break false,
            }
        };
        let found = match strip {
            true => line.trim_start_matches('\t'),
            false => &line,
        };
        if found == end {
            return Some(());
        }
        if !ended {
            return None;
        }
    }
}

/// Words that close a block, or start its next part, and so sit one
/// level out.
fn closes(line: &str) -> bool {
    let first = line.split([' ', '\t', ';']).next().unwrap_or_default();
    matches!(
        first,
        "fi" | "done" | "esac" | "}" | "else" | "elif" | "then"
    )
}

/// What a fix makes of the text: the new text and the cursor in it.
type Fixed = Option<(String, usize)>;

/// Before Enter: the line under the cursor moves one level out when it
/// starts with `fi`, `done`, `else` and the like. The first line stays.
pub fn dedent_line(text: &str, cursor: usize) -> Fixed {
    let start = text.get(..cursor)?.rfind('\n')? + 1;
    let end = text[start..].find('\n').map_or(text.len(), |at| start + at);
    let line = &text[start..end];
    let body = line.trim_start_matches([' ', '\t']);
    if !closes(body) {
        return None;
    }
    let outer = INDENT.repeat(block_depth(&text[..start])?.saturating_sub(1));
    let old = line.len() - body.len();
    if old == outer.len() {
        return None;
    }
    let mut changed = text.to_owned();
    changed.replace_range(start..start + old, &outer);
    let moved = (cursor.max(start + old) + outer.len()).saturating_sub(old);
    Some((changed, moved))
}

/// After Enter: a line just opened at `cursor` gets the indent of the
/// blocks still open. Nothing unless the text before the cursor ends with
/// the newline Enter put there.
pub fn indent_new_line(text: &str, cursor: usize) -> Fixed {
    let before = text.get(..cursor)?;
    if !before.ends_with('\n') {
        return None;
    }
    let indent = INDENT.repeat(block_depth(before)?);
    if indent.is_empty() {
        return None;
    }
    let mut changed = text.to_owned();
    changed.insert_str(cursor, &indent);
    Some((changed, cursor + indent.len()))
}

/// The Enter binding: move the line out, Enter, indent the new line.
pub fn enter_event() -> reedline::ReedlineEvent {
    use reedline::ReedlineEvent;
    ReedlineEvent::Multiple(vec![
        ReedlineEvent::Menu(DEDENT_MENU.to_owned()),
        ReedlineEvent::Enter,
        ReedlineEvent::Menu(INDENT_MENU.to_owned()),
    ])
}

/// A menu that never shows and only applies `fix` to the line when it is
/// opened (see the module).
pub struct LineFix {
    settings: reedline::MenuSettings,
    active: bool,
    fix: fn(&str, usize) -> Fixed,
}

impl LineFix {
    pub fn dedent() -> LineFix {
        LineFix::new(DEDENT_MENU, dedent_line)
    }

    pub fn indent() -> LineFix {
        LineFix::new(INDENT_MENU, indent_new_line)
    }

    fn new(name: &str, fix: fn(&str, usize) -> Fixed) -> LineFix {
        LineFix {
            settings: reedline::MenuSettings::default().with_name(name),
            active: false,
            fix,
        }
    }
}

impl reedline::Menu for LineFix {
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
        self.handle_menu_event(&event);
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
        self.active = false;
        let cursor = editor.line_buffer().insertion_point();
        let Some((changed, at)) = (self.fix)(editor.get_buffer(), cursor) else {
            return;
        };
        editor.edit_buffer(
            |buffer| {
                buffer.set_buffer(changed);
                buffer.set_insertion_point(at);
            },
            reedline::UndoBehavior::CreateUndoPoint,
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_blocks_are_counted_where_commands_start() {
        let cases = [
            ("if true; then", 1),
            ("for x in a b; do", 1),
            ("while read l; do\n  if [ -n \"$l\" ]; then", 2),
            ("while read l; do\n  if x; then\n    echo\n  fi", 1),
            ("f() {", 1),
            ("case $x in\n  a)", 1),
            ("case $x in\n  a) echo;;\nesac", 0),
            ("echo if do {", 0),
            ("echo 'if true; then'", 0),
            ("echo \"do\" # if", 0),
            ("echo ${x} {a,b}", 0),
            ("if x; then echo; fi", 0),
            ("done fi }", 0),
            ("! if x; then", 1),
            ("{ echo; }", 0),
        ];
        for (text, depth) in cases {
            assert_eq!(block_depth(text), Some(depth), "{text:?}");
        }
    }

    /// Enter at the end of `text`, the way the binding runs it.
    fn enter(text: &str) -> String {
        let (text, cursor) = dedent_line(text, text.len()).unwrap_or((text.to_owned(), text.len()));
        let mut opened = text[..cursor].to_owned();
        opened.push('\n');
        opened.push_str(&text[cursor..]);
        let (indented, at) =
            indent_new_line(&opened, cursor + 1).unwrap_or((opened.clone(), cursor + 1));
        assert_eq!(at, indented.len(), "{indented:?}");
        indented
    }

    #[test]
    fn only_a_fresh_line_inside_a_block_is_indented() {
        assert_eq!(enter("for x in a b; do"), "for x in a b; do\n  ");
        assert_eq!(
            enter("if a; then\n  for x in y; do"),
            "if a; then\n  for x in y; do\n    "
        );
        // Enter picked a completion: no newline before the cursor.
        assert_eq!(indent_new_line("if gi", 5), None);
        assert_eq!(enter("echo a"), "echo a\n");
        // Enter in the middle of the text indents the line it opens.
        let (middle, at) = indent_new_line("if a; then\n\nfi", 11).unwrap();
        assert_eq!((middle.as_str(), at), ("if a; then\n  \nfi", 13));
    }

    #[test]
    fn closing_words_move_their_line_one_level_out() {
        assert_eq!(
            enter("if a; then\n  for x in y; do\n    echo\n    done"),
            "if a; then\n  for x in y; do\n    echo\n  done\n  "
        );
        assert_eq!(
            enter("if a; then\n  echo\n  fi"),
            "if a; then\n  echo\nfi\n"
        );
        assert_eq!(
            enter("if a; then\n  echo\n  else"),
            "if a; then\n  echo\nelse\n  "
        );
        assert_eq!(enter("f() {\n  echo\n  }"), "f() {\n  echo\n}\n");
        // Already in place, or on the first line: nothing moves.
        assert_eq!(dedent_line("if a; then\n  echo\nfi", 20), None);
        assert_eq!(dedent_line("fi", 2), None);
        // The cursor keeps its place in the moved line.
        let (moved, at) = dedent_line("if a; then\n    fi x", 17).unwrap();
        assert_eq!((moved.as_str(), &moved[at..]), ("if a; then\nfi x", " x"));
    }

    #[test]
    fn heredoc_bodies_and_open_quotes_are_left_as_typed() {
        for text in [
            "for f in *; do cat > \"$f\" <<EOF",
            "if x; then cat <<-'END'\n\tdone",
            "f() {\n  cat <<A <<B\nA",
            "for x in y; do\n  git commit -m \"subject",
            "if a; then\n  echo 'one",
        ] {
            assert_eq!(enter(text), format!("{text}\n"));
        }
        // A closing word inside a string or a body is not moved.
        assert_eq!(dedent_line("if a; then\n  echo '\n  done", 24), None);
        assert_eq!(dedent_line("if a; then\n  cat <<E\n  fi", 25), None);
        // After the body and the terminator the block counts again.
        assert_eq!(
            enter("for x in y; do\n  cat <<E\nbody\nE"),
            "for x in y; do\n  cat <<E\nbody\nE\n  "
        );
        // `<<<` and an arithmetic shift open no body.
        assert_eq!(
            enter("for x in y; do cat <<<$x"),
            "for x in y; do cat <<<$x\n  "
        );
        assert_eq!(enter("if ((1 << 2)); then"), "if ((1 << 2)); then\n  ");
        assert_eq!(
            enter("if a; then echo $'it\\'s'"),
            "if a; then echo $'it\\'s'\n  "
        );
    }
}
