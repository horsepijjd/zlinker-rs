use super::Stream;
use crate::room::{public::Server, Id};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, TcpStream};
use std::time::{Duration, Instant};

pub const REQUEST: &[u8; 8] = b"\x7eZNDATA1";
pub const MARKER: &[u8; 8] = b"\x7fZNGAME1";
pub const TOKEN_LEN: usize = 32;
pub const BINDING_LEN: usize = MARKER.len() + TOKEN_LEN;
const OFFER_LEN: usize = REQUEST.len() + TOKEN_LEN;
pub const READY: u8 = 1;
pub const CONTROL_LIMIT: usize = 8192;
const FRAME_LIMIT: usize = 17;

pub struct Split {
    started: Instant,
    offer: [u8; OFFER_LEN],
    pub gameplay: Option<TcpStream>,
    sent: usize,
    acknowledged: bool,
    protected: Vec<u8>,
    frame: [u8; FRAME_LIMIT],
    frame_used: usize,
    outbound: Option<Outbound>,
}

struct Outbound {
    protected: Vec<u8>,
    plaintext: Vec<u8>,
    protected_sent: usize,
    plaintext_sent: usize,
}

impl Split {
    pub fn new() -> io::Result<Self> {
        let mut offer = [0; OFFER_LEN];
        offer[..REQUEST.len()].copy_from_slice(REQUEST);
        offer[REQUEST.len()..].copy_from_slice(&crate::master::random_bytes()?);
        Ok(Self {
            started: Instant::now(),
            offer,
            gameplay: None,
            sent: 0,
            acknowledged: false,
            protected: Vec::new(),
            frame: [0; FRAME_LIMIT],
            frame_used: 0,
            outbound: None,
        })
    }

    pub fn matches(&self, peer: IpAddr, incoming: IpAddr, binding: &[u8]) -> bool {
        self.gameplay.is_none()
            && self.sent == OFFER_LEN
            && self.started.elapsed() < Duration::from_secs(5)
            && peer == incoming
            && binding == &self.offer[REQUEST.len()..]
    }

    pub fn ready(&mut self, control: &mut Stream) -> io::Result<bool> {
        if self.acknowledged {
            return Ok(true);
        }
        if self.started.elapsed() >= Duration::from_secs(5) {
            return Err(ErrorKind::TimedOut.into());
        }
        if self.sent < OFFER_LEN {
            self.sent += write(control, &self.offer[self.sent..])?;
        }
        if self.gameplay.is_some() && write(control, &[READY])? == 1 {
            self.acknowledged = true;
        }
        Ok(self.acknowledged)
    }

    pub fn read(
        &mut self,
        control: &mut Stream,
        server: &mut Server,
        id: Id,
        input: &mut Vec<u8>,
    ) -> io::Result<bool> {
        let gameplay = self.gameplay.as_mut().unwrap();
        let mut first = [0];
        match gameplay.peek(&mut first) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(_) => (),
            Err(error) if error.kind() == ErrorKind::WouldBlock => (),
            Err(error) => return Err(error),
        }
        let mut buf = [0; CONTROL_LIMIT + 3];
        let mut received = false;
        if self.protected.len() < buf.len() {
            let max = buf.len() - self.protected.len();
            match control.read(&mut buf[..max]) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    self.protected.extend_from_slice(&buf[..n]);
                    received = true;
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => (),
                Err(error) => return Err(error),
            }
        }
        let mut consumed = 0;
        while let [kind, lo, hi, data @ ..] = &self.protected[consumed..] {
            let len = usize::from(u16::from_le_bytes([*lo, *hi]));
            match *kind {
                0 if (1..=CONTROL_LIMIT).contains(&len) => {
                    if data.len() < len {
                        break;
                    }
                    input.extend_from_slice(&data[..len]);
                    crate::consume_with(server, id, input, Server::receive_tcp_data_control)?;
                    consumed += 3 + len;
                }
                1 if (2..=FRAME_LIMIT).contains(&len) && input.is_empty() => {
                    let Some(&flags) = data.first() else { break };
                    self.frame[0] = flags;
                    match gameplay.read(&mut self.frame[1 + self.frame_used..len]) {
                        Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                        Ok(n) => self.frame_used += n,
                        Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                        Err(error) => return Err(error),
                    }
                    if self.frame_used + 1 < len {
                        break;
                    }
                    server
                        .receive_tcp_data_frame(id, &self.frame[..len])
                        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
                    self.frame_used = 0;
                    consumed += 4;
                }
                _ => {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "invalid TCP Data record",
                    ))
                }
            }
        }
        self.protected.drain(..consumed);
        Ok(received || consumed != 0)
    }

    pub fn write(&mut self, control: &mut Stream, server: &mut Server, id: Id) -> io::Result<()> {
        if self.outbound.is_none() {
            self.outbound = server
                .take_tcp_data(id)
                .map(|(frame, bytes)| Outbound::new(frame, bytes));
        }
        if let Some(packet) = &mut self.outbound {
            let gameplay = self.gameplay.as_mut().unwrap();
            if packet.write(control, gameplay)? {
                self.outbound = None;
            }
        }
        Ok(())
    }
}

impl Outbound {
    fn new(frame: bool, bytes: Vec<u8>) -> Self {
        let len = (bytes.len() as u16).to_le_bytes();
        let mut protected = vec![u8::from(frame), len[0], len[1]];
        let plaintext = if frame {
            // Flags have protocol meaning even though the controller values
            // are plaintext. Authenticate the flags with the frame length.
            protected.push(bytes[0]);
            bytes[1..].to_vec()
        } else {
            protected.extend(bytes);
            Vec::new()
        };
        Self {
            protected,
            plaintext,
            protected_sent: 0,
            plaintext_sent: 0,
        }
    }

    fn write(&mut self, control: &mut Stream, gameplay: &mut TcpStream) -> io::Result<bool> {
        self.plaintext_sent += write(gameplay, &self.plaintext[self.plaintext_sent..])?;
        if self.plaintext_sent == self.plaintext.len() {
            self.protected_sent += write(control, &self.protected[self.protected_sent..])?;
        }
        Ok(self.protected_sent == self.protected.len())
    }
}

fn write(stream: &mut impl Write, bytes: &[u8]) -> io::Result<usize> {
    if bytes.is_empty() {
        return Ok(0);
    }
    match stream.write(bytes) {
        Ok(0) => Err(ErrorKind::WriteZero.into()),
        Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(0),
        result => result,
    }
}
