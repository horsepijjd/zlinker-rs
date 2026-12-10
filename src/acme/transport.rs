use crate::http::{read_response, Response, TimedSocket};
use crate::json::invalid;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use std::io::{self, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BODY: usize = 128 * 1024;

pub struct HttpsClient(Arc<ClientConfig>);

struct Endpoint<'a> {
    authority: &'a str,
    host: &'a str,
    port: u16,
    target: String,
}

impl<'a> Endpoint<'a> {
    fn parse(url: &'a str) -> io::Result<Self> {
        let error = || invalid("ACME requires an absolute HTTPS URL");
        let rest = url.strip_prefix("https://").ok_or_else(error)?;
        if rest
            .bytes()
            .any(|b| !(0x21..=0x7e).contains(&b) || matches!(b, b'#' | b'\\'))
        {
            return Err(error());
        }
        let split = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, target) = rest.split_at(split);
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let (host, tail) = bracketed.split_once(']').ok_or_else(error)?;
            host.parse::<std::net::Ipv6Addr>().map_err(|_| error())?;
            (
                host,
                if tail.is_empty() {
                    None
                } else {
                    Some(tail.strip_prefix(':').ok_or_else(error)?)
                },
            )
        } else if let Some((host, port)) = authority.split_once(':') {
            (host, Some(port))
        } else {
            (authority, None)
        };
        ServerName::try_from(host).map_err(|_| error())?;
        let port = port
            .map_or(Some(443), super::parse_number)
            .filter(|&p| p != 0)
            .ok_or_else(error)?;
        let target = if target.starts_with('/') {
            target.to_owned()
        } else {
            format!("/{target}")
        };
        Ok(Self {
            authority,
            host,
            port,
            target,
        })
    }
}

pub fn validate_url(url: &str) -> io::Result<()> {
    Endpoint::parse(url).map(|_| ())
}

impl HttpsClient {
    pub fn new() -> io::Result<Self> {
        let roots = crate::master::tls::trusted_roots(None)?;
        Ok(Self(Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )))
    }

    pub fn request(&self, method: &str, url: &str, body: Option<&str>) -> io::Result<Response> {
        let url = Endpoint::parse(url)?;
        let mut failure = io::Error::other("ACME host did not resolve");
        let mut socket = None;
        for addr in (url.host, url.port).to_socket_addrs()?.take(8) {
            match TcpStream::connect_timeout(&addr, TIMEOUT) {
                Ok(stream) => {
                    socket = Some(stream);
                    break;
                }
                Err(err) => failure = err,
            }
        }
        let socket = TimedSocket::new(socket.ok_or(failure)?, Instant::now() + TIMEOUT);
        let name = ServerName::try_from(url.host.to_owned()).map_err(io::Error::other)?;
        let tls = ClientConnection::new(Arc::clone(&self.0), name).map_err(io::Error::other)?;
        let mut stream = StreamOwned::new(tls, socket);
        write!(
            stream,
            "{method} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: ZLinker/{}\r\n",
            url.target,
            url.authority,
            env!("CARGO_PKG_VERSION")
        )?;
        if let Some(body) = body {
            write!(
                stream,
                "Content-Type: application/jose+json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )?;
        } else {
            stream.write_all(b"\r\n")?;
        }
        stream.flush()?;
        read_response(
            &mut BufReader::new(stream),
            method == "HEAD",
            MAX_BODY,
            &["location", "replay-nonce", "retry-after"],
        )
    }
}
