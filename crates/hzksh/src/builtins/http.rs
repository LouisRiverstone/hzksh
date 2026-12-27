//! `http [METHOD] URL [ITEM...]`: a request through the installed curl.
//! `:3000/api` is localhost; `a=1` is a JSON string field, `b:=2` raw
//! JSON, `q==x` a query parameter, `Name:value` a header. At a terminal
//! the status and headers come colored and a JSON body indented; piped,
//! only the body. `http --last` sends the last request of this shell again.
//! Secret headers keep the line out of the history.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use hzksh_api::ui::{Colors, Role};
use serde_json::{Map, Value};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str =
    "usage: http [METHOD] URL [name=text name:=json name==query Header:value]... | http --last";
const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// A request, as built from the arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// The last request sent, for `--last`; kept in memory only, secrets too.
static LAST: Mutex<Option<Request>> = Mutex::new(None);

fn usage() -> ShellError {
    ShellError::new("BUILTIN_USAGE", tr(USAGE).into_owned())
}

/// `:3000/api` and `:/x` are localhost; a URL without a scheme gets http://.
pub fn full_url(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(':') {
        if rest.is_empty() || rest.starts_with('/') {
            return format!("http://localhost{rest}");
        }
        return format!("http://localhost:{rest}");
    }
    if text.contains("://") {
        return text.to_owned();
    }
    format!("http://{text}")
}

enum Item {
    Field(String, String),
    Raw(String, Value),
    Query(String, String),
    Header(String, String),
}

/// The first separator of `text`, the longer one when two start together.
fn item(text: &str) -> Result<Item, ShellError> {
    let separators = [":=", "==", "=", ":"];
    let found = separators
        .iter()
        .filter_map(|sep| text.find(sep).map(|at| (at, *sep)))
        .min_by_key(|(at, sep)| (*at, std::cmp::Reverse(sep.len())));
    let Some((at, sep)) = found.filter(|(at, _)| *at > 0) else {
        let text = format!("http: {text}: not name=text, name:=json, name==query or Header:value");
        return Err(ShellError::new("HTTP_ITEM", tr(&text).into_owned()));
    };
    let (name, value) = (text[..at].to_owned(), text[at + sep.len()..].to_owned());
    Ok(match sep {
        ":=" => {
            let parsed = serde_json::from_str(&value).map_err(|error| {
                let text = format!("http: {name}: not JSON: {error}");
                ShellError::new("HTTP_ITEM", tr(&text).into_owned())
            })?;
            Item::Raw(name, parsed)
        }
        "==" => Item::Query(name, value),
        "=" => Item::Field(name, value),
        _ => Item::Header(name, value.trim_start().to_owned()),
    })
}

/// The request `args` (after `http`) describe.
pub fn build(args: &[String]) -> Result<Request, ShellError> {
    let (method, rest) = match args {
        [method, rest @ ..]
            if METHODS.contains(&method.to_uppercase().as_str()) && !rest.is_empty() =>
        {
            (Some(method.to_uppercase()), rest)
        }
        _ => (None, args),
    };
    let Some((url, items)) = rest.split_first() else {
        return Err(usage());
    };
    if url.starts_with('-') {
        return Err(usage());
    }
    let mut url = full_url(url);
    let mut headers = Vec::new();
    let mut fields = Map::new();
    for text in items {
        match item(text)? {
            Item::Field(name, value) => drop(fields.insert(name, Value::String(value))),
            Item::Raw(name, value) => drop(fields.insert(name, value)),
            Item::Header(name, value) => headers.push((name, value)),
            Item::Query(name, value) => {
                let join = if url.contains('?') { '&' } else { '?' };
                let (name, value) = (
                    hzksh_plugin_jsontools::url_encode(&name),
                    hzksh_plugin_jsontools::url_encode(&value),
                );
                url = format!("{url}{join}{name}={value}");
            }
        }
    }
    let body = (!fields.is_empty()).then(|| Value::Object(fields).to_string());
    let has = |headers: &[(String, String)], name: &str| {
        headers
            .iter()
            .any(|(own, _)| own.eq_ignore_ascii_case(name))
    };
    if body.is_some() {
        for (name, value) in [
            ("Content-Type", "application/json"),
            ("Accept", "application/json, */*;q=0.5"),
        ] {
            if !has(&headers, name) {
                headers.push((name.to_owned(), value.to_owned()));
            }
        }
    }
    let method = method.unwrap_or_else(|| match body {
        Some(_) => "POST".to_owned(),
        None => "GET".to_owned(),
    });
    Ok(Request {
        method,
        url,
        headers,
        body,
    })
}

