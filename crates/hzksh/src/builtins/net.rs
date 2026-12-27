//! `net [--public] [--json]`: the interfaces with their addresses, the gateway and
//! the name servers in use, read from `/sys/class/net`, `/proc/net` and
//! `/etc/resolv.conf` (see [`crate::sysread`]); under WSL whether its
//! network is NAT or mirrored. `--public` asks `[net] public_ip_url` for
//! the public address: the only time `net` goes out to the network. Any
//! other arguments go to the system's `net` (Samba's), when there is one.

use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;
use crate::sysread::{Link, Resolver, Root};
use crate::theme::Theme;

const USAGE: &str = "usage: net [--public] [--json]";

/// Where the public address is asked by default.
pub const PUBLIC_IP_URL: &str = "https://api.ipify.org";

/// How long the public address may take.
const WAIT: Duration = Duration::from_secs(5);

/// One interface and its addresses (`172.28.147.26/20`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub link: Link,
    pub addresses: Vec<String>,
}

/// What `net` shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Net {
    pub interfaces: Vec<Interface>,
    pub gateways: Vec<(String, IpAddr)>,
    pub resolver: Resolver,
    /// `nat` or `mirrored`, under WSL.
    pub wsl: Option<String>,
    /// Asked only with `--public`.
    pub public: Option<IpAddr>,
}

/// The interfaces of `root` with `addresses` laid on them; one that is
/// down and has no address is left out (unplugged cables, idle bridges).
pub fn interfaces(links: Vec<Link>, addresses: &[(String, IpAddr, u32)]) -> Vec<Interface> {
    links
        .into_iter()
        .map(|link| {
            let mut mine: Vec<&(String, IpAddr, u32)> = addresses
                .iter()
                .filter(|(name, ..)| *name == link.name)
                .collect();
            // IPv4 before IPv6.
            mine.sort_by_key(|(_, address, _)| address.is_ipv6());
            let addresses = mine
                .iter()
                .map(|(_, address, prefix)| format!("{address}/{prefix}"))
                .collect();
            Interface { link, addresses }
        })
        .filter(|interface| interface.link.up || !interface.addresses.is_empty())
        .collect()
}

pub fn gather(root: &Root, addresses: &[(String, IpAddr, u32)], wsl: Option<String>) -> Net {
    Net {
        interfaces: interfaces(root.links(), addresses),
        gateways: root.gateways(),
        resolver: root.resolver(),
        wsl,
        public: None,
    }
}

/// What `net` shows as one JSON object; what is not known is null.
pub fn json(net: &Net) -> String {
    let interfaces: Vec<serde_json::Value> = net
        .interfaces
        .iter()
        .map(|interface| {
            serde_json::json!({
                "name": interface.link.name,
                "up": interface.link.up,
                "mac": interface.link.mac,
                "addresses": interface.addresses,
            })
        })
        .collect();
    let gateways: Vec<serde_json::Value> = net
        .gateways
        .iter()
        .map(|(name, address)| serde_json::json!({"interface": name, "address": address.to_string()}))
        .collect();
    let value = serde_json::json!({
        "interfaces": interfaces,
        "gateways": gateways,
        "dns": {
            "servers": net.resolver.servers,
            "search": net.resolver.search,
            "upstream": net.resolver.upstream,
        },
        "wsl_networking": net.wsl,
        "public": net.public.map(|address| address.to_string()),
    });
    format!("{value:#}\n")
}

