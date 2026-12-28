//! Reading the answer: no terminal escapes, and the command in it without
//! its fences.

/// `text` without escape sequences and control characters (but newlines and
/// tabs): an answer must not drive the terminal or the line editor.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.next() {
                // CSI: parameters up to a final letter or `~`.
                Some('[') => {
                    let _ = chars.find(|c| ('\u{40}'..='\u{7e}').contains(c));
                }
                // OSC: up to BEL or `ESC \`.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if c == '\n' || c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out.trim().to_owned()
}

/// The last fenced block: what is before it, and its lines.
fn fenced(answer: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = answer.lines().collect();
    let fences: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim_start().starts_with("```"))
        .map(|(at, _)| at)
        .collect();
    let pair = fences.as_chunks::<2>().0.last()?;
    let body = lines[pair[0] + 1..pair[1]].join("\n");
    Some((lines[..pair[0]].join("\n"), body))
}

/// `line` without what tools put around a command.
fn bare(line: &str) -> &str {
    let line = line.trim();
    let line = line.strip_prefix("$ ").unwrap_or(line);
    line.strip_prefix('`')
        .and_then(|rest| rest.strip_suffix('`'))
        .unwrap_or(line)
}

fn non_empty(text: &str) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(bare)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The command of an answer asked to hold only that: the fenced block when
/// there is one, else the first line.
pub fn command(answer: &str) -> Option<String> {
    if let Some((_, body)) = fenced(answer) {
        return non_empty(&body);
    }
    non_empty(answer)?.lines().next().map(str::to_owned)
}

/// The explanation and the command of `ai fix`: the command is the fenced
/// block, else the last line.
pub fn fix(answer: &str) -> (String, Option<String>) {
    if let Some((before, body)) = fenced(answer) {
        return (before.trim().to_owned(), non_empty(&body));
    }
    let (before, last) = answer
        .trim()
        .rsplit_once('\n')
        .unwrap_or(("", answer.trim()));
    (before.trim().to_owned(), non_empty(last))
}
