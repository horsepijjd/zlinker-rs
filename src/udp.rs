// The legacy transport has independent sequence spaces for reliable lobby/save
// bytes (8 bits) and gameplay frames (16 bits, with history and gap repair).
use crate::room::{public::Server as Room, Id};
use crate::logging;
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const RETRY: Duration = Duration::from_millis(150);
const WINDOW: u8 = 15;

pub fn is_gameplay_datagram(packet: &[u8]) -> bool {
    matches!(packet, [4 | 5 | 12 | 13 | 17, _, _, ..] | [16, _])
}

struct Pending {
    seq: u8,
    packet: Vec<u8>,
    sent: Option<Instant>,
    ack: bool,
}

pub struct Peer {
    pub id: Id,
    pub monitor: bool,
    extended_transport: bool,
    dest: SocketAddr,
    recv: u8,
    reordered: BTreeMap<u8, Vec<u8>>,
    input: Vec<u8>,
    send: u8,
    pending: VecDeque<Pending>,
    last_packet: Vec<u8>,
    last_probe: Instant,
    connected: Instant,
    last_seen: Instant,
    active: bool,
    frame_in: u16,
    frame_out: u16,
    frames: BTreeMap<u16, Vec<u8>>,
    history: VecDeque<(u16, Vec<u8>)>,
    repair: Instant,
}

pub trait Datagram {
    fn send_to(&self, msg: &[u8], address: SocketAddr) -> io::Result<usize>;
}

impl Datagram for UdpSocket {
    fn send_to(&self, msg: &[u8], address: SocketAddr) -> io::Result<usize> {
        UdpSocket::send_to(self, msg, address)
    }
}

impl Datagram for std::cell::RefCell<crate::crypto::dtls::Session> {
    fn send_to(&self, msg: &[u8], _: SocketAddr) -> io::Result<usize> {
        self.borrow_mut().write(msg)
    }
}

