//! What the shell's own editing keys do to the line, and the list of every
//! key that is active (`bind --all`, `hzksh keys`).

/// Where Alt+Backspace cuts from: back over one piece of a path
/// (`~/src/app` → `~/src/`), a `/` right before the cursor going with the
/// piece before it, and spaces with the word before them.
pub fn path_piece_start(line: &str, cursor: usize) -> usize {
    let before = &line[..cursor.min(line.len())];
    let mut chars: Vec<(usize, char)> = before.char_indices().collect();
    while chars.last().is_some_and(|(_, c)| c.is_whitespace()) {
        chars.pop();
    }
    if chars.last().is_some_and(|(_, c)| *c == '/') {
        chars.pop();
    }
    while let Some((_, c)) = chars.last() {
        if *c == '/' || c.is_whitespace() || "|;&<>(".contains(*c) {
            break;
        }
        chars.pop();
    }
    chars.last().map_or(0, |(at, c)| at + c.len_utf8())
}

/// Two spaces for each block still open in `text`: `then`, `do`, `{`,
/// `(` and `case ... in` open one; `fi`, `done`, `}`, `)` and `esac` close it.
/// Keywords count only where a command starts (`echo done` closes
/// nothing).
pub fn indent_after(text: &str) -> String {
    let mut depth: usize = 0;
    let mut in_case = false;
    let mut command = true;
    let spaced = text.replace([';', '\n'], " ; ");
    for word in spaced.split_whitespace() {
        let starts = command;
        // `f()` is followed by its body.
        command = matches!(
            word,
            ";" | "&&" | "||" | "|" | "then" | "do" | "else" | "{" | "("
        ) || word.ends_with("()");
        match word {
            "then" | "do" | "{" | "(" if starts => depth += 1,
            "fi" | "done" | "}" | ")" | "esac" if starts => depth = depth.saturating_sub(1),
            "case" if starts => in_case = true,
            "in" if in_case => {
                in_case = false;
                depth += 1;
                command = true;
            }
            _ => {}
        }
    }
    "  ".repeat(depth)
}

/// The shell's own keys, in the order shown by `bind --all`.
pub const SHELL_KEYS: &[(&str, &str)] = &[
    ("tab", "complete; again for the next candidate"),
    ("shift-tab", "previous candidate"),
    (
        "alt-.",
        "insert the last argument of an earlier command (again: one older)",
    ),
    ("alt-e", "edit the line in $VISUAL or $EDITOR"),
    ("alt-h", "help for the command being typed"),
    (
        "alt-enter",
        "new line, indented inside if/for/{, without running",
    ),
    ("alt-backspace", "delete one piece of a path"),
    (
        "ctrl-w",
        "delete the word before the cursor, up to the space",
    ),
    ("ctrl-z", "on an empty line: bring back the stopped job"),
    ("ctrl-_", "undo"),
    ("alt-_", "redo"),
];

/// The editor's own keys in emacs mode (`[editor] mode = "emacs"`).
pub const EDITING_KEYS: &[(&str, &str)] = &[
    ("ctrl-a / ctrl-e", "start / end of the line"),
    ("alt-b / alt-f", "word back / forward"),
    ("ctrl-k / ctrl-u", "delete to the end / to the start"),
    ("ctrl-y", "paste what was deleted"),
    ("ctrl-l", "clear the screen"),
    ("ctrl-c", "drop the line"),
    ("ctrl-d", "on an empty line: exit"),
    ("up / down", "history"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_backspace_takes_one_path_piece() {
        fn cut(line: &str) -> &str {
            &line[..path_piece_start(line, line.len())]
        }
        assert_eq!(cut("cd ~/src/app"), "cd ~/src/");
        assert_eq!(cut("cd ~/src/"), "cd ~/");
        assert_eq!(cut("cd app"), "cd ");
        assert_eq!(cut("ls  "), "");
        assert_eq!(cut("/"), "");
        assert_eq!(cut("cat a|grep x"), "cat a|grep ");
    }

    #[test]
    fn indentation_follows_open_blocks() {
        assert_eq!(indent_after("if true; then"), "  ");
        assert_eq!(indent_after("for f in *; do\n  if x; then"), "    ");
        assert_eq!(indent_after("if x; then\n  y\nfi"), "");
        assert_eq!(indent_after("f() {"), "  ");
        assert_eq!(indent_after("case $1 in"), "  ");
        assert_eq!(indent_after("echo done"), "");
        assert_eq!(indent_after("if x; then echo done"), "  ");
    }
}
