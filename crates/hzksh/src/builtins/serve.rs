//! `serve [FOLDER] [--port N] [--local]`: serves a folder over HTTP to the
//! local network until Ctrl+C, with the addresses to open and a QR code of
//! the network one for a phone. A folder answers with its `index.html`, or
//! a listing. Read-only: GET and HEAD, nothing outside the folder.
//!
//! `qr TEXT`: the QR code of any text, drawn in the terminal.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::io_error;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const SERVE_USAGE: &str = "usage: serve [FOLDER] [--port N] [--local]";
const QR_USAGE: &str = "usage: qr TEXT";
/// The port tried first; when it is taken, the next ones.
const FIRST_PORT: u16 = 8000;
const TRIES: u16 = 20;
/// Caps on what one request may send, and on requests answered at once:
/// whoever reaches the port cannot make the shell grow without bound.
const LINE_LIMIT: usize = 8 * 1024;
const HEAD_LIMIT: usize = 64 * 1024;
const HEADERS_LIMIT: usize = 100;
const CONNECTIONS: usize = 32;

/// The QR code of `text` as lines of half blocks, two modules per
/// character row, with the quiet zone around it: dark modules print as
/// the terminal's background so it reads on dark and light themes alike.
pub fn qr_lines(text: &str) -> Option<Vec<String>> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 2;
    let size = width + quiet * 2;
    // Light modules are drawn (█), dark ones left as background.
    let light = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= width + quiet || y >= width + quiet {
            return true;
        }
        colors[(y - quiet) * width + (x - quiet)] == qrcode::Color::Light
    };
    let mut lines = Vec::new();
    for y in (0..size).step_by(2) {
        let line: String = (0..size)
            .map(|x| {
                let top = light(x, y);
                let bottom = y + 1 >= size || light(x, y + 1);
                match (top, bottom) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                }
            })
            .collect();
        lines.push(line);
    }
    Some(lines)
}

/// At the terminal the colors are set (white light modules on black), so
/// the code reads the same whatever the theme's background is.
fn painted(line: &str, color: bool) -> String {
    match color {
        true => format!("\x1b[38;5;231;48;5;16m{line}\x1b[0m"),
        false => line.to_owned(),
    }
}

pub fn qr(_: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let text = args[1..].join(" ");
    if text.is_empty() {
        return Err(ShellError::new("QR_USAGE", QR_USAGE));
    }
    let Some(lines) = qr_lines(&text) else {
        return Err(ShellError::new(
            "QR_TOO_LONG",
            "qr: the text is too long for a QR code",
        ));
    };
    let color = io.tty() && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
    for line in lines {
        writeln!(io.stdout, "{}", painted(&line, color)).map_err(io_error)?;
    }
    Ok(0)
}

/// The address other machines on the network reach this one at: the one
/// the route to the internet leaves from. Nothing is sent.
fn network_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:80").ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

/// `%20` and friends decoded; `None` when the result is not UTF-8.
pub fn decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        if let (b'%', Some(byte)) = (bytes[index], hex) {
            out.push(byte);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).ok()
}