/// The lines of `net`: interfaces first, then gateway, name servers and
/// WSL's mode; painted in the theme's colors.
pub fn render(net: &Net, painted: bool, theme: &Theme) -> String {
    let paint = |sgr: String, text: &str| match painted {
        true => format!("\x1b[{sgr}m{text}\x1b[0m"),
        false => text.to_owned(),
    };
    let mut out = String::new();
    let width = net
        .interfaces
        .iter()
        .map(|interface| interface.link.name.len())
        .max()
        .unwrap_or(0);
    for interface in &net.interfaces {
        let link = &interface.link;
        let state = match link.up {
            true => paint(theme.ok.sgr(), &tr("up")),
            false => paint(theme.muted.sgr(), &tr("down")),
        };
        let name = paint(format!("1;{}", theme.accent.sgr()), &link.name);
        let pad = " ".repeat(width - link.name.len());
        let mac = link
            .mac
            .as_ref()
            .map(|mac| format!("  {}", paint(theme.muted.sgr(), mac)))
            .unwrap_or_default();
        out.push_str(&format!("{name}{pad}  {state}{mac}\n"));
        for address in &interface.addresses {
            out.push_str(&format!("{}  {address}\n", " ".repeat(width)));
        }
    }
    let mut rows: Vec<(String, String)> = Vec::new();
    for (iface, gateway) in &net.gateways {
        rows.push((tr("gateway").into_owned(), format!("{gateway} ({iface})")));
    }
    let resolver = &net.resolver;
    if !resolver.servers.is_empty() {
        let mut servers = resolver.servers.join(", ");
        if !resolver.upstream.is_empty() {
            let upstream = resolver.upstream.join(", ");
            servers = tr(&format!("{servers} (systemd-resolved, asking {upstream})")).into_owned();
        }
        rows.push(("dns".to_owned(), servers));
    }
    if !resolver.search.is_empty() {
        rows.push((tr("search").into_owned(), resolver.search.join(" ")));
    }
    if let Some(mode) = &net.wsl {
        let text = match mode.as_str() {
            "mirrored" => tr("mirrored networking: Windows is 127.0.0.1 from here").into_owned(),
            _ => match net.gateways.iter().find(|(_, gateway)| gateway.is_ipv4()) {
                Some((_, gateway)) => {
                    tr(&format!("NAT networking: Windows is {gateway} from here")).into_owned()
                }
                None => tr("NAT networking").into_owned(),
            },
        };
        rows.push(("wsl".to_owned(), text));
    }
    if let Some(public) = net.public {
        rows.push((tr("public").into_owned(), public.to_string()));
    }
    if !rows.is_empty() && !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&label_rows(&rows, painted, theme));
    out
}

