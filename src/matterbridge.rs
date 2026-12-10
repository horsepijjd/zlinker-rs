use crate::http::{read_response, TimedSocket};
use crate::logging::{self, Level};
use std::io::{BufReader, BufWriter, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(750);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RESPONSE: usize = 512 * 1024;

#[derive(Default)]
pub struct Settings {
    pub endpoint: Option<SocketAddr>,
    pub token: String,
    pub gateways: Vec<String>,
    pub room_access: Access,
}

#[derive(Clone, Copy, Default, PartialEq, PartialOrd)]
pub enum Access {
    All,
    Verified,
    Mod,
    #[default]
    Admin,
    Off,
}

impl Access {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "all" => Self::All,
            "verified" => Self::Verified,
            "mod" => Self::Mod,
            "admin" => Self::Admin,
            "off" => Self::Off,
            _ => return None,
        })
    }
}

pub fn valid_gateway(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.eq_ignore_ascii_case("off")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

#[derive(Default)]
pub struct Message {
    pub gateway: String,
    pub username: String,
    pub text: String,
    userid: String,
    event: String,
}

impl Message {
    pub fn new(gateway: String, username: String, text: String) -> Self {
        Self {
            gateway,
            username,
            text,
            ..Self::default()
        }
    }
}

pub struct Bridge {
    pub outgoing: SyncSender<Message>,
    pub incoming: Receiver<Message>,
}

impl Bridge {
    pub fn start(settings: &Settings) -> std::io::Result<Option<Self>> {
        let Some(endpoint) = settings.endpoint else {
            return Ok(None);
        };
        let marker: String = crate::master::random_bytes()?[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let token = settings.token.clone();
        let (outgoing, send_queue) = sync_channel::<Message>(64);
        let (receive_queue, incoming) = sync_channel(64);
        std::thread::Builder::new().name("matterbridge".into()).spawn(move || {
            let mut next = Instant::now();
            let mut was_unreachable = false;
            loop {
                if Instant::now() >= next {
                    match request(endpoint, &token, "/api/messages", None)
                        .and_then(|body| parse_messages(&body))
                    {
                        Some(messages) => {
                            was_unreachable = false;
                            for message in messages {
                                if message.userid != marker && message.event.is_empty()
                                    && !message.text.trim().is_empty()
                                {
                                    let _ = receive_queue.try_send(message);
                                }
                            }
                        }
                        None if !was_unreachable => {
                            logging::event(Level::Warn, format_args!("Matterbridge receive failed. Check the endpoint and token."));
                            was_unreachable = true;
                        }
                        None => {}
                    }
                    next = Instant::now() + POLL;
                }
                match send_queue.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(message) => {
                        let body = format!(
                            "{{\"gateway\":{},\"username\":{},\"text\":{},\"userid\":{}}}",
                            quoted(&message.gateway), quoted(&message.username),
                            quoted(&message.text), quoted(&marker),
                        );
                        if request(endpoint, &token, "/api/message", Some(&body)).is_none() && !was_unreachable {
                            logging::event(Level::Warn, format_args!("Matterbridge send failed."));
                            was_unreachable = true;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })?;
        Ok(Some(Self { outgoing, incoming }))
    }
}

fn request(endpoint: SocketAddr, token: &str, path: &str, body: Option<&str>) -> Option<String> {
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let socket = TcpStream::connect_timeout(&endpoint, CONNECT_TIMEOUT).ok()?;
    let mut stream = BufWriter::new(TimedSocket::new(socket, deadline));
    let method = if body.is_some() { "POST" } else { "GET" };
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {endpoint}\r\nConnection: close\r\n"
    )
    .ok()?;
    if !token.is_empty() {
        write!(stream, "Authorization: Bearer {token}\r\n").ok()?;
    }
    if let Some(body) = body {
        write!(
            stream,
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .ok()?;
    } else {
        stream.write_all(b"\r\n").ok()?;
    }
    let stream = stream.into_inner().ok()?;
    let response = read_response(&mut BufReader::new(stream), false, MAX_RESPONSE, &[]).ok()?;
    (200..300).contains(&response.status).then_some(())?;
    String::from_utf8(response.body).ok()
}

fn quoted(value: &str) -> String {
    let mut result = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            c if c < ' ' => result.push_str(&format!("\\u{:04x}", c as u32)),
            c => result.push(c),
        }
    }
    result.push('"');
    result
}

// Decode the API's JSON array while skipping fields that have no chat equivalent.
struct Json<'a>(&'a str);

impl Json<'_> {
    fn take(&mut self, c: char) -> bool {
        self.0 = self.0.trim_start_matches([' ', '\r', '\n', '\t']);
        if let Some(rest) = self.0.strip_prefix(c) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn hex(&mut self) -> Option<u32> {
        let hex = self.0.get(..4)?;
        self.0 = &self.0[4..];
        u32::from_str_radix(hex, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        if !self.take('"') {
            return None;
        }
        let mut result = String::new();
        loop {
            let c = self.0.chars().next()?;
            self.0 = &self.0[c.len_utf8()..];
            match c {
                '"' => return Some(result),
                '\\' => {
                    let escape = *self.0.as_bytes().first()?;
                    if !escape.is_ascii() {
                        return None;
                    }
                    self.0 = &self.0[1..];
                    result.push(match escape {
                        b'"' | b'\\' | b'/' => escape as char,
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'b' => '\x08',
                        b'f' => '\x0c',
                        b'u' => {
                            let mut code = self.hex()?;
                            if (0xd800..=0xdbff).contains(&code) {
                                self.0 = self.0.strip_prefix("\\u")?;
                                let low = self.hex()?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return None;
                                }
                                code = 0x10000 + ((code - 0xd800) << 10) + low - 0xdc00;
                            }
                            char::from_u32(code)?
                        }
                        _ => return None,
                    });
                }
                c if c < ' ' => return None,
                c => result.push(c),
            }
        }
    }

    fn sequence(
        &mut self,
        close: char,
        mut item: impl FnMut(&mut Self) -> Option<()>,
    ) -> Option<()> {
        if self.take(close) {
            return Some(());
        }
        loop {
            item(self)?;
            if self.take(close) {
                return Some(());
            }
            if !self.take(',') {
                return None;
            }
        }
    }

    fn skip(&mut self, depth: u8) -> Option<()> {
        if depth == 0 {
            return None;
        }
        if self.take('{') {
            self.sequence('}', |json| {
                json.string()?;
                json.take(':').then_some(())?;
                json.skip(depth - 1)
            })
        } else if self.take('[') {
            self.sequence(']', |json| json.skip(depth - 1))
        } else if self.0.starts_with('"') {
            self.string().map(drop)
        } else {
            let end = self
                .0
                .find([',', '}', ']', ' ', '\r', '\n', '\t'])
                .unwrap_or(self.0.len());
            let value = &self.0[..end];
            self.0 = &self.0[end..];
            (matches!(value, "null" | "true" | "false") || value.parse::<f64>().is_ok())
                .then_some(())
        }
    }
}

fn parse_messages(body: &str) -> Option<Vec<Message>> {
    let mut json = Json(body);
    let mut messages = Vec::new();
    json.take('[').then_some(())?;
    json.sequence(']', |json| {
        let mut message = Message::default();
        json.take('{').then_some(())?;
        json.sequence('}', |json| {
            let key = json.string()?;
            json.take(':').then_some(())?;
            let field = match key.as_str() {
                "gateway" => &mut message.gateway,
                "username" => &mut message.username,
                "text" => &mut message.text,
                "event" => &mut message.event,
                "userid" => &mut message.userid,
                _ => return json.skip(16),
            };
            *field = json.string()?;
            Some(())
        })?;
        messages.push(message);
        Some(())
    })?;
    json.0.trim().is_empty().then_some(messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    #[test]
    fn exchanges_chat_with_the_http_api() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = listener.local_addr().unwrap();
        let body = r#"{"text":"café"}"#;
        let fake_api = std::thread::spawn(move || {
            let exchanges = [
                (
                    format!("GET /api/messages HTTP/1.1\r\nHost: {endpoint}\r\nConnection: close\r\nAuthorization: Bearer test-token\r\n\r\n"),
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n[\r\n1\r\n]\r\n0\r\n\r\n".as_slice(),
                ),
                (
                    format!("POST /api/message HTTP/1.1\r\nHost: {endpoint}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()),
                    b"HTTP/1.1 204 No Content\r\n\r\n".as_slice(),
                ),
                (
                    format!("GET /api/messages HTTP/1.1\r\nHost: {endpoint}\r\nConnection: close\r\nAuthorization: Bearer bad-token\r\n\r\n"),
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\n\r\n[]".as_slice(),
                ),
            ];
            for (expected, response) in exchanges {
                let (mut peer, _) = listener.accept().unwrap();
                peer.set_read_timeout(Some(REQUEST_TIMEOUT)).unwrap();
                let mut received = vec![0; expected.len()];
                peer.read_exact(&mut received).unwrap();
                assert_eq!(received, expected.as_bytes());
                peer.write_all(response).unwrap();
            }
        });

        assert_eq!(
            request(endpoint, "test-token", "/api/messages", None).as_deref(),
            Some("[]")
        );
        assert_eq!(
            request(endpoint, "", "/api/message", Some(body)).as_deref(),
            Some("")
        );
        assert!(request(endpoint, "bad-token", "/api/messages", None).is_none());
        fake_api.join().unwrap();
    }

    #[test]
    fn decodes_chat_json_with_nested_metadata_and_escaped_unicode() {
        let body = r#"[{"Extra":{"text":["unrelated",{"gateway":"wrong"}]},"gateway":"room","username":"Player","text":"say \"hi\" \uD83D\uDE00\n"}]"#;
        let messages = parse_messages(body).unwrap();
        assert_eq!(messages[0].gateway, "room");
        assert_eq!(messages[0].text, "say \"hi\" 😀\n");
        assert!(parse_messages(r#"[{"text":"\uD800"}]"#).is_none());
        assert!(parse_messages("[] trailing").is_none());
    }

    #[test]
    fn encodes_outgoing_chat_without_injecting_fields() {
        assert_eq!(quoted("a\"\\\n\0"), r#""a\"\\\n\u0000""#);
    }
}