/// Headers whose values are secrets.
pub fn secret_header(name: &str) -> bool {
    let name = name.to_lowercase();
    ["authorization", "cookie"].contains(&name.as_str())
        || ["auth", "token", "secret", "key", "password", "session"]
            .iter()
            .any(|part| name.contains(part))
}

/// A string of curl's config syntax.
fn config_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The request as curl's config, read from its standard input: headers and
/// body never show in the process list.
pub fn curl_config(request: &Request) -> String {
    let mut out = format!(
        "url = {}\nrequest = {}\n",
        config_string(&request.url),
        config_string(&request.method)
    );
    if request.method == "HEAD" {
        out.push_str("head\n");
    }
    for (name, value) in &request.headers {
        let header = format!("{name}: {value}");
        out.push_str(&format!("header = {}\n", config_string(&header)));
    }
    if let Some(body) = &request.body {
        out.push_str(&format!("data-binary = {}\n", config_string(body)));
    }
    out
}

pub fn http(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let path = hzksh_api::Shell::var(shell, "PATH").unwrap_or_default();
    // Options this one does not know are another `http`'s (HTTPie).
    let foreign = args
        .get(1)
        .is_some_and(|arg| arg.starts_with('-') && arg != "--last");
    if let Some(program) = foreign
        .then(|| hzksh_api::find_program(&path, "http"))
        .flatten()
    {
        let mut line = super::quote(&program.to_string_lossy());
        for arg in &args[1..] {
            line.push(' ');
            line.push_str(&super::quote(arg));
        }
        return Ok(crate::exec::run_line(shell, &line));
    }
    let request = match args.get(1).map(String::as_str) {
        Some("--last") if args.len() == 2 => {
            let last = LAST.lock().ok().and_then(|last| last.clone());
            let Some(request) = last else {
                let text = tr("http: no request sent yet in this shell");
                return Err(ShellError::new("HTTP_NO_LAST", text.into_owned()));
            };
            request
        }
        _ => build(&args[1..])?,
    };
    for (name, value) in &request.headers {
        if secret_header(name) {
            shell.secrets.hide(value);
            if let Some(word) = value.split_whitespace().last() {
                shell.secrets.hide(word);
            }
        }
    }
    let Some(curl) = hzksh_api::find_program(&path, "curl") else {
        return Err(ShellError::new(
            "HTTP_NO_CURL",
            tr("http: curl is not installed").into_owned(),
        ));
    };
    if let Ok(mut last) = LAST.lock() {
        *last = Some(request.clone());
    }
    let terminal = crate::picker::at_terminal(io);
    let mut child = Command::new(curl)
        .args(["-sS", "-i", "-K", "-"])
        .current_dir(&shell.cwd)
        .env_clear()
        .envs(shell.vars.exported())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(io_error)?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(curl_config(&request).as_bytes());
    }
    let output = child.wait_with_output().map_err(io_error)?;
    if !output.status.success() {
        io.stderr.write_all(&output.stderr).map_err(io_error)?;
        return Ok(output.status.code().unwrap_or(1));
    }
    let answer = split_answer(&output.stdout);
    let colors = Colors::new(&*shell, terminal && crate::error::no_color_unset());
    if terminal {
        let mut head = String::new();
        let role = match answer.status {
            200..=299 => Role::Ok,
            300..=399 => Role::Accent,
            _ => Role::Error,
        };
        head.push_str(&colors.strong(Some(role), &answer.status_line));
        head.push('\n');
        for (name, value) in &answer.headers {
            head.push_str(&format!(
                "{}: {value}\n",
                colors.paint(Role::Variable, name)
            ));
        }
        head.push('\n');
        io.stdout.write_all(head.as_bytes()).map_err(io_error)?;
    }
    write_body(io, answer.body, terminal, &colors)?;
    Ok(match answer.status {
        0..=399 => 0,
        _ => 1,
    })
}

fn write_body(
    io: &mut StdIo,
    body: &[u8],
    terminal: bool,
    colors: &Colors,
) -> Result<(), ShellError> {
    let parsed = terminal
        .then(|| std::str::from_utf8(body).ok())
        .flatten()
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    if let Some(value) = parsed {
        let text = hzksh_plugin_jsontools::pretty_value(&value, colors);
        return io.stdout.write_all(text.as_bytes()).map_err(io_error);
    }
    io.stdout.write_all(body).map_err(io_error)?;
    if terminal && !body.is_empty() && !body.ends_with(b"\n") {
        io.stdout.write_all(b"\n").map_err(io_error)?;
    }
    Ok(())
}

