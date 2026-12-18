//! A small asynchronous client for the MPD protocol.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufStream};
use tokio::net::TcpStream;

use crate::model::Pairs;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

/// Tidal directories can take a long time to load.
pub const TIMEOUT: Duration = Duration::from_secs(120);

const MAX_BINARY: usize = 32 << 20;

#[derive(Clone, Debug)]
pub enum Addr {
    Tcp(String, u16),
    Unix(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Target {
    pub addr: Addr,
    pub password: Option<String>,
}

impl Target {
    /// Parses `[password@]host[:port]` or the path of a local socket.
    /// Without an argument, `MPD_HOST` and `MPD_PORT` are used like
    /// other MPD clients do.
    pub fn parse(spec: Option<&str>) -> Target {
        let from_env = spec.is_none();
        let raw = spec
            .map(str::to_owned)
            .or_else(|| std::env::var("MPD_HOST").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "localhost".to_owned());

        let (password, host) = match raw.rsplit_once('@') {
            Some((p, h)) if !p.is_empty() && !h.is_empty() => (Some(p.to_owned()), h.to_owned()),
            _ => (None, raw),
        };

        if host.starts_with('/') || host.starts_with('~') {
            let path = match host.strip_prefix("~/") {
                Some(rest) => home().join(rest),
                None => PathBuf::from(&host),
            };
            return Target { addr: Addr::Unix(path), password };
        }

        let mut port = 6600;
        if from_env {
            if let Some(p) = std::env::var("MPD_PORT").ok().and_then(|p| p.parse().ok()) {
                port = p;
            }
        }

        let host = if let Some(rest) = host.strip_prefix('[') {
            // IPv6 literal
            match rest.split_once(']') {
                Some((h, tail)) => {
                    if let Some(p) = tail.strip_prefix(':').and_then(|p| p.parse().ok()) {
                        port = p;
                    }
                    h.to_owned()
                }
                None => host,
            }
        } else if host.matches(':').count() == 1 {
            let (h, p) = host.split_once(':').unwrap();
            match p.parse() {
                Ok(p) => {
                    port = p;
                    h.to_owned()
                }
                Err(_) => host,
            }
        } else {
            host
        };

        Target { addr: Addr::Tcp(host, port), password }
    }

    pub fn label(&self) -> String {
        match &self.addr {
            Addr::Tcp(host, 6600) => host.clone(),
            Addr::Tcp(host, port) => format!("{host}:{port}"),
            Addr::Unix(path) => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "socket".to_owned()),
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

#[derive(Debug)]
pub enum Error {
    /// MPD has refused the command; the connection is still usable.
    Ack { message: String },
    Io(std::io::Error),
    Protocol(String),
    Timeout,
}

impl Error {
    /// After a fatal error, the connection must not be used again.
    pub fn is_fatal(&self) -> bool {
        !matches!(self, Error::Ack { .. })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Ack { message, .. } => f.write_str(message),
            Error::Io(e) => write!(f, "{e}"),
            Error::Protocol(m) => write!(f, "unexpected response from MPD: {m}"),
            Error::Timeout => f.write_str("MPD did not respond in time"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

#[derive(Default)]
pub struct Response {
    pub pairs: Pairs,
    pub binary: Vec<u8>,
}

impl Response {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

pub struct Conn {
    io: BufStream<Box<dyn Stream>>,
}

impl Conn {
    pub async fn connect(target: &Target) -> Result<Conn, Error> {
        let stream: Box<dyn Stream> = match &target.addr {
            Addr::Tcp(host, port) => {
                let s = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), *port)))
                    .await
                    .map_err(|_| Error::Timeout)??;
                let _ = s.set_nodelay(true);
                Box::new(s)
            }
            #[cfg(unix)]
            Addr::Unix(path) => Box::new(tokio::net::UnixStream::connect(path).await?),
            #[cfg(not(unix))]
            Addr::Unix(_) => {
                return Err(Error::Protocol("local sockets are not supported on this system".into()));
            }
        };

        let mut conn = Conn { io: BufStream::new(stream) };

        let mut line = Vec::new();
        tokio::time::timeout(CONNECT_TIMEOUT, conn.io.read_until(b'\n', &mut line))
            .await
            .map_err(|_| Error::Timeout)??;
        if !line.starts_with(b"OK MPD ") {
            return Err(Error::Protocol("this is not an MPD server".into()));
        }

        if let Some(password) = &target.password {
            conn.run(&format!("password {}", quote(password))).await?;
        }

        Ok(conn)
    }

    pub async fn run(&mut self, command: &str) -> Result<Response, Error> {
        self.io.write_all(command.as_bytes()).await?;
        self.io.write_all(b"\n").await?;
        self.io.flush().await?;
        self.read_with_timeout().await
    }

    /// Runs several commands as one command list: either all of them
    /// are executed or (if one fails) only those before the failed one.
    pub async fn run_list(&mut self, commands: &[String]) -> Result<Response, Error> {
        if let [single] = commands {
            return self.run(single).await;
        }

        let mut text = String::from("command_list_begin\n");
        for c in commands {
            text.push_str(c);
            text.push('\n');
        }
        text.push_str("command_list_end\n");
        self.io.write_all(text.as_bytes()).await?;
        self.io.flush().await?;
        self.read_with_timeout().await
    }

    /// Waits until something changes; this may take forever.
    pub async fn idle(&mut self, subsystems: &str) -> Result<Vec<String>, Error> {
        self.io.write_all(format!("idle {subsystems}\n").as_bytes()).await?;
        self.io.flush().await?;
        let response = self.read_response().await?;
        Ok(response
            .pairs
            .into_iter()
            .filter(|(k, _)| k == "changed")
            .map(|(_, v)| v)
            .collect())
    }

    /// Loads the cover of a song: an embedded picture or an image file
    /// next to it.
    pub async fn picture(&mut self, uri: &str) -> Result<Option<Vec<u8>>, Error> {
        for command in ["readpicture", "albumart"] {
            match self.binary(command, uri).await {
                Ok(Some(data)) => return Ok(Some(data)),
                Ok(None) | Err(Error::Ack { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    async fn binary(&mut self, command: &str, uri: &str) -> Result<Option<Vec<u8>>, Error> {
        let mut data = Vec::new();
        loop {
            let r = self.run(&format!("{command} {} {}", quote(uri), data.len())).await?;
            let size: usize = r.get("size").and_then(|s| s.parse().ok()).unwrap_or(0);
            if size > MAX_BINARY {
                return Err(Error::Protocol("picture is too large".into()));
            }
            if r.binary.is_empty() {
                return Ok(None);
            }
            data.extend_from_slice(&r.binary);
            if data.len() >= size {
                return Ok(Some(data));
            }
        }
    }

    async fn read_with_timeout(&mut self) -> Result<Response, Error> {
        tokio::time::timeout(TIMEOUT, self.read_response())
            .await
            .map_err(|_| Error::Timeout)?
    }

    async fn read_response(&mut self) -> Result<Response, Error> {
        let mut response = Response::default();
        let mut line = Vec::new();
        loop {
            line.clear();
            if self.io.read_until(b'\n', &mut line).await? == 0 {
                return Err(Error::Io(std::io::ErrorKind::UnexpectedEof.into()));
            }
            if line.last() == Some(&b'\n') {
                line.pop();
            }

            if line == b"OK" {
                return Ok(response);
            }
            if line == b"list_OK" {
                continue;
            }
            if line.starts_with(b"ACK ") {
                return Err(parse_ack(&String::from_utf8_lossy(&line)));
            }

            let text = String::from_utf8_lossy(&line);
            let Some((key, value)) = text.split_once(": ") else {
                continue;
            };

            if key == "binary" {
                let n: usize = value
                    .parse()
                    .ok()
                    .filter(|n| *n <= MAX_BINARY)
                    .ok_or_else(|| Error::Protocol("bad binary size".into()))?;
                response.binary.resize(n, 0);
                self.io.read_exact(&mut response.binary).await?;
                let mut newline = [0u8; 1];
                self.io.read_exact(&mut newline).await?;
                continue;
            }

            response.pairs.push((key.to_owned(), value.to_owned()));
        }
    }
}

/// `ACK [50@0] {lsinfo} No such directory`
fn parse_ack(line: &str) -> Error {
    let message = match line.split_once("} ") {
        Some((_, m)) => m.to_owned(),
        None => line.trim_start_matches("ACK ").to_owned(),
    };
    Error::Ack { message }
}

/// Quotes a command argument.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// A string inside a filter expression, e.g. `(album == "…")`.  The
/// whole expression must be quoted again with [`quote`].
pub fn filter_str(s: &str) -> String {
    quote(s)
}

/// One part of a filter expression: `(album == "a")`.
pub fn term(tag: &str, op: &str, value: &str) -> String {
    format!("({tag} {op} {})", filter_str(value))
}

/// Parts made by [`term`] as one quoted argument:
/// `((album == "a") AND (albumartist == "b"))`.
pub fn all_of(terms: &[String]) -> String {
    match terms {
        [one] => quote(one),
        _ => quote(&format!("({})", terms.join(" AND "))),
    }
}

/// Like [`all_of`], but empty values are left out.
pub fn filter(parts: &[(&str, &str, &str)]) -> String {
    let terms: Vec<String> =
        parts.iter().filter(|(_, _, value)| !value.is_empty()).map(|(tag, op, value)| term(tag, op, value)).collect();
    all_of(&terms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters() {
        assert_eq!(filter(&[("album", "==", "a \"b\"")]), r#""(album == \"a \\\"b\\\"\")""#);
        assert_eq!(
            filter(&[("album", "==", "a"), ("albumartist", "==", ""), ("date", "==", "1")]),
            r#""((album == \"a\") AND (date == \"1\"))""#
        );
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("a b"), "\"a b\"");
        assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }

    #[test]
    fn ack() {
        match parse_ack("ACK [50@0] {lsinfo} No such directory") {
            Error::Ack { message } => {
                assert_eq!(message, "No such directory");
            }
            _ => panic!(),
        }
    }

    #[test]
    fn targets() {
        let t = Target::parse(Some("secret@bee.local:6601"));
        assert!(matches!(&t.addr, Addr::Tcp(h, 6601) if h == "bee.local"));
        assert_eq!(t.password.as_deref(), Some("secret"));
        assert_eq!(t.label(), "bee.local:6601");

        let t = Target::parse(Some("bee.local"));
        assert!(matches!(&t.addr, Addr::Tcp(h, 6600) if h == "bee.local"));
        assert_eq!(t.label(), "bee.local");

        assert!(matches!(Target::parse(Some("/run/mpd/socket")).addr, Addr::Unix(_)));
        assert!(matches!(&Target::parse(Some("[::1]:6601")).addr, Addr::Tcp(h, 6601) if h == "::1"));
        assert!(matches!(&Target::parse(Some("::1")).addr, Addr::Tcp(h, 6600) if h == "::1"));
    }
}
