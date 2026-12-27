//! Random input for the lexer, the parser and the arithmetic: nothing may
//! panic or hang. Inputs are built from shell fragments so most of them
//! get deep into the parser instead of failing on the first character. The
//! seed is fixed, so a failure repeats; `HZKSH_FUZZ_ROUNDS` runs more.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::time::Duration;

use hzksh::parse::arith::{ArithVars, evaluate};
use hzksh::parse::lexer::{lex_word, tokenize};
use hzksh::parse::parse;

/// xorshift64*: small, deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap_or(0)
    }

    fn build(&mut self, pieces: &[&str], max: usize) -> String {
        let len = self.below(max) + 1;
        (0..len).map(|_| pieces[self.below(pieces.len())]).collect()
    }
}

const SHELL: &[&str] = &[
    "if ",
    "then ",
    "elif ",
    "else ",
    "fi",
    "for ",
    "in ",
    "do ",
    "done",
    "while ",
    "until ",
    "case ",
    "esac",
    ";;",
    "select ",
    "function ",
    "coproc ",
    "time ",
    "! ",
    "(",
    ")",
    "{ ",
    " }",
    "$((",
    "))",
    "((",
    "${",
    "}",
    "$(",
    "`",
    "'",
    "\"",
    "\\",
    "|",
    "|&",
    "&&",
    "||",
    ";",
    "&",
    "<",
    ">",
    ">>",
    "<<",
    "<<-",
    "<<<",
    "<&",
    ">&",
    "2>",
    "&>",
    "<(",
    ">(",
    "EOF",
    "\n",
    " ",
    "  ",
    "a",
    "x1",
    "1",
    "=",
    "+=",
    "*",
    "?",
    "[",
    "]",
    "[[ ",
    " ]]",
    "#",
    "~",
    "@",
    "%",
    "-",
    "+",
    "/",
    ":",
    "$",
    "$@",
    "$#",
    "$?",
    "${#a}",
    "${a:-b}",
    "${a#*/}",
    "${a/b/c}",
    "${a[1]}",
    "${!a*}",
    "${a@Q}",
    "{a,b}",
    "{1..3}",
    "a=(1 2)",
    "!!",
    "!$",
    "*.rs",
    "**",
    "$'\\n'",
    "=~",
    "-eq",
    "-f",
];

const ARITH: &[&str] = &[
    "0",
    "1",
    "7",
    "42",
    "0x1f",
    "010",
    "2#101",
    "36#z",
    "9223372036854775807",
    "a",
    "b",
    "a[1]",
    "+",
    "-",
    "*",
    "/",
    "%",
    "**",
    "<<",
    ">>",
    "&",
    "|",
    "^",
    "~",
    "!",
    "&&",
    "||",
    "?",
    ":",
    ",",
    "(",
    ")",
    "=",
    "+=",
    "-=",
    "*=",
    "/=",
    "%=",
    "<<=",
    "++",
    "--",
    "<",
    ">",
    "<=",
    ">=",
    "==",
    "!=",
    " ",
    "$a",
    "${a}",
];

struct Vars;

impl ArithVars for Vars {
    fn get(&mut self, name: &str) -> Option<String> {
        match name {
            "a" => Some("3".into()),
            "b" => Some("a + 1".into()),
            _ => None,
        }
    }
    fn set(&mut self, _: &str, _: &str) {}
}

fn rounds() -> usize {
    std::env::var("HZKSH_FUZZ_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(4000)
}

/// Runs `check` on `rounds` inputs from `pieces` in a thread; fails on the
/// first panic, or when the whole run takes over a minute (a hang).
fn fuzz(name: &str, seed: u64, pieces: &'static [&'static str], max: usize, check: fn(&str)) {
    let (done, finished) = mpsc::channel();
    let rounds = rounds();
    std::thread::spawn(move || {
        let mut rng = Rng(seed);
        for _ in 0..rounds {
            let input = rng.build(pieces, max);
            if catch_unwind(AssertUnwindSafe(|| check(&input))).is_err() {
                let _ = done.send(Some(input));
                return;
            }
        }
        let _ = done.send(None);
    });
    match finished.recv_timeout(Duration::from_secs(60)) {
        Ok(None) => {}
        Ok(Some(input)) => panic!("{name} panicked on {input:?}"),
        Err(_) => panic!("{name} hung"),
    }
}