/// `label  value` lines with the labels in the accent, lined up.
pub fn label_rows(rows: &[(String, String)], painted: bool, theme: &Theme) -> String {
    let width = rows
        .iter()
        .map(|(label, _)| unicode_width::UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (label, value) in rows {
        let pad = " ".repeat(width - unicode_width::UnicodeWidthStr::width(label.as_str()));
        match painted {
            true => out.push_str(&format!(
                "\x1b[{}m{label}\x1b[0m{pad}  {value}\n",
                theme.accent.sgr()
            )),
            false => out.push_str(&format!("{label}{pad}  {value}\n")),
        }
    }
    out
}

/// The body of a plain `http://` answer below 300, asked by the shell.
fn http_body(url: &str) -> Option<String> {
    let (host, port, path) = super::waitfor::http_parts(url)?;
    let address = (host.as_str(), port).to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&address, WAIT).ok()?;
    let _ = stream.set_read_timeout(Some(WAIT));
    let _ = stream.set_write_timeout(Some(WAIT));
    let request = format!(
        "GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: hzksh\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut answer = Vec::new();
    let _ = stream.take(16 * 1024).read_to_end(&mut answer);
    let text = String::from_utf8_lossy(&answer);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = super::waitfor::http_status(head.lines().next()?)?;
    (200..300).contains(&status).then(|| body.to_owned())
}

/// The body of an `https://` answer, through curl or wget.
fn https_body(path: &str, url: &str) -> Option<String> {
    let seconds = WAIT.as_secs().to_string();
    let mut command = match hzksh_api::find_program(path, "curl") {
        Some(curl) => {
            let mut command = Command::new(curl);
            command.args(["-fsS", "--max-time", &seconds, "--", url]);
            command
        }
        None => {
            let wget = hzksh_api::find_program(path, "wget")?;
            let mut command = Command::new(wget);
            command.args(["-q", "-T", &seconds, "-O", "-", "--", url]);
            command
        }
    };
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The public address `url` answers with: its whole body, an IP address.
pub fn public_address(path: &str, url: &str) -> Option<IpAddr> {
    let body = match url.starts_with("http://") {
        true => http_body(url)?,
        false => https_body(path, url)?,
    };
    body.trim().parse().ok()
}

fn public_ip_url(shell: &Shell) -> String {
    shell
        .config
        .section("net")
        .and_then(|net| net.get("public_ip_url"))
        .and_then(toml::Value::as_str)
        .filter(|url| !url.is_empty())
        .unwrap_or(PUBLIC_IP_URL)
        .to_owned()
}

/// Samba's `net` (`net ads join`, `net rpc ...`), for every use but the
/// builtin's own; the usage when it is not installed.
fn system_net(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let path = shell.var("PATH").unwrap_or_default();
    let Some(program) = crate::exec::path_hash::search_all("net", &path)
        .into_iter()
        .next()
    else {
        return Err(ShellError::new("BUILTIN_USAGE", USAGE));
    };
    let _ = io.stdout.flush();
    let mut command = Command::new(&program);
    command
        .args(&args[1..])
        .env_clear()
        .envs(shell.vars.exported())
        .current_dir(&shell.cwd);
    match crate::exec::jobs::run_foreground(shell, command, &args.join(" ")) {
        Ok(status) => Ok(status.unwrap_or(1)),
        Err(error) => {
            writeln!(io.stderr, "net: {error}").map_err(io_error)?;
            Ok(126)
        }
    }
}

pub fn net(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let flags = &args[1..];
    if flags.len() > 2
        || flags
            .iter()
            .any(|flag| flag != "--public" && flag != "--json")
        || (flags.len() == 2 && flags[0] == flags[1])
    {
        return system_net(shell, args, io);
    }
    let public = flags.iter().any(|flag| flag == "--public");
    let as_json = flags.iter().any(|flag| flag == "--json");
    let wsl = crate::wsl::distro(&|name| shell.var(name)).map(|_| {
        let data = hzksh_api::paths::data_home(&|name| shell.var(name));
        crate::wsl::kept_networking_mode(data.as_deref(), false)
    });
    let mut net = gather(&Root::real(), &crate::sysread::addresses(), wsl);
    let mut failed = None;
    if public {
        let url = public_ip_url(shell);
        let path = shell.var("PATH").unwrap_or_default();
        net.public = public_address(&path, &url);
        failed = net.public.is_none().then_some(url);
    }
    let painted = io.tty() && crate::error::no_color_unset();
    let out = match as_json {
        true => json(&net),
        false => render(&net, painted, &crate::theme::current_theme()),
    };
    io.stdout.write_all(out.as_bytes()).map_err(io_error)?;
    let Some(url) = failed else {
        return Ok(0);
    };
    let why = tr(&format!(
        "net: {url} did not answer with an address (https needs curl or wget)"
    ))
    .into_owned();
    writeln!(io.stderr, "{why}").map_err(io_error)?;
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysread::fake;

    fn network(name: &str) -> (Root, hzksh_testdir::TempDir) {
        fake(
            name,
            &[
                ("/sys/class/net/eth0/flags", "0x1003\n"),
                ("/sys/class/net/eth0/operstate", "up\n"),
                ("/sys/class/net/eth0/address", "00:15:5d:15:b9:88\n"),
                ("/sys/class/net/lo/flags", "0x9\n"),
                ("/sys/class/net/lo/operstate", "unknown\n"),
                ("/sys/class/net/lo/address", "00:00:00:00:00:00\n"),
                ("/sys/class/net/docker0/flags", "0x1002\n"),
                ("/sys/class/net/docker0/operstate", "down\n"),
                (
                    "/proc/net/route",
                    "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
                     eth0\t00000000\t01901CAC\t0003\t0\t0\t0\t00000000\n\
                     eth0\t00901CAC\t00000000\t0001\t0\t0\t0\t00F0FFFF\n",
                ),
                (
                    "/proc/net/ipv6_route",
                    "00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000400 00000001 00000000 00000003     eth0\n\
                     fe800000000000000000000000000000 40 00000000000000000000000000000000 00 00000000000000000000000000000000 00000100 00000001 00000000 00000001     eth0\n",
                ),
                (
                    "/etc/resolv.conf",
                    "# by resolved\nnameserver 127.0.0.53\noptions edns0\nsearch home.lan\n",
                ),
                (
                    "/run/systemd/resolve/resolv.conf",
                    "nameserver 1.1.1.1\nnameserver 9.9.9.9\n",
                ),
            ],
        )
    }

    fn addresses() -> Vec<(String, IpAddr, u32)> {
        vec![
            (
                "eth0".to_owned(),
                "fe80::215:5dff:fe15:b988".parse().unwrap(),
                64,
            ),
            ("eth0".to_owned(), "172.28.147.26".parse().unwrap(), 20),
            ("lo".to_owned(), "127.0.0.1".parse().unwrap(), 8),
        ]
    }

    #[test]
    fn the_network_as_json() {
        let (root, dir) = network("json");
        let mut net = gather(&root, &addresses(), Some("nat".to_owned()));
        let value: serde_json::Value = serde_json::from_str(&json(&net)).unwrap();
        assert_eq!(value["interfaces"][0]["name"], "eth0");
        assert_eq!(value["interfaces"][0]["up"], true);
        assert_eq!(value["interfaces"][0]["mac"], "00:15:5d:15:b9:88");
        assert_eq!(value["interfaces"][0]["addresses"][0], "172.28.147.26/20");
        assert!(value["interfaces"][1]["mac"].is_null());
        assert_eq!(value["gateways"][0]["interface"], "eth0");
        assert_eq!(value["gateways"][0]["address"], "172.28.144.1");
        assert_eq!(value["dns"]["servers"][0], "127.0.0.53");
        assert_eq!(value["dns"]["upstream"][1], "9.9.9.9");
        assert_eq!(value["dns"]["search"][0], "home.lan");
        assert_eq!(value["wsl_networking"], "nat");
        assert!(value["public"].is_null());
        net.public = Some("203.0.113.9".parse().unwrap());
        let value: serde_json::Value = serde_json::from_str(&json(&net)).unwrap();
        assert_eq!(value["public"], "203.0.113.9");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn interfaces_gateways_and_name_servers_come_from_the_root() {
        let (root, dir) = network("read");
        let net = gather(&root, &addresses(), Some("nat".to_owned()));
        let names: Vec<&str> = net
            .interfaces
            .iter()
            .map(|i| i.link.name.as_str())
            .collect();
        // docker0 is down with no address; loopback comes last.
        assert_eq!(names, ["eth0", "lo"]);
        assert_eq!(net.interfaces[1].link.mac, None);
        assert_eq!(
            net.gateways,
            [
                ("eth0".to_owned(), "172.28.144.1".parse().unwrap()),
                ("eth0".to_owned(), "fe80::1".parse().unwrap()),
            ]
        );
        assert_eq!(net.resolver.upstream, ["1.1.1.1", "9.9.9.9"]);
        let text = render(&net, false, &Theme::DARK);
        assert_eq!(
            text,
            "eth0  up  00:15:5d:15:b9:88\n      172.28.147.26/20\n      fe80::215:5dff:fe15:b988/64\n\
             lo    up\n      127.0.0.1/8\n\n\
             gateway  172.28.144.1 (eth0)\n\
             gateway  fe80::1 (eth0)\n\
             dns      127.0.0.53 (systemd-resolved, asking 1.1.1.1, 9.9.9.9)\n\
             search   home.lan\n\
             wsl      NAT networking: Windows is 172.28.144.1 from here\n"
        );
        let mirrored = Net {
            wsl: Some("mirrored".to_owned()),
            public: Some("203.0.113.7".parse().unwrap()),
            ..Net::default()
        };
        assert_eq!(
            render(&mirrored, false, &Theme::DARK),
            "wsl     mirrored networking: Windows is 127.0.0.1 from here\npublic  203.0.113.7\n"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_public_address_is_asked_only_where_it_is_told() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for answer in [
                "HTTP/1.0 200 OK\r\n\r\n203.0.113.7\n",
                "HTTP/1.0 200 OK\r\n\r\nnot an address",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0u8; 512];
                let _ = stream.read(&mut request);
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        let url = format!("http://127.0.0.1:{port}/");
        assert_eq!(public_address("", &url), "203.0.113.7".parse().ok());
        assert_eq!(public_address("", &url), None);
        server.join().unwrap();
        // https goes through curl: a fake one here, in a PATH of its own.
        let bin = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-net-curl-{}", std::process::id())),
        );
        std::fs::create_dir_all(&bin).unwrap();
        let curl = bin.join("curl");
        std::fs::write(&curl, "#!/bin/sh\necho 2001:db8::7\n").unwrap();
        let mode = <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755);
        std::fs::set_permissions(&curl, mode).unwrap();
        let path = bin.display().to_string();
        assert_eq!(
            public_address(&path, "https://example.invalid/"),
            "2001:db8::7".parse().ok()
        );
        assert_eq!(
            public_address("/nonexistent", "https://example.invalid/"),
            None
        );
        let _ = std::fs::remove_dir_all(bin);
    }
}
