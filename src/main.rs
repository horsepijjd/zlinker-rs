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
use logging::Level;
use std::collections::BTreeMap;
use std::env;
use std::io::{self, BufRead, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

struct Client {
    socket: TcpStream,
    input: Vec<u8>,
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
    ) -> io::Result<()> {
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

fn reason_packet(reason: &str) -> Vec<u8> {
    let mut packet = vec![b'!'];
    packet.extend(reason.bytes().take(46));
    packet.push(0);
    packet
}
fn consume(room: &mut Server, id: Id, input: &mut Vec<u8>) -> io::Result<()> {
    let mut consumed = 0;
    while consumed < input.len() {
        let n = room
            .receive(id, &input[consumed..])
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
                println!("{} [--bind ADDRESS:PORT] [--sram-bytes SIZE] [--monitor] [--control] [--public | --private] [--config FILE] [--messages FILE] [--log-config FILE]", env!("CARGO_BIN_NAME"));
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
    let (listener, socket) = bind_sockets(bind)?;
    listener.set_nonblocking(true)?;
    socket.set_nonblocking(true)?;
    let port = socket.local_addr()?.port();
    let mut peers = BTreeMap::<SocketAddr, udp::Peer>::new();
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
        .and_then(|cfg| master::Publisher::start(cfg, port));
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
                    for peer in peers.values() {
                        peer.close(&socket);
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
            Ok((socket, addr))
                if clients.len() + peers.len() < room.limit()
                    && room.connect(next_id, addr, false) =>
            {
                socket.set_nonblocking(true)?;
                socket.set_nodelay(true)?;
                logging::event(Level::Info, format_args!("peer {next_id} connected from {addr} (TCP)"));
                clients.insert(
                    next_id,
                    Client {
                        socket,
                        input: Vec::new(),
                        connected: Instant::now(),
                        last_read: Instant::now(),
                    },
                );
                next_id += 1;
            }
            Ok((mut socket, _)) => {
                let reason = if clients.len() + peers.len() >= room.limit() {
                    "notice.server_full"
                } else {
                    "notice.banned_from_server"
                };
                let _ = socket.set_nonblocking(true);
                let _ = socket.write_all(&reason_packet(&room.message(reason, &[])));
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
        let mut closed = Vec::new();
        for (&id, client) in &mut clients {
            if let Err(e) = client.poll(&mut room, id, monitor, directory.as_ref()) {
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
            if !peers.contains_key(&addr) {
                if let Some(peer) = udp::Peer::connect(next_id, addr, port, &buf[..n]) {
                    let full = peers.len() + clients.len() >= room.limit();
                    if full || !room.connect(next_id, addr, true) {
                        peer.close_reason(
                            &socket,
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
                    next_id += 1;
                }
            }
            if let Some(p) = peers.get_mut(&addr) {
                p.monitor = monitor;
                if monitor {
                    logging::traffic(format_args!("traffic UDP {} received {n} bytes", p.id));
                }
                if let Err(e) = p.packet(&socket, &buf[..n], &mut room) {
                    if !room.private_mode()
                        && !room.contains(p.id)
                        && e.kind() == ErrorKind::InvalidData
                    {
                        p.close_reason(&socket, &room.rejection(&e.to_string()));
                    } else {
                        p.close(&socket);
                    }
                    logging::event(if e.kind() == ErrorKind::InvalidData { Level::Warn } else { Level::Info }, format_args!("peer {}: {e}", p.id));
                    closed.push(p.id);
                    peers.remove(&addr);
                }
            }
        }
        peers.retain(|_, p| {
            p.monitor = monitor;
            match p.poll(&socket, &mut room) {
                Ok(()) => true,
                Err(e) => {
                    logging::event(Level::Info, format_args!("peer {}: {e}", p.id));
                    closed.push(p.id);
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
                    let _ = client.socket.write_all(&reason_packet(msg));
                }
            }
            peers.retain(|_, p| {
                if p.id == id {
                    if let Some(msg) = &reason {
                        p.close_reason(&socket, msg);
                    } else {
                        p.close(&socket);
                    }
                    false
                } else {
                    true
                }
            });
            room.disconnect(id);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
