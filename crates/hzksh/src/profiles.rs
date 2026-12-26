//! Environment profiles: `[profiles.<name>]` in config.toml holds
//! variables (`AWS_PROFILE`, `KUBECONFIG`, `GIT_AUTHOR_EMAIL`...) that
//! `profile use <name>` exports and `profile off` puts back as they were.
//! A profile with `dirs` turns itself on inside those folders and off on
//! leaving them. `$HZKSH_PROFILE` names the one on, for the `profile`
//! segment.
//!
//! ```toml
//! [profiles.work]
//! dirs = ["~/work/**"]
//! AWS_PROFILE = "work"
//! GIT_AUTHOR_EMAIL = "me@company.example"
//! ```

use std::path::{Path, PathBuf};

use toml::Value;

use crate::project::Before;
use crate::shell::Shell;

/// The variable naming the profile on.
pub const VAR: &str = "HZKSH_PROFILE";

/// One `[profiles.<name>]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub name: String,
    /// The variables, in name order, `~/` already expanded.
    pub vars: Vec<(String, String)>,
    /// Folder patterns (`~/work/**`) where it turns on by itself.
    pub dirs: Vec<String>,
}

/// The profile in use.
#[derive(Debug)]
struct Active {
    name: String,
    /// Turned on by its `dirs`, so leaving them turns it off.
    auto: bool,
    before: Vec<Before>,
}

/// The profile state of a shell.
#[derive(Debug, Default)]
pub struct Profiles {
    active: Option<Active>,
    /// The directory the last automatic check was made for.
    checked: Option<PathBuf>,
    /// A profile turned off by hand inside its own folders: it stays off
    /// until the shell leaves them.
    held_off: Option<String>,
}

impl Profiles {
    /// The name of the profile on, and whether its folders turned it on.
    pub fn active(&self) -> Option<(&str, bool)> {
        self.active.as_ref().map(|a| (a.name.as_str(), a.auto))
    }
}

/// `NAME` is a variable name: letters, digits and `_`, not starting with
/// a digit.
fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `~/x` → `$HOME/x`.
pub fn expand_home(text: &str, home: Option<&str>) -> String {
    match (text.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.trim_end_matches('/'))
        }
        _ => text.to_owned(),
    }
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Integer(n) => Some(n.to_string()),
        Value::Float(n) => Some(n.to_string()),
        Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

/// The `[profiles]` of `config`, in name order. Keys that are not variable
/// names or not plain values are left out (`hzksh config check` names
/// them).
pub fn from_config(config: &crate::config::Config, home: Option<&str>) -> Vec<Profile> {
    let Some(tables) = config.section("profiles") else {
        return Vec::new();
    };
    tables
        .iter()
        .filter_map(|(name, table)| Some((name, table.as_table()?)))
        .map(|(name, table)| {
            let dirs = table
                .get("dirs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let vars = table
                .iter()
                .filter(|(key, _)| key.as_str() != "dirs" && is_name(key))
                .filter_map(|(key, value)| Some((key.clone(), expand_home(&scalar(value)?, home))))
                .collect();
            Profile {
                name: name.clone(),
                vars,
                dirs,
            }
        })
        .collect()
}

/// What is wrong in `[profiles]`, as `(profile, key, why)`; an empty key
/// is the profile itself.
pub fn problems(config: &crate::config::Config) -> Vec<(String, String, String)> {
    let Some(tables) = config.section("profiles") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (name, table) in tables {
        let Some(table) = table.as_table() else {
            found.push((
                name.clone(),
                String::new(),
                format!("`profiles.{name}` is not a table: write [profiles.{name}]"),
            ));
            continue;
        };
        for (key, value) in table {
            let why = match key.as_str() {
                "dirs" => value
                    .as_array()
                    .filter(|dirs| dirs.iter().all(Value::is_str))
                    .is_none()
                    .then_some("is not a list of folder patterns"),
                _ if !is_name(key) => Some("is not a variable name"),
                _ => scalar(value)
                    .is_none()
                    .then_some("is not a text, a number or true/false"),
            };
            if let Some(why) = why {
                found.push((
                    name.clone(),
                    key.clone(),
                    format!("`profiles.{name}.{key}` {why}"),
                ));
            }
        }
    }
    found
}

/// Whether `pattern` (`~/work/**`, `/srv/*/app`) takes in `dir`: `*`
/// spans folders, and `x/**` also takes `x` itself.
pub fn dir_matches(pattern: &str, dir: &Path, home: Option<&str>) -> bool {
    let pattern = expand_home(pattern, home);
    let dir = dir.to_string_lossy();
    if let Some(base) = pattern.strip_suffix("/**")
        && dir.trim_end_matches('/') == base.trim_end_matches('/')
    {
        return true;
    }
    crate::parse::pattern::Pattern::new(&pattern).matches(&dir)
}

/// The profile whose `dirs` take in `dir`; when several do, the one with
/// the longest pattern (the most precise).
pub fn for_dir<'a>(profiles: &'a [Profile], dir: &Path, home: Option<&str>) -> Option<&'a Profile> {
    profiles
        .iter()
        .filter_map(|profile| {
            let longest = profile
                .dirs
                .iter()
                .filter(|pattern| dir_matches(pattern, dir, home))
                .map(String::len)
                .max()?;
            Some((longest, profile))
        })
        .max_by_key(|(longest, _)| *longest)
        .map(|(_, profile)| profile)
}

