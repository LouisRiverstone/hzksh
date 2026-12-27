//! Completions from the scripts installed packages ship for bash
//! (`/usr/share/bash-completion/completions`). A script is only read when
//! its command is completed: bash runs it with the words of the line and
//! the completion function's answer comes back. Without bash, or without a
//! script for the command, nothing is offered here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use hzksh_api::{Candidate, CompletionCtx, find_program};

/// How long one completion may take.
const TIMEOUT: Duration = Duration::from_secs(1);
/// The most candidates taken from one answer.
const MAX_CANDIDATES: usize = 2000;

/// Loads the helpers and the command's script, sets the `COMP_*` words
/// and runs the function the script registered (or `compgen` with its
/// other options). Arguments: main file, script, word index, words.
const RUNNER: &str = r#"
main=$1; script=$2; cword=$3; shift 3
source "$main" >/dev/null 2>&1
source "$script" >/dev/null 2>&1
spec=$(complete -p -- "$1" 2>/dev/null) || exit 1
COMP_WORDS=("$@"); COMP_CWORD=$cword
COMP_LINE="$*"; COMP_POINT=${#COMP_LINE}; COMP_TYPE=9; COMP_KEY=9
cur=${COMP_WORDS[COMP_CWORD]}; prev=${COMP_WORDS[COMP_CWORD-1]}
if [[ $spec =~ -F\ ([^ ]+) ]]; then
  "${BASH_REMATCH[1]}" "$1" "$cur" "$prev" </dev/null >/dev/null 2>&1
  printf '%s\n' "${COMPREPLY[@]}"
else
  spec=${spec#complete }; spec=${spec% *}
  eval "compgen $spec -- \"\$cur\"" 2>/dev/null
fi
"#;

/// Where a script for each command was found (`None`: there is none), so
/// the directories are searched once per command.
#[derive(Default)]
pub struct Scripts(Mutex<HashMap<String, Option<PathBuf>>>);

impl Scripts {
    fn find(&self, name: &str) -> Option<PathBuf> {
        if let Ok(known) = self.0.lock()
            && let Some(found) = known.get(name)
        {
            return found.clone();
        }
        let found = data_dirs()
            .into_iter()
            .map(|dir| dir.join("completions"))
            .flat_map(|dir| {
                [name.to_owned(), format!("{name}.bash"), format!("_{name}")]
                    .map(|file| dir.join(file))
            })
            .find(|path| path.is_file());
        if let Ok(mut known) = self.0.lock() {
            known.insert(name.to_owned(), found.clone());
        }
        found
    }

    /// What the command's script offers for `ctx`; empty without one.
    pub fn complete(&self, ctx: &CompletionCtx<'_>) -> Vec<Candidate> {
        let Some(name) = ctx.words.first().filter(|name| !name.contains('/')) else {
            return Vec::new();
        };
        let Some(script) = self.find(name) else {
            return Vec::new();
        };
        let path_var = std::env::var("PATH").unwrap_or_default();
        let (Some(bash), Some(main)) = (find_program(&path_var, "bash"), main_file()) else {
            return Vec::new();
        };
        let mut words: Vec<String> = ctx.words.iter().take(ctx.current + 1).cloned().collect();
        if words.len() <= ctx.current {
            words.push(String::new());
        }
        let cword = ctx.current.to_string();
        let (Some(bash), Some(main), Some(script)) =
            (bash.to_str(), main.to_str(), script.to_str())
        else {
            return Vec::new();
        };
        let mut args = vec!["-c", RUNNER, "hzksh-complete", main, script, cword.as_str()];
        args.extend(words.iter().map(String::as_str));
        let (_, out, _) = crate::run_within(bash, &args, ctx.cwd, TIMEOUT);
        candidates(&out, ctx.cwd)
    }
}

/// The answer as candidates, each once, in its order. An answer made only
/// of existing paths is left to the shell, which draws paths better.
pub fn candidates(out: &str, cwd: &Path) -> Vec<Candidate> {
    let mut seen = std::collections::HashSet::new();
    let values: Vec<&str> = out
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty() && seen.insert(*line))
        .take(MAX_CANDIDATES)
        .collect();
    if !values.is_empty() && values.iter().all(|value| cwd.join(value).exists()) {
        return Vec::new();
    }
    values.into_iter().map(Candidate::new).collect()
}

/// The `bash-completion` directories, the user's first.
fn data_dirs() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let mut dirs = Vec::new();
    if let Some(user) = var("BASH_COMPLETION_USER_DIR") {
        dirs.push(PathBuf::from(user));
    }
    let data_home = var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    if let Some(home) = data_home {
        dirs.push(home.join("bash-completion"));
    }
    let shared = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    dirs.extend(
        shared
            .split(':')
            .filter(|dir| !dir.is_empty())
            .map(|dir| Path::new(dir).join("bash-completion")),
    );
    dirs
}

/// The helpers file every script expects (`_init_completion`, `_filedir`).
fn main_file() -> Option<PathBuf> {
    data_dirs()
        .into_iter()
        .map(|dir| dir.join("bash_completion"))
        .chain(std::iter::once(PathBuf::from("/etc/bash_completion")))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_kept_once_and_bare_paths_are_left_to_the_shell() {
        let cwd = std::env::temp_dir();
        let found = candidates("install\nremove\ninstall\n\n", &cwd);
        let values: Vec<&str> = found.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(values, ["install", "remove"]);
        assert!(candidates(".\n..\n", &cwd).is_empty());
    }

    #[test]
    fn a_script_runs_with_the_words_of_the_line() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-bashcomp-{}", std::process::id())),
        );
        std::fs::create_dir_all(dir.join("completions")).unwrap();
        std::fs::write(dir.join("bash_completion"), "").unwrap();
        std::fs::write(
            dir.join("completions/hzdemo"),
            "_hzdemo() { COMPREPLY=($(compgen -W \"start stop status\" -- \"$2\")); }\ncomplete -F _hzdemo hzdemo\n",
        )
        .unwrap();
        let path_var = std::env::var("PATH").unwrap_or_default();
        if find_program(&path_var, "bash").is_none() {
            return;
        }
        let words = ["hzdemo".to_owned(), "st".to_owned()];
        let ctx = CompletionCtx {
            words: &words,
            current: 1,
            cwd: &dir,
        };
        let script = dir.join("completions/hzdemo");
        let main = dir.join("bash_completion");
        let mut args = vec![
            "-c",
            RUNNER,
            "hzksh-complete",
            main.to_str().unwrap(),
            script.to_str().unwrap(),
            "1",
        ];
        args.extend(ctx.words.iter().map(String::as_str));
        let (_, out, _) = crate::run_within("bash", &args, &dir, TIMEOUT);
        let found: Vec<String> = candidates(&out, &dir)
            .into_iter()
            .map(|c| c.value)
            .collect();
        assert_eq!(found, ["start", "stop", "status"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
