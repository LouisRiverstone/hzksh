//! Questions asked before a typed line runs, when it looks like an accident:
//! `rm -rf` on the home or `/`, a force push to the main branch, a change
//! in a production cluster or workspace, characters that do not show, a
//! download piped into a shell, and a commit whose email is not the one the
//! profile or `[git] identity` expects. Only at the prompt; `[safety] enabled =
//! false` turns them off. `[safety] trash = true` also sends `rm` to the
//! trash (see `builtins::trash`).

use std::borrow::Cow;
use std::io::Write;
use std::path::Path;

use crate::shell::Shell;

/// `[safety]` in `config.toml`.
pub struct Safety {
    pub enabled: bool,
    pub trash: bool,
    /// Words that mark a production context or workspace.
    pub production: Vec<String>,
    /// Branches a force push asks about.
    pub branches: Vec<String>,
}

impl Safety {
    pub fn from_shell(shell: &Shell) -> Safety {
        let section = shell.config.section("safety");
        let flag = |key: &str, default: bool| {
            section
                .and_then(|table| table.get(key))
                .and_then(toml::Value::as_bool)
                .unwrap_or(default)
        };
        let list = |key: &str, default: &[&str]| -> Vec<String> {
            match section
                .and_then(|table| table.get(key))
                .and_then(toml::Value::as_array)
            {
                Some(items) => items
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_lowercase)
                    .collect(),
                None => default.iter().map(|word| (*word).to_owned()).collect(),
            }
        };
        Safety {
            enabled: flag("enabled", true),
            trash: flag("trash", false),
            production: list("production", &["prod"]),
            branches: list("branches", &["main", "master"]),
        }
    }
}