fn transmit(socket: &dyn Datagram, dest: SocketAddr, monitor: bool, msg: &[u8]) -> io::Result<()> {
    match socket.send_to(msg, dest) {
        Ok(n) => {
            if monitor {
                logging::traffic(format_args!("traffic UDP sent {n} bytes to {dest}"));
            }
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(()),
        Err(e) => Err(e),
    }
}

impl Peer {
    pub fn connect(id: Id, source: SocketAddr, port: u16, hello: &[u8]) -> Option<Self> {
        let mut dest = source;
        if hello == [1, 0, 1] {
            dest.set_port(port);
        } else if hello != [1, 0, 1, b'N'] {
            return None;
        }
        let now = Instant::now();
        let mut peer = Self {
            id,
            monitor: false,
            extended_transport: hello.len() == 4,
            dest,
            recv: 1,
            reordered: BTreeMap::new(),
            input: Vec::new(),
            send: 0,
            pending: VecDeque::new(),
            last_packet: Vec::new(),
            last_probe: now,
            connected: now,
            last_seen: now,
            active: false,
            frame_in: 0,
            frame_out: 0,
            frames: BTreeMap::new(),
            history: VecDeque::new(),
            repair: now,
        };
        peer.queue(vec![1]);
        Some(peer)
    }

    fn queue(&mut self, data: Vec<u8>) {
        let mut packet = vec![1, self.send];
        packet.extend(data);
        self.pending.push_back(Pending {
            seq: self.send,
            packet,
            sent: None,
            ack: false,
        });
        self.send = self.send.wrapping_add(1);
    }

    fn phase(&mut self, room: &Room) {
        let playing = room.playing(self.id);
        if !playing && self.active {
            self.frames.clear();
        }
        if playing && !self.active {
            // UDPClearVars resets the low counters, retaining their generations.
            self.frame_in &= 0xff00;
            self.frame_out &= 0xff00;
            self.frames.clear();
            self.history.clear();
            self.repair = Instant::now();
        }
        self.active = playing;
    }

    fn reliable(&mut self, seq: u8, data: &[u8], room: &mut Room) -> io::Result<()> {
        if seq.wrapping_sub(self.recv) < WINDOW {
            self.reordered.entry(seq).or_insert_with(|| data.to_vec());
        }
        while let Some(bytes) = self.reordered.remove(&self.recv) {
            self.recv = self.recv.wrapping_add(1);
            self.input.extend(bytes);
            let joined = room.contains(self.id);
            super::consume(room, self.id, &mut self.input)?;
            if !joined && room.contains(self.id) {
                room.enable_udp(self.id);
            }
        }
        Ok(())
    }

    fn remember(&mut self, seq: u16, frame: &[u8]) {
        if seq.wrapping_sub(self.frame_in) < 128 && (2..=17).contains(&frame.len()) {
            self.frames.entry(seq).or_insert_with(|| frame.to_vec());
        }
    }

    fn repeated(&mut self, seq: u16, count: u8, latency: u8) {
        for back in 0..count.min(32) {
            self.remember(seq.wrapping_sub(u16::from(back)), &[0, latency]);
        }
    }

    fn gameplay(&mut self, packet: &[u8]) {
        if packet.len() < 5 {
            return;
        }
        let seq = u16::from_le_bytes([packet[2], packet[3]]);
        if seq.wrapping_sub(self.frame_in) >= 128 {
            return;
        }
        let mut tail = &packet[5..];
        if packet[0] & 7 == 4 {
            self.repeated(seq, packet[4], packet[1]);
        } else {
            let len = usize::from(packet[4]);
            let Some(frame) = tail.get(..len) else {
                return;
            };
            self.remember(seq, frame);
            tail = &tail[len..];
        }
        if packet[0] & 8 == 0 || tail.is_empty() {
            return;
        }
        let count = tail[0];
        tail = &tail[1..];
        for _ in 0..count {
            if tail.len() < 2 {
                return;
            }
            let prev = seq.wrapping_sub(u16::from((seq as u8).wrapping_sub(tail[0])));
            let len = usize::from(tail[1]);
            let Some(frame) = tail.get(2..2 + len) else {
                return;
            };
            if let [0, l, n] = frame {
                self.repeated(prev, *n, *l);
            } else {
                self.remember(prev, frame);
            }
            tail = &tail[2 + len..];
        }
    }

    pub fn packet(&mut self, socket: &dyn Datagram, data: &[u8], room: &mut Room) -> io::Result<()> {
        self.phase(room);
        match data {
            [24, b'N'] if self.extended_transport => {
                return Err(ErrorKind::ConnectionAborted.into())
            }
            [1, seq, rest @ ..] if !rest.is_empty() && rest.len() <= 2048 => {
                let ahead = seq.wrapping_sub(self.recv);
                if (WINDOW..128).contains(&ahead) {
                    return Ok(());
                }
                transmit(socket, self.dest, self.monitor, &[2, *seq])?;
                self.reliable(*seq, rest, room)?;
            }
            [2, seq] => {
                if let Some(p) = self.pending.iter_mut().find(|p| p.seq == *seq) {
                    p.ack = true;
                }
                while self.pending.front().map(|p| p.ack) == Some(true) {
                    self.pending.pop_front();
                }
            }
            [4 | 5 | 12 | 13, ..] if self.active => self.gameplay(data),
            [17, start, end, tail @ ..] if self.active => {
                let mut tail = tail;
                let distance = start.wrapping_sub(self.frame_in as u8) as i8;
                let mut seq = self.frame_in.wrapping_add(i16::from(distance) as u16);
                for _ in 0..end.wrapping_sub(*start) {
                    let Some((&len, rest)) = tail.split_first() else {
                        break;
                    };
                    let Some(frame) = rest.get(..usize::from(len)) else {
                        break;
                    };
                    self.remember(seq, frame);
                    seq = seq.wrapping_add(1);
                    tail = &rest[usize::from(len)..];
                }
            }
            [16, start] => {
                if let Some(pos) = self.history.iter().position(|(s, _)| *s as u8 == *start) {
                    let mut reply = vec![17, *start, *start];
                    for (seq, frame) in self.history.iter().skip(pos) {
                        if reply.len() + 1 + frame.len() > 1400 {
                            break;
                        }
                        reply.push(frame.len() as u8);
                        reply.extend(frame);
                        reply[2] = (*seq as u8).wrapping_add(1);
                    }
                    transmit(socket, self.dest, self.monitor, &reply)?;
                }
            }
            _ => return Ok(()),
        }
        self.last_seen = Instant::now();
        while let Some(frame) = self.frames.remove(&self.frame_in) {
            let n = room
                .receive(self.id, &frame)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
            if n != frame.len() {
                return Err(ErrorKind::InvalidData.into());
            }
            self.frame_in = self.frame_in.wrapping_add(1);
            self.repair = Instant::now();
        }
        Ok(())
    }

    pub fn close_reason(&self, socket: &dyn Datagram, reason: &str) {
        if self.extended_transport {
            let mut msg = vec![24, b'N'];
            msg.extend(reason.bytes().take(46));
            msg.push(0);
            let _ = transmit(socket, self.dest, self.monitor, &msg);
        }
    }
    pub fn close(&self, socket: &dyn Datagram) {
        if self.extended_transport {
            let _ = transmit(socket, self.dest, self.monitor, &[24, b'N']);
        }
    }

    pub fn poll(&mut self, socket: &dyn Datagram, room: &mut Room) -> io::Result<()> {
        self.phase(room);
        let now = Instant::now();
        if now - self.last_seen > Duration::from_secs(60)
            || (!room.contains(self.id) && now - self.connected > Duration::from_secs(10))
        {
            return Err(ErrorKind::TimedOut.into());
        }
        if let Some(out) = room.output(self.id) {
            while !out.is_empty() && self.pending.len() < usize::from(WINDOW) {
                self.queue(out.drain(..1024.min(out.len())).collect());
            }
        }
        for p in &mut self.pending {
            if !p.ack && p.sent.map(|t| now - t >= RETRY).unwrap_or(true) {
                transmit(socket, self.dest, self.monitor, &p.packet)?;
                if p.sent.is_none() {
                    self.last_packet.clone_from(&p.packet);
                }
                p.sent = Some(now);
            }
        }
        // Re-ACK of the most recent reliable packet keeps an idle lobby alive.
        if self.pending.is_empty()
            && !self.last_packet.is_empty()
            && now - self.last_probe > Duration::from_secs(10)
        {
            transmit(socket, self.dest, self.monitor, &self.last_packet)?;
            self.last_probe = now;
        }
        if let Some(frames) = room.udp_frames(self.id) {
            while let Some(frame) = frames.pop_front() {
                let [lo, hi] = self.frame_out.to_le_bytes();
                let mut packet = vec![5, frame[1], lo, hi, frame.len() as u8];
                packet.extend(&frame);
                if !self.history.is_empty() {
                    packet[0] |= 8;
                    packet.push(self.history.len().min(2) as u8);
                    for (seq, previous) in self.history.iter().rev().take(2) {
                        packet.extend([*seq as u8, previous.len() as u8]);
                        packet.extend(previous);
                    }
                }
                transmit(socket, self.dest, self.monitor, &packet)?;
                self.history.push_back((self.frame_out, frame));
                if self.history.len() > 128 {
                    self.history.pop_front();
                }
                self.frame_out = self.frame_out.wrapping_add(1);
            }
        }
        if self.active && now - self.repair >= RETRY {
            transmit(socket, self.dest, self.monitor, &[16, self.frame_in as u8])?;
            self.repair = now;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn datagram(socket: &UdpSocket) -> Vec<u8> {
        let mut buf = [0; 2048];
        let (n, _) = socket.recv_from(&mut buf).unwrap();
        buf[..n].to_vec()
    }

    fn link() -> (Peer, UdpSocket, UdpSocket) {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let peer = Peer::connect(0, client.local_addr().unwrap(), 7845, &[1, 0, 1, b'N']).unwrap();
        (peer, server, client)
    }

    #[test]
    fn uses_the_negotiated_reply_port_and_retries_until_acknowledged() {
        let (mut p, server, client) = link();
        let stock = Peer::connect(1, client.local_addr().unwrap(), 7845, &[1, 0, 1]).unwrap();
        assert_eq!(stock.dest.port(), 7845);
        let mut room = Room::default();
        p.poll(&server, &mut room).unwrap();
        assert_eq!(datagram(&client), [1, 0, 1]);
        p.pending.front_mut().unwrap().sent = Some(Instant::now() - RETRY);
        p.poll(&server, &mut room).unwrap();
        assert_eq!(datagram(&client), [1, 0, 1]);
        p.packet(&server, &[2, 0], &mut room).unwrap();
        assert!(p.pending.is_empty());
    }

    #[test]
    fn reliable_data_reorders_and_deduplicates_across_sequence_wrap() {
        let (mut p, _, _) = link();
        let mut room = Room::default();
        p.recv = 255;
        p.reliable(0, b"6 \x01N", &mut room).unwrap();
        assert!(!room.contains(0));
        p.reliable(255, b"ID\xde13", &mut room).unwrap();
        assert!(room.contains(0));
        p.reliable(0, b"6 \x01N", &mut room).unwrap();
        assert_eq!(p.recv, 1);
        assert!(p.input.is_empty() && p.reordered.is_empty());
    }

    #[test]
    fn replays_missing_input_once_and_repairs_outgoing_history_across_wrap() {
        let (mut p, server, client) = link();
        let mut room = Room::default();
        for id in 0..2 {
            room.receive(id, b"ID\xde136 \x01N").unwrap();
        }
        room.enable_udp(0);
        for id in 0..2 {
            room.receive(id, &[30, 230, 1, 2]).unwrap();
        }
        for id in 0..2 {
            room.receive(id, &[229]).unwrap();
        }
        for id in 0..2 {
            room.output(id).unwrap().clear();
        }
        p.pending.clear();
        p.phase(&room);
        p.frame_in = 254;
        p.frame_out = 254;
        // Lose 254. A later full packet carries 255 (a held button) as history.
        let latest = [13, 9, 0, 1, 2, 0, 9, 1, 255, 5, 2, 9, 4, 5, 6];
        p.packet(&server, &latest, &mut room).unwrap();
        p.packet(&server, &latest, &mut room).unwrap();
        assert_eq!(p.frame_in, 254);
        p.repair = Instant::now() - RETRY;
        p.poll(&server, &mut room).unwrap();
        assert_eq!(datagram(&client), [16, 254]);
        p.packet(&server, &[17, 254, 255, 2, 0, 9], &mut room)
            .unwrap();
        assert_eq!(p.frame_in, 257);
        for _ in 0..3 {
            room.receive(1, &[0, 7]).unwrap();
        }
        assert_eq!(
            room.output(1).unwrap().drain(..).collect::<Vec<_>>(),
            [0, 9, 2, 9, 4, 5, 6, 0, 9]
        );
        p.poll(&server, &mut room).unwrap();
        assert_eq!(datagram(&client), [5, 7, 254, 0, 2, 0, 7]);
        assert_eq!(datagram(&client)[0], 13);
        assert_eq!(datagram(&client)[..5], [13, 7, 0, 1, 2]);
        p.packet(&server, &[16, 255], &mut room).unwrap();
        assert_eq!(datagram(&client), [17, 255, 1, 2, 0, 7, 2, 0, 7]);
        p.packet(&server, &[4, 8, 2, 1, 2], &mut room).unwrap();
        assert_eq!(p.frame_in, 259);
    }
}
