//! `hzksh bug-report`: the text of an issue, for the user to read and
//! paste: version, system, terminal, what `hzksh doctor` says, the config
//! with anything that looks like a secret masked, and the latest internal
//! error. Nothing is sent anywhere.

use std::path::Path;

use crate::ShellError;

/// Words in a key name that mark its value as private.
const PRIVATE: [&str; 5] = ["key", "token", "secret", "password", "pass"];

/// `source` with the value of each key whose name looks private replaced
/// by `"…"`.
pub fn masked_config(source: &str) -> String {
    source
        .lines()
        .map(|line| {
            let Some((key, _)) = line.split_once('=') else {
                return line.to_owned();
            };
            let name = key.trim().trim_matches('"').to_ascii_lowercase();
            let private = !line.trim_start().starts_with('#')
                && PRIVATE.iter().any(|word| name.contains(word));
            match private {
                true => format!("{}= \"…\"", key),
                false => line.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The `PRETTY_NAME` of `/etc/os-release`.
fn system() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))
        .map(|name| name.trim_matches('"').to_owned())
        .unwrap_or_else(|| std::env::consts::OS.to_owned());
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    match kernel.trim() {
        "" => name,
        kernel => format!("{name}, kernel {kernel}"),
    }
}

fn terminal(var: &dyn Fn(&str) -> Option<String>) -> String {
    let mut parts: Vec<String> = ["TERM", "TERM_PROGRAM", "COLORTERM"]
        .iter()
        .filter_map(|name| var(name).map(|value| format!("{name}={value}")))
        .collect();
    if var("WT_SESSION").is_some() {
        parts.push("Windows Terminal".to_owned());
    }
    if let Some(distro) = var("WSL_DISTRO_NAME") {
        parts.push(format!("WSL ({distro})"));
    }
    parts.join(", ")
}

/// What `hzksh doctor` prints (piped, so without colors).
fn doctor() -> String {
    let Ok(me) = std::env::current_exe() else {
        return "(could not run hzksh doctor)".to_owned();
    };
    std::process::Command::new(me)
        .arg("doctor")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
        .unwrap_or_else(|error| format!("(could not run hzksh doctor: {error})"))
}

/// The latest internal error of the last week, in full.
fn latest_crash(dir: Option<&Path>) -> Option<String> {
    let (file, _) = crate::crash::recent(dir?).into_iter().next()?;
    let age = file.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    (age.as_secs() < 7 * 24 * 3600)
        .then(|| std::fs::read_to_string(&file).ok())
        .flatten()
}

pub fn run(args: &[String]) -> Result<(), ShellError> {
    if let Some(extra) = args.first() {
        return Err(ShellError::new(
            "USAGE",
            format!("hzksh bug-report: unknown argument {extra}"),
        ));
    }
    let var = |name: &str| std::env::var(name).ok();
    let config = crate::config::config_dir(&var)
        .map(|dir| dir.join("config.toml"))
        .and_then(|file| std::fs::read_to_string(file).ok());
    let crash = latest_crash(crate::crash::dir(&var).as_deref());
    let mut text = format!(
        "## What happened\n\n(what you did, what you expected, what you saw)\n\n\
         ## Setup\n\n\
         - hzksh {}\n- system: {}\n- terminal: {}\n\n\
         ## hzksh doctor\n\n```\n{}\n```\n",
        env!("CARGO_PKG_VERSION"),
        system(),
        terminal(&var),
        doctor(),
    );
    if let Some(config) = config {
        text.push_str(&format!(
            "\n## config.toml (values that look private are masked)\n\n```toml\n{}\n```\n",
            masked_config(&config).trim_end()
        ));
    }
    if let Some(crash) = crash {
        text.push_str(&format!(
            "\n## Latest internal error\n\n```\n{}\n```\n",
            crash.trim_end()
        ));
    }
    // The home directory names the user: it shows as `~`.
    if let Some(home) = var("HOME").filter(|home| home.len() > 1) {
        text = text.replace(&home, "~");
    }
    println!("{text}");
    eprintln!("hzksh: read it before you paste it; nothing was sent");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_values_are_masked_and_the_rest_kept() {
        let source = "[prompt]\nlines = 2\n[secrets]\nOPENAI_API_KEY = \"sk-123\"\n\
                      github_token = \"ghp\"\n# api_key = \"example\"\n";
        assert_eq!(
            masked_config(source),
            "[prompt]\nlines = 2\n[secrets]\nOPENAI_API_KEY = \"…\"\n\
             github_token = \"…\"\n# api_key = \"example\""
        );
    }
}
