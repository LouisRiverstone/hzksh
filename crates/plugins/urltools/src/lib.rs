//! `urltools`: `urlencode text` and `urldecode text`, from the arguments or
//! standard input, for query strings and paths.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

pub struct UrlTools;

impl Plugin for UrlTools {
    fn name(&self) -> &'static str {
        "urltools"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("urlencode", Tool::Encode);
        registry.command("urldecode", Tool::Decode);
        Ok(())
    }
}

enum Tool {
    Encode,
    Decode,
}

/// Every byte but letters, digits and `-._~` as `%XX`.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// `%XX` back to bytes and `+` to a space; a `%` without two hex digits stays.
pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .filter(|pair| pair.iter().all(u8::is_ascii_hexdigit))
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The arguments joined by spaces, or standard input without its last
/// newline when there are none.
fn input(args: &[String], io: &mut Io<'_>) -> Result<String, PluginError> {
    if args.len() > 1 {
        return Ok(args[1..].join(" "));
    }
    let mut bytes = Vec::new();
    io.stdin.read_to_end(&mut bytes)?;
    let Ok(text) = String::from_utf8(bytes) else {
        let message = hzksh_api::ui::tr(&format!("{}: the input is not UTF-8 text", args[0]));
        return Err(PluginError::new("URL_INPUT", message));
    };
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_owned())
}

impl Command for Tool {
    fn run(&self, args: &[String], io: &mut Io<'_>, _: &mut dyn Shell) -> Result<i32, PluginError> {
        let text = input(args, io)?;
        let out = match self {
            Tool::Encode => encode(&text),
            Tool::Decode => decode(&text),
        };
        writeln!(io.stdout, "{out}")?;
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes() {
        assert_eq!(encode("a b&c=ç/~"), "a%20b%26c%3D%C3%A7%2F~");
        assert_eq!(decode("a%20b+c%3D%C3%A7"), "a b c=ç");
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%zz"), "%zz");
    }

    fn run_on(tool: Tool, input: &[u8]) -> (Result<i32, PluginError>, Vec<u8>) {
        let mut stdin = input;
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut io = Io {
            stdin: &mut stdin,
            stdout: &mut out,
            stderr: &mut err,
            color: false,
        };
        let mut shell = hzksh_api::testing::FakeShell::new(std::path::Path::new("/"), &[]);
        let status = tool.run(&["urldecode".to_owned()], &mut io, &mut shell);
        (status, out)
    }

    #[test]
    fn binary_input_and_signed_escapes() {
        let error = run_on(Tool::Decode, b"\xff").0.unwrap_err();
        assert_eq!(error.code, "URL_INPUT");
        assert_eq!(decode("%+f"), "% f");
    }
}
