//! Pictures in the terminal: `imgcat` and the file picker's preview.
//!
//! Three ways to draw, by what the terminal understands: the kitty
//! graphics protocol, iTerm2's inline images (also WezTerm) and sixel
//! (Windows Terminal 1.22+, foot, xterm, mlterm). Where none works, a
//! picture is one line: `[image 800×600, PNG, 120 KB]`.

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Kitty,
    Iterm,
    Sixel,
    None,
}

/// Which way this terminal draws pictures. `HZKSH_IMAGES` (kitty, iterm,
/// sixel or off) overrides what the environment tells; sixel, which no
/// variable announces, is asked of the terminal (`ask`) unless the
/// terminal is known for it.
pub fn protocol(env: &dyn Fn(&str) -> Option<String>, ask: bool) -> Protocol {
    match env("HZKSH_IMAGES").as_deref() {
        Some("kitty") => return Protocol::Kitty,
        Some("iterm") => return Protocol::Iterm,
        Some("sixel") => return Protocol::Sixel,
        Some("off" | "none") => return Protocol::None,
        _ => {}
    }
    // Inside tmux or screen the sequences need wrapping: plain text there.
    if env("TMUX").is_some() || env("TERM").is_some_and(|term| term.starts_with("screen")) {
        return Protocol::None;
    }
    let term = env("TERM").unwrap_or_default();
    let program = env("TERM_PROGRAM").unwrap_or_default();
    if env("KITTY_WINDOW_ID").is_some() || term == "xterm-kitty" || program == "ghostty" {
        return Protocol::Kitty;
    }
    if matches!(program.as_str(), "iTerm.app" | "WezTerm")
        || env("LC_TERMINAL").as_deref() == Some("iTerm2")
    {
        return Protocol::Iterm;
    }
    if env("WT_SESSION").is_some() || term.starts_with("foot") || term.starts_with("mlterm") {
        return Protocol::Sixel;
    }
    match ask && sixel_answered() {
        true => Protocol::Sixel,
        false => Protocol::None,
    }
}

/// Asks the terminal its device attributes (DA1): `4` among them is sixel.
fn sixel_answered() -> bool {
    crate::terminal::device_attributes().is_some_and(|reply| reply_has_sixel(&reply))
}

fn reply_has_sixel(reply: &str) -> bool {
    let Some(start) = reply.find("\x1b[?") else {
        return false;
    };
    let body = &reply[start + 3..];
    let body = body.split('c').next().unwrap_or_default();
    body.split(';').any(|part| part == "4")
}

/// What a file holds, from its first bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub format: &'static str,
    pub width: u32,
    pub height: u32,
}