/// What curl `-i` printed: the last status and headers, and the body.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer<'a> {
    pub status: u16,
    pub status_line: String,
    pub headers: Vec<(String, String)>,
    pub body: &'a [u8],
}

pub fn split_answer(output: &[u8]) -> Answer<'_> {
    let mut rest = output;
    let mut answer = Answer {
        status: 0,
        status_line: String::new(),
        headers: Vec::new(),
        body: output,
    };
    // Proxies and 100 Continue add a block before the final one.
    while rest.starts_with(b"HTTP/") {
        let end = find(rest, b"\r\n\r\n")
            .map(|at| (at, 4))
            .or_else(|| find(rest, b"\n\n").map(|at| (at, 2)));
        let (head, body) = match end {
            Some((at, len)) => (&rest[..at], &rest[at + len..]),
            None => (rest, &rest[rest.len()..]),
        };
        let head = String::from_utf8_lossy(head);
        let mut lines = head.lines().map(|line| line.trim_end_matches('\r'));
        let status_line = lines.next().unwrap_or_default().to_owned();
        answer.status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        answer.status_line = status_line;
        answer.headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
            .collect();
        answer.body = body;
        rest = body;
    }
    answer
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn urls_default_to_localhost_and_http() {
        assert_eq!(full_url(":3000/api"), "http://localhost:3000/api");
        assert_eq!(full_url(":/api"), "http://localhost/api");
        assert_eq!(full_url(":8080"), "http://localhost:8080");
        assert_eq!(full_url("example.com/x"), "http://example.com/x");
        assert_eq!(full_url("https://a.b/c"), "https://a.b/c");
    }

    #[test]
    fn items_make_the_json_the_query_and_the_headers() {
        let request = build(&words(
            "POST :3000/api a=1 b:=2 c:=[true] X-Id:7 q==a&b url=http://x",
        ))
        .unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.url, "http://localhost:3000/api?q=a%26b");
        assert_eq!(
            request.body.as_deref(),
            Some(r#"{"a":"1","b":2,"c":[true],"url":"http://x"}"#)
        );
        assert_eq!(request.headers[0], ("X-Id".to_owned(), "7".to_owned()));
        assert_eq!(request.headers[1].0, "Content-Type");
        // Data alone makes a POST; nothing makes a GET.
        assert_eq!(build(&words(":3000 a=1")).unwrap().method, "POST");
        let get = build(&words("get :3000")).unwrap();
        assert_eq!((get.method.as_str(), get.body), ("GET", None));
        assert!(build(&words(":3000 b:=nope")).is_err());
        assert!(build(&words(":3000 =x")).is_err());
        assert!(build(&[]).is_err());
    }

    #[test]
    fn the_config_quotes_and_secret_headers_are_known() {
        let request = Request {
            method: "POST".into(),
            url: "http://h/".into(),
            headers: vec![("A".into(), "say \"hi\" \\ now".into())],
            body: Some("{\"k\":\"v\"}".into()),
        };
        assert_eq!(
            curl_config(&request),
            "url = \"http://h/\"\nrequest = \"POST\"\nheader = \"A: say \\\"hi\\\" \\\\ now\"\ndata-binary = \"{\\\"k\\\":\\\"v\\\"}\"\n"
        );
        for name in [
            "Authorization",
            "cookie",
            "X-Api-Key",
            "X-Auth-Token",
            "Proxy-Authorization",
        ] {
            assert!(secret_header(name), "{name}");
        }
        assert!(!secret_header("Accept"));
    }

    #[test]
    fn the_last_block_of_headers_is_the_answer() {
        let output = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Created\r\nContent-Type: application/json\r\nX-A: b: c\r\n\r\n{\"ok\":1}";
        let answer = split_answer(output);
        assert_eq!(answer.status, 201);
        assert_eq!(answer.status_line, "HTTP/1.1 201 Created");
        assert_eq!(answer.headers[1], ("X-A".to_owned(), "b: c".to_owned()));
        assert_eq!(answer.body, b"{\"ok\":1}");
        assert_eq!(split_answer(b"plain").body, b"plain");
    }
}
