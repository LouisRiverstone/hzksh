//! Syntax tree → shell source, for `declare -f` and `type`: the text parses
//! back to the same tree.

use super::ast::{
    AndOr, Assignment, CaseEnd, Command, Compound, CondExpr, Connector, Part, Pipeline, Program,
    Redirect, RedirectKind, ReplaceMode, SimpleCommand, Timed, VarOp, Word,
};

const INDENT: &str = "    ";

/// `name () { ... }`, as `declare -f name` shows it.
pub fn function(name: &str, body: &Command) -> String {
    let mut printer = Printer::default();
    printer.out.push_str(name);
    printer.out.push_str(" () ");
    printer.command(body, 0);
    printer.flush_heredocs();
    printer.out
}

#[derive(Default)]
struct Printer {
    out: String,
    /// Here-document bodies of the current line, written after its newline.
    heredocs: Vec<String>,
}

impl Printer {
    fn newline(&mut self, depth: usize) {
        self.flush_heredocs();
        self.out.push('\n');
        for _ in 0..depth {
            self.out.push_str(INDENT);
        }
    }

    fn flush_heredocs(&mut self) {
        for body in std::mem::take(&mut self.heredocs) {
            self.out.push('\n');
            self.out.push_str(&body);
        }
    }

    fn program(&mut self, program: &Program, depth: usize) {
        for (index, item) in program.items.iter().enumerate() {
            if index > 0 {
                self.newline(depth);
            }
            self.and_or(&item.and_or, depth);
            if item.background {
                self.out.push_str(" &");
            }
        }
    }

    /// `{ body }`-style block: body indented one level, closer on its own line.
    fn block(&mut self, open: &str, body: &Program, close: &str, depth: usize) {
        self.out.push_str(open);
        self.newline(depth + 1);
        self.program(body, depth + 1);
        self.newline(depth);
        self.out.push_str(close);
    }

    fn and_or(&mut self, and_or: &AndOr, depth: usize) {
        self.pipeline(&and_or.first, depth);
        for (connector, pipeline) in &and_or.rest {
            self.out.push_str(match connector {
                Connector::And => " && ",
                Connector::Or => " || ",
            });
            self.pipeline(pipeline, depth);
        }
    }

    fn pipeline(&mut self, pipeline: &Pipeline, depth: usize) {
        match pipeline.timed {
            Some(Timed::Format) => self.out.push_str("time "),
            Some(Timed::Posix) => self.out.push_str("time -p "),
            None => {}
        }
        if pipeline.negated {
            self.out.push_str("! ");
        }
        for (index, command) in pipeline.commands.iter().enumerate() {
            if index > 0 {
                self.out.push_str(" | ");
            }
            self.command(command, depth);
        }
    }

    fn command(&mut self, command: &Command, depth: usize) {
        match command {
            Command::Simple(simple) => self.simple(simple),
            Command::Compound(compound, redirects) => {
                self.compound(compound, depth);
                self.redirects(redirects);
            }
            Command::Function { name, body } => {
                self.out.push_str(name);
                self.out.push_str(" () ");
                self.command(body, depth);
            }
        }
    }

    fn simple(&mut self, simple: &SimpleCommand) {
        let mut first = true;
        let mut space = |out: &mut String| {
            if !std::mem::take(&mut first) {
                out.push(' ');
            }
        };
        for assignment in &simple.assignments {
            space(&mut self.out);
            self.assignment(assignment);
        }
        // `local a=(x y)` keeps the name `a` among the words and the list in
        // `arrays`: written back in place.
        let mut arrays = simple.arrays.iter().peekable();
        for word in &simple.words {
            space(&mut self.out);
            let array = arrays.next_if(
                |array| matches!(word.as_slice(), [Part::Lit(name)] if *name == array.name),
            );
            match array {
                Some(array) => self.assignment(array),
                None => self.word(word),
            }
        }
        if !first {
            self.redirects(&simple.redirects);
            return;
        }
        // Redirections alone (`> file`): no leading space.
        let mut redirects = String::new();
        std::mem::swap(&mut redirects, &mut self.out);
        self.redirects(&simple.redirects);
        let written = std::mem::replace(&mut self.out, redirects);
        self.out.push_str(written.trim_start());
    }

