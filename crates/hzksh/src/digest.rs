//! Checksums of files, read in pieces: SHA-256 and SHA-512 from `sha2`
//! (already used to check updates), MD5 and SHA-1 written here. MD5 and
//! SHA-1 only compare with sums others published; they protect nothing.

use std::io::Read;

use sha2::Digest;

/// The 64-byte blocks of MD5 and SHA-1, with the length padding both use.
struct Blocks {
    buffer: [u8; 64],
    filled: usize,
    length: u64,
}

impl Blocks {
    fn new() -> Blocks {
        Blocks {
            buffer: [0; 64],
            filled: 0,
            length: 0,
        }
    }

    fn update(&mut self, mut data: &[u8], block: &mut dyn FnMut(&[u8; 64])) {
        self.length = self.length.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let take = (64 - self.filled).min(data.len());
            self.buffer[self.filled..self.filled + take].copy_from_slice(&data[..take]);
            self.filled += take;
            data = &data[take..];
            if self.filled == 64 {
                block(&self.buffer);
                self.filled = 0;
            }
        }
    }

    /// `0x80`, zeros, and the length in bits: little-endian for MD5,
    /// big-endian for SHA-1.
    fn finish(mut self, big_endian: bool, block: &mut dyn FnMut(&[u8; 64])) {
        let bits = self.length.wrapping_mul(8);
        let mut tail = vec![0x80u8];
        let used = (self.filled + 1) % 64;
        let zeros = if used <= 56 { 56 - used } else { 120 - used };
        tail.extend(std::iter::repeat_n(0, zeros));
        tail.extend(match big_endian {
            true => bits.to_be_bytes(),
            false => bits.to_le_bytes(),
        });
        let length = self.length;
        self.update(&tail, block);
        self.length = length;
    }
}