#[test]
fn the_parser_survives_random_input() {
    fuzz("parse", 0x9e37_79b9_7f4a_7c15, SHELL, 40, |input| {
        let _ = parse(input, &|name| (name == "ll").then(|| "ls -l".to_owned()));
    });
}

#[test]
fn the_lexer_survives_random_input() {
    fuzz("tokenize", 0xdead_beef_cafe_f00d, SHELL, 40, |input| {
        let _ = tokenize(input);
        let _ = lex_word(input, false);
        let _ = lex_word(input, true);
    });
}

#[test]
fn arithmetic_survives_random_input() {
    fuzz("arith", 0x0123_4567_89ab_cdef, ARITH, 30, |input| {
        let _ = evaluate(input, &mut Vars);
    });
}

#[test]
fn arithmetic_edge_cases_are_errors_not_crashes() {
    for input in [
        "1/0",
        "1%0",
        "-9223372036854775808/-1",
        "-9223372036854775808%-1",
        "2**-1",
        "2**64",
        "7**9999999999",
        "1<<64",
        "1<<-1",
        "9223372036854775807+1",
        "a=a+1",
        "b=b",
    ] {
        let result = catch_unwind(AssertUnwindSafe(|| evaluate(input, &mut Vars)));
        assert!(result.is_ok(), "{input} panicked");
    }
}

/// Runs `source` with `hzksh -c`; the shell must exit on its own (no
/// signal, as a stack overflow aborts) and say what was too deep.
fn survives(source: &str, message: &str) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["-c", source])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", std::env::temp_dir())
        .output()
        .unwrap();
    assert!(
        output.status.code().is_some(),
        "killed by a signal: {message}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(message), "{stderr}");
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let n = 5000;
    let ifs = format!(
        "false && {}true{}",
        "if true; then ".repeat(n),
        "; fi".repeat(n)
    );
    survives(&ifs, "commands nested more than");
    let groups = format!("{}true; {}", "{ ".repeat(n), "}; ".repeat(n));
    survives(&groups, "commands nested more than");
    let words = format!("false && echo {}x{}", "${a:-".repeat(n), "}".repeat(n));
    survives(&words, "word nested more than");
    let sums = format!("echo $(({}))", vec!["1"; n].join("+"));
    survives(&sums, "more than 1000 operators");
    let parens = format!("echo $(({}1{}))", "(".repeat(n), ")".repeat(n));
    survives(&parens, "more than 1000 operators");
    let substitutions = format!("echo {}x{}", "$(echo ".repeat(n), ")".repeat(n));
    survives(&substitutions, "$(...): maximum nesting level");
    survives(
        "e='eval \"$e\"'; eval \"$e\"",
        "eval: maximum nesting level",
    );
    survives("f() { echo $(f); }; f", "maximum nesting level");
}

/// Expansion pieces. No `$(`, backquote or `<(`: those would run whatever
/// the pieces spell. Brace ranges stay small (`{1..3}`).
const EXPAND: &[&str] = &[
    "${", "}", "x", "y", "#", "##", "%", "%%", ":-", ":=", ":+", ":?", "-", "=", "+", "?", "/",
    "//", "^", "^^", ",", ",,", "@", "*", "!", "[", "]", "0", "1", "-1", ":", "'", "\"", "\\", "$",
    "$((", "))", "~", "{", "{1..3}", "{a,b}", "?", " ", "a", "é", "@Q", "@U", "#@", "!x", "$@",
    "$#", "$?", "${#", "${!", "$'\\xff'", "$'", "\\n",
];

#[test]
fn expansion_survives_random_input() {
    fuzz("expand", 0x5151_aaaa_0f0f_7777, EXPAND, 24, |input| {
        use hzksh::shell::{Shell, Vars};
        let dir = hzksh_testdir::TempDir::at(std::env::temp_dir().join("hzksh-fuzz-expand"));
        let _ = std::fs::create_dir_all(&dir);
        let mut shell = Shell::new(Vars::default(), dir.to_path_buf());
        hzksh::builtins::install(&mut shell);
        shell.vars.set("x", "abc def");
        let _ = hzksh::exec::run_line(&mut shell, "y=(1 two)");
        // `:` runs nothing; its arguments are expanded all the same.
        let _ = hzksh::exec::run_line(&mut shell, &format!(": {input}"));
    });
}
