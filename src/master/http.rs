use super::tls;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv6Addr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Clone)]
pub(crate) struct Endpoint {
    pub(crate) https: bool,
    host: String,
    authority: String,
    port: u16,
    target: String,
}

impl Endpoint {
    pub(crate) fn parse(url: &str) -> Result<Self, &'static str> {
        const INVALID: &str = "invalid master_url hostname, port or request path";
        let (scheme, address) = url.split_once("://").ok_or(INVALID)?;
        let https = match scheme {
            "https" => true,
            "http" => false,
            _ => return Err("master_url requires HTTPS or loopback HTTP"),
        };
        if address
            .bytes()
            .any(|b| !b.is_ascii_graphic() || b"#\\".contains(&b))
        {
            return Err(INVALID);
        }
        let split = address.find(['/', '?']).unwrap_or(address.len());
        let (authority, path) = address.split_at(split);
        let (host, port) = if let Some(ipv6) = authority.strip_prefix('[') {
            let (host, suffix) = ipv6.split_once(']').ok_or(INVALID)?;
            host.parse::<Ipv6Addr>().map_err(|_| INVALID)?;
            let port = if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix(':').ok_or(INVALID)?)
            };
            (host, port)
        } else {
            let (host, port) = authority
                .split_once(':')
                .map_or((authority, None), |(h, p)| (h, Some(p)));
            if host.is_empty()
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            {
                return Err(INVALID);
            }
            (host, port)
        };
        if !https && (host != "127.0.0.1" || port.is_none()) {
            return Err("master_url requires HTTPS or a loopback HTTP URL with a port");
        }
        let port = match port {
            Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
                s.parse::<u16>().ok().filter(|&p| p != 0).ok_or(INVALID)?
            }
            Some(_) => return Err(INVALID),
            None => 443,
        };
        let target = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        Ok(Self {
            https,
            host: host.into(),
            authority: authority.into(),
            port,
            target,
        })
    }

    pub(super) fn post(
        &self,
        ca_file: Option<&Path>,
        user_limit: usize,
        games: usize,
        tls_name: Option<&str>,
        body: &str,
    ) -> io::Result<()> {
        let certificate = tls_name.map_or_else(String::new, |name| format!("X-ZLinker-TLS: {name}\r\n"));
        let request = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\n\
             X-ZBattle-Stats: {user_limit} {games}\r\n{certificate}Content-Length: {}\r\n\r\n{body}",
            self.target, self.authority, body.len(),
        );
        let socket = self.connect()?;
        if self.https {
            post(
                tls::connect(socket, &self.host, ca_file)?,
                request.as_bytes(),
            )
        } else {
            post(socket, request.as_bytes())
        }
    }

    fn connect(&self) -> io::Result<TcpStream> {
        let deadline = Instant::now() + TIMEOUT;
        let mut error =
            io::Error::new(io::ErrorKind::NotFound, "directory address did not resolve");
        for address in (self.host.as_str(), self.port).to_socket_addrs()? {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match TcpStream::connect_timeout(&address, remaining.min(Duration::from_secs(2))) {
                Ok(socket) => {
                    socket.set_read_timeout(Some(TIMEOUT))?;
                    socket.set_write_timeout(Some(TIMEOUT))?;
                    return Ok(socket);
                }
                Err(failed) => error = failed,
            }
        }
        Err(error)
    }
}

fn post(mut connection: impl Read + Write, request: &[u8]) -> io::Result<()> {
    connection.write_all(request)?;
    connection.flush()?;
    let mut status = String::new();
    BufReader::new(connection)
        .take(1024)
        .read_line(&mut status)?;
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid directory HTTP response",
        )
    };
    let status = status.strip_suffix("\r\n").ok_or_else(invalid)?;
    let mut fields = status.split(' ');
    if !matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err(invalid());
    }
    let code = fields
        .next()
        .filter(|code| code.len() == 3)
        .ok_or_else(invalid)?;
    let code = code.parse::<u16>().map_err(|_| invalid())?;
    if !(200..300).contains(&code) {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("directory returned HTTP {code}"),
        ));
    }
    Ok(())
}