    fn assignment(&mut self, assignment: &Assignment) {
        self.out.push_str(&assignment.name);
        if let Some(index) = &assignment.index {
            self.out.push('[');
            self.word(index);
            self.out.push(']');
        }
        self.out
            .push_str(if assignment.append { "+=" } else { "=" });
        let Some(list) = &assignment.list else {
            self.word(&assignment.value);
            return;
        };
        self.out.push('(');
        for (index, word) in list.iter().enumerate() {
            if index > 0 {
                self.out.push(' ');
            }
            self.word(word);
        }
        self.out.push(')');
    }

    fn redirects(&mut self, redirects: &[Redirect]) {
        for redirect in redirects {
            self.out.push(' ');
            self.redirect(redirect);
        }
    }

    fn redirect(&mut self, redirect: &Redirect) {
        let (operator, default_fd) = match redirect.kind {
            RedirectKind::Read => ("<", 0),
            RedirectKind::Write => (">", 1),
            RedirectKind::Clobber => (">|", 1),
            RedirectKind::Append => (">>", 1),
            RedirectKind::WriteBoth => ("&>", 1),
            RedirectKind::AppendBoth => ("&>>", 1),
            RedirectKind::Duplicate if redirect.fd == 0 => ("<&", 0),
            RedirectKind::Duplicate => (">&", 1),
            RedirectKind::ReadWrite => ("<>", 0),
            RedirectKind::HereDoc => ("<<", 0),
            RedirectKind::HereString => ("<<<", 0),
        };
        match &redirect.var {
            Some(var) => self.out.push_str(&format!("{{{var}}}")),
            None if redirect.fd != default_fd => self.out.push_str(&redirect.fd.to_string()),
            None => {}
        }
        self.out.push_str(operator);
        match redirect.kind {
            RedirectKind::HereDoc => self.heredoc(&redirect.target),
            RedirectKind::HereString => {
                self.out.push(' ');
                self.word(&redirect.target);
            }
            _ => self.word(&redirect.target),
        }
    }

    /// `<<EOF` here, the body and `EOF` after the line ends. A body without
    /// expansions gets a quoted delimiter, so it stays as written.
    fn heredoc(&mut self, target: &Word) {
        let literal = match target.as_slice() {
            [Part::Quoted(text)] => Some(text.clone()),
            [] => Some(String::new()),
            _ => None,
        };
        let mut body = String::new();
        match &literal {
            Some(text) => body.push_str(text),
            None => {
                for part in target {
                    match part {
                        Part::Lit(text) | Part::Quoted(text) => {
                            body.push_str(&escape(text, "$`\\"));
                        }
                        other => body.push_str(&expansion(other)),
                    }
                }
            }
        }
        let mut delimiter = String::from("EOF");
        while body.lines().any(|line| line == delimiter) {
            delimiter.push('_');
        }
        match literal {
            Some(_) => self.out.push_str(&format!("'{delimiter}'")),
            None => self.out.push_str(&delimiter),
        }
        body.push_str(&delimiter);
        self.heredocs.push(body);
    }

    fn word(&mut self, word: &Word) {
        let text = word_text(word);
        self.out.push_str(&text);
    }