/// The words of one simple command, quotes taken off (no expansion).
pub fn words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, '\\') => {
                word.extend(chars.next());
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                }
                started = false;
            }
            (None, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// The simple commands of `line`, split at `;`, `&&`, `||`, `|` and `&`
/// outside quotes.
pub fn commands(line: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quote: Option<char> = None;
    let mut start = 0;
    let bytes = line.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let c = bytes[at] as char;
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '\\') => at += 1,
            (None, ';' | '|' | '&' | '\n') => {
                parts.push(&line[start..at]);
                start = at + 1;
            }
            _ => {}
        }
        at += 1;
    }
    parts.push(&line[start.min(line.len())..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// Without a leading `sudo` (and its options) or `command`.
fn without_prefix(words: &[String]) -> &[String] {
    let mut rest = words;
    while let Some(first) = rest.first() {
        match first.as_str() {
            "sudo" | "command" | "doas" | "nice" => {
                rest = &rest[1..];
                while rest.first().is_some_and(|word| word.starts_with('-')) {
                    rest = &rest[1..];
                }
            }
            _ => break,
        }
    }
    rest
}

/// What `rm -rf` would wipe out: `/`, the home, `.`, `..`, or `*` in the
/// home or at `/`. `None` for anything else.
pub fn rm_danger(words: &[String], cwd: &Path, home: &str) -> Option<String> {
    let words = without_prefix(words);
    if words.first().map(String::as_str) != Some("rm") {
        return None;
    }
    let options: String = words[1..]
        .iter()
        .take_while(|word| word.starts_with('-') && *word != "--")
        .map(|word| match word.as_str() {
            "--recursive" => "r".to_owned(),
            "--force" => "f".to_owned(),
            short if !short.starts_with("--") => short[1..].to_owned(),
            _ => String::new(),
        })
        .collect();
    if !options.contains(['r', 'R']) {
        return None;
    }
    let at_top = cwd == Path::new(home) || cwd == Path::new("/");
    words[1..]
        .iter()
        .filter(|word| !word.starts_with('-'))
        .find(|target| {
            let target = target.trim_end_matches('/');
            matches!(
                target,
                "" | "~" | "$HOME" | "${HOME}" | "." | ".." | "/*" | "~/*" | "$HOME/*"
            ) || (!home.is_empty() && target == home.trim_end_matches('/'))
                || (target == "*" && at_top)
        })
        .map(|target| match target.as_str() {
            "*" => format!("everything in {}", cwd.display()),
            target if target.trim_end_matches('/').is_empty() => "/".to_owned(),
            target => target.to_owned(),
        })
}

/// Whether `git push` forces: `--force`, `-f` or a `+ref`.
/// `--force-with-lease` checks first, so it does not count.
pub fn force_push(words: &[String]) -> Option<Vec<String>> {
    let words = without_prefix(words);
    if words.first().map(String::as_str) != Some("git")
        || words.get(1).map(String::as_str) != Some("push")
    {
        return None;
    }
    let rest = &words[2..];
    let forced = rest.iter().any(|word| {
        word == "--force"
            || word == "-f"
            || (word.starts_with('-') && !word.starts_with("--") && word.contains('f'))
            || (word.starts_with('+') && word.len() > 1)
    });
    if !forced {
        return None;
    }
    // After the remote come the refs: `main`, `+main`, `HEAD:main`.
    let refs: Vec<String> = rest
        .iter()
        .filter(|word| !word.starts_with('-'))
        .skip(1)
        .map(|word| {
            let word = word.trim_start_matches('+');
            word.rsplit(':').next().unwrap_or(word).to_owned()
        })
        .collect();
    Some(refs)
}

/// The tool and what it changes, when `words` change a cluster or a
/// workspace: `kubectl apply`, `helm upgrade`, `terraform destroy`.
pub fn changes_infrastructure(words: &[String]) -> Option<&'static str> {
    const KUBECTL: &[&str] = &[
        "apply",
        "create",
        "delete",
        "edit",
        "patch",
        "replace",
        "scale",
        "rollout",
        "drain",
        "cordon",
        "uncordon",
        "taint",
        "label",
        "annotate",
        "set",
        "autoscale",
        "expose",
        "run",
    ];
    const HELM: &[&str] = &["install", "upgrade", "uninstall", "delete", "rollback"];
    const TERRAFORM: &[&str] = &["apply", "destroy", "import"];
    // Options whose value is the next word: `-n prod`, `--context x`.
    const WITH_VALUE: &[&str] = &[
        "-n",
        "--namespace",
        "--context",
        "--kubeconfig",
        "--cluster",
        "--user",
        "-s",
        "--server",
        "--kube-context",
    ];
    let words = without_prefix(words);
    let mut rest = words.get(1..).unwrap_or_default().iter();
    let verb = loop {
        let word = rest.next()?;
        if WITH_VALUE.contains(&word.as_str()) {
            rest.next();
            continue;
        }
        if !word.starts_with('-') {
            break word.as_str();
        }
    };
    match words.first().map(String::as_str)? {
        "kubectl" | "oc" if KUBECTL.contains(&verb) => Some("kube"),
        "helm" if HELM.contains(&verb) => Some("kube"),
        "terraform" | "tofu" if TERRAFORM.contains(&verb) => Some("terraform"),
        _ => None,
    }
}

/// The value after `--name` or in `--name=value`.
fn option_value(words: &[String], name: &str) -> Option<String> {
    let joined = format!("{name}=");
    words
        .iter()
        .enumerate()
        .find_map(|(at, word)| match word.strip_prefix(&joined) {
            Some(value) => Some(value.to_owned()),
            None if word == name => words.get(at + 1).cloned(),
            None => None,
        })
}

/// Characters that do not show, and letters from another alphabet inside
/// a word of Latin letters (`раypal`): each with its position.
pub fn hidden_characters(line: &str) -> Vec<(usize, char)> {
    let invisible = |c: char| {
        matches!(c as u32, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x2069 | 0xFEFF | 0xAD)
            || (c.is_control() && !matches!(c, '\t' | '\n'))
    };
    // Greek and Cyrillic.
    let foreign = |c: char| matches!(c as u32, 0x0370..=0x04FF);
    let mut found = Vec::new();
    for (at, c) in line.chars().enumerate() {
        if invisible(c) {
            found.push((at, c));
        }
    }
    let chars: Vec<char> = line.chars().collect();
    let mut start = 0;
    for (at, c) in chars
        .iter()
        .copied()
        .chain(std::iter::once(' '))
        .enumerate()
    {
        if c.is_alphanumeric() {
            continue;
        }
        let word = &chars[start..at];
        let latin = word.iter().any(char::is_ascii_alphabetic);
        if latin {
            found.extend(
                word.iter()
                    .enumerate()
                    .filter(|(_, c)| foreign(**c))
                    .map(|(offset, c)| (start + offset, *c)),
            );
        }
        start = at + 1;
    }
    found.sort_unstable();
    found
}

/// `curl URL | sh`: the download and the shell, when a line pipes one into
/// the other.
pub fn piped_to_shell(line: &str) -> Option<(String, String)> {
    let (download, run) = line.rsplit_once('|')?;
    if download.trim_end().ends_with('|') {
        return None;
    }
    let first = words(download);
    let fetches = matches!(
        without_prefix(&first).first().map(String::as_str),
        Some("curl" | "wget")
    );
    let shell = words(run);
    let runs = matches!(
        without_prefix(&shell).first().map(String::as_str),
        Some("sh" | "bash" | "zsh" | "dash" | "ksh" | "hzksh" | "fish" | "python" | "python3")
    );
    (fetches && runs && !download.contains(['|', ';', '&']))
        .then(|| (download.trim().to_owned(), run.trim().to_owned()))
}

/// Asks `question`; only `y` or `yes` (or `s`, `sim`) is a yes.
fn ask(question: &str) -> String {
    eprint!("{}", crate::i18n::tr(question));
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return String::new();
    }
    answer.trim().to_lowercase()
}

