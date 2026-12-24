//! Bytes that are not UTF-8, carried through the shell's `String`s.
//!
//! Text enters the shell from files, pipes, the environment and directory
//! listings as bytes. Valid UTF-8 stays as it is; each byte that is not
//! part of valid UTF-8 becomes one character of [`RAW_BASE`]`..` (the end
//! of plane 16, private use), and turns back into the same byte wherever
//! text leaves the shell: output, arguments, the environment, file names.
//! So `x=$(printf '\xff')` keeps one byte, and a file named `\xff` is found
//! again by `ls`, `rm` and `[ -e ]`.
//!
//! shortcut: valid UTF-8 input that already holds these code points comes
//! back out as single bytes. They are private use at the very end of
//! Unicode, so no text in practice carries them.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

/// The character standing for byte `b` is `RAW_BASE + b` (`b` >= 0x80).
const RAW_BASE: u32 = 0x10_FF00;

/// The character that stands for the byte `byte` (0x80..=0xff); other
/// bytes are plain ASCII and stand for themselves.
pub fn raw_char(byte: u8) -> char {
    match byte {
        0..=0x7f => char::from(byte),
        _ => char::from_u32(RAW_BASE + u32::from(byte)).unwrap_or(char::REPLACEMENT_CHARACTER),
    }
}

/// The byte `c` stands for, when it is one of the raw characters.
pub fn raw_byte(c: char) -> Option<u8> {
    let code = u32::from(c);
    (RAW_BASE + 0x80..=RAW_BASE + 0xff)
        .contains(&code)
        .then(|| (code - RAW_BASE) as u8)
}

/// `bytes` as shell text: valid UTF-8 as is, other bytes as raw characters.
pub fn decode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        out.extend(chunk.invalid().iter().map(|&byte| raw_char(byte)));
    }
    out
}

/// Owned form of [`decode`], free when the bytes are already UTF-8.
pub fn decode_vec(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => decode(error.as_bytes()),
    }
}

/// The bytes `text` stands for: raw characters back to their bytes.
pub fn encode(text: &str) -> Cow<'_, [u8]> {
    if !text.chars().any(|c| raw_byte(c).is_some()) {
        return Cow::Borrowed(text.as_bytes());
    }
    let mut out = Vec::with_capacity(text.len());
    let mut buf = [0; 4];
    for c in text.chars() {
        match raw_byte(c) {
            Some(byte) => out.push(byte),
            None => out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes()),
        }
    }
    Cow::Owned(out)
}

/// `text` as an OS string (an argument, an environment value).
pub fn os(text: &str) -> OsString {
    OsString::from_vec(encode(text).into_owned())
}

/// `text` as a file name.
pub fn path(text: &str) -> PathBuf {
    PathBuf::from(os(text))
}

/// An OS string (a file name, an argument) as shell text.
pub fn from_os(text: &OsStr) -> String {
    decode(text.as_bytes())
}

/// `text` for the screen: each raw byte as `\xHH` (a lone byte has no
/// glyph of its own).
pub fn visible(text: &str) -> Cow<'_, str> {
    if !text.chars().any(|c| raw_byte(c).is_some()) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .map(|c| match raw_byte(c) {
                Some(byte) => format!("\\x{byte:02x}"),
                None => c.to_string(),
            })
            .collect(),
    )
}

/// Wraps a stream so the raw characters the shell writes go out as the
/// bytes they stand for. A raw character is four bytes of UTF-8 (`f4 8f
/// be|bf xx`); one split across two writes is held until the rest comes.
pub struct RawOut<W: Write> {
    inner: W,
    held: Vec<u8>,
}

impl<W: Write> RawOut<W> {
    pub fn new(inner: W) -> Self {
        RawOut {
            inner,
            held: Vec::new(),
        }
    }
}

/// How many bytes at the end of `bytes` may be the start of a raw character.
fn partial_tail(bytes: &[u8]) -> usize {
    let prefix = [0xf4, 0x8f];
    for len in (1..=3.min(bytes.len())).rev() {
        let tail = &bytes[bytes.len() - len..];
        let fits = tail.iter().enumerate().all(|(i, &b)| match i {
            0 | 1 => b == prefix[i],
            _ => b == 0xbe || b == 0xbf,
        });
        if fits {
            return len;
        }
    }
    0
}

/// `bytes` with each complete raw character turned back into its byte.
fn unraw(bytes: &[u8]) -> Cow<'_, [u8]> {
    if !bytes.windows(2).any(|pair| pair == [0xf4, 0x8f]) {
        return Cow::Borrowed(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let raw = bytes[i..].starts_with(&[0xf4, 0x8f])
            && i + 3 < bytes.len()
            && matches!(bytes[i + 2], 0xbe | 0xbf)
            && (0x80..=0xbf).contains(&bytes[i + 3]);
        if raw {
            out.push(0x80 + ((bytes[i + 2] & 1) << 6) + (bytes[i + 3] & 0x3f));
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Cow::Owned(out)
}

impl<W: Write> Write for RawOut<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut data = std::mem::take(&mut self.held);
        data.extend_from_slice(buf);
        let keep = partial_tail(&data);
        let ready = data.len() - keep;
        self.inner.write_all(&unraw(&data[..ready]))?;
        self.held = data[ready..].to_vec();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.held.is_empty() {
            let held = std::mem::take(&mut self.held);
            self.inner.write_all(&held)?;
        }
        self.inner.flush()
    }
}

impl<W: Write> Drop for RawOut<W> {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_round_trips() {
        let all: Vec<u8> = (0..=255).collect();
        let text = decode(&all);
        assert_eq!(encode(&text).as_ref(), all.as_slice());
        assert_eq!(os(&text).as_bytes(), all.as_slice());
    }

    #[test]
    fn utf8_is_left_alone() {
        assert_eq!(decode("añ€😀".as_bytes()), "añ€😀");
        assert!(matches!(encode("añ€😀"), Cow::Borrowed(_)));
        assert_eq!(decode(b"\xc3"), raw_char(0xc3).to_string());
    }

    #[test]
    fn output_turns_raw_characters_into_bytes_even_split() {
        let text = format!("a{}b{}", raw_char(0xff), raw_char(0x80));
        let bytes = text.as_bytes();
        for cut in 0..bytes.len() {
            let mut out = Vec::new();
            {
                let mut raw = RawOut::new(&mut out);
                raw.write_all(&bytes[..cut]).unwrap();
                raw.write_all(&bytes[cut..]).unwrap();
            }
            assert_eq!(out, b"a\xffb\x80", "cut at {cut}");
        }
    }

    #[test]
    fn a_lone_prefix_is_written_as_is() {
        let mut out = Vec::new();
        {
            let mut raw = RawOut::new(&mut out);
            raw.write_all(b"x\xf4\x8f").unwrap();
        }
        assert_eq!(out, b"x\xf4\x8f");
    }
}