    fn compound(&mut self, compound: &Compound, depth: usize) {
        match compound {
            Compound::Group(body) => self.block("{", body, "}", depth),
            Compound::Subshell(body) => self.block("(", body, ")", depth),
            Compound::If {
                branches,
                otherwise,
            } => {
                for (index, (condition, body)) in branches.iter().enumerate() {
                    if index > 0 {
                        self.newline(depth);
                        self.out.push_str("el");
                    }
                    self.out.push_str("if ");
                    self.inline(condition, depth);
                    self.out.push_str("; then");
                    self.newline(depth + 1);
                    self.program(body, depth + 1);
                }
                if let Some(otherwise) = otherwise {
                    self.newline(depth);
                    self.out.push_str("else");
                    self.newline(depth + 1);
                    self.program(otherwise, depth + 1);
                }
                self.newline(depth);
                self.out.push_str("fi");
            }
            Compound::For { var, words, body } | Compound::Select { var, words, body } => {
                let keyword = match compound {
                    Compound::Select { .. } => "select",
                    _ => "for",
                };
                self.out.push_str(&format!("{keyword} {var}"));
                if let Some(words) = words {
                    self.out.push_str(" in");
                    for word in words {
                        self.out.push(' ');
                        self.word(word);
                    }
                }
                self.out.push(';');
                self.block(" do", body, "done", depth);
            }
            Compound::ArithFor {
                init,
                condition,
                step,
                body,
            } => {
                self.out
                    .push_str(&format!("for (({init}; {condition}; {step}));"));
                self.block(" do", body, "done", depth);
            }
            Compound::While {
                condition,
                body,
                until,
            } => {
                self.out.push_str(if *until { "until " } else { "while " });
                self.inline(condition, depth);
                self.out.push(';');
                self.block(" do", body, "done", depth);
            }
            Compound::Case { subject, arms } => {
                self.out.push_str("case ");
                self.word(subject);
                self.out.push_str(" in");
                for arm in arms {
                    self.newline(depth + 1);
                    let patterns: Vec<String> = arm.patterns.iter().map(word_text).collect();
                    self.out.push_str(&patterns.join(" | "));
                    self.out.push(')');
                    if !arm.body.items.is_empty() {
                        self.newline(depth + 2);
                        self.program(&arm.body, depth + 2);
                    }
                    self.newline(depth + 1);
                    self.out.push_str(match arm.end {
                        CaseEnd::Break => ";;",
                        CaseEnd::FallThrough => ";&",
                        CaseEnd::Continue => ";;&",
                    });
                }
                self.newline(depth);
                self.out.push_str("esac");
            }
            Compound::Cond(expr) => {
                self.out.push_str("[[ ");
                self.out.push_str(&cond_text(expr));
                self.out.push_str(" ]]");
            }
            Compound::Arith(expr) => self.out.push_str(&format!("(({expr}))")),
            Compound::Coproc { name, body } => {
                self.out.push_str(&format!("coproc {name} "));
                self.command(body, depth);
            }
        }
    }

    /// A condition list on the line of its keyword: `a; b` instead of lines.
    fn inline(&mut self, program: &Program, depth: usize) {
        for (index, item) in program.items.iter().enumerate() {
            if index > 0 {
                self.out.push_str("; ");
            }
            self.and_or(&item.and_or, depth);
            if item.background {
                self.out.push_str(" &");
            }
        }
    }
}

fn cond_text(expr: &CondExpr) -> String {
    let grouped = |inner: &CondExpr| match inner {
        CondExpr::And(..) | CondExpr::Or(..) => format!("( {} )", cond_text(inner)),
        _ => cond_text(inner),
    };
    match expr {
        CondExpr::And(left, right) => format!("{} && {}", grouped(left), grouped(right)),
        CondExpr::Or(left, right) => format!("{} || {}", grouped(left), grouped(right)),
        CondExpr::Not(inner) => format!("! {}", grouped(inner)),
        CondExpr::Unary(op, word) => format!("{op} {}", word_text(word)),
        CondExpr::Binary(left, op, right) => {
            format!("{} {op} {}", word_text(left), word_text(right))
        }
        CondExpr::Word(word) => word_text(word),
    }
}

