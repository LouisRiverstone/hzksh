//! Syntax tree produced by the parser and consumed by the executor.

/// One piece of a word. A word is the concatenation of its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// Unquoted text: subject to tilde and glob expansion.
    Lit(String),
    /// Quoted or escaped text: taken literally.
    Quoted(String),
    /// `$NAME`, `${NAME}`, `${NAME:-word}`, `${#NAME}`.
    Var {
        name: String,
        op: Option<VarOp>,
        quoted: bool,
    },
    /// `$(...)` or `` `...` ``, kept as source and parsed when run.
    Cmd { source: String, quoted: bool },
    /// `$(( expr ))`: the raw expression, expanded then evaluated.
    Arith(String),
    /// `<(cmd)` (or `>(cmd)` with `output`): a path to read the command's
    /// output from, or to write its input to.
    ProcSub { source: String, output: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VarOp {
    /// `${X:-word}`: `word` when X is unset or empty; `${X-word}` only
    /// when unset (`colon: false`).
    Default { word: Word, colon: bool },
    /// `${X:=word}`: like `Default`, and assigns X.
    Assign { word: Word, colon: bool },
    /// `${X:+word}`: `word` when X is set and non-empty.
    Alternative { word: Word, colon: bool },
    /// `${X:?message}`: an error when X is unset or empty.
    Error { word: Word, colon: bool },
    /// `${#X}`: length of X.
    Length,
    /// `${X#pattern}` (shortest) / `${X##pattern}` (longest): X without a
    /// matching prefix.
    TrimPrefix { pattern: Word, longest: bool },
    /// `${X%pattern}` / `${X%%pattern}`: X without a matching suffix.
    TrimSuffix { pattern: Word, longest: bool },
    /// `${X/pattern/with}` and its `//`, `/#`, `/%` forms.
    Replace {
        pattern: Word,
        with: Word,
        mode: ReplaceMode,
    },
    /// `${X:offset}` / `${X:offset:length}`: arithmetic expressions, raw.
    Slice {
        offset: String,
        length: Option<String>,
    },
    /// `${X^}` / `${X^^}` (upper case), `${X,}` / `${X,,}` (lower case):
    /// the first character or all of them.
    Case { upper: bool, all: bool },
    /// `${v~}` / `${v~~}`: swaps upper and lower case (the first letter, or
    /// all of them).
    ToggleCase { all: bool },
    /// `${!X}`: the value of the variable whose name is X's value.
    Indirect,
    /// `${!prefix*}` / `${!prefix@}`: names of the variables that start
    /// with the prefix (`at`: one word each, even inside quotes).
    Names { at: bool },
    /// `${X@Q}` and friends: `Q` quoted for reuse as input, `E` escapes
    /// decoded, `U` / `u` / `L` upper, first upper and lower case, `A` an
    /// assignment that recreates X, `a` its attribute letters.
    Transform(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceMode {
    /// `/`: the first match.
    First,
    /// `//`: every match.
    All,
    /// `/#`: a match at the start.
    Prefix,
    /// `/%`: a match at the end.
    Suffix,
}

pub type Word = Vec<Part>;

/// Plain text of a word when it has no expansions (used for keywords,
/// aliases and assignment names).
pub fn literal_text(word: &Word) -> Option<String> {
    let mut text = String::new();
    for part in word {
        match part {
            Part::Lit(piece) | Part::Quoted(piece) => text.push_str(piece),
            _ => return None,
        }
    }
    Some(text)
}

/// Text of a word made only of unquoted literals (keywords must be unquoted).
pub fn unquoted_text(word: &Word) -> Option<&str> {
    match word.as_slice() {
        [Part::Lit(text)] => Some(text),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectKind {
    /// `<`
    Read,
    /// `>`
    Write,
    /// `>|`: like `>`, even with `set -C`.
    Clobber,
    /// `>>`
    Append,
    /// `&>`: stdout and stderr to the same file.
    WriteBoth,
    /// `&>>`
    AppendBoth,
    /// `N>&M` / `N<&M`: target is the fd number, or `-` to close it.
    Duplicate,
    /// `<>`: open for reading and writing, without truncating.
    ReadWrite,
    /// `<<EOF`: the target word is the document's text.
    HereDoc,
    /// `<<<word`: the word, plus a newline.
    HereString,
}

/// The expression inside `[[ ... ]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CondExpr {
    And(Box<CondExpr>, Box<CondExpr>),
    Or(Box<CondExpr>, Box<CondExpr>),
    Not(Box<CondExpr>),
    /// `-f file`, `-z text`, `-v name`...
    Unary(String, Word),
    /// `a == pattern`, `a =~ regex`, `a -lt b`...
    Binary(Word, String, Word),
    /// A lone word: true when it is not empty.
    Word(Word),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    pub fd: i32,
    pub kind: RedirectKind,
    pub target: Word,
    /// `{name}>file`: the shell picks the fd and stores it in `$name`.
    pub var: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Assignment {
    pub name: String,
    /// `name[index]=value`
    pub index: Option<Word>,
    pub value: Word,
    /// `name+=value`: appends to the text or the array.
    pub append: bool,
    /// `name=(a b c)`: the words of an array.
    pub list: Option<Vec<Word>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SimpleCommand {
    pub assignments: Vec<Assignment>,
    pub words: Vec<Word>,
    pub redirects: Vec<Redirect>,
    /// Array literals given to a declaration (`local a=(x y)`): the name
    /// is one of `words`, and the array is assigned once the builtin ran.
    pub arrays: Vec<Assignment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Simple(SimpleCommand),
    /// A block (`if`, `for`, `{ }`, ...) with the redirections after it.
    Compound(Compound, Vec<Redirect>),
    /// `name() body` / `function name body`.
    Function {
        name: String,
        body: std::sync::Arc<Command>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseArm {
    pub patterns: Vec<Word>,
    pub body: Program,
    pub end: CaseEnd,
}

/// What follows a `case` arm that ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaseEnd {
    /// `;;`: the `case` is done.
    #[default]
    Break,
    /// `;&`: the next arm's body runs too, without testing it.
    FallThrough,
    /// `;;&`: the next arms are still tested.
    Continue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compound {
    /// `{ list; }`
    Group(Program),
    /// `( list )`: runs in a forked copy of the shell.
    Subshell(Program),
    If {
        /// `if`/`elif` conditions with their bodies, in order.
        branches: Vec<(Program, Program)>,
        otherwise: Option<Program>,
    },
    /// `select name in words; do ...; done`: a numbered menu.
    Select {
        var: String,
        words: Option<Vec<Word>>,
        body: Program,
    },
    For {
        var: String,
        /// `None`: `for x; do`, iterates the positional parameters.
        words: Option<Vec<Word>>,
        body: Program,
    },
    /// `for ((init; condition; step)); do ...; done`: the three
    /// arithmetic expressions, raw. An empty condition is true.
    ArithFor {
        init: String,
        condition: String,
        step: String,
        body: Program,
    },
    While {
        condition: Program,
        body: Program,
        /// `until`: loops while the condition fails.
        until: bool,
    },
    Case {
        subject: Word,
        arms: Vec<CaseArm>,
    },
    /// `[[ expression ]]`
    Cond(CondExpr),
    /// `(( expr ))`: status 0 when the result is not zero.
    Arith(String),
    /// `coproc [NAME] command`: runs the command in the background with a
    /// pipe to its stdin and one from its stdout.
    Coproc {
        name: String,
        body: Box<Command>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    /// `! cmd`: inverts the exit status.
    pub negated: bool,
    pub commands: Vec<Command>,
    /// `time pipeline`: reports how long it took.
    pub timed: Option<Timed>,
}

/// How `time` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timed {
    /// In `$TIMEFORMAT`.
    Format,
    /// `time -p`: the POSIX format.
    Posix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connector {
    And,
    Or,
}

/// `a && b || c`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndOr {
    pub first: Pipeline,
    pub rest: Vec<(Connector, Pipeline)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub and_or: AndOr,
    /// Ended with `&`.
    pub background: bool,
    /// The line it starts on, from 0 at the first line of the parsed text.
    pub line: usize,
}

/// A full input: items separated by `;`, `&` or newlines.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Program {
    pub items: Vec<ListItem>,
}
