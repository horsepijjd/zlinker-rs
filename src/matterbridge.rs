use crate::logging::{self, Level};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::process::{Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(750);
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
                            logging::event(Level::Warn, format_args!("Matterbridge receive failed. Check the endpoint, token and curl."));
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
    // Pass the token and chat text over stdin so they stay out of the process arguments.
    let mut config = String::new();
    if !token.is_empty() {
        config.push_str(&format!(
            "header = {}\n",
            quoted(&format!("Authorization: Bearer {token}"))
        ));
    }
    if let Some(body) = body {
        config.push_str("header = \"Content-Type: application/json\"\n");
        config.push_str(&format!("data-raw = {}\n", quoted(body)));
    }
    let mut child = Command::new("curl")
        .args([
            "--disable",
            "--silent",
            "--fail",
            "--noproxy",
            "*",
            "--globoff",
            "--connect-timeout",
            "2",
            "--max-time",
            "3",
            "--max-filesize",
            "524288",
            "--url",
            &format!("http://{endpoint}{path}"),
            "--config",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let written = child.stdin.take().unwrap().write_all(config.as_bytes());
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take((MAX_RESPONSE + 1) as u64)
        .read_to_end(&mut bytes);
    if written.is_ok()
        && read.is_ok()
        && child.wait().ok()?.success()
        && bytes.len() <= MAX_RESPONSE
    {
        String::from_utf8(bytes).ok()
    } else {
        let _ = child.wait();
        None
    }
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