/// `text` with a backslash before each of `special`.
fn escape(text: &str, special: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if special.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `'text'`; a quote inside becomes `\'` between the quoted pieces, with no
/// empty `''` around it.
fn single_quoted(text: &str) -> String {
    if text.is_empty() {
        return "''".to_owned();
    }
    let pieces: Vec<String> = text
        .split('\'')
        .map(|piece| match piece.is_empty() {
            true => String::new(),
            false => format!("'{piece}'"),
        })
        .collect();
    pieces.join("\\'")
}

fn is_quoted_expansion(part: &Part) -> bool {
    matches!(
        part,
        Part::Var { quoted: true, .. } | Part::Cmd { quoted: true, .. }
    )
}

/// A double-quoted string starts as quoted text (empty for `"$x"`) followed
/// by its expansions; plain quoted text is written in single quotes.
fn word_text(word: &Word) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < word.len() {
        let part = &word[index];
        index += 1;
        let opens_double =
            matches!(part, Part::Quoted(_)) && word.get(index).is_some_and(is_quoted_expansion);
        match part {
            Part::Quoted(text) if opens_double => {
                out.push('"');
                out.push_str(&escape(text, "$`\\\""));
                while let Some(next) = word.get(index) {
                    match next {
                        Part::Quoted(text) if text.is_empty() => out.push_str("\"\""),
                        Part::Quoted(text) => out.push_str(&escape(text, "$`\\\"")),
                        next if is_quoted_expansion(next) => out.push_str(&expansion(next)),
                        _ => break,
                    }
                    index += 1;
                }
                out.push('"');
            }
            Part::Lit(text) => out.push_str(text),
            Part::Quoted(text) => {
                // `'can'\''t'` is several quoted pieces: one string again.
                let mut joined = text.clone();
                while let Some(Part::Quoted(next)) = word.get(index) {
                    if word.get(index + 1).is_some_and(is_quoted_expansion) {
                        break;
                    }
                    joined.push_str(next);
                    index += 1;
                }
                out.push_str(&single_quoted(&joined));
            }
            other if is_quoted_expansion(other) => {
                out.push('"');
                out.push_str(&expansion(other));
                out.push('"');
            }
            other => out.push_str(&expansion(other)),
        }
    }
    out
}

/// `${...}`, `$(...)`, `$((...))` or `<(...)` of an expansion part.
fn expansion(part: &Part) -> String {
    match part {
        Part::Var { name, op, quoted } => var_text(name, op.as_ref(), *quoted),
        Part::Cmd { source, .. } => format!("$({source})"),
        Part::Arith(expr) => format!("$(({expr}))"),
        Part::ProcSub { source, output } => {
            format!("{}({source})", if *output { '>' } else { '<' })
        }
        Part::Lit(text) | Part::Quoted(text) => text.clone(),
    }
}

/// Inside double quotes the words of `${v:-word}` are double-quoted text
/// too: quote characters there are literal.
fn var_text(name: &str, op: Option<&VarOp>, quoted: bool) -> String {
    let colon = |colon: bool| if colon { ":" } else { "" };
    let word_text = |word: &Word| match quoted {
        true => double_quoted_text(word),
        false => word_text(word),
    };
    let Some(op) = op else {
        return format!("${{{name}}}");
    };
    let inner = match op {
        VarOp::Default { word, colon: c } => format!("{name}{}-{}", colon(*c), word_text(word)),
        VarOp::Assign { word, colon: c } => format!("{name}{}={}", colon(*c), word_text(word)),
        VarOp::Alternative { word, colon: c } => {
            format!("{name}{}+{}", colon(*c), word_text(word))
        }
        VarOp::Error { word, colon: c } => format!("{name}{}?{}", colon(*c), word_text(word)),
        VarOp::Length => format!("#{name}"),
        VarOp::TrimPrefix { pattern, longest } => {
            format!(
                "{name}{}{}",
                if *longest { "##" } else { "#" },
                word_text(pattern)
            )
        }
        VarOp::TrimSuffix { pattern, longest } => {
            format!(
                "{name}{}{}",
                if *longest { "%%" } else { "%" },
                word_text(pattern)
            )
        }
        VarOp::Replace {
            pattern,
            with,
            mode,
        } => {
            let marker = match mode {
                ReplaceMode::First => "/",
                ReplaceMode::All => "//",
                ReplaceMode::Prefix => "/#",
                ReplaceMode::Suffix => "/%",
            };
            format!("{name}{marker}{}/{}", word_text(pattern), word_text(with))
        }
        VarOp::Slice { offset, length } => match length {
            Some(length) => format!("{name}:{offset}:{length}"),
            None => format!("{name}:{offset}"),
        },
        VarOp::Case { upper, all } => {
            let mark = if *upper { "^" } else { "," };
            format!(
                "{name}{}",
                if *all {
                    mark.repeat(2)
                } else {
                    mark.to_owned()
                }
            )
        }
        VarOp::ToggleCase { all } => format!("{name}{}", if *all { "~~" } else { "~" }),
        VarOp::Indirect => format!("!{name}"),
        VarOp::Names { at } => format!("!{name}{}", if *at { "@" } else { "*" }),
        VarOp::Transform(c) => format!("{name}@{c}"),
    };
    format!("${{{inner}}}")
}