/// The file `target` (a request path) names inside `root`; `None` when it
/// would leave it (`..`).
pub fn inside(root: &Path, target: &str) -> Option<PathBuf> {
    let path = decode(target.split(['?', '#']).next().unwrap_or_default())?;
    let mut found = root.to_path_buf();
    for part in Path::new(&path).components() {
        match part {
            Component::Normal(name) => found.push(name),
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    // A link may still point outside.
    let real = found.canonicalize().ok()?;
    real.starts_with(root).then_some(real)
}

pub fn content_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" | "md" | "log" | "csv" | "toml" | "yaml" | "yml" | "rs" | "py" | "sh" => {
            "text/plain; charset=utf-8"
        }
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "woff2" => "font/woff2",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn url_escape(name: &str) -> String {
    name.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// The page listing a folder: folders first, then files, by name.
pub fn listing(folder: &Path, shown_path: &str) -> String {
    let mut entries: Vec<(bool, String)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| {
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            (is_dir, entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    entries.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    let title = html_escape(shown_path);
    let mut page = format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <title>{title}</title><style>body{{font:16px/1.6 system-ui,sans-serif;margin:2rem auto;max-width:44rem;padding:0 1rem}}\
         a{{display:block;padding:.35rem 0}}</style></head><body><h1>{title}</h1>\n"
    );
    if shown_path != "/" {
        page.push_str("<a href=\"../\">../</a>\n");
    }
    for (is_dir, name) in entries {
        let slash = if is_dir { "/" } else { "" };
        page.push_str(&format!(
            "<a href=\"{}{slash}\">{}{slash}</a>\n",
            url_escape(&name),
            html_escape(&name)
        ));
    }
    page.push_str("</body></html>\n");
    page
}

fn respond(stream: &mut TcpStream, status: &str, kind: &str, body: &[u8], head: bool, extra: &str) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-cache\r\n{extra}\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    if !head {
        let _ = stream.write_all(body);
    }
}

/// One line of at most `limit` bytes; `None` when it is longer.
fn line_within(reader: &mut impl BufRead, limit: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    reader.take(limit as u64 + 1).read_until(b'\n', &mut line)?;
    Ok((line.len() <= limit).then_some(line))
}

/// Turns a request down, then reads a little of what is left of it: a
/// close with unread data would reset the connection before the answer
/// arrives.
fn refuse(mut stream: TcpStream, status: &str) -> Option<String> {
    respond(&mut stream, status, "text/plain", b"refused\n", false, "");
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = std::io::copy(&mut stream.take(1024 * 1024), &mut std::io::sink());
    Some(format!("- {}", status.split(' ').next().unwrap_or(status)))
}

/// Answers on a thread, unless as many as allowed are being answered.
fn accept(
    mut stream: TcpStream,
    root: &Path,
    open: &Arc<AtomicUsize>,
    sender: &std::sync::mpsc::Sender<String>,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    if open.fetch_add(1, Ordering::Relaxed) >= CONNECTIONS {
        open.fetch_sub(1, Ordering::Relaxed);
        // Short enough for the socket's buffer: it does not block.
        let status = "503 Service Unavailable";
        respond(&mut stream, status, "text/plain", b"busy\n", false, "");
        return;
    }
    let root = root.to_path_buf();
    let open = open.clone();
    let sender = sender.clone();
    std::thread::spawn(move || {
        if let Some(line) = handle(stream, &root) {
            let _ = sender.send(line);
        }
        open.fetch_sub(1, Ordering::Relaxed);
    });
}

/// Answers one request; returns the log line (`GET /x 200`).
fn handle(mut stream: TcpStream, root: &Path) -> Option<String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let Some(request) = line_within(&mut reader, LINE_LIMIT).ok()? else {
        return refuse(stream, "400 Bad Request");
    };
    let request = String::from_utf8(request).ok()?;
    // The rest of the head: read and ignored.
    let (mut headers, mut size) = (0, 0);
    loop {
        let line = line_within(&mut reader, HEAD_LIMIT - size).ok()?;
        let Some(line) = line.filter(|_| headers <= HEADERS_LIMIT) else {
            return refuse(stream, "431 Request Header Fields Too Large");
        };
        if line.is_empty() || line == b"\r\n" || line == b"\n" {
            break;
        }
        headers += 1;
        size += line.len();
    }
    let mut words = request.split_whitespace();
    let (method, target) = (words.next()?, words.next()?);
    let head = method == "HEAD";
    let log = |status: &str| {
        Some(format!(
            "{method} {target} {}",
            status.split(' ').next().unwrap_or(status)
        ))
    };
    if method != "GET" && !head {
        respond(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain",
            b"read-only\n",
            head,
            "Allow: GET, HEAD\r\n",
        );
        return log("405");
    }
    let Some(path) = inside(root, target) else {
        respond(
            &mut stream,
            "404 Not Found",
            "text/plain",
            b"not found\n",
            head,
            "",
        );
        return log("404");
    };
    if path.is_dir() {
        let clean = target.split(['?', '#']).next().unwrap_or("/");
        if !clean.ends_with('/') {
            respond(
                &mut stream,
                "301 Moved Permanently",
                "text/plain",
                b"",
                head,
                &format!("Location: {clean}/\r\n"),
            );
            return log("301");
        }
        let index = path.join("index.html");
        if index.is_file() {
            let body = std::fs::read(&index).unwrap_or_default();
            respond(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                &body,
                head,
                "",
            );
            return log("200");
        }
        let shown = decode(clean).unwrap_or_else(|| clean.to_owned());
        respond(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            listing(&path, &shown).as_bytes(),
            head,
            "",
        );
        return log("200");
    }
    let Ok(mut file) = std::fs::File::open(&path) else {
        respond(
            &mut stream,
            "403 Forbidden",
            "text/plain",
            b"cannot be read\n",
            head,
            "",
        );
        return log("403");
    };
    let length = file.metadata().map_or(0, |meta| meta.len());
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {length}\r\nConnection: close\r\nCache-Control: no-cache\r\n\r\n",
        content_type(&path)
    );
    let _ = stream.write_all(header.as_bytes());
    if !head {
        let _ = std::io::copy(&mut file, &mut stream);
    }
    log("200")
}

