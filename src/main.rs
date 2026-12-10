mod acme;
mod crypto;
mod http;
mod json;
mod logging;
mod master;
mod matterbridge;
mod messages;
mod room;
mod udp;

use room::public::{
    config::{Acl, Config},
    Server,
};
use room::Id;
use crypto::{tcp_data, Mode};
use logging::Level;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::env;
use std::io::{self, BufRead, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Client {
    socket: crypto::Stream,
    address: SocketAddr,
    input: Vec<u8>,
    protocol_known: bool,
    split: Option<tcp_data::Split>,
    connected: Instant,
    last_read: Instant,
}

impl Client {
    fn poll(
        &mut self,
        room: &mut Server,
        id: Id,
        monitor: bool,
        directory: Option<&master::Publisher>,
        tls: Option<&Arc<rustls::ServerConfig>>,
        settings: &crypto::Settings,
    ) -> io::Result<()> {
        if let Err(error) = self.socket.negotiate(tls, settings.allow_plain(), directory.is_some()) {
            if error.kind() == ErrorKind::WouldBlock && self.connected.elapsed() < Duration::from_secs(10) {
                return Ok(());
            }
            return Err(error);
        }
        match self.socket.flush() {
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
            result => result?,
        }
        if let Some(split) = &mut self.split {
            if !split.ready(&mut self.socket)? {
                return Ok(());
            }
            if split.read(&mut self.socket, room, id, &mut self.input)? {
                self.last_read = Instant::now();
            }
            if !room.contains(id) && self.connected.elapsed() > Duration::from_secs(10)
                || room.private_mode() && self.last_read.elapsed() >= Duration::from_secs(900)
            {
                return Err(ErrorKind::TimedOut.into());
            }
            return split.write(&mut self.socket, room, id);
        }
        let mut buf = [0; 8192];
        match self.socket.read(&mut buf) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                if monitor {
                    logging::traffic(format_args!("traffic TCP {id} received {n} bytes"));
                }
                self.last_read = Instant::now();
                self.input.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => (),
            Err(e) => return Err(e),
        }
        if room.private_mode() && self.last_read.elapsed() >= Duration::from_secs(900) {
            return Err(ErrorKind::TimedOut.into());
        }
        if !self.protocol_known {
            if let Some(&first) = self.input.first() {
                let encrypted = self.socket.encrypted();
                let data = encrypted && first == tcp_data::REQUEST[0];
                if data {
                    if !settings.allow_protected(Mode::Data)
                        || !tcp_data::REQUEST.starts_with(&self.input)
                    {
                        return Err(io::Error::new(ErrorKind::PermissionDenied, "TCP Data mode is unavailable"));
                    }
                    if self.input.len() < tcp_data::REQUEST.len() {
                        if self.connected.elapsed() >= Duration::from_secs(10) {
                            return Err(ErrorKind::TimedOut.into());
                        }
                        return Ok(());
                    }
                    self.split = Some(tcp_data::Split::new()?);
                    self.input.clear();
                } else if encrypted && first != b'Z' && !settings.allow_protected(Mode::All) {
                    return Err(io::Error::new(ErrorKind::PermissionDenied, "TCP Data mode is required"));
                }
                self.protocol_known = true;
                if settings.user_info {
                    let mode = if data { Mode::Data } else { Mode::All };
                    if let Some(details) = self.socket.description(mode) {
                        room.connection_encryption.insert(id, details);
                    }
                }
                if data {
                    return Ok(());
                }
            }
        }
        if !room.contains(id) && self.input.first() == Some(&b'Z') {
            if self.input.len() >= 37 {
                if let Some(key) = directory.and_then(|p| p.answer(&self.input)) {
                    self.socket.write_all(key.as_bytes())?;
                }
                return Err(ErrorKind::ConnectionAborted.into());
            }
            if self.connected.elapsed() > Duration::from_secs(5) {
                return Err(ErrorKind::TimedOut.into());
            }
            return Ok(());
        }
        consume(room, id, &mut self.input)?;
        if let Some(out) = room.output(id) {
            if !out.is_empty() {
                match self.socket.write(out.as_slices().0) {
                    Ok(0) => return Err(ErrorKind::WriteZero.into()),
                    Ok(n) => {
                        if monitor {
                            logging::traffic(format_args!("traffic TCP {id} sent {n} bytes"));
                        }
                        out.drain(..n);
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                    Err(e) => return Err(e),
                }
            }
        } else if self.connected.elapsed() > Duration::from_secs(10) {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

fn admit_tcp(
    mut socket: TcpStream,
    address: SocketAddr,
    clients: &mut BTreeMap<Id, Client>,
    room: &mut Server,
    peers: usize,
    next_id: &mut Id,
    encrypted: bool,
    allow_plain: bool,
) -> io::Result<()> {
    let full = clients.len() + peers >= room.limit();
    if full || !room.connect(*next_id, address, false) {
        if allow_plain {
            let reason = if full { "notice.server_full" } else { "notice.banned_from_server" };
            let _ = socket.write_all(&reason_packet(&room.message(reason, &[])));
        }
        return Ok(());
    }
    socket.set_nodelay(true)?;
    logging::event(Level::Info, format_args!("peer {next_id} connected from {address} (TCP)"));
    let connected = Instant::now();
    let socket = if encrypted { crypto::Stream::Pending(socket) } else { crypto::Stream::Plain(socket) };
    clients.insert(*next_id, Client {
        socket, address, input: Vec::new(), protocol_known: false, split: None, connected, last_read: connected,
    });
    *next_id += 1;
    Ok(())
}

fn attach_gameplay(mut socket: TcpStream, address: SocketAddr, clients: &mut BTreeMap<Id, Client>) {
    let mut binding = [0; tcp_data::BINDING_LEN];
    if socket.read_exact(&mut binding).is_err() || !binding.starts_with(tcp_data::MARKER) {
        return;
    }
    let token = &binding[tcp_data::MARKER.len()..];
    if let Some(split) = clients.values_mut().find_map(|client| {
        client.split.as_mut().filter(|split| split.matches(client.address.ip(), address.ip(), token))
    }) {
        if socket.set_nodelay(true).is_ok() {
            split.gameplay = Some(socket);
        }
    }
}

fn reason_packet(reason: &str) -> Vec<u8> {
    let mut packet = vec![b'!'];
    packet.extend(reason.bytes().take(46));
    packet.push(0);
    packet
}
fn consume(room: &mut Server, id: Id, input: &mut Vec<u8>) -> io::Result<()> {
    consume_with(room, id, input, Server::receive)
}

fn consume_with(
    room: &mut Server,
    id: Id,
    input: &mut Vec<u8>,
    receive: fn(&mut Server, Id, &[u8]) -> Result<usize, &'static str>,
) -> io::Result<()> {
    let mut consumed = 0;
    while consumed < input.len() {
        let n = receive(room, id, &input[consumed..])
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
        if n == 0 {
            break;
        }
        consumed += n;
    }
    input.drain(..consumed);
    Ok(())
}

fn bind_sockets(bind: &str) -> io::Result<(TcpListener, UdpSocket)> {
    // Windows can allocate a TCP port which is reserved against UDP binds.
    // Let UDP choose first and verify that TCP can use the same endpoint.
    let automatic = bind.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) == Some(0);
    let mut attempts = 0;
    loop {
        attempts += 1;
        let socket = UdpSocket::bind(bind)?;
        match TcpListener::bind(socket.local_addr()?) {
            Ok(listener) => return Ok((listener, socket)),
            Err(e)
                if automatic
                    && attempts < 16
                    && matches!(e.kind(), ErrorKind::AddrInUse | ErrorKind::PermissionDenied) =>
            {
                continue
            }
            Err(e) => return Err(e),
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mut bind = None;
    let mut legacy_sram = None;
    let mut monitor = false;
    let mut control = false;
    let mut public = env!("CARGO_BIN_NAME") == "zlinker-rs";
    let mut config_path = None;
    let mut messages_path = None;
    let mut logging_path = None;
    let mut crypto_path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--public" => public = true,
            "--private" => public = false,
            "--config" => {
                config_path = Some(std::path::PathBuf::from(
                    args.next().ok_or("missing config")?,
                ));
                public = true;
            }
            "--messages" => messages_path = Some(std::path::PathBuf::from(args.next().ok_or("missing message file")?)),
            "--log-config" => logging_path = Some(std::path::PathBuf::from(args.next().ok_or("missing logging config")?)),
            "--crypto-config" => crypto_path = Some(std::path::PathBuf::from(args.next().ok_or("missing encryption config")?)),
            "--monitor" => monitor = true,
            "--control" => control = true,
            "--bind" => bind = Some(args.next().ok_or("missing address:port")?),
            "--sram-bytes" => {
                let n: usize = args.next().ok_or("missing SRAM size")?.parse()?;
                if !(1..=131072).contains(&n) {
                    return Err("invalid SRAM size".into());
                }
                legacy_sram = Some(n);
            }
            "-h" | "--help" => {
                println!("{} [--bind ADDRESS:PORT] [--sram-bytes SIZE] [--monitor] [--control] [--public | --private] [--config FILE] [--messages FILE] [--log-config FILE] [--crypto-config FILE]", env!("CARGO_BIN_NAME"));
                return Ok(());
            }
            _ => return Err(format!("unexpected argument {arg}").into()),
        }
    }
    let bind = bind.as_deref().unwrap_or(if public {
        "0.0.0.0:7845"
    } else {
        "127.0.0.1:7845"
    });
    let mut crypto = crypto_path.as_deref().map(crypto::Settings::read).transpose()?.unwrap_or_default();
    let (listener, socket) = bind_sockets(bind)?;
    listener.set_nonblocking(true)?;
    socket.set_nonblocking(true)?;
    let port = socket.local_addr()?.port();
    let mut peers = BTreeMap::<SocketAddr, udp::Peer>::new();
    let mut dtls_peers = BTreeMap::<SocketAddr, RefCell<crypto::dtls::Session>>::new();
    let mut config = if public {
        Some(if let Some(path) = &config_path {
            Config::read(path)?
        } else {
            Config::default()
        })
    } else {
        None
    };
    let mut log_settings = logging::Settings::new(monitor);
    if let Some(path) = logging_path.as_ref().or_else(|| config.as_ref().and_then(|c| c.logging.as_ref())) {
        log_settings.read(path)?;
    }
    let _log_worker = logging::start(log_settings, control)?;
    let address = listener.local_addr()?;
    let mut encryption = crypto.start(address.ip())?;
    let mut certificate_check = Instant::now();
    println!("ZLinker listening on {address} (TCP and UDP)");
    logging::event(Level::Info, format_args!("ZLinker listening on {address} (TCP and UDP)"));
    let mut acl = Acl::default();
    if let Some(c) = &mut config {
        let state = c.state.get_or_insert_with(|| {
            config_path
                .as_ref()
                .map(|p| p.with_file_name("zlinker-state.txt"))
                .unwrap_or_else(|| "zlinker-state.txt".into())
        });
        acl = Acl::load(state)?;
        println!("Public lobby enabled ({} connections)", c.max_users);
    }
    let mut directory = config
        .as_ref()
        .and_then(|cfg| master::Publisher::start(cfg, port, encryption.is_some()));
    let messages = messages_path.as_ref().or_else(|| config.as_ref().and_then(|cfg| cfg.messages.as_ref()));
    let messages = messages.map(|path| messages::Messages::read(path)).transpose()?;
    let bridge = config.as_ref().map(|cfg| matterbridge::Bridge::start(&cfg.matterbridge))
        .transpose()?.flatten();
    let mut room = Server::new(legacy_sram, config, acl);
    room.set_matterbridge(bridge);
    if let Some(messages) = messages {
        room.set_messages(messages);
    }
    room.enable_operator(control && !room.private_mode());
    let mut last_tick = Instant::now();
    let mut clients = BTreeMap::<Id, Client>::new();
    let mut pending_tcp = Vec::<(TcpStream, SocketAddr, Instant)>::new();
    let mut next_id = 0;
    let mut buf = vec![0; usize::from(u16::MAX)];
    let (sender, commands) = std::sync::mpsc::channel();
    if control {
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    return;
                }
            }
            let _ = sender.send(String::from("stop"));
        });
    }
    loop {
        if encryption.is_some() && certificate_check.elapsed() >= Duration::from_secs(15) {
            certificate_check = Instant::now();
            match crypto.load(encryption.as_ref()) {
                Ok(Some(identity)) => {
                    encryption = Some(identity);
                    logging::event(Level::Info, format_args!("Reloaded netplay certificates"));
                }
                Ok(None) => (),
                Err(error) => logging::event(Level::Warn, format_args!("Could not reload netplay certificate: {error}")),
            }
        }
        let tls = encryption.as_ref().map(|identity| &identity.tls);
        let dtls = encryption.as_ref().map(|identity| &identity.dtls);
        for line in commands.try_iter() {
            if line == "roster" {
                room.roster();
                continue;
            }
            if let Some(text) = line.strip_prefix("say ") {
                if text.trim().eq_ignore_ascii_case("/MYIP") {
                    println!("op-chat SERVER LISTENER {}", listener.local_addr()?);
                } else {
                    room.operator_input(text);
                }
                continue;
            }
            let result = match line.split_once(' ') {
                Some(("pads", value)) => value
                    .parse::<u8>()
                    .map_err(|_| "invalid pad mask")
                    .and_then(|mask| room.set_available(mask)),
                Some(("version", value)) => room.set_version(value),
                Some(("monitor", "on")) => {
                    monitor = true;
                    Ok(())
                }
                Some(("monitor", "off")) => {
                    monitor = false;
                    Ok(())
                }
                _ if line == "stop" => {
                    for (addr, peer) in &peers {
                        peer.close(datagram(&socket, dtls_peers.get(addr)));
                    }
                    logging::event(Level::Info, format_args!("server stopped by operator"));
                    return Ok(());
                }
                _ => Err("unknown operator command"),
            };
            let command = line.split_whitespace().next().unwrap_or("");
            match result {
                Ok(()) => {
                    eprintln!("applied {line}");
                    logging::event(Level::Info, format_args!("operator applied {command}"));
                }
                Err(reason) => {
                    eprintln!("rejected {line}: {reason}");
                    logging::event(Level::Warn, format_args!("operator rejected {command}: {reason}"));
                }
            }
        }
        match listener.accept() {
            Ok((socket, addr)) => {
                socket.set_nonblocking(true)?;
                if crypto.allow_protected(Mode::Data) {
                    if pending_tcp.len() < room.limit().min(64) {
                        pending_tcp.push((socket, addr, Instant::now()));
                    }
                } else {
                    admit_tcp(socket, addr, &mut clients, &mut room, peers.len(), &mut next_id, encryption.is_some(), crypto.allow_plain())?;
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
        let mut index = 0;
        while index < pending_tcp.len() {
            let (socket, _, accepted) = &pending_tcp[index];
            let mut binding = [0; tcp_data::BINDING_LEN];
            let gameplay = match socket.peek(&mut binding) {
                Ok(0) => { pending_tcp.swap_remove(index); continue; }
                Ok(n) if binding[0] == tcp_data::MARKER[0] => {
                    if n < binding.len() && accepted.elapsed() < Duration::from_secs(5) {
                        index += 1;
                        continue;
                    }
                    if n < binding.len() {
                        pending_tcp.swap_remove(index);
                        continue;
                    }
                    true
                }
                Ok(_) => false,
                Err(error) if error.kind() == ErrorKind::WouldBlock && accepted.elapsed() < Duration::from_secs(5) => {
                    index += 1;
                    continue;
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => false,
                Err(_) => { pending_tcp.swap_remove(index); continue; }
            };
            let (socket, addr, _) = pending_tcp.swap_remove(index);
            if gameplay {
                attach_gameplay(socket, addr, &mut clients);
            } else {
                admit_tcp(socket, addr, &mut clients, &mut room, peers.len(), &mut next_id, encryption.is_some(), crypto.allow_plain())?;
            }
        }
        let mut closed = Vec::new();
        for (&id, client) in &mut clients {
            if let Err(e) = client.poll(&mut room, id, monitor, directory.as_ref(), tls, &crypto) {
                logging::event(if e.kind() == ErrorKind::InvalidData { Level::Warn } else { Level::Info }, format_args!("peer {id}: {e}"));
                if !room.private_mode() && !room.contains(id) && e.kind() == ErrorKind::InvalidData
                {
                    room.reject(id, &room.rejection(&e.to_string()));
                }
                closed.push(id);
                if room.contains(id) {
                    break;
                }
            }
        }
        for _ in 0..64 {
            let (n, addr) = match socket.recv_from(&mut buf) {
                Ok(pair) => pair,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::ConnectionReset => continue,
                Err(e) => return Err(e.into()),
            };
            if n > 2080 {
                continue;
            } // Largest native Windows UDP receive buffer.
            if crypto::dtls::Session::initial(&buf[..n])
                && !dtls_peers.contains_key(&addr) && !peers.contains_key(&addr)
                && dtls_peers.len() + clients.len() < room.limit()
            {
                if let Some(context) = dtls {
                    match crypto::dtls::Session::new(context, &socket, addr) {
                        Ok(session) => { dtls_peers.insert(addr, RefCell::new(session)); }
                        Err(error) => logging::event(Level::Warn, format_args!("DTLS peer {addr}: {error}")),
                    }
                }
            }
            let decrypted;
            let data = if let Some(session) = dtls_peers.get(&addr) {
                if udp::is_gameplay_datagram(&buf[..n]) {
                    if session.borrow().gameplay_plain {
                        if let Some(peer) = peers.get_mut(&addr).filter(|peer| room.playing(peer.id)) {
                            if let Err(error) = peer.packet(datagram(&socket, Some(session)), &buf[..n], &mut room) {
                                logging::event(Level::Info, format_args!("DTLS peer {addr}: {error}"));
                                closed.push(peer.id);
                            }
                        }
                    }
                    continue;
                }
                let result = session.borrow_mut().read(Some(&buf[..n]));
                match result {
                    Ok(Some(packet)) if packet == crypto::dtls::DATA_REQUEST => {
                        if peers.contains_key(&addr) || !crypto.allow_protected(crypto::Mode::Data) {
                            continue;
                        }
                        let mut session = session.borrow_mut();
                        session.gameplay_plain = true;
                        let _ = session.write(crypto::dtls::DATA_REQUEST);
                        continue;
                    }
                    Ok(Some(packet)) => {
                        let mode = if session.borrow().gameplay_plain { crypto::Mode::Data } else { crypto::Mode::All };
                        if !crypto.allow_protected(mode) {
                            continue;
                        }
                        decrypted = packet;
                        decrypted.as_slice()
                    }
                    Ok(None) => continue,
                    Err(error) => {
                        if let Some(peer) = peers.get(&addr) {
                            closed.push(peer.id);
                        } else {
                            dtls_peers.remove(&addr);
                        }
                        logging::event(Level::Info, format_args!("DTLS peer {addr}: {error}"));
                        continue;
                    }
                }
            } else if crypto.allow_plain() {
                &buf[..n]
            } else {
                continue;
            };
            let link = datagram(&socket, dtls_peers.get(&addr));
            if !peers.contains_key(&addr) {
                if let Some(peer) = udp::Peer::connect(next_id, addr, port, data) {
                    let full = peers.len() + clients.len() >= room.limit();
                    if full || !room.connect(next_id, addr, true) {
                        peer.close_reason(
                            link,
                            &room.message(if full {
                                "notice.server_full"
                            } else {
                                "notice.banned_from_server"
                            }, &[]),
                        );
                        continue;
                    }
                    logging::event(Level::Info, format_args!("peer {next_id} connected from {addr} (UDP)"));
                    peers.insert(addr, peer);
                    if crypto.user_info {
                        let details = dtls_peers.get(&addr)
                            .map_or_else(|| "OFF".into(), |s| s.borrow().description());
                        room.connection_encryption.insert(next_id, details);
                    }
                    next_id += 1;
                }
            }
            if let Some(p) = peers.get_mut(&addr) {
                p.monitor = monitor;
                if monitor {
                    logging::traffic(format_args!("traffic UDP {} received {n} bytes", p.id));
                }
                if let Err(e) = p.packet(link, data, &mut room) {
                    if !room.private_mode()
                        && !room.contains(p.id)
                        && e.kind() == ErrorKind::InvalidData
                    {
                        p.close_reason(link, &room.rejection(&e.to_string()));
                    } else {
                        p.close(link);
                    }
                    logging::event(if e.kind() == ErrorKind::InvalidData { Level::Warn } else { Level::Info }, format_args!("peer {}: {e}", p.id));
                    closed.push(p.id);
                    peers.remove(&addr);
                    dtls_peers.remove(&addr);
                }
            }
        }
        peers.retain(|addr, p| {
            p.monitor = monitor;
            match p.poll(datagram(&socket, dtls_peers.get(addr)), &mut room) {
                Ok(()) => true,
                Err(e) => {
                    logging::event(Level::Info, format_args!("peer {}: {e}", p.id));
                    closed.push(p.id);
                    dtls_peers.remove(addr);
                    false
                }
            }
        });
        if last_tick.elapsed() >= Duration::from_millis(100) {
            last_tick = Instant::now();
            room.tick(last_tick);
            room.poll_matterbridge();
            if let Some(publisher) = &mut directory {
                publisher.tick(&room, last_tick);
            }
        }
        room.closing.extend(closed);
        while let Some(id) = room.closing.iter().next().copied() {
            room.closing.remove(&id);
            let reason = room.reasons.remove(&id);
            if let Some(mut client) = clients.remove(&id) {
                if let Some(msg) = &reason {
                    let packet = reason_packet(msg);
                    if client.split.is_some() {
                        let mut record = vec![0, packet.len() as u8, 0];
                        record.extend(packet);
                        let _ = client.socket.write_all(&record);
                    } else {
                        let _ = client.socket.write_all(&packet);
                    }
                }
            }
            peers.retain(|addr, p| {
                if p.id == id {
                    let link = datagram(&socket, dtls_peers.get(addr));
                    if let Some(msg) = &reason {
                        p.close_reason(link, msg);
                    } else {
                        p.close(link);
                    }
                    dtls_peers.remove(addr);
                    false
                } else {
                    true
                }
            });
            room.disconnect(id);
            room.connection_encryption.remove(&id);
        }
        dtls_peers.retain(|addr, session| peers.contains_key(addr) || session.get_mut().pending());
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn datagram<'a>(socket: &'a UdpSocket, dtls: Option<&'a RefCell<crypto::dtls::Session>>) -> &'a dyn udp::Datagram {
    match dtls {
        Some(session) => session,
        None => socket,
    }
}