/// A word written inside double quotes, without the quotes.
fn double_quoted_text(word: &Word) -> String {
    let mut out = String::new();
    for part in word {
        match part {
            Part::Lit(text) | Part::Quoted(text) => out.push_str(&escape(text, "$`\"\\")),
            other => out.push_str(&expansion(other)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse;

    fn no_alias(_: &str) -> Option<String> {
        None
    }

    fn body_of(source: &str) -> (String, std::sync::Arc<Command>) {
        let program = parse(source, &no_alias).unwrap();
        match &program.items[0].and_or.first.commands[0] {
            Command::Function { name, body } => (name.clone(), body.clone()),
            other => panic!("not a function: {other:?}"),
        }
    }

    /// Printing a function, parsing the text and printing again gives the
    /// same text.
    #[test]
    fn printed_functions_parse_back_the_same() {
        let sources = [
            "f() { echo hi; }",
            "f() { echo \"$x\" '$y' a\\ b ${v:-d} ${#v} ${v##*/} ${v//a/b} ${v:1:2} ${v^^} ${!p*}; }",
            "f() { if [ -f x ]; then a; elif b; then c; else d; fi; }",
            "f() { for i in 1 2 \"$@\"; do echo $i; done; while read l; do :; done < file; }",
            "f() { case $1 in a|b) x;; c) y;& *) ;; esac; }",
            "f() { [[ -n $a && ( $b == c* || ! -d $d ) ]] && (( i += 2 )); }",
            "f() { a=1 b+=2 arr=(x \"y z\") cmd 2>/dev/null >>log 2>&1 & wait; }",
            "f() { local -a l=(1 2); for ((i=0; i<3; i++)); do echo $((i*2)); done; }",
            "f() { cat <<EOF\nline $x `date` \\$y\nEOF\ncat <<'END'\nraw $x\nEND\n}",
            "f() { x=$(ls | wc -l); diff <(a) <(b); ! false || time -p sleep 0; }",
            "f() ( cd /; pwd )",
            "f() { case $x in *\"'\"*|*''\\'''*) ;; esac; e 'can'\\''t'; x=\"${a:-\"${b}\"}\" y=\"${s:-'0'}\" z=${u:-'q'}; }",
        ];
        for source in sources {
            let (name, body) = body_of(source);
            let printed = function(&name, &body);
            let (_, again) = body_of(&printed);
            // Same tree, or the same tree but for how quotes were split.
            let reprinted = function(&name, &again);
            assert_eq!(printed, reprinted, "source:\n{source}");
        }
    }

    #[test]
    fn bodies_are_indented_one_level_per_block() {
        let (name, body) = body_of("f() { if a; then b; fi; }");
        assert_eq!(
            function(&name, &body),
            "f () {\n    if a; then\n        b\n    fi\n}"
        );
    }
}