pub fn serve(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new("SERVE_USAGE", SERVE_USAGE);
    let mut folder = None;
    let mut port = None;
    let mut local = false;
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--local" => local = true,
            "--port" | "-p" => {
                port = Some(
                    rest.next()
                        .and_then(|n| n.parse::<u16>().ok())
                        .ok_or_else(usage)?,
                )
            }
            flag if flag.starts_with("--port=") => {
                port = Some(
                    flag["--port=".len()..]
                        .parse::<u16>()
                        .map_err(|_| usage())?,
                );
            }
            flag if flag.starts_with('-') => return Err(usage()),
            path if folder.is_none() => folder = Some(path.to_owned()),
            _ => return Err(usage()),
        }
    }
    let folder = folder.map_or_else(|| shell.cwd.clone(), |path| shell.cwd.join(path));
    let root = folder.canonicalize().map_err(|error| {
        ShellError::new(
            "SERVE_NO_FOLDER",
            format!("serve: {}: {error}", folder.display()),
        )
    })?;
    if !root.is_dir() {
        return Err(ShellError::new(
            "SERVE_NO_FOLDER",
            format!("serve: {} is not a folder", root.display()),
        ));
    }
    let host = if local {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    };
    let ports: Vec<u16> = match port {
        Some(port) => vec![port],
        None => (FIRST_PORT..FIRST_PORT + TRIES).collect(),
    };
    let listener = ports
        .iter()
        .find_map(|port| TcpListener::bind(SocketAddr::new(host, *port)).ok())
        .ok_or_else(|| {
            let which = port.map_or_else(
                || format!("{FIRST_PORT}–{}", FIRST_PORT + TRIES - 1),
                |port| port.to_string(),
            );
            ShellError::new(
                "SERVE_PORT_TAKEN",
                crate::i18n::tr(&format!("serve: port {which} is taken")).into_owned(),
            )
        })?;
    let port = listener
        .local_addr()
        .map_err(|error| ShellError::new("SERVE_FAILED", error.to_string()))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|error| ShellError::new("SERVE_FAILED", error.to_string()))?;
    let colors = crate::theme::current_theme().colors(crate::error::stderr_color());
    let muted = |text: &str| colors.paint(hzksh_api::ui::Role::Muted, text);
    let home = shell.var("HOME").map(PathBuf::from);
    let shown_root = crate::config_check::tilde(&root, home.as_deref());
    writeln!(
        io.stdout,
        "{}",
        crate::i18n::tr(&format!("serving {shown_root}"))
    )
    .map_err(io_error)?;
    writeln!(io.stdout, "  http://localhost:{port}/").map_err(io_error)?;
    let network = (!local).then(network_address).flatten();
    if let Some(address) = network {
        let url = format!("http://{address}:{port}/");
        writeln!(io.stdout, "  {url}").map_err(io_error)?;
        if let Some(lines) = qr_lines(&url) {
            writeln!(io.stdout).map_err(io_error)?;
            let color =
                io.tty() && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
            for line in lines {
                writeln!(io.stdout, "  {}", painted(&line, color)).map_err(io_error)?;
            }
        }
        let wsl = shell
            .var("WSL_DISTRO_NAME")
            .is_some_and(|name| !name.is_empty());
        let data = hzksh_api::paths::data_home(&|name| shell.var(name));
        if wsl && crate::wsl::kept_networking_mode(data.as_deref(), false) != "mirrored" {
            let note = crate::i18n::tr(
                "under WSL with NAT networking this address is the VM's, which other devices cannot reach; networkingMode=mirrored in .wslconfig shares Windows' address",
            );
            writeln!(io.stdout, "{}", muted(&note)).map_err(io_error)?;
        }
        let warn = crate::i18n::tr(
            "anyone on this network can read these files; --local keeps them to this machine",
        );
        writeln!(io.stdout, "{}", muted(&warn)).map_err(io_error)?;
    }
    writeln!(io.stdout, "{}", muted(&crate::i18n::tr("Ctrl+C stops"))).map_err(io_error)?;
    io.stdout.flush().map_err(io_error)?;
    let (sender, receiver) = std::sync::mpsc::channel::<String>();
    jobs::clear_interrupt();
    let open = Arc::new(AtomicUsize::new(0));
    let status = jobs::catching_interrupts(|| -> Result<i32, ShellError> {
        loop {
            while let Ok(line) = receiver.try_recv() {
                writeln!(io.stdout, "{}", muted(&line)).map_err(io_error)?;
                io.stdout.flush().map_err(io_error)?;
            }
            if jobs::interrupted() {
                return Ok(0);
            }
            match listener.accept() {
                Ok((stream, _)) => accept(stream, &root, &open, &sender),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    });
    jobs::clear_interrupt();
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_stay_inside_the_folder() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-serve-{}", std::process::id())),
        );
        std::fs::create_dir_all(root.join("sub dir")).unwrap();
        std::fs::write(root.join("sub dir/a.txt"), "a").unwrap();
        let root = root.canonicalize().unwrap();
        assert_eq!(
            inside(&root, "/sub%20dir/a.txt?x=1"),
            Some(root.join("sub dir/a.txt"))
        );
        assert_eq!(inside(&root, "/"), Some(root.clone()));
        assert_eq!(inside(&root, "/../etc/passwd"), None);
        assert_eq!(inside(&root, "/sub%20dir/..%2F..%2Fetc"), None);
        assert_eq!(inside(&root, "/missing"), None);
        assert!(listing(&root, "/").contains("<a href=\"sub%20dir/\">sub dir/</a>"));
        assert_eq!(
            content_type(Path::new("x.HTML")),
            "text/html; charset=utf-8"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A connected pair: what the client gets back after sending `request`
    /// to a server with `open` requests already being answered.
    fn answer(request: &[u8], open: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let (sender, _receiver) = std::sync::mpsc::channel();
        accept(
            server,
            Path::new("/nonexistent"),
            &Arc::new(AtomicUsize::new(open)),
            &sender,
        );
        let _ = client.write_all(request);
        let _ = client.shutdown(std::net::Shutdown::Write);
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reply = Vec::new();
        let _ = client.read_to_end(&mut reply);
        String::from_utf8_lossy(&reply).into_owned()
    }

    #[test]
    fn oversized_and_surplus_requests_are_refused() {
        let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(LINE_LIMIT));
        assert!(answer(long.as_bytes(), 0).starts_with("HTTP/1.1 400"));
        let many = format!("GET / HTTP/1.1\r\n{}\r\n", "a: b\r\n".repeat(200));
        assert!(answer(many.as_bytes(), 0).starts_with("HTTP/1.1 431"));
        let big = format!("GET / HTTP/1.1\r\na: {}\r\n\r\n", "b".repeat(HEAD_LIMIT));
        assert!(answer(big.as_bytes(), 0).starts_with("HTTP/1.1 431"));
        assert!(answer(b"GET / HTTP/1.1\r\n\r\n", CONNECTIONS).starts_with("HTTP/1.1 503"));
        assert!(answer(b"POST / HTTP/1.1\r\n\r\n", 0).starts_with("HTTP/1.1 405"));
    }

    #[test]
    fn a_qr_code_is_square_with_its_quiet_zone() {
        let lines = qr_lines("http://192.168.1.20:8000/").unwrap();
        let width = lines[0].chars().count();
        // Version 2 is 25 modules, plus 2 on each side; two rows per line.
        assert_eq!(width, 29);
        assert_eq!(lines.len(), 15);
        assert!(lines.iter().all(|line| line.chars().count() == width));
        assert!(lines[0].chars().all(|c| c == '█'));
        // Back to modules (true = dark): the finder pattern at the top left
        // is a dark 7×7 ring, a light ring, a dark 3×3 centre.
        let mut rows: Vec<Vec<bool>> = Vec::new();
        for line in &lines {
            let (top, bottom): (Vec<bool>, Vec<bool>) = line
                .chars()
                .map(|c| match c {
                    '█' => (false, false),
                    '▀' => (false, true),
                    '▄' => (true, false),
                    _ => (true, true),
                })
                .unzip();
            rows.push(top);
            rows.push(bottom);
        }
        for y in 0..7 {
            for x in 0..7 {
                let ring = x == 0 || y == 0 || x == 6 || y == 6;
                let centre = (2..=4).contains(&x) && (2..=4).contains(&y);
                assert_eq!(rows[y + 2][x + 2], ring || centre, "module {x},{y}");
            }
        }
        assert!(!rows[2][9], "the separator after the finder is light");
    }
}
