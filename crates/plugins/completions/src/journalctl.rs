//! journalctl: units after `-u`, priority names after `-p`, times after
//! `--since`/`--until`. Its other options come from its completion script or
//! man page.

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

const PRIORITIES: [&str; 8] = [
    "emerg", "alert", "crit", "err", "warning", "notice", "info", "debug",
];
const TIMES: [&str; 3] = ["today", "yesterday", "now"];
const OPTIONS: [&str; 11] = [
    "-b",
    "-f",
    "-n",
    "-p",
    "-u",
    "--boot",
    "--priority",
    "--since",
    "--unit",
    "--until",
    "--user",
];

#[derive(Default)]
pub struct Journalctl {
    others: crate::Installed,
}

/// What the value of `option` can be.
#[derive(Debug, PartialEq)]
enum Value {
    Unit,
    UserUnit,
    Priority,
    Time,
}

fn value_of(option: &str) -> Option<Value> {
    // `-fu`: the last letter of a group takes the value.
    let short =
        |letter| !option.starts_with("--") && option.starts_with('-') && option.ends_with(letter);
    match option {
        "--unit" => Some(Value::Unit),
        "--user-unit" => Some(Value::UserUnit),
        "--priority" => Some(Value::Priority),
        "--since" | "--until" => Some(Value::Time),
        _ if short('u') => Some(Value::Unit),
        _ if short('p') => Some(Value::Priority),
        _ if short('S') || short('U') => Some(Value::Time),
        _ => None,
    }
}

impl Completer for Journalctl {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        let word = ctx.current_word();
        // `--since=to`: the value goes back with its option.
        let attached = word
            .split_once('=')
            .and_then(|(option, _)| Some((format!("{option}="), value_of(option)?)));
        let (prefix, value) = match attached {
            Some((prefix, value)) => (prefix, Some(value)),
            None => {
                let before = ctx.current.checked_sub(1).and_then(|i| ctx.words.get(i));
                (String::new(), before.and_then(|w| value_of(w)))
            }
        };
        let user = ctx.words.iter().any(|w| w == "--user");
        let mut found = match value {
            Some(Value::Unit) => crate::systemctl::unit_candidates(user, ctx.cwd),
            Some(Value::UserUnit) => crate::systemctl::unit_candidates(true, ctx.cwd),
            Some(Value::Priority) => PRIORITIES.into_iter().map(Candidate::new).collect(),
            Some(Value::Time) => TIMES.into_iter().map(Candidate::new).collect(),
            None => {
                let mut found = self.others.complete(ctx)?;
                if word.starts_with('-') {
                    let missing: Vec<Candidate> = OPTIONS
                        .into_iter()
                        .filter(|option| found.iter().all(|c| c.value != *option))
                        .map(Candidate::new)
                        .collect();
                    found.extend(missing);
                }
                return Ok(found);
            }
        };
        for candidate in &mut found {
            candidate.value = format!("{prefix}{}", candidate.value);
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(words: &[&str]) -> Vec<String> {
        let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
        let ctx = CompletionCtx {
            words: &words,
            current: words.len() - 1,
            cwd: std::path::Path::new("/"),
        };
        let found = Journalctl::default().complete(&ctx).unwrap();
        found.into_iter().map(|c| c.value).collect()
    }

    #[test]
    fn values_of_the_options() {
        assert_eq!(complete(&["journalctl", "-p", ""]), PRIORITIES);
        assert_eq!(complete(&["journalctl", "-fp", ""]), PRIORITIES);
        assert_eq!(complete(&["journalctl", "--since", ""]), TIMES);
        assert_eq!(
            complete(&["journalctl", "--until=to"]),
            ["--until=today", "--until=yesterday", "--until=now"]
        );
        assert_eq!(value_of("-fu"), Some(Value::Unit));
        assert_eq!(value_of("--user-unit"), Some(Value::UserUnit));
        assert_eq!(value_of("-b"), None);
        let options = complete(&["journalctl", "-"]);
        for option in OPTIONS {
            assert!(options.iter().any(|o| o == option), "{option}");
        }
    }
}