fn yes(answer: &str) -> bool {
    matches!(answer, "y" | "yes" | "s" | "sim")
}

/// Asks before a risky line; the line to run, or `None` when the answer is
/// no. With `[safety] trash`, `rm` becomes `trash`.
pub fn guard<'a>(shell: &mut Shell, line: &'a str) -> Option<Cow<'a, str>> {
    let safety = Safety::from_shell(shell);
    if !safety.enabled || shell.job_control.is_none() {
        return Some(Cow::Borrowed(line));
    }
    let hidden = hidden_characters(line);
    if !hidden.is_empty() {
        let list: Vec<String> = hidden
            .iter()
            .take(5)
            .map(|(at, c)| format!("U+{:04X} at {}", *c as u32, at + 1))
            .collect();
        let question = format!(
            "hzksh: this line has characters that look like others or do not show ({}). Run it anyway? [y/N] ",
            list.join(", ")
        );
        if !yes(&ask(&question)) {
            return None;
        }
    }
    let home = shell.var("HOME").unwrap_or_default();
    for command in commands(line) {
        let words = expand_alias(shell, words(command));
        if let Some(target) = rm_danger(&words, &shell.cwd, &home) {
            let question = format!("hzksh: this removes {target} and all below it. Run it? [y/N] ");
            if !yes(&ask(&question)) {
                return None;
            }
        }
        if let Some(refs) = force_push(&words) {
            let branch = match refs.is_empty() {
                true => current_branch(&shell.cwd),
                false => refs.into_iter().find(|name| safety.branches.contains(name)),
            };
            if let Some(branch) = branch.filter(|name| safety.branches.contains(name)) {
                let question = format!(
                    "hzksh: this force pushes to {branch}, rewriting it for everyone. Run it? [y/N] "
                );
                if !yes(&ask(&question)) {
                    return None;
                }
            }
        }
        if crate::profiles::is_commit(without_prefix(&words))
            && let Some((expected, by)) = crate::profiles::expected_email(shell)
            && let Some(actual) = crate::profiles::commit_email(shell)
            && !actual.eq_ignore_ascii_case(&expected)
        {
            let question = format!(
                "hzksh: this commit goes out as {actual}, but {by} expects {expected}. Commit anyway? [y/N] "
            );
            if !yes(&ask(&question)) {
                return None;
            }
        }
        if let Some(tool) = changes_infrastructure(&words)
            && let Some(name) = production_target(shell, tool, &words, &safety.production)
        {
            let question = format!(
                "hzksh: {} changes {name}, which looks like production. Run it? [y/N] ",
                words[0]
            );
            if !yes(&ask(&question)) {
                return None;
            }
        }
    }
    if let Some((download, run)) = piped_to_shell(line) {
        return review_script(shell, &download, &run).map(Cow::Owned);
    }
    if safety.trash
        && let Some(trashed) = as_trash(line)
    {
        return Some(Cow::Owned(trashed));
    }
    Some(Cow::Borrowed(line))
}