/// Exports `profile`'s variables and names it in `$HZKSH_PROFILE`,
/// turning off the one on first.
pub fn apply(shell: &mut Shell, profile: &Profile, auto: bool) {
    off(shell);
    let mut before = Vec::new();
    for (name, value) in &profile.vars {
        before.extend(crate::project::export(shell, name, value));
    }
    before.extend(crate::project::export(shell, VAR, &profile.name));
    shell.profiles.active = Some(Active {
        name: profile.name.clone(),
        auto,
        before,
    });
}

/// Puts back every variable as it was before the profile on; its name, or
/// `None` when none was on.
pub fn off(shell: &mut Shell) -> Option<String> {
    let active = shell.profiles.active.take()?;
    crate::project::restore(shell, active.before);
    Some(active.name)
}

/// `profile off` by hand: inside the profile's own folders it then stays
/// off until the shell leaves them.
pub fn off_by_hand(shell: &mut Shell) -> Option<String> {
    let name = off(shell)?;
    shell.profiles.checked = None;
    let home = shell.var("HOME");
    let profiles = from_config(&shell.config, home.as_deref());
    let here = for_dir(&profiles, &shell.cwd, home.as_deref()).map(|p| p.name.clone());
    shell.profiles.held_off = here.filter(|here| *here == name);
    Some(name)
}

/// Called before each prompt: entering a profile's `dirs` turns it on,
/// leaving them turns it off. A profile turned on by hand stays. Nothing
/// is read while the directory stays the same.
pub fn update(shell: &mut Shell) {
    if shell.profiles.checked.as_deref() == Some(shell.cwd.as_path()) {
        return;
    }
    shell.profiles.checked = Some(shell.cwd.clone());
    if shell.profiles.active.as_ref().is_some_and(|a| !a.auto) {
        return;
    }
    let home = shell.var("HOME");
    let profiles = from_config(&shell.config, home.as_deref());
    let found = for_dir(&profiles, &shell.cwd, home.as_deref());
    if shell.profiles.held_off.as_deref() != found.map(|p| p.name.as_str()) {
        shell.profiles.held_off = None;
    }
    let current = shell.profiles.active.as_ref().map(|a| a.name.as_str());
    if current == found.map(|p| p.name.as_str()) {
        return;
    }
    let Some(profile) = found.filter(|p| shell.profiles.held_off.as_deref() != Some(&p.name))
    else {
        off(shell);
        return;
    };
    let profile = profile.clone();
    apply(shell, &profile, true);
}

/// The email a commit here should have, and who says so: the profile on
/// (its `GIT_AUTHOR_EMAIL`), else the first `[git] identity` rule whose
/// `dir` takes in the current folder.
pub fn expected_email(shell: &Shell) -> Option<(String, String)> {
    if let Some(active) = &shell.profiles.active {
        let home = shell.var("HOME");
        let profiles = from_config(&shell.config, home.as_deref());
        let email = profiles
            .iter()
            .find(|p| p.name == active.name)
            .and_then(|p| p.vars.iter().find(|(name, _)| name == "GIT_AUTHOR_EMAIL"))
            .map(|(_, email)| email.clone());
        if let Some(email) = email {
            return Some((email, format!("profile {}", active.name)));
        }
    }
    let home = shell.var("HOME");
    shell
        .config
        .section("git")?
        .get("identity")?
        .as_array()?
        .iter()
        .filter_map(Value::as_table)
        .find_map(|rule| {
            let dir = rule.get("dir")?.as_str()?;
            let email = rule.get("email")?.as_str()?;
            dir_matches(dir, &shell.cwd, home.as_deref())
                .then(|| (email.to_owned(), format!("[git] identity for {dir}")))
        })
}