fn md5_block(state: &mut [u32; 4], block: &[u8; 64]) {
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let words: Vec<u32> = block
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk))
        .collect();
    let [mut a, mut b, mut c, mut d] = *state;
    for (at, shift) in SHIFTS.iter().enumerate() {
        let (mixed, index) = match at / 16 {
            0 => ((b & c) | (!b & d), at),
            1 => ((d & b) | (!d & c), (5 * at + 1) % 16),
            2 => (b ^ c ^ d, (3 * at + 5) % 16),
            _ => (c ^ (b | !d), (7 * at) % 16),
        };
        // The constants are the integer parts of |sin(i + 1)| * 2^32.
        let constant = ((at as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32;
        let rotated = a
            .wrapping_add(mixed)
            .wrapping_add(constant)
            .wrapping_add(words[index])
            .rotate_left(*shift);
        a = d;
        d = c;
        c = b;
        b = b.wrapping_add(rotated);
    }
    for (value, add) in state.iter_mut().zip([a, b, c, d]) {
        *value = value.wrapping_add(add);
    }
}

fn sha1_block(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut words = [0u32; 80];
    for (at, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
        words[at] = u32::from_be_bytes(*chunk);
    }
    for at in 16..80 {
        words[at] =
            (words[at - 3] ^ words[at - 8] ^ words[at - 14] ^ words[at - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (at, word) in words.iter().enumerate() {
        let (mixed, constant) = match at / 20 {
            0 => ((b & c) | (!b & d), 0x5A82_7999),
            1 => (b ^ c ^ d, 0x6ED9_EBA1),
            2 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
            _ => (b ^ c ^ d, 0xCA62_C1D6),
        };
        let next = a
            .rotate_left(5)
            .wrapping_add(mixed)
            .wrapping_add(e)
            .wrapping_add(constant)
            .wrapping_add(*word);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = next;
    }
    for (value, add) in state.iter_mut().zip([a, b, c, d, e]) {
        *value = value.wrapping_add(add);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Algorithm {
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

impl Algorithm {
    pub fn named(name: &str) -> Option<Algorithm> {
        match name.to_ascii_lowercase().replace('-', "").as_str() {
            "md5" => Some(Algorithm::Md5),
            "sha1" => Some(Algorithm::Sha1),
            "sha256" => Some(Algorithm::Sha256),
            "sha512" => Some(Algorithm::Sha512),
            _ => None,
        }
    }

    /// The one whose hex sum has `length` digits.
    pub fn of_length(length: usize) -> Option<Algorithm> {
        [
            Algorithm::Md5,
            Algorithm::Sha1,
            Algorithm::Sha256,
            Algorithm::Sha512,
        ]
        .into_iter()
        .find(|algorithm| algorithm.hex_length() == length)
    }

    pub fn hex_length(self) -> usize {
        match self {
            Algorithm::Md5 => 32,
            Algorithm::Sha1 => 40,
            Algorithm::Sha256 => 64,
            Algorithm::Sha512 => 128,
        }
    }

    /// `SHA256SUMS`, the file that lists sums next to downloads.
    pub fn sums_file(self) -> &'static str {
        match self {
            Algorithm::Md5 => "MD5SUMS",
            Algorithm::Sha1 => "SHA1SUMS",
            Algorithm::Sha256 => "SHA256SUMS",
            Algorithm::Sha512 => "SHA512SUMS",
        }
    }
}

enum State {
    Md5([u32; 4], Blocks),
    Sha1([u32; 5], Blocks),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
}

pub struct Hasher(State);

impl Hasher {
    pub fn new(algorithm: Algorithm) -> Hasher {
        Hasher(match algorithm {
            Algorithm::Md5 => State::Md5(
                [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476],
                Blocks::new(),
            ),
            Algorithm::Sha1 => State::Sha1(
                [
                    0x6745_2301,
                    0xEFCD_AB89,
                    0x98BA_DCFE,
                    0x1032_5476,
                    0xC3D2_E1F0,
                ],
                Blocks::new(),
            ),
            Algorithm::Sha256 => State::Sha256(sha2::Sha256::new()),
            Algorithm::Sha512 => State::Sha512(sha2::Sha512::new()),
        })
    }

    pub fn update(&mut self, data: &[u8]) {
        match &mut self.0 {
            State::Md5(state, blocks) => blocks.update(data, &mut |block| md5_block(state, block)),
            State::Sha1(state, blocks) => {
                blocks.update(data, &mut |block| sha1_block(state, block))
            }
            State::Sha256(hasher) => hasher.update(data),
            State::Sha512(hasher) => hasher.update(data),
        }
    }

    pub fn hex(self) -> String {
        self.bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// The sum as bytes.
    pub fn bytes(self) -> Vec<u8> {
        match self.0 {
            State::Md5(mut state, blocks) => {
                blocks.finish(false, &mut |block| md5_block(&mut state, block));
                state.iter().flat_map(|word| word.to_le_bytes()).collect()
            }
            State::Sha1(mut state, blocks) => {
                blocks.finish(true, &mut |block| sha1_block(&mut state, block));
                state.iter().flat_map(|word| word.to_be_bytes()).collect()
            }
            State::Sha256(hasher) => hasher.finalize().to_vec(),
            State::Sha512(hasher) => hasher.finalize().to_vec(),
        }
    }
}

/// The hex sum of everything `input` gives.
pub fn of_reader(algorithm: Algorithm, input: &mut dyn Read) -> std::io::Result<String> {
    let mut hasher = Hasher::new(algorithm);
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.hex())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(algorithm: Algorithm, text: &[u8]) -> String {
        of_reader(algorithm, &mut &text[..]).unwrap()
    }

    #[test]
    fn known_sums() {
        assert_eq!(hex(Algorithm::Md5, b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(
            hex(
                Algorithm::Md5,
                b"The quick brown fox jumps over the lazy dog"
            ),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
        assert_eq!(
            hex(Algorithm::Sha1, b"abc"),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(Algorithm::Sha1, b""),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(
            hex(Algorithm::Sha256, b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(hex(Algorithm::Sha512, b"abc").starts_with("ddaf35a193617aba"));
        // Lengths around a block's end, and one read in small pieces.
        let long = vec![b'a'; 1_000];
        for (length, md5, sha1) in [
            (
                55,
                "ef1772b6dff9a122358552954ad0df65",
                "c1c8bbdc22796e28c0e15163d20899b65621d65a",
            ),
            (
                56,
                "3b0c8ac703f828b04c6c197006d17218",
                "c2db330f6083854c99d4b5bfb6e8f29f201be699",
            ),
            (
                1000,
                "cabe45dcc9ae5b66ba86600cca6b8ba8",
                "291e9a6c66994949b57ba5e650361e98fc36b1ba",
            ),
        ] {
            assert_eq!(hex(Algorithm::Md5, &long[..length]), md5, "{length}");
            assert_eq!(hex(Algorithm::Sha1, &long[..length]), sha1, "{length}");
        }
        let mut hasher = Hasher::new(Algorithm::Md5);
        for chunk in long.chunks(7) {
            hasher.update(chunk);
        }
        assert_eq!(hasher.hex(), hex(Algorithm::Md5, &long));
        assert_eq!(
            hex(Algorithm::Md5, &long[..64]),
            "014842d480b571495a4a0363793f7367"
        );
        assert_eq!(
            hex(Algorithm::Sha1, &long[..64]),
            "0098ba824b5c16427bd7a1122a5a442a25ec644d"
        );
    }
}
