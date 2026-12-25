//! `encode64`: base64 from the arguments or standard input.
//!
//! - `encode64 text` (`e64`): prints the base64 of the text.
//! - `decode64 text` (`d64`): prints what the base64 holds; standard and
//!   URL-safe alphabets, padding optional.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub struct Encode64;

impl Plugin for Encode64 {
    fn name(&self) -> &'static str {
        "encode64"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("encode64", Tool::Encode);
        registry.command("e64", Tool::Encode);
        registry.command("decode64", Tool::Decode);
        registry.command("d64", Tool::Decode);
        Ok(())
    }
}

enum Tool {
    Encode,
    Decode,
}

pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, byte)| n | u32::from(*byte) << (16 - 8 * i));
        for i in 0..4 {
            match i <= chunk.len() {
                true => out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize])),
                false => out.push('='),
            }
        }
    }
    out
}

fn sextet(c: u8) -> Option<u32> {
    let value = match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' | b'-' => 62,
        b'/' | b'_' => 63,
        _ => return None,
    };
    Some(u32::from(value))
}

/// `None` when `text` is not base64.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let digits = digits
        .strip_suffix(b"==")
        .or_else(|| digits.strip_suffix(b"="))
        .unwrap_or(&digits);
    if digits.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(digits.len() * 3 / 4);
    for chunk in digits.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= sextet(*c)? << (18 - 6 * i);
        }
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i) & 255) as u8);
        }
    }
    Some(out)
}

/// The arguments joined by spaces, or standard input when there are none:
/// text loses its last newline, binary input stays whole.
fn input(args: &[String], io: &mut Io<'_>) -> Result<Vec<u8>, PluginError> {
    if args.len() > 1 {
        return Ok(args[1..].join(" ").into_bytes());
    }
    let mut bytes = Vec::new();
    io.stdin.read_to_end(&mut bytes)?;
    if bytes.ends_with(b"\n") && std::str::from_utf8(&bytes).is_ok() {
        bytes.pop();
    }
    Ok(bytes)
}

impl Command for Tool {
    fn run(&self, args: &[String], io: &mut Io<'_>, _: &mut dyn Shell) -> Result<i32, PluginError> {
        let text = input(args, io)?;
        match self {
            Tool::Encode => writeln!(io.stdout, "{}", encode(&text))?,
            Tool::Decode => {
                let Some(bytes) = std::str::from_utf8(&text).ok().and_then(decode) else {
                    writeln!(io.stderr, "decode64: not base64")?;
                    return Ok(1);
                };
                io.stdout.write_all(&bytes)?;
            }
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_junk() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("hzksh!", "aHprc2gh"),
        ] {
            assert_eq!(encode(plain.as_bytes()), coded);
            assert_eq!(decode(coded).unwrap(), plain.as_bytes());
        }
        assert_eq!(decode("Zm8").unwrap(), b"fo");
        assert_eq!(decode("-_8=").unwrap(), [0xfb, 0xff]);
        assert_eq!(decode("Zm9v\n"), Some(b"foo".to_vec()));
        assert_eq!(decode("not base64!"), None);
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
        let status = tool.run(&["encode64".to_owned()], &mut io, &mut shell);
        (status, out)
    }

    #[test]
    fn binary_input_is_encoded_as_it_is() {
        let (status, out) = run_on(Tool::Encode, b"\xff\x00\n");
        assert_eq!(status.unwrap(), 0);
        assert_eq!(out, b"/wAK\n");
    }
}