/// The subcommand of a `git` line: the first word after the options
/// (`git -C dir commit` → `commit`).
fn git_subcommand(words: &[String]) -> Option<&str> {
    if words.first().map(String::as_str) != Some("git") {
        return None;
    }
    let mut rest = words[1..].iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                rest.next();
            }
            option if option.starts_with('-') => {}
            subcommand => return Some(subcommand),
        }
    }
    None
}

/// Whether `words` make a commit with the identity git works out by itself
/// (no `--author`).
pub fn is_commit(words: &[String]) -> bool {
    git_subcommand(words) == Some("commit")
        && !words.iter().any(|word| word.starts_with("--author"))
}

/// The email git will write as the author here: `git var GIT_AUTHOR_IDENT`
/// with the shell's variables (so `GIT_AUTHOR_EMAIL` counts).
pub fn commit_email(shell: &Shell) -> Option<String> {
    let mut git = hzksh_api::process(shell, "git")?;
    let out = git
        .args(["var", "GIT_AUTHOR_IDENT"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let ident = String::from_utf8_lossy(&out.stdout);
    let start = ident.find('<')? + 1;
    let end = ident[start..].find('>')? + start;
    Some(ident[start..end].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(text: &str) -> crate::config::Config {
        crate::config::Config::parse(text).unwrap()
    }

    #[test]
    fn profiles_are_read_with_their_variables_and_folders() {
        let config = config(
            "[profiles.work]\ndirs = [\"~/work/**\"]\nAWS_PROFILE = \"work\"\n\
             KUBECONFIG = \"~/.kube/work\"\nLEVEL = 3\n\"bad name\" = \"x\"\n\
             [profiles.home]\nAWS_PROFILE = \"me\"\n",
        );
        let profiles = from_config(&config, Some("/home/u"));
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].name, "home");
        let work = &profiles[1];
        assert_eq!(work.dirs, ["~/work/**"]);
        assert_eq!(
            work.vars,
            [
                ("AWS_PROFILE".to_owned(), "work".to_owned()),
                ("KUBECONFIG".to_owned(), "/home/u/.kube/work".to_owned()),
                ("LEVEL".to_owned(), "3".to_owned()),
            ]
        );
        let found = problems(&config);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].2,
            "`profiles.work.bad name` is not a variable name"
        );
    }

    #[test]
    fn wrong_values_are_named() {
        let config = config("[profiles]\nloose = 1\n[profiles.a]\ndirs = \"~/x\"\nLIST = [1]\n");
        let messages: Vec<String> = problems(&config).into_iter().map(|p| p.2).collect();
        assert!(
            messages.contains(&"`profiles.a.dirs` is not a list of folder patterns".to_owned())
        );
        assert!(
            messages
                .contains(&"`profiles.a.LIST` is not a text, a number or true/false".to_owned())
        );
        assert!(
            messages
                .iter()
                .any(|m| m.starts_with("`profiles.loose` is not a table"))
        );
    }

    #[test]
    fn folders_match_below_and_at_the_base() {
        let home = Some("/home/u");
        assert!(dir_matches("~/work/**", Path::new("/home/u/work"), home));
        assert!(dir_matches(
            "~/work/**",
            Path::new("/home/u/work/a/b"),
            home
        ));
        assert!(!dir_matches(
            "~/work/**",
            Path::new("/home/u/workshop"),
            home
        ));
        assert!(!dir_matches("~/work/**", Path::new("/home/u"), home));
        assert!(dir_matches("/srv/*/app", Path::new("/srv/x/app"), home));
        let profiles = vec![
            Profile {
                name: "wide".into(),
                vars: vec![],
                dirs: vec!["~/work/**".into()],
            },
            Profile {
                name: "client".into(),
                vars: vec![],
                dirs: vec!["~/work/client/**".into()],
            },
        ];
        let at = |dir: &str| for_dir(&profiles, Path::new(dir), home).map(|p| p.name.as_str());
        assert_eq!(at("/home/u/work/client/x"), Some("client"));
        assert_eq!(at("/home/u/work/other"), Some("wide"));
        assert_eq!(at("/tmp"), None);
    }

    #[test]
    fn commits_are_told_from_other_git_commands() {
        let words = |line: &str| crate::guard::words(line);
        assert!(is_commit(&words("git commit -m x")));
        assert!(is_commit(&words("git -C repo commit")));
        assert!(is_commit(&words("git -c user.name=x commit --amend")));
        assert!(!is_commit(&words("git commit --author='A <a@b>'")));
        assert!(!is_commit(&words("git log commit")));
        assert!(!is_commit(&words("git status")));
        assert!(!is_commit(&words("echo git commit")));
    }

    #[test]
    fn use_and_off_put_every_variable_back() {
        let mut shell = Shell::new(crate::shell::Vars::default(), PathBuf::from("/tmp"));
        shell.vars.export("AWS_PROFILE", Some("mine"));
        shell.vars.set("LOCAL", "plain");
        shell.config =
            config("[profiles.work]\nAWS_PROFILE = \"work\"\nLOCAL = \"x\"\nNEW = \"y\"\n");
        let profiles = from_config(&shell.config, None);
        apply(&mut shell, &profiles[0], false);
        assert_eq!(shell.var("AWS_PROFILE").as_deref(), Some("work"));
        assert_eq!(shell.var("NEW").as_deref(), Some("y"));
        assert_eq!(shell.var(VAR).as_deref(), Some("work"));
        assert_eq!(shell.profiles.active(), Some(("work", false)));
        assert_eq!(off(&mut shell).as_deref(), Some("work"));
        assert_eq!(shell.var("AWS_PROFILE").as_deref(), Some("mine"));
        assert!(shell.vars.get_var("AWS_PROFILE").unwrap().exported);
        assert_eq!(shell.var("LOCAL").as_deref(), Some("plain"));
        assert!(!shell.vars.get_var("LOCAL").unwrap().exported);
        assert_eq!(shell.var("NEW"), None);
        assert_eq!(shell.var(VAR), None);
        assert_eq!(off(&mut shell), None);
    }

    #[test]
    fn folders_turn_a_profile_on_and_off() {
        let mut shell = Shell::new(crate::shell::Vars::default(), PathBuf::from("/home/u"));
        shell.vars.export("HOME", Some("/home/u"));
        shell.config = config(
            "[profiles.work]\ndirs = [\"~/work/**\"]\nAWS_PROFILE = \"work\"\n\
             [profiles.other]\nAWS_PROFILE = \"other\"\n",
        );
        update(&mut shell);
        assert_eq!(shell.profiles.active(), None);
        shell.cwd = PathBuf::from("/home/u/work/app");
        update(&mut shell);
        assert_eq!(shell.profiles.active(), Some(("work", true)));
        assert_eq!(shell.var("AWS_PROFILE").as_deref(), Some("work"));
        // Off by hand inside its folders: it stays off there.
        off_by_hand(&mut shell);
        shell.cwd = PathBuf::from("/home/u/work/app/src");
        update(&mut shell);
        assert_eq!(shell.profiles.active(), None);
        // Out and back in: on again.
        shell.cwd = PathBuf::from("/home/u");
        update(&mut shell);
        shell.cwd = PathBuf::from("/home/u/work");
        update(&mut shell);
        assert_eq!(shell.profiles.active(), Some(("work", true)));
        shell.cwd = PathBuf::from("/home/u");
        update(&mut shell);
        assert_eq!(shell.profiles.active(), None);
        assert_eq!(shell.var("AWS_PROFILE"), None);
        // One turned on by hand stays wherever the shell goes.
        let other = from_config(&shell.config, None).remove(0);
        apply(&mut shell, &other, false);
        shell.cwd = PathBuf::from("/home/u/work");
        update(&mut shell);
        assert_eq!(shell.profiles.active(), Some(("other", false)));
    }

    #[test]
    fn the_expected_email_comes_from_the_profile_or_the_folder_rule() {
        let mut shell = Shell::new(
            crate::shell::Vars::default(),
            PathBuf::from("/home/u/work/x"),
        );
        shell.vars.export("HOME", Some("/home/u"));
        shell.config = config(
            "[git]\nidentity = [{ dir = \"~/work/**\", email = \"me@company.example\" }]\n\
             [profiles.oss]\nGIT_AUTHOR_EMAIL = \"me@oss.example\"\n",
        );
        assert_eq!(
            expected_email(&shell),
            Some((
                "me@company.example".into(),
                "[git] identity for ~/work/**".into()
            ))
        );
        let oss = from_config(&shell.config, None).remove(0);
        apply(&mut shell, &oss, false);
        assert_eq!(
            expected_email(&shell),
            Some(("me@oss.example".into(), "profile oss".into()))
        );
        off(&mut shell);
        shell.cwd = PathBuf::from("/tmp");
        assert_eq!(expected_email(&shell), None);
    }
}