/// `k delete pod x` checks like `kubectl delete pod x`: the first word
/// through one alias.
fn expand_alias(shell: &Shell, mut words: Vec<String>) -> Vec<String> {
    if let Some(value) = words.first().and_then(|first| shell.aliases.get(first)) {
        let expanded = self::words(value);
        words.splice(0..1, expanded);
    }
    words
}

fn current_branch(cwd: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

/// The cluster context or Terraform workspace `words` act on, when its
/// name holds one of the `production` words.
fn production_target(
    shell: &Shell,
    tool: &str,
    words: &[String],
    production: &[String],
) -> Option<String> {
    let name = match tool {
        "kube" => option_value(words, "--context").or_else(|| {
            let files: Vec<String> =
                match shell.var("KUBECONFIG").filter(|list| !list.is_empty()) {
                    Some(list) => std::env::split_paths(&list).collect(),
                    None => vec![Path::new(&shell.var("HOME")?).join(".kube/config")],
                }
                .iter()
                .filter_map(|file| std::fs::read_to_string(file).ok())
                .collect();
            hzksh_seg_kube::kube_context(&files).map(|context| match context.cluster {
                Some(cluster) => format!("{} {cluster}", context.name),
                None => context.name,
            })
        })?,
        _ => shell
            .var("TF_WORKSPACE")
            .filter(|name| !name.is_empty())
            .or_else(|| {
                let text =
                    std::fs::read_to_string(shell.cwd.join(".terraform/environment")).ok()?;
                Some(text.trim().to_owned())
            })?,
    };
    let lower = name.to_lowercase();
    production
        .iter()
        .any(|word| lower.contains(word.as_str()))
        .then(|| name.split_whitespace().next().unwrap_or(&name).to_owned())
}

/// `curl … | sh`: offers to read the script first. The line to run then
/// feeds the downloaded file to the shell, so what runs is what was read.
fn review_script(shell: &mut Shell, download: &str, run: &str) -> Option<String> {
    let answer = ask(
        "hzksh: this runs a downloaded script without showing it. [v] view it first, [y] run, [N] cancel: ",
    );
    if yes(&answer) {
        return Some(format!("{download} | {run}"));
    }
    if answer != "v" {
        return None;
    }
    let file = std::env::temp_dir().join(format!("hzksh-script-{}.sh", std::process::id()));
    let quoted = format!("'{}'", file.to_string_lossy().replace('\'', r"'\''"));
    let status = crate::exec::run_line(shell, &format!("{download} > {quoted}"));
    if status != 0 {
        let _ = std::fs::remove_file(&file);
        return None;
    }
    crate::exec::run_line(shell, &format!("${{PAGER:-less}} {quoted}"));
    if !yes(&ask("hzksh: run this script? [y/N] ")) {
        let _ = std::fs::remove_file(&file);
        return None;
    }
    Some(format!("{run} < {quoted}; command rm -f {quoted}"))
}

/// `rm -rf a b` → `trash -- a b`, for a line that is one plain `rm`;
/// `None` when it is anything else (options after the names, pipes).
pub fn as_trash(line: &str) -> Option<String> {
    if commands(line).len() != 1 || line.contains(['|', ';', '&', '>', '<', '`', '$', '(']) {
        return None;
    }
    let mut tokens = line.split_whitespace();
    if tokens.next()? != "rm" {
        return None;
    }
    let mut rest = line.trim_start()[2..].trim_start();
    loop {
        let token = rest.split_whitespace().next()?;
        if token == "--" {
            rest = rest[2..].trim_start();
            break;
        }
        if !token.starts_with('-') {
            break;
        }
        // -i asks for each file: leave that to rm.
        if token.contains('i') && !token.starts_with("--") {
            return None;
        }
        rest = rest[token.len()..].trim_start();
    }
    let names = words(rest);
    if names.is_empty() || names.iter().any(|name| name.starts_with('-')) {
        return None;
    }
    Some(format!("trash -- {rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<String> {
        words(text)
    }

    #[test]
    fn rm_rf_on_home_root_and_star_at_home() {
        let home = "/home/me";
        let at = |cwd: &str, line: &str| rm_danger(&split(line), Path::new(cwd), home);
        assert_eq!(at("/tmp", "rm -rf /").as_deref(), Some("/"));
        assert_eq!(at("/tmp", "sudo rm -fr ~").as_deref(), Some("~"));
        assert_eq!(
            at("/tmp", "rm --recursive --force $HOME/").as_deref(),
            Some("$HOME/")
        );
        assert_eq!(
            at("/home/me", "rm -rf *").as_deref(),
            Some("everything in /home/me")
        );
        assert_eq!(at("/home/me/x", "rm -rf *"), None);
        assert_eq!(at("/tmp", "rm -rf build"), None);
        assert_eq!(at("/tmp", "rm -f /"), None);
        assert_eq!(at("/tmp", "rm -rf /home/me").as_deref(), Some("/home/me"));
    }

    #[test]
    fn force_pushes_and_their_refs() {
        assert_eq!(force_push(&split("git push --force")), Some(vec![]));
        assert_eq!(
            force_push(&split("git push -f origin main")),
            Some(vec!["main".to_owned()])
        );
        assert_eq!(
            force_push(&split("git push origin +HEAD:master")),
            Some(vec!["master".to_owned()])
        );
        assert_eq!(force_push(&split("git push --force-with-lease")), None);
        assert_eq!(force_push(&split("git push origin main")), None);
    }

    #[test]
    fn infrastructure_changes() {
        assert_eq!(
            changes_infrastructure(&split("kubectl -n x delete pod a")),
            Some("kube")
        );
        assert_eq!(changes_infrastructure(&split("kubectl get pods")), None);
        assert_eq!(
            changes_infrastructure(&split("helm upgrade app ./chart")),
            Some("kube")
        );
        assert_eq!(
            changes_infrastructure(&split("terraform apply")),
            Some("terraform")
        );
        assert_eq!(changes_infrastructure(&split("terraform plan")), None);
        assert_eq!(
            option_value(&split("kubectl --context=prod-eu apply"), "--context").as_deref(),
            Some("prod-eu")
        );
    }

    #[test]
    fn hidden_and_lookalike_characters() {
        assert!(hidden_characters("ls -la").is_empty());
        assert_eq!(hidden_characters("ls\u{200B} -la"), [(2, '\u{200B}')]);
        // A Cyrillic "а" inside a Latin word.
        assert_eq!(
            hidden_characters("curl p\u{0430}ypal.com"),
            [(6, '\u{0430}')]
        );
        assert!(hidden_characters("echo привет").is_empty());
    }

    #[test]
    fn downloads_piped_to_a_shell() {
        assert_eq!(
            piped_to_shell("curl -fsSL https://x.example/install.sh | sh"),
            Some((
                "curl -fsSL https://x.example/install.sh".to_owned(),
                "sh".to_owned()
            ))
        );
        assert!(piped_to_shell("wget -qO- x | sudo bash -s -- --yes").is_some());
        assert_eq!(piped_to_shell("curl x | jq ."), None);
        assert_eq!(piped_to_shell("cat x | sh"), None);
    }

    #[test]
    fn plain_rm_goes_to_the_trash() {
        assert_eq!(
            as_trash("rm -rf build dist").as_deref(),
            Some("trash -- build dist")
        );
        assert_eq!(as_trash("rm 'a b'").as_deref(), Some("trash -- 'a b'"));
        assert_eq!(as_trash("rm -i x"), None);
        assert_eq!(as_trash("rm x -f"), None);
        assert_eq!(as_trash("rm x && ls"), None);
        assert_eq!(as_trash("rmdir x"), None);
        assert_eq!(commands("a && b | c; 'd;e'"), ["a", "b", "c", "'d;e'"]);
    }
}
