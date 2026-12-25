//! `hzksh wsl profile [--font FACE] [--remove]`: a Windows Terminal profile
//! that opens hzksh in this distribution, written as a fragment the
//! terminal picks up on its next start.

use std::path::PathBuf;

use crate::ShellError;
use crate::i18n::tr;

const WSL_USAGE: &str = "WSL_USAGE";
const NOT_WSL: &str = "NOT_WSL";
const WSL_FAILED: &str = "WSL_FAILED";

fn json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `text` as one word of a Windows command line.
fn windows_word(text: &str) -> String {
    match text.contains([' ', '\t', '"']) {
        true => format!("\"{}\"", text.replace('"', "\\\"")),
        false => text.to_owned(),
    }
}

/// The fragment: one profile, `wsl.exe` into this distribution, at home,
/// running this binary as a login shell.
pub fn fragment(distro: &str, exe: &str, font: Option<&str>) -> String {
    let font = font.map_or(String::new(), |face| {
        format!(",\n      \"font\": {{ \"face\": {} }}", json(face))
    });
    format!(
        "{{\n  \"profiles\": [\n    {{\n      \"name\": {},\n      \"commandline\": {},{font}\n    }}\n  ]\n}}\n",
        json(&format!("hzksh ({distro})")),
        json(&format!(
            "wsl.exe -d {} --cd ~ -e {} -l",
            windows_word(distro),
            windows_word(exe)
        )),
    )
}

fn fragment_path() -> Option<PathBuf> {
    let data = hzksh_api::paths::data_home(&|name| std::env::var(name).ok());
    let local = crate::wsl::local_app_data(data.as_deref())?;
    Some(local.join("Microsoft/Windows Terminal/Fragments/hzksh/hzksh.json"))
}

pub fn run(args: &[String]) -> Result<(), ShellError> {
    let usage = || {
        ShellError::new(
            WSL_USAGE,
            "usage: hzksh wsl profile [--font FACE] [--remove]",
        )
    };
    let [what, rest @ ..] = args else {
        return Err(usage());
    };
    if what != "profile" {
        return Err(usage());
    }
    let (font, remove) = match rest {
        [] => (None, false),
        [flag] if flag == "--remove" => (None, true),
        [flag, face] if flag == "--font" => (Some(face.clone()), false),
        _ => return Err(usage()),
    };
    let distro = crate::wsl::distro(&|name| std::env::var(name).ok())
        .ok_or_else(|| ShellError::new(NOT_WSL, "hzksh wsl: only under WSL"))?;
    let path = fragment_path().ok_or_else(|| {
        ShellError::new(
            WSL_FAILED,
            "hzksh wsl: could not find the Windows user folder",
        )
    })?;
    let shown = path.display().to_string();
    if remove {
        let _ = std::fs::remove_file(&path);
        let _ = path.parent().map(std::fs::remove_dir);
        println!("{}", tr(&format!("removed {shown}")));
        return Ok(());
    }
    let font = font.or_else(|| crate::wsl::nerd_fonts().into_iter().next());
    let exe =
        std::env::current_exe().map_err(|error| ShellError::new(WSL_FAILED, error.to_string()))?;
    let failed =
        |error: std::io::Error| ShellError::new(WSL_FAILED, format!("hzksh wsl: {shown}: {error}"));
    std::fs::create_dir_all(path.parent().unwrap_or(&path)).map_err(failed)?;
    std::fs::write(
        &path,
        fragment(&distro, &exe.display().to_string(), font.as_deref()),
    )
    .map_err(failed)?;
    println!("{}", tr(&format!("wrote {shown}")));
    match font {
        Some(face) => println!("{}", tr(&format!("font: {face}"))),
        None => println!(
            "{}",
            tr(
                "no Nerd Font is installed on Windows: icons show as boxes until one is (see hzksh doctor)"
            )
        ),
    }
    println!(
        "{}",
        tr(&format!(
            "open Windows Terminal again: \"hzksh ({distro})\" is in its list of profiles"
        ))
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fragment_runs_this_binary_in_the_distro() {
        let text = fragment(
            "Ubuntu",
            "/home/me/.local/bin/hzksh",
            Some("GeistMono Nerd Font"),
        );
        assert!(text.contains(r#""name": "hzksh (Ubuntu)""#), "{text}");
        assert!(text.contains(
            r#""commandline": "wsl.exe -d Ubuntu --cd ~ -e /home/me/.local/bin/hzksh -l""#
        ));
        assert!(text.contains(r#""font": { "face": "GeistMono Nerd Font" }"#));
        assert!(!fragment("Ubuntu", "/x", None).contains("font"));
        assert_eq!(json("a\"b\\c"), r#""a\"b\\c""#);
    }

    #[test]
    fn names_with_spaces_are_quoted_on_the_command_line() {
        let text = fragment("My Distro", "/home/me/my bin/hzksh", None);
        assert!(text.contains(
            r#""commandline": "wsl.exe -d \"My Distro\" --cd ~ -e \"/home/me/my bin/hzksh\" -l""#
        ), "{text}");
    }
}
