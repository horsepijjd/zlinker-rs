use super::*;
use std::io::{Read, Write};
use std::net::{TcpStream, UdpSocket};
use std::sync::mpsc::{channel, Receiver, Sender};
pub(super) struct Creation {
    name: String,
    rom: Option<Vec<u8>>,
    nonce: String,
    proof: String,
    at: Instant,
    checking: bool,
}
pub(super) struct Pair {
    pub guest: Id,
    nonce: String,
    host_ok: bool,
    guest_ok: bool,
    at: Instant,
}
pub(super) struct Broker {
    pub(super) creating: BTreeMap<Id, Creation>,
    pub(super) pairs: BTreeMap<u32, Pair>,
    tx: Sender<(Id, String, bool)>,
    rx: Receiver<(Id, String, bool)>,
}
impl Default for Broker {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            creating: BTreeMap::new(),
            pairs: BTreeMap::new(),
            tx,
            rx,
        }
    }
}
fn keys() -> Option<(String, String)> {
    let b = crate::master::random_bytes().ok()?;
    let hex = |s: &[u8]| s.iter().map(|b| format!("{b:02x}")).collect();
    Some((hex(&b[..16]), hex(&b[16..])))
}
fn probe(addr: SocketAddr, udp: bool, nonce: &str, proof: &str) -> std::io::Result<bool> {
    let req = format!("P{nonce}");
    let mut answer = [0; 33];
    let t = Some(Duration::from_secs(2));
    if udp {
        let sock = UdpSocket::bind(if addr.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        })?;
        sock.connect(addr)?;
        sock.set_read_timeout(t)?;
        let mut received = false;
        for _ in 0..2 {
            sock.send(req.as_bytes())?;
            if sock.recv(&mut answer).ok() == Some(33) {
                received = true;
                break;
            }
        }
        if !received {
            return Ok(false);
        }
    } else {
        let mut sock = TcpStream::connect_timeout(&addr, t.unwrap())?;
        sock.set_read_timeout(t)?;
        sock.set_write_timeout(t)?;
        sock.write_all(req.as_bytes())?;
        sock.read_exact(&mut answer)?;
    }
    Ok(answer == format!("V{proof}").as_bytes())
}
impl Server {
    pub(super) fn probe_game(&mut self, id: Id, name: &str, rom: Option<Vec<u8>>) {
        if self.broker.creating.len() >= 32 || self.broker.creating.contains_key(&id) {
            self.say(id, "notice.connection_check_busy");
            return;
        }
        let Some((nonce, proof)) = keys() else {
            self.say(id, "notice.cannot_create_connection_ticket");
            return;
        };
        let (udp, port) = self.users[&id].game_mode.direct().unwrap();
        let family = if self.users[&id].ip.is_ipv6() { 6 } else { 4 };
        self.view(
            id,
            &format!(
                "PH {} {port} {family} {nonce} {proof}",
                if udp { "UDP" } else { "TCP" }
            ),
        );
        self.broker.creating.insert(
            id,
            Creation {
                name: name.into(),
                rom,
                nonce,
                proof,
                at: Instant::now(),
                checking: false,
            },
        );
    }
    pub(super) fn join_direct(&mut self, id: Id, n: u32) {
        if self.broker.pairs.values().any(|p| p.guest == id)
            || self.broker.creating.contains_key(&id)
        {
            self.say(id, "notice.connection_check_in_progress");
            return;
        }
        let g = &self.games[&n];
        let host = g.creator;
        let (udp, port) = g.direct.unwrap();
        let ip = self.users[&host].ip;
        let host_policy = g.direct_encryption;
        let guest_policy = self.users[&id].direct_encryption;
        let (host_mode, host_forced) = host_policy.unwrap_or_default();
        let (guest_mode, guest_forced) = guest_policy.unwrap_or_default();
        let encrypted = if guest_forced {
            guest_mode
        } else if guest_policy.is_none() && !host_forced {
            0
        } else {
            host_mode
        };
        if (host_forced && host_mode != encrypted)
            || (encrypted != 0 && (host_policy.is_none() || guest_policy.is_none()))
        {
            self.tell(id, "DIRECT GAME ENCRYPTION REQUIREMENTS DO NOT MATCH");
            return;
        }
        let mode = encrypted;
        let Some((nonce, _)) = keys() else { return };
        if host_policy.is_some() {
            self.view(host, &format!("PA {nonce} {mode}"));
        } else {
            self.view(host, &format!("PA {nonce}"));
        }
        let transport = if udp { "UDP" } else { "TCP" };
        let mode = if guest_policy.is_some() { format!(" {mode}") } else { String::new() };
        self.view(
            id,
            &format!("PK {transport} {ip} {port} {nonce}{mode}"),
        );
        self.broker.pairs.insert(
            n,
            Pair {
                guest: id,
                nonce,
                guest_ok: false,
                host_ok: false,
                at: Instant::now(),
            },
        );
    }
    pub(super) fn cancel_pair(&mut self, n: u32) {
        if let Some(p) = self.broker.pairs.remove(&n) {
            if self.users.contains_key(&p.guest) {
                self.view(p.guest, "PX");
                self.say(p.guest, "notice.direct_connection_cancelled");
            }
            if let Some(g) = self.games.get(&n) {
                self.view(g.creator, "PC");
            }
        }
    }
    pub(super) fn direct_packet(&mut self, id: Id, data: &[u8]) {
        if data.len() != 33 {
            return;
        }
        let Ok(tag) = std::str::from_utf8(&data[1..]) else {
            return;
        };
        if let Some(c) = self.broker.creating.get_mut(&id) {
            if c.nonce != tag {
                return;
            }
            if data[0] == b'X' {
                self.broker.creating.remove(&id);
                self.view(id, "PX");
                self.say(id, "notice.cannot_open_direct_port");
            } else if data[0] == b'B' && !c.checking {
                c.checking = true;
                let (udp, port) = self.users[&id].game_mode.direct().unwrap();
                let addr = SocketAddr::new(self.users[&id].ip, port);
                let (tx, nonce, proof) = (self.broker.tx.clone(), c.nonce.clone(), c.proof.clone());
                std::thread::spawn(move || {
                    let ok = probe(addr, udp, &nonce, &proof).unwrap_or(false);
                    let _ = tx.send((id, nonce, ok));
                });
            }
            return;
        }
        let Some((&n, p)) = self.broker.pairs.iter_mut().find(|(_, p)| p.nonce == tag) else {
            return;
        };
        let host = self.games[&n].creator;
        if id != host && id != p.guest {
            return;
        }
        if data[0] == b'X' {
            self.cancel_pair(n);
            return;
        }
        if id == host && data[0] == b'H' {
            p.host_ok = true
        }
        if id == p.guest && data[0] == b'G' {
            p.guest_ok = true
        }
        if p.host_ok && p.guest_ok {
            let guest = p.guest;
            self.broker.pairs.remove(&n);
            let game = self.games.get_mut(&n).unwrap();
            game.direct_handoff = true;
            // Released direct clients identify the host-only policy by the ME wire token.
            let start_mode = game.settings.start_mode;
            let wire_mode = if start_mode == StartMode::Host {
                "ME"
            } else {
                start_mode.name()
            };
            let policy = format!("PS {wire_mode}");
            logging::event(Level::Info, format_args!("direct room #{n} handed off to peers {host} and {guest}"));
            for peer in [guest, host] {
                self.view(peer, &policy);
                self.view(peer, "PT");
            }
        }
    }
    pub(super) fn tick_direct(&mut self, now: Instant) {
        while let Ok((id, tag, ok)) = self.broker.rx.try_recv() {
            if self
                .broker
                .creating
                .get(&id)
                .is_some_and(|c| c.nonce == tag)
            {
                let c = self.broker.creating.remove(&id).unwrap();
                if ok && !self.users[&id].has_played && self.game(id).is_none() && !self.room(id).unwrap().locked {
                    self.finish_game(id, &c.name, c.rom);
                } else {
                    self.view(id, "PX");
                    self.say(id, "notice.direct_port_unreachable");
                }
            }
        }
        for id in self
            .broker
            .creating
            .iter()
            .filter(|(_, c)| now.saturating_duration_since(c.at) > Duration::from_secs(12))
            .map(|(&id, _)| id)
            .collect::<Vec<_>>()
        {
            self.broker.creating.remove(&id);
            self.view(id, "PX");
            self.say(id, "notice.direct_port_check_timed_out");
        }
        for n in self
            .broker
            .pairs
            .iter()
            .filter(|(_, p)| {
                !self.users.contains_key(&p.guest)
                    || now.saturating_duration_since(p.at) > Duration::from_secs(15)
            })
            .map(|(&n, _)| n)
            .collect::<Vec<_>>()
        {
            self.cancel_pair(n)
        }
    }
}