/// The format and size of a PNG, JPEG, GIF, WebP or BMP; `None` for
/// anything else.
pub fn info(bytes: &[u8]) -> Option<Info> {
    let be32 = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let le16 = |at: usize| {
        Some(u32::from(u16::from_le_bytes(
            bytes.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    let le32 = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let found = |format, width, height| {
        Some(Info {
            format,
            width,
            height,
        })
    };
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return found("PNG", be32(16)?, be32(20)?);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return found("GIF", le16(6)?, le16(8)?);
    }
    if bytes.starts_with(b"BM") {
        let height = le32(22)? as i32;
        return found("BMP", le32(18)?, height.unsigned_abs());
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return match bytes.get(12..16)? {
            b"VP8X" => {
                let three = |at: usize| Some(le32(at)? & 0xFF_FFFF);
                found("WebP", three(24)? + 1, three(27)? + 1)
            }
            b"VP8L" => {
                let bits = le32(21)?;
                found("WebP", (bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
            }
            b"VP8 " => found("WebP", le16(26)? & 0x3FFF, le16(28)? & 0x3FFF),
            _ => None,
        };
    }
    if bytes.starts_with(b"\xFF\xD8") {
        return jpeg_size(bytes);
    }
    None
}

/// Walks a JPEG's markers to the frame header (SOF0–SOF15 but DHT, JPG
/// and DAC), which holds the size.
fn jpeg_size(bytes: &[u8]) -> Option<Info> {
    let mut at = 2;
    while at + 9 < bytes.len() {
        if bytes[at] != 0xFF {
            return None;
        }
        let marker = bytes[at + 1];
        let length = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
        let frame = (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if frame {
            let height = u32::from(u16::from_be_bytes([bytes[at + 5], bytes[at + 6]]));
            let width = u32::from(u16::from_be_bytes([bytes[at + 7], bytes[at + 8]]));
            return Some(Info {
                format: "JPEG",
                width,
                height,
            });
        }
        at += 2 + length;
    }
    None
}

/// `1.2 MB`, `120 KB`, `512 B`.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        b if b >= 1_000_000 => format!("{:.1} MB", b as f64 / 1_000_000.0),
        b if b >= 1_000 => format!("{} KB", b / 1_000),
        b => format!("{b} B"),
    }
}

/// The line that stands for a picture: `[image 800×600, PNG, 120 KB]`.
pub fn describe(info: &Info, bytes: u64) -> String {
    format!(
        "[{} {}×{}, {}, {}]",
        crate::i18n::tr("image"),
        info.width,
        info.height,
        info.format,
        size_text(bytes)
    )
}

/// Pixels, four bytes each (red, green, blue, alpha), row by row.
pub struct Pixels {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// Decodes a PNG or a JPEG; other formats only have their size read.
pub fn decode(bytes: &[u8]) -> Option<Pixels> {
    match info(bytes)?.format {
        "PNG" => decode_png(bytes),
        "JPEG" => decode_jpeg(bytes),
        _ => None,
    }
}

fn decode_png(bytes: &[u8]) -> Option<Pixels> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buffer).ok()?;
    let (width, height) = (frame.width as usize, frame.height as usize);
    let samples = &buffer[..frame.buffer_size()];
    let rgba = match reader.output_color_type().0 {
        png::ColorType::Rgba => samples.to_vec(),
        png::ColorType::Rgb => samples
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|[r, g, b]| [*r, *g, *b, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => samples
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|[g, a]| [*g, *g, *g, *a])
            .collect(),
        png::ColorType::Grayscale => samples.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    Some(Pixels {
        width,
        height,
        rgba,
    })
}

fn decode_jpeg(bytes: &[u8]) -> Option<Pixels> {
    use zune_core::colorspace::ColorSpace;
    let options =
        zune_core::options::DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(
        zune_core::bytestream::ZCursor::new(bytes),
        options,
    );
    let rgba = decoder.decode().ok()?;
    let (width, height) = decoder.dimensions()?;
    (rgba.len() == width * height * 4).then_some(Pixels {
        width,
        height,
        rgba,
    })
}

impl Pixels {
    /// Scaled down to fit `max_width` × `max_height` pixels, averaging the
    /// pixels each new one covers; never scaled up.
    pub fn fit(self, max_width: usize, max_height: usize) -> Pixels {
        let scale = f64::min(
            max_width as f64 / self.width as f64,
            max_height as f64 / self.height as f64,
        );
        if scale >= 1.0 || self.width == 0 || self.height == 0 {
            return self;
        }
        let width = ((self.width as f64 * scale).floor() as usize).max(1);
        let height = ((self.height as f64 * scale).floor() as usize).max(1);
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let top = y * self.height / height;
            let bottom = ((y + 1) * self.height / height).max(top + 1);
            for x in 0..width {
                let left = x * self.width / width;
                let right = ((x + 1) * self.width / width).max(left + 1);
                let mut sum = [0u32; 4];
                for row in top..bottom {
                    for column in left..right {
                        let at = (row * self.width + column) * 4;
                        for (channel, total) in sum.iter_mut().enumerate() {
                            *total += u32::from(self.rgba[at + channel]);
                        }
                    }
                }
                let count = ((bottom - top) * (right - left)) as u32;
                rgba.extend(sum.map(|total| (total / count) as u8));
            }
        }
        Pixels {
            width,
            height,
            rgba,
        }
    }
}

/// How big a terminal cell is in pixels: from the terminal when it says,
/// else 10×20, the cell Windows Terminal draws sixel with.
pub fn cell_pixels() -> (usize, usize) {
    let mut size = nix::libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ writes one `winsize` through the pointer.
    let read = unsafe { nix::libc::ioctl(2, nix::libc::TIOCGWINSZ, &raw mut size) };
    if read == 0 && size.ws_xpixel > 0 && size.ws_col > 0 && size.ws_row > 0 {
        return (
            usize::from(size.ws_xpixel / size.ws_col).max(1),
            usize::from(size.ws_ypixel / size.ws_row).max(1),
        );
    }
    (10, 20)
}

/// The escape sequence that draws `bytes` (a whole image file) at the
/// cursor, at most `columns` × `rows` cells, keeping its proportions.
/// `None` when this protocol cannot draw that format.
pub fn draw(protocol: Protocol, bytes: &[u8], columns: usize, rows: usize) -> Option<String> {
    let info = info(bytes)?;
    let (cell_width, cell_height) = cell_pixels();
    // The cells the picture takes, by its proportions.
    let fit = f64::min(
        (columns * cell_width) as f64 / f64::from(info.width.max(1)),
        (rows * cell_height) as f64 / f64::from(info.height.max(1)),
    )
    .min(1.0);
    let shown_columns =
        ((f64::from(info.width) * fit / cell_width as f64).ceil() as usize).clamp(1, columns);
    let shown_rows =
        ((f64::from(info.height) * fit / cell_height as f64).ceil() as usize).clamp(1, rows);
    match protocol {
        Protocol::None => None,
        Protocol::Iterm => Some(format!(
            "\x1b]1337;File=inline=1;size={};width={shown_columns};height={shown_rows};preserveAspectRatio=1:{}\x07",
            bytes.len(),
            base64(bytes)
        )),
        // A PNG goes as it is (kitty decodes it, and it is far smaller than
        // raw pixels); a JPEG is decoded and scaled down first.
        Protocol::Kitty if info.format == "PNG" => Some(kitty(
            &format!("f=100,c={shown_columns},r={shown_rows}"),
            bytes,
        )),
        Protocol::Kitty => {
            let pixels = decode(bytes)?.fit(columns * cell_width, rows * cell_height);
            Some(kitty(
                &format!(
                    "f=32,s={},v={},c={shown_columns},r={shown_rows}",
                    pixels.width, pixels.height
                ),
                &pixels.rgba,
            ))
        }
        Protocol::Sixel => {
            let pixels = decode(bytes)?.fit(columns * cell_width, rows * cell_height);
            Some(sixel(&pixels))
        }
    }
}

/// The kitty graphics protocol: `payload` (PNG or raw RGBA, as `keys`
/// says), sent in 4096-byte pieces and put at the cursor.
fn kitty(keys: &str, payload: &[u8]) -> String {
    let data = base64(payload);
    let pieces: Vec<&[u8]> = data.as_bytes().chunks(4096).collect();
    let mut out = String::with_capacity(data.len() + pieces.len() * 16);
    for (index, piece) in pieces.iter().enumerate() {
        let more = u8::from(index + 1 < pieces.len());
        let piece = std::str::from_utf8(piece).unwrap_or_default();
        match index {
            0 => out.push_str(&format!("\x1b_Ga=T,{keys},q=2,m={more};{piece}\x1b\\")),
            _ => out.push_str(&format!("\x1b_Gm={more};{piece}\x1b\\")),
        }
    }
    out
}

/// Removes the pictures kitty shows, so a list drawn again leaves none
/// behind.
pub fn clear(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Kitty => "\x1b_Ga=d,q=2\x1b\\",
        _ => "",
    }
}

/// Sixel: the colors cut to a 6×7×6 cube (252 colors), six rows of
/// pixels a line, each color's run of columns written run-length.
/// Transparent pixels are left out, so the background shows.
fn sixel(pixels: &Pixels) -> String {
    const REDS: usize = 6;
    const GREENS: usize = 7;
    const BLUES: usize = 6;
    // Ordered (Bayer 4×4) dithering: with so few levels, a gradient would
    // show bands; a fixed threshold per pixel spreads them into a fine
    // pattern, and the same picture always comes out the same.
    const BAYER: [[u16; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let level = |value: u8, levels: usize, threshold: u16| {
        let scaled = usize::from(value) * (levels - 1) * 16 + usize::from(threshold) * 255;
        (scaled / (255 * 16)).min(levels - 1)
    };
    let index_of = |at: usize| -> Option<usize> {
        let p = &pixels.rgba[at..at + 4];
        let (x, y) = (at / 4 % pixels.width, at / 4 / pixels.width);
        let threshold = BAYER[y % 4][x % 4];
        (p[3] >= 128).then(|| {
            (level(p[0], REDS, threshold) * GREENS + level(p[1], GREENS, threshold)) * BLUES
                + level(p[2], BLUES, threshold)
        })
    };
    let mut out = String::new();
    out.push_str(&format!(
        "\x1bP0;1;0q\"1;1;{};{}",
        pixels.width, pixels.height
    ));
    // The palette, in percent.
    let percent = |step: usize, levels: usize| step * 100 / (levels - 1);
    for red in 0..REDS {
        for green in 0..GREENS {
            for blue in 0..BLUES {
                let index = (red * GREENS + green) * BLUES + blue;
                out.push_str(&format!(
                    "#{index};2;{};{};{}",
                    percent(red, REDS),
                    percent(green, GREENS),
                    percent(blue, BLUES)
                ));
            }
        }
    }
    let colors = REDS * GREENS * BLUES;
    let mut band = vec![0u8; pixels.width * colors];
    let mut used = vec![false; colors];
    for top in (0..pixels.height).step_by(6) {
        band.iter_mut().for_each(|bits| *bits = 0);
        used.iter_mut().for_each(|seen| *seen = false);
        for row in top..(top + 6).min(pixels.height) {
            for x in 0..pixels.width {
                if let Some(index) = index_of((row * pixels.width + x) * 4) {
                    band[index * pixels.width + x] |= 1 << (row - top);
                    used[index] = true;
                }
            }
        }
        let mut first = true;
        for (index, _) in used.iter().enumerate().filter(|(_, seen)| **seen) {
            if !first {
                out.push('$');
            }
            first = false;
            out.push_str(&format!("#{index}"));
            let row = &band[index * pixels.width..(index + 1) * pixels.width];
            let mut x = 0;
            while x < row.len() {
                let bits = row[x];
                let mut run = 1;
                while x + run < row.len() && row[x + run] == bits {
                    run += 1;
                }
                let character = char::from(63 + bits);
                match run {
                    1..=3 => (0..run).for_each(|_| out.push(character)),
                    _ => out.push_str(&format!("!{run}{character}")),
                }
                x += run;
            }
        }
        out.push('-');
    }
    out.push_str("\x1b\\");
    out
}

fn base64(bytes: &[u8]) -> String {
    hzksh_plugin_clipboard::base64(bytes)
}

/// A PDF's first page as a PNG, from `pdftoppm` when it is installed.
pub fn pdf_page(path: &Path) -> Option<Vec<u8>> {
    let output = std::process::Command::new("pdftoppm")
        .args(["-png", "-f", "1", "-l", "1", "-scale-to", "800"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    (output.status.success() && output.stdout.starts_with(b"\x89PNG")).then_some(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2×1 PNG: one red pixel, one transparent.
    fn tiny_png() -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&[255, 0, 0, 255, 0, 0, 0, 0])
                .unwrap();
        }
        bytes
    }

    #[test]
    fn sizes_come_from_the_header() {
        let png = tiny_png();
        assert_eq!(
            info(&png),
            Some(Info {
                format: "PNG",
                width: 2,
                height: 1
            })
        );
        let gif = b"GIF89a\x20\x03\x58\x02rest";
        assert_eq!(
            info(gif),
            Some(Info {
                format: "GIF",
                width: 800,
                height: 600
            })
        );
        // SOI, an APP0 of 16 bytes, then SOF0 with 600×800.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        jpeg.extend([0; 14]);
        jpeg.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x02, 0x58, 0x03, 0x20, 0x03]);
        assert_eq!(
            info(&jpeg),
            Some(Info {
                format: "JPEG",
                width: 800,
                height: 600
            })
        );
        assert_eq!(info(b"plain text"), None);
        assert_eq!(
            describe(
                &Info {
                    format: "PNG",
                    width: 800,
                    height: 600
                },
                120_400
            ),
            "[image 800×600, PNG, 120 KB]"
        );
    }

    #[test]
    fn a_png_decodes_and_shrinks() {
        let pixels = decode(&tiny_png()).unwrap();
        assert_eq!((pixels.width, pixels.height), (2, 1));
        assert_eq!(&pixels.rgba[..4], &[255, 0, 0, 255]);
        let half = pixels.fit(1, 1);
        assert_eq!((half.width, half.height), (1, 1));
        assert_eq!(half.rgba, vec![127, 0, 0, 127]);
    }

    #[test]
    fn sixel_skips_transparent_pixels() {
        let pixels = decode(&tiny_png()).unwrap();
        let out = sixel(&pixels);
        assert!(out.starts_with("\x1bP0;1;0q\"1;1;2;1"), "{out:?}");
        // Pure red is color (5×7+0)×6+0 = 210; the transparent pixel is a
        // blank sixel (`?`).
        assert!(out.ends_with("#210@?-\x1b\\"), "{out:?}");
    }

    #[test]
    fn kitty_and_iterm_wrap_the_picture() {
        let png = tiny_png();
        let kitty = draw(Protocol::Kitty, &png, 10, 5).unwrap();
        // A PNG goes as it is.
        assert!(
            kitty.starts_with("\x1b_Ga=T,f=100,c=1,r=1,q=2,m=0;"),
            "{kitty:?}"
        );
        let iterm = draw(Protocol::Iterm, &png, 10, 5).unwrap();
        assert!(
            iterm.starts_with("\x1b]1337;File=inline=1;size="),
            "{iterm:?}"
        );
        assert_eq!(draw(Protocol::None, &png, 10, 5), None);
    }

    #[test]
    fn the_terminal_decides_the_protocol() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(
            protocol(&env(&[("TERM", "xterm-kitty")]), false),
            Protocol::Kitty
        );
        assert_eq!(
            protocol(&env(&[("TERM_PROGRAM", "WezTerm")]), false),
            Protocol::Iterm
        );
        assert_eq!(
            protocol(&env(&[("WT_SESSION", "x")]), false),
            Protocol::Sixel
        );
        assert_eq!(
            protocol(&env(&[("WT_SESSION", "x"), ("TMUX", "1")]), false),
            Protocol::None
        );
        assert_eq!(
            protocol(&env(&[("HZKSH_IMAGES", "off"), ("WT_SESSION", "x")]), false),
            Protocol::None
        );
        assert_eq!(
            protocol(&env(&[("TERM", "xterm-256color")]), false),
            Protocol::None
        );
        assert!(reply_has_sixel("\x1b[?62;4;22c"));
        assert!(!reply_has_sixel("\x1b[?62;22c"));
    }
}
