//! Lines with a secret stay out of the history: tokens and passwords
//! assigned in the line, cloud and forge keys, `Authorization:` headers,
//! and the user's own patterns in `[history] ignore`.

use regex::Regex;
use toml::Value;

use crate::ShellError;
use crate::config::Config;

/// What gives a secret away, whatever the command.
const BUILT_IN: [&str; 6] = [
    // `TOKEN=...`, `export DB_PASSWORD=...`, `GITHUB_API_KEY=...`
    r"(?i)\b[A-Z0-9_]*(TOKEN|SECRET|PASSWORD|PASSWD|PASSPHRASE|API_?KEY|PRIVATE_KEY|ACCESS_KEY)[A-Z0-9_]*=\S",
    // AWS access key ids
    r"\b(AKIA|ASIA)[0-9A-Z]{16}\b",
    // GitHub tokens
    r"\b(gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,})",
    // `curl -H "Authorization: Bearer ..."`
    r"(?i)\bauthorization:\s*\S",
    // `--password=...`, `--password ...`, `--token ...`
    r"(?i)--(password|passwd|token|secret)[= ]\S",
    // Slack and other prefixed API keys
    r"\b(xox[abprs]-[A-Za-z0-9-]{10,}|sk-[A-Za-z0-9_-]{20,})",
];

pub(crate) const HISTORY_PATTERN_INVALID: &str = "HISTORY_PATTERN_INVALID";

/// The built-in patterns, compiled the first time a line is checked: a
/// shell that runs one command and exits never pays for them.
fn built_in() -> &'static [Regex] {
    static COMPILED: std::sync::LazyLock<Vec<Regex>> = std::sync::LazyLock::new(|| {
        BUILT_IN
            .iter()
            .filter_map(|text| Regex::new(text).ok())
            .collect()
    });
    &COMPILED
}

/// The user's own patterns, from `[history] ignore`; the built-in ones
/// always apply.
#[derive(Debug, Clone, Default)]
pub struct Secrets {
    patterns: Vec<Regex>,
}

impl Secrets {
    /// The built-in patterns plus `[history] ignore`. A pattern that is not
    /// a valid regular expression is left out and named in the error.
    pub fn from_config(config: &Config) -> (Secrets, Option<ShellError>) {
        let mut secrets = Secrets::default();
        let extra = config
            .section("history")
            .and_then(|history| history.get("ignore"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let mut bad = Vec::new();
        for text in extra {
            match Regex::new(text) {
                Ok(pattern) => secrets.patterns.push(pattern),
                Err(_) => bad.push(format!("`{text}`")),
            }
        }
        let error = (!bad.is_empty()).then(|| {
            ShellError::new(
                HISTORY_PATTERN_INVALID,
                format!(
                    "[history] ignore: not a regular expression, left out: {}",
                    bad.join(", ")
                ),
            )
        });
        (secrets, error)
    }

    /// Sets `shell`'s patterns from `config`, showing the ones left out.
    pub fn apply(shell: &mut crate::shell::Shell, config: &Config) {
        let (secrets, error) = Secrets::from_config(config);
        if let Some(error) = error {
            error.print();
        }
        shell.secrets = secrets;
    }

    /// Keeps lines holding `literal` out of the history for the rest of
    /// the session: a secret a builtin was given (`http` headers).
    pub fn hide(&mut self, literal: &str) {
        if literal.is_empty() {
            return;
        }
        if let Ok(pattern) = Regex::new(&regex::escape(literal)) {
            self.patterns.push(pattern);
        }
    }

    pub fn found_in(&self, line: &str) -> bool {
        built_in()
            .iter()
            .chain(&self.patterns)
            .any(|pattern| pattern.is_match(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_found_and_plain_lines_pass() {
        let secrets = Secrets::default();
        for line in [
            "export GITHUB_TOKEN=abc123",
            "DB_PASSWORD=hunter2 ./run",
            "aws configure set aws_access_key_id AKIAABCDEFGHIJKLMNOP",
            "curl -H 'Authorization: Bearer x' https://example.com",
            "mysql --password=x",
            "git clone https://ghp_abcdefghijklmnopqrstuvwxyz0123456789@github.com/a/b",
        ] {
            assert!(secrets.found_in(line), "{line}");
        }
        for line in [
            "git status",
            "echo $TOKEN",
            "grep -r password src",
            "cargo test",
        ] {
            assert!(!secrets.found_in(line), "{line}");
        }
    }

    #[test]
    fn user_patterns_add_up_and_bad_ones_are_named() {
        let config = Config::parse("[history]\nignore = [\"vault write\", \"(\"]\n").unwrap();
        let (secrets, error) = Secrets::from_config(&config);
        assert!(secrets.found_in("vault write secret/x value=1"));
        assert!(error.unwrap().message.contains("`(`"));
    }
}
