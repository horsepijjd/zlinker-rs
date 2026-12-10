// ZSNES TCP is a byte stream. Message lengths depend on the current emulator phase.
use std::collections::{BTreeMap, VecDeque};
use crate::messages::Messages;
use public::config::StockNetplay;

pub mod public;
pub type Id = usize;
type Result<T> = std::result::Result<T, &'static str>;
const MAX_QUEUE: usize = 2 * 1024 * 1024;
const STOCK_EXTRA_PADS: u8 = 0b11000;

#[derive(Debug, Copy, Clone, PartialEq)]
enum Mode {
    Lobby,
    Sram(usize),
    State(usize),
    Playing,
    Returning,
}

#[derive(Clone, Copy)]
struct StockPadRelease {
    command: u8,
    released: bool,
    previous_remote: u8,
}

struct Player {
    extended: bool,
    spectator: bool,
    // Every stock client initially owns pad 2. A second one must release
    // that local pad before the server can toggle it to remote.
    joining: Option<StockPadRelease>,
    pads: u8,
    blocked_stock_pads: u8,
    mode: Mode,
    output: VecDeque<u8>,
    tcp_data: Option<TcpDataOutput>,
    frames: VecDeque<Vec<u8>>,
    udp_frames: Option<VecDeque<Vec<u8>>>,
    checksum: Option<[u8; 2]>,
    ready: bool,
    return_ack: bool,
    frozen_remote: Option<u8>,
    release_remote: bool,
    request_menu: bool,
    sram: Option<(bool, usize)>,
}

#[derive(Default)]
struct TcpDataOutput {
    consumed: u64,
    frames: VecDeque<(u64, usize)>,
}

struct RomLoad {
    initiator: Id,
    waiting: Vec<Id>,
    failed: bool,
}

#[derive(Default)]
pub struct Room {
    messages: Messages,
    players: BTreeMap<Id, Player>,
    version: Option<[u8; 5]>,
    required_version: Option<[u8; 3]>,
    disabled_pads: u8,
    stock_netplay: StockNetplay,
    back_state_changed: bool,
    player_chat_closed: bool,
    latency: Option<u8>,
    owner: Option<Id>,
    loading: Option<RomLoad>,
    locked: bool,
    state_sender: Option<Id>,
    load_requester: Option<Id>,
    menu_requested: bool,
    failed_spectators: std::collections::BTreeSet<Id>,
    legacy_sram: Option<usize>,
    last_pad: [[u8; 3]; 5],
}

impl Room {
    fn chat_packet(&self, op: u8, key: &str, args: &[&dyn std::fmt::Display]) -> Vec<u8> {
        let message = self.messages.render(key, args);
        let mut packet = vec![op];
        packet.extend(message.bytes());
        packet.push(0);
        packet
    }

    pub fn new(legacy_sram: Option<usize>, messages: Messages) -> Self {
        Self {
            legacy_sram,
            messages,
            ..Self::default()
        }
    }

    pub fn contains(&self, id: Id) -> bool {
        self.players.contains_key(&id)
    }

    pub fn set_version(&mut self, version: &str) -> Result<()> {
        let requested = match version {
            "auto" => None,
            "136" => Some(*b"136"),
            "138" => Some(*b"138"),
            "137" => Some(*b"137"),
            "142" => Some(*b"142"),
            _ => return Err("version must be auto, 136, 137, 138 or 142"),
        };
        if let (Some(current), Some(new)) = (self.version, requested) {
            if current[..3] != new {
                return Err("current players use a different version");
            }
        }
        self.required_version = requested;
        Ok(())
    }

    pub fn set_available(&mut self, mask: u8) -> Result<()> {
        if mask > 31 || self.occupied() & !mask != 0 {
            return Err("occupied controllers must stay enabled");
        }
        self.disabled_pads = 31 ^ mask;
        Ok(())
    }

    fn disabled_pads(&self) -> u8 {
        match self.stock_netplay {
            StockNetplay::Block => self.disabled_pads | STOCK_EXTRA_PADS,
            _ => self.disabled_pads,
        }
    }

    fn has_blocked_stock_pads(&self) -> bool {
        self.players.values().any(|p| p.blocked_stock_pads != 0)
    }

    pub fn reset(&mut self) {
        *self = Self {
            disabled_pads: self.disabled_pads,
            required_version: self.required_version,
            ..Self::new(self.legacy_sram, self.messages.clone())
        };
    }

    pub fn leave(&mut self, id: Id) -> Result<()> {
        if self.locked {
            return Err("session interrupted");
        }
        let used = self.occupied();
        self.players.remove(&id);
        if self.owner == Some(id) {
            self.owner = self.players.keys().next().copied();
        }
        if self.players.is_empty() {
            self.version = None;
            self.latency = None;
            self.back_state_changed = false;
        }
        for other in self.ids() {
            self.configure(other, used & !self.players[&other].pads)?;
            let role = match self.owner {
                Some(i) if i == other => 42,
                Some(_) => 41,
                None => 50,
            };
            self.send(other, &[role])?;
        }
        Ok(())
    }

    pub fn output(&mut self, id: Id) -> Option<&mut VecDeque<u8>> {
        self.players.get_mut(&id).map(|p| &mut p.output)
    }

    pub fn enable_tcp_data(&mut self, id: Id) {
        self.player(id).tcp_data = Some(TcpDataOutput::default());
    }

    pub fn take_tcp_data(&mut self, id: Id) -> Option<(bool, Vec<u8>)> {
        let player = self.players.get_mut(&id)?;
        let split = player.tcp_data.as_mut()?;
        if player.output.is_empty() {
            return None;
        }
        let (frame, len) = if let Some(&(offset, len)) = split.frames.front() {
            if offset == split.consumed {
                split.frames.pop_front();
                (true, len)
            } else {
                (false, (offset - split.consumed) as usize)
            }
        } else {
            (false, player.output.len())
        };
        let len = len.min(crate::crypto::tcp_data::CONTROL_LIMIT);
        split.consumed += len as u64;
        Some((frame, player.output.drain(..len).collect()))
    }

    pub fn enable_udp(&mut self, id: Id) {
        self.player(id).udp_frames = Some(VecDeque::new());
    }

    pub fn udp_frames(&mut self, id: Id) -> Option<&mut VecDeque<Vec<u8>>> {
        self.players.get_mut(&id)?.udp_frames.as_mut()
    }

    pub fn playing(&self, id: Id) -> bool {
        self.players.get(&id).map(|p| p.mode) == Some(Mode::Playing)
    }

    fn send_frame(&mut self, id: Id, data: &[u8]) -> Result<()> {
        if self.players[&id].spectator {
            let player = &self.players[&id];
            let full = player.udp_frames.as_ref().is_some_and(|out| out.len() >= 256)
                || player.output.len() >= 16 * 1024;
            if full {
                self.failed_spectators.insert(id);
                return Ok(());
            }
        }
        if let Some(out) = self.udp_frames(id) {
            if out.len() >= 256 {
                return Err("slow frame receiver");
            }
            out.push_back(data.to_vec());
            Ok(())
        } else {
            let offset = self.players[&id].output.len() as u64;
            self.send(id, data)?;
            if let Some(split) = &mut self.player(id).tcp_data {
                split.frames.push_back((split.consumed + offset, data.len()));
            }
            Ok(())
        }
    }

    fn send(&mut self, id: Id, data: &[u8]) -> Result<()> {
        let out = &mut self.players.get_mut(&id).unwrap().output;
        if out.len() + data.len() > MAX_QUEUE {
            return Err("slow receiver");
        }
        out.extend(data);
        Ok(())
    }

    fn broadcast(&mut self, except: Option<Id>, data: &[u8]) -> Result<()> {
        for id in self.ids() {
            if Some(id) != except {
                self.send(id, data)?;
            }
        }
        Ok(())
    }

    fn ids(&self) -> Vec<Id> {
        self.players.keys().copied().collect()
    }

    fn occupied(&self) -> u8 {
        self.players.values().fold(0, |mask, p| mask | p.pads)
    }

    // The N client accepts an absolute local/remote pad map. Stock clients
    // toggle remote pads using commands 3..7 and start with pad 1 remote.
    fn configure(&mut self, id: Id, old_remote: u8) -> Result<()> {
        if self.players[&id].joining.is_some() {
            return Ok(());
        }
        let local = self.players[&id].pads;
        let remote = self.occupied() & !local;
        if self.players[&id].extended {
            self.send(id, &[51, local, remote])?;
        } else {
            for n in 0..5 {
                if (remote ^ old_remote) & (1 << n) != 0 {
                    self.send(id, &[3 + n])?;
                }
            }
        }
        Ok(())
    }

    fn join(&mut self, id: Id, hello: &[u8]) -> Result<()> {
        if &hello[..3] != b"ID\xde" {
            return Err("invalid ZSNES ID");
        }
        let version: [u8; 5] = hello[3..8].try_into().unwrap();
        if !version[..3].iter().all(u8::is_ascii_digit) || !matches!(version[3], b' ' | b'n' | b'N')
        {
            return Err("unsupported version");
        }
        if let Some(required) = self.required_version {
            if version[..3] != required {
                return Err("version disabled by operator");
            }
        }
        if self.version.is_some() && self.version != Some(version) {
            return Err("version/sound mismatch");
        }
        if self.locked || self.players.len() >= 5 {
            return Err("room in use");
        }
        let used = self.occupied();
        let extended = hello[8] == b'N' || version[3].eq_ignore_ascii_case(&b'n');
        let unavailable = used | self.disabled_pads();
        if unavailable == 31 {
            return Err("all pads occupied or disabled");
        }
        let joining = !extended && unavailable & 2 != 0;
        let slot = if extended {
            (0..5)
                .find(|n| unavailable & (1 << n) == 0)
                .ok_or("all pads occupied")?
        } else {
            1
        };
        self.version = Some(version);
        if self.players.is_empty() {
            self.owner = Some(id);
        }
        self.players.insert(
            id,
            Player {
                extended,
                spectator: false,
                joining: joining.then_some(StockPadRelease {
                    command: 4,
                    released: false,
                    previous_remote: 1,
                }),
                pads: if joining { 0 } else { 1 << slot },
                blocked_stock_pads: 0,
                mode: Mode::Lobby,
                output: VecDeque::new(),
                frames: VecDeque::new(),
                udp_frames: None,
                tcp_data: None,
                checksum: None,
                ready: false,
                return_ack: false,
                frozen_remote: None,
                release_remote: false,
                request_menu: false,
                sram: None,
            },
        );
        self.send(id, &hello[..8])?;
        self.send(id, &[if extended { b'B' } else { 1 }])?;
        self.send(id, &self.chat_packet(2, "welcome", &[]))?;
        for other in self.ids() {
            if self.players[&other].joining.is_some() {
                continue;
            }
            let previous = if other == id {
                1
            } else {
                used & !self.players[&other].pads
            };
            self.configure(other, previous)?;
        }
        if self.back_state_changed {
            self.send(id, &[8])?;
        }
        if let Some(ticks) = self.latency {
            self.send(id, &[20, ticks])?;
        }
        if joining {
            self.send(id, &self.chat_packet(2, "notice.unclick_controller", &[]))?;
        }
        self.send(
            id,
            &[match self.owner {
                Some(i) if i == id => 42,
                Some(_) => 41,
                None => 50,
            }],
        )
    }

    // Return the number of consumed bytes. Zero means a partial message.
    pub fn receive(&mut self, id: Id, data: &[u8]) -> Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if !self.contains(id) {
            if data.len() < 9 {
                return Ok(0);
            }
            self.join(id, &data[..9])?;
            return Ok(9);
        }
        let length = self.message_len(id, data)?;
        if length == 0 || data.len() < length {
            return Ok(0);
        }
        self.dispatch(id, &data[..length])?;
        Ok(length)
    }

    fn message_len(&self, id: Id, data: &[u8]) -> Result<usize> {
        let p = &self.players[&id];
        let cmd = data[0];
        Ok(match p.mode {
            Mode::Sram(left) => left.min(data.len()),
            Mode::State(_) if cmd == 15 => 1,
            Mode::State(left) if cmd == 1 => 1 + left.min(2047),
            Mode::State(_) => return Err("invalid state chunk"),
            Mode::Playing if cmd == 4 => terminated(data, 139)?,
            Mode::Playing if cmd != 254 => {
                if cmd & !0x8a != 0 {
                    return Err("invalid frame flags");
                }
                2 + if cmd & 2 != 0 {
                    3 * p.pads.count_ones() as usize
                } else {
                    0
                }
            }
            Mode::Returning | Mode::Playing => 1,
            Mode::Lobby => match cmd {
                2 => terminated(data, 255)?,
                10 => terminated(data, 511)?,
                14 | 30 => 4,
                20 => 2,
                233 | 234 if p.extended => 5,
                _ => 1,
            },
        })
    }

    fn dispatch(&mut self, id: Id, msg: &[u8]) -> Result<()> {
        let cmd = msg[0];
        let length = msg.len();
        match self.players[&id].mode {
            Mode::Sram(left) => {
                self.broadcast(Some(id), msg)?;
                self.player(id).mode = if length == left {
                    Mode::Lobby
                } else {
                    Mode::Sram(left - length)
                };
            }
            Mode::State(left) => {
                self.broadcast(Some(id), msg)?;
                if cmd == 15 || length - 1 == left {
                    self.state_sender = None;
                    self.player(id).mode = Mode::Lobby;
                } else {
                    self.player(id).mode = Mode::State(left - (length - 1));
                }
            }
            Mode::Playing if cmd == 4 => self.chat(id, msg)?,
            Mode::Playing if cmd != 254 => self.frame(id, msg)?,
            Mode::Playing | Mode::Returning => self.returning(id, cmd)?,
            Mode::Lobby => self.lobby(id, msg)?,
        }
        Ok(())
    }

    fn player(&mut self, id: Id) -> &mut Player {
        self.players.get_mut(&id).unwrap()
    }

    fn lobby(&mut self, id: Id, msg: &[u8]) -> Result<()> {
        let cmd = msg[0];
        if let Some(pending) = self.players[&id].joining {
            match cmd {
                c if c == pending.command => {
                    self.player(id).joining = Some(StockPadRelease {
                        released: !pending.released,
                        ..pending
                    })
                }
                2 if pending.released
                    && msg[1..msg.len() - 1]
                        .rsplit(|&b| b == b'>')
                        .next()
                        .map(|s| s.eq_ignore_ascii_case(b"OK"))
                        == Some(true) =>
                {
                    self.player(id).joining = None;
                    self.configure(id, pending.previous_remote)?;
                    self.send(id, &self.chat_packet(2, "notice.select_free_controller", &[]))?;
                }
                255 => return Err("client left"),
                _ => (),
            }
            return Ok(());
        }
        if self
            .players
            .values()
            .any(|p| matches!(p.mode, Mode::Sram(_)) || p.sram.is_some())
            && !matches!(cmd, 1 | 11 | 233 | 234)
        {
            return Err("command during SRAM transfer");
        }
        if let Some(sender) = self.state_sender {
            if cmd == 15 {
                return self.send(sender, &[15]);
            }
            return if cmd == 1 {
                Ok(())
            } else {
                Err("overlapping state transfer")
            };
        }
        match cmd {
            1 => Ok(()),
            2 => self.chat(id, msg),
            40 => self.broadcast(Some(id), msg),
            8 => {
                self.back_state_changed = !self.back_state_changed;
                self.latency = None;
                self.broadcast(Some(id), msg)
            }
            20 => {
                if !(1..=19).contains(&msg[1]) {
                    return Err("invalid latency");
                }
                self.latency = Some(msg[1]);
                let except = if self.players[&id].extended {
                    None
                } else {
                    Some(id)
                };
                self.broadcast(except, msg)
            }
            3..=7 => {
                let bit = 1 << (cmd - 3);
                let used = self.occupied();
                if self.disabled_pads() & bit != 0 {
                    if self.players[&id].extended {
                        return self.configure(id, used & !self.players[&id].pads);
                    }
                    let previous_remote = used & !self.players[&id].pads;
                    self.player(id).joining = Some(StockPadRelease {
                        command: cmd,
                        released: false,
                        previous_remote,
                    });
                    self.send(id, &self.chat_packet(2, "notice.disabled_controller", &[]))?;
                    return Ok(());
                }
                if (used & !self.players[&id].pads) & bit != 0 {
                    return self.configure(id, used & !self.players[&id].pads);
                }
                self.player(id).pads ^= bit;
                for other in self.ids() {
                    if other != id || self.players[&id].extended {
                        self.configure(other, used & !self.players[&other].pads)?;
                    }
                }
                let key = "notice.stock_controllers_warning";
                if self.stock_netplay == StockNetplay::Warn
                    && self.players[&id].pads & bit & STOCK_EXTRA_PADS != 0
                    && !self.messages.text(key).is_empty()
                {
                    self.send(id, &self.chat_packet(2, key, &[]))?;
                }
                Ok(())
            }
            41 | 42 | 50 => {
                self.owner = match cmd {
                    41 => Some(id),
                    42 => self.ids().into_iter().find(|&other| other != id),
                    _ => None,
                };
                for other in self.ids() {
                    let role = match self.owner {
                        Some(i) if i == other => 42,
                        Some(_) => 41,
                        None => 50,
                    };
                    self.send(other, &[role])?;
                }
                Ok(())
            }
            10 => {
                if self.players.values().any(|p| p.joining.is_some()) {
                    return self.send(id, &[13]);
                }
                if self.loading.is_some() {
                    return self.send(id, &[13]);
                }
                let filename = &msg[1..msg.len() - 1];
                if filename.is_empty()
                    || filename
                        .iter()
                        .any(|b| matches!(*b, 0..=31 | b'/' | b'\\' | b':'))
                {
                    return self.send(id, &[13]);
                }
                let waiting: Vec<_> = self.ids().into_iter().filter(|&i| i != id).collect();
                if waiting.is_empty() {
                    self.locked = true;
                    return self.send(id, &[11]);
                }
                self.locked = true;
                self.loading = Some(RomLoad {
                    initiator: id,
                    waiting,
                    failed: false,
                });
                self.broadcast(Some(id), msg)
            }
            11..=13 => {
                let Some(load) = self.loading.as_mut() else {
                    return Ok(());
                };
                if !load.waiting.contains(&id) {
                    return Ok(());
                }
                load.failed |= cmd != 11;
                load.waiting.retain(|i| *i != id);
                self.finish_rom_load()
            }
            233 | 234 => self.sram_offer(id, msg),
            14 => {
                let size =
                    usize::from(msg[1]) | (usize::from(msg[2]) << 8) | (usize::from(msg[3]) << 16);
                if size == 0 {
                    return Err("empty state");
                }
                self.locked = true;
                self.state_sender = Some(id);
                self.player(id).mode = Mode::State(size);
                self.broadcast(Some(id), msg)
            }
            15 => Ok(()),
            30 => {
                if msg[1] != 230 {
                    return Err("invalid ROM checksum message");
                }
                self.locked = true;
                if self.players.values().all(|p| p.checksum.is_none()) {
                    self.broadcast(Some(id), &[30])?;
                }
                self.player(id).checksum = Some([msg[2], msg[3]]);
                if self.players.values().all(|p| p.checksum.is_some()) {
                    let refused = self.has_blocked_stock_pads()
                        || self.players.values().any(|p| p.checksum != Some([msg[2], msg[3]]));
                    for other in self.ids() {
                        let [lo, hi] = self.players[&other].checksum.unwrap();
                        self.send(other, &[230, lo ^ u8::from(refused), hi])?;
                        if refused {
                            self.player(other).mode = Mode::Returning;
                        }
                    }
                }
                Ok(())
            }
            229 => {
                if self.has_blocked_stock_pads() {
                    return Err("blocked stock controllers during startup");
                }
                if !self.players.values().all(|p| p.checksum.is_some()) {
                    return Err("premature start");
                }
                self.player(id).ready = true;
                if self.players.values().all(|p| p.ready) {
                    self.last_pad = [[0; 3]; 5];
                    self.broadcast(None, &[229])?;
                    for p in self.players.values_mut() {
                        p.mode = Mode::Playing;
                    }
                }
                Ok(())
            }
            255 => Err("client left"),
            _ => Err("unknown lobby command"),
        }
    }

    fn finish_rom_load(&mut self) -> Result<()> {
        if self.loading.as_ref().map_or(true, |load| !load.waiting.is_empty()) {
            return Ok(());
        }
        let load = self.loading.take().unwrap();
        if load.failed {
            self.locked = false;
            return self.broadcast(None, &[13]);
        }
        for other in self.ids() {
            if other == load.initiator || self.players[&other].extended {
                self.send(other, &[11])?;
            }
        }
        Ok(())
    }

    fn sram_offer(&mut self, id: Id, msg: &[u8]) -> Result<()> {
        self.locked = true;
        let size = if self.players[&id].extended {
            u32::from_le_bytes(msg[1..5].try_into().unwrap()) as usize
        } else {
            self.legacy_sram
                .ok_or("stock SRAM transfer needs --sram-bytes")?
        };
        let sending = msg[0] == 233;
        if !(1..=131072).contains(&size) || sending != (self.owner == Some(id)) {
            return Err("incompatible SRAM offer");
        }
        self.player(id).sram = Some((sending, size));
        if self.players.values().any(|p| p.sram.is_none()) {
            return Ok(());
        }
        if self.players.values().any(|p| p.sram.unwrap().1 != size) {
            return Err("SRAM sizes differ");
        }
        let owner = self.owner.ok_or("missing SRAM source")?;
        for other in self.ids() {
            self.player(other).sram = None;
            self.send(other, &[if other == owner { 234 } else { 233 }])?;
        }
        self.player(owner).mode = Mode::Sram(size);
        Ok(())
    }

    fn chat(&mut self, id: Id, msg: &[u8]) -> Result<()> {
        let text = &msg[1..msg.len() - 1];
        let body = text.splitn(2, |&b| b == b'>').last().unwrap_or(text);
        // Stock clients perform /nick locally and send an announcement. Accept the
        // same spelling rules when a client sends the command over the wire instead.
        let line = String::from_utf8_lossy(text);
        let (old, command) = line.split_once('>').unwrap_or(("", &line));
        let mut words = command.split_whitespace();
        if words
            .next()
            .map_or(false, |w| w.eq_ignore_ascii_case("/nick"))
        {
            let nick = words.next().unwrap_or("");
            if !public::valid_name(old) || !public::valid_name(nick) || words.next().is_some() {
                return self.send(id, &self.chat_packet(msg[0], "notice.nick_syntax", &[]));
            }
            let reply = self.chat_packet(msg[0], "reply.rename", &[&old, &nick.to_ascii_uppercase()]);
            return self.broadcast(None, &reply);
        }
        if !line.contains('>') {
            if let Some((old, new)) = line.split_once(" IS NOW KNOWN AS ") {
                if !public::valid_name(old) || !public::valid_name(new) {
                    return Ok(());
                }
            }
        }
        let close = body.eq_ignore_ascii_case(b"/CLOSECHAT");
        let playing = msg[0] == 4;
        let reply = if close || body.eq_ignore_ascii_case(b"/OPENCHAT") {
            if !playing {
                return self.send(id, &self.chat_packet(2, "notice.not_playing", &[]));
            }
            self.player_chat_closed = close;
            if close {
                "notice.player_chat_closed"
            } else {
                "notice.player_chat_open"
            }
        } else if playing && self.player_chat_closed {
            return self.send(id, &self.chat_packet(4, "notice.player_chat_closed", &[]));
        } else {
            if !command.trim_start().starts_with('/') {
                crate::logging::chat(format_args!("private chat peer {id}: {line}"));
            }
            return self.broadcast(Some(id), msg);
        };
        self.broadcast(None, &self.chat_packet(4, reply, &[]))
    }

    fn frame(&mut self, id: Id, msg: &[u8]) -> Result<()> {
        if msg[0] & 0x88 == 0x88 {
            self.load_requester.get_or_insert(id);
        }
        if self.players.values().any(|p| p.mode == Mode::Returning) {
            return self.finish_frame(id);
        }
        let queue = &mut self.player(id).frames;
        if queue.len() >= 256 {
            return Err("frame queue overflow");
        }
        queue.push_back(msg.to_vec());
        self.drain_frames()
    }

    fn drain_frames(&mut self) -> Result<()> {
        while self.players.values().any(|p| !p.spectator)
            && self.players.values().filter(|p| !p.spectator).all(|p| !p.frames.is_empty())
        {
            self.relay_frame()?;
        }
        Ok(())
    }

    fn relay_frame(&mut self) -> Result<()> {
        let mut frames = Vec::new();
        for (&peer, p) in &mut self.players {
            if p.spectator {
                continue;
            }
            let frame = p.frames.pop_front().unwrap();
            if frame[0] & 2 != 0 {
                let mut input = frame[2..].chunks_exact(3);
                for (pad, state) in self.last_pad.iter_mut().enumerate() {
                    if p.pads & (1 << pad) != 0 {
                        state.copy_from_slice(input.next().unwrap());
                    }
                }
            }
            frames.push((peer, frame[0], frame[1]));
        }
        for id in self.ids() {
            let mut flags = 0;
            let mut latency = 0;
            for &(peer, f, l) in &frames {
                if peer != id {
                    flags |= f;
                    latency = latency.max(l);
                }
            }
            if self.players[&id].request_menu {
                flags |= 8;
            }
            self.menu_requested |= flags & 8 != 0;
            if self.players[&id].release_remote {
                flags |= 2;
                self.player(id).release_remote = false;
            }
            let mut response = vec![flags, latency];
            if flags & 2 != 0 {
                let remote = self.players[&id]
                    .frozen_remote
                    .unwrap_or_else(|| self.occupied() & !self.players[&id].pads);
                for (pad, state) in self.last_pad.iter().enumerate() {
                    if remote & (1 << pad) != 0 {
                        response.extend_from_slice(state);
                    }
                }
            }
            self.send_frame(id, &response)?;
        }
        Ok(())
    }

    fn finish_frame(&mut self, id: Id) -> Result<()> {
        let flags = match self.load_requester {
            Some(sender) if sender != id => 0x88,
            _ => 8,
        };
        self.send_frame(id, &[flags, 0])
    }

    fn returning(&mut self, id: Id, cmd: u8) -> Result<()> {
        match cmd {
            254 => {
                let first = self.players.values().all(|p| p.mode == Mode::Playing);
                self.player(id).mode = Mode::Returning;
                if first {
                    for other in self.ids() {
                        if other != id {
                            self.finish_frame(other)?;
                        }
                    }
                }
                self.send(id, &[254])
            }
            253 => {
                self.player(id).return_ack = true;
                if self.players.values().all(|p| p.return_ack) {
                    self.broadcast(None, &[253])?;
                    self.load_requester = None;
                    self.menu_requested = false;
                    self.player_chat_closed = false;
                    for p in self.players.values_mut() {
                        p.mode = Mode::Lobby;
                        p.frames.clear();
                        p.checksum = None;
                        p.ready = false;
                        p.return_ack = false;
                    }
                }
                Ok(())
            }
            _ => Err("invalid return-to-lobby sync"),
        }
    }
}

fn terminated(data: &[u8], max: usize) -> Result<usize> {
    match data[1..].iter().position(|&b| b == 0) {
        Some(n) if n <= max => Ok(n + 2),
        None if data.len() <= max + 1 => Ok(0),
        _ => Err("unterminated or oversized string"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(count: usize) -> Room {
        let mut room = Room::default();
        for i in 0..count {
            assert_eq!(room.receive(i, b"ID\xde136 \x01N"), Ok(9));
        }
        for i in 0..count {
            drain(&mut room, i);
        }
        room
    }

    fn drain(room: &mut Room, id: Id) -> Vec<u8> {
        room.output(id).unwrap().drain(..).collect()
    }

    #[test]
    fn checks_header_and_preserves_partial_commands() {
        let mut room = Room::default();
        assert_eq!(room.receive(1, b"ID\xde13"), Ok(0));
        room.receive(1, b"ID\xde136 \x01N").unwrap();
        assert!(room.receive(2, b"ID\xde136 \x00N").is_err());
        assert_eq!(room.receive(1, b"\x02HEL"), Ok(0));
        assert_eq!(room.receive(1, b"\x02HELLO\0\x01"), Ok(7));
        assert_eq!(room.receive(1, &[20]), Ok(0));
    }

    #[test]
    fn late_joiner_gets_rollback_latency_and_no_save_selection() {
        let mut room = setup(2);
        room.receive(0, &[8]).unwrap();
        room.receive(0, &[20, 19]).unwrap();
        room.receive(0, &[50]).unwrap();
        assert_eq!(drain(&mut room, 1), [8, 20, 19, 50]);
        room.receive(2, b"ID\xde136 \x01N").unwrap();
        assert!(drain(&mut room, 2).ends_with(&[51, 4, 3, 8, 20, 19, 50]));
        room.receive(2, &[41]).unwrap();
        assert_eq!(drain(&mut room, 2), [42]);
        room.receive(2, &[42]).unwrap();
        assert_eq!(drain(&mut room, 2), [41]);
        assert_eq!(room.owner, Some(0));
    }

    #[test]
    fn lobby_and_game_chat_do_not_consume_controller_frames() {
        let mut room = setup(3);
        room.receive(2, b"\x02P3>HELLO\0").unwrap();
        room.receive(2, &[40]).unwrap();
        for id in 0..2 {
            assert_eq!(drain(&mut room, id), b"\x02P3>HELLO\0\x28");
        }
        for id in 0..3 {
            room.receive(id, &[30, 230, 4, 8]).unwrap();
        }
        for id in 0..3 {
            room.receive(id, &[229]).unwrap();
        }
        for id in 0..3 {
            drain(&mut room, id);
        }
        room.receive(0, &[0, 3]).unwrap();
        room.receive(1, b"\x04P2>HI\0").unwrap();
        room.receive(2, &[0, 3]).unwrap();
        room.receive(1, &[0, 3]).unwrap();
        assert_eq!(drain(&mut room, 0), b"\x04P2>HI\0\0\x03");
        assert_eq!(drain(&mut room, 1), [0, 3]);
    }

    #[test]
    fn waits_for_all_rom_replies() {
        let mut room = setup(3);
        room.receive(0, b"\x0agame.sfc\0").unwrap();
        assert_eq!(drain(&mut room, 1), b"\x0agame.sfc\0");
        drain(&mut room, 2);
        room.receive(2, &[11]).unwrap();
        assert!(drain(&mut room, 0).is_empty());
        room.receive(1, &[11]).unwrap();
        for i in 0..3 {
            assert_eq!(drain(&mut room, i), [11]);
        }
    }

    #[test]
    fn sram_is_binary_and_stops_at_the_exact_byte_count() {
        let mut room = setup(3);
        room.receive(2, &[234, 0, 1, 0, 0]).unwrap();
        room.receive(0, &[233, 0, 1, 0, 0]).unwrap();
        assert!(drain(&mut room, 0).is_empty());
        room.receive(1, &[234, 0, 1, 0, 0]).unwrap();
        assert_eq!(drain(&mut room, 0), [234]);
        for i in 1..3 {
            assert_eq!(drain(&mut room, i), [233]);
        }
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(room.receive(0, &bytes[..17]), Ok(17));
        let mut tail = bytes[17..].to_vec();
        tail.push(1);
        assert_eq!(room.receive(0, &tail), Ok(239));
        assert_eq!(room.receive(0, &tail[239..]), Ok(1));
        for i in 1..3 {
            assert_eq!(drain(&mut room, i), bytes);
        }
    }

    #[test]
    fn mismatched_sizes_never_start_a_transfer() {
        let mut room = setup(2);
        room.receive(0, &[233, 0, 8, 0, 0]).unwrap();
        assert!(room.receive(1, &[234, 0, 32, 0, 0]).is_err());
        assert!(drain(&mut room, 0).is_empty());
    }

    #[test]
    fn fragmented_state_with_short_final_chunk_and_cancel() {
        let mut room = setup(2);
        let header = [14, 0, 8, 0];
        room.receive(0, &header).unwrap();
        assert_eq!(drain(&mut room, 1), header);
        let mut block = vec![0xff; 2048];
        block[0] = 1;
        assert_eq!(room.receive(0, &block[..2047]), Ok(0));
        assert_eq!(room.receive(0, &block), Ok(2048));
        assert_eq!(drain(&mut room, 1), block);
        assert_eq!(room.receive(0, &[1, 15, 2]), Ok(2));
        assert_eq!(drain(&mut room, 1), [1, 15]);
        room.receive(0, &header).unwrap();
        drain(&mut room, 1);
        room.receive(1, &[15]).unwrap();
        assert_eq!(drain(&mut room, 0), [15]);
        room.receive(0, &[15]).unwrap();
        assert_eq!(drain(&mut room, 1), [15]);
        assert_eq!(room.players[&0].mode, Mode::Lobby);
    }

    #[test]
    fn stock_players_release_default_pad_and_transfer_unsized_sram() {
        let mut room = Room::new(Some(2048), Messages::default());
        for id in 0..2 {
            room.receive(id, b"ID\xde142 \x01\x01").unwrap();
            drain(&mut room, id);
        }
        room.receive(1, &[4]).unwrap();
        room.receive(1, b"\x02GUEST>OK\0").unwrap();
        assert!(room.players[&1].joining.is_none());
        room.receive(1, &[3]).unwrap();
        assert_eq!(room.players[&1].pads, 1);
        for id in 0..2 {
            drain(&mut room, id);
        }
        room.receive(0, &[233]).unwrap();
        room.receive(1, &[234]).unwrap();
        assert_eq!(drain(&mut room, 0), [234]);
        assert_eq!(drain(&mut room, 1), [233]);
        let save = vec![254; 2048];
        assert_eq!(room.receive(0, &save), Ok(2048));
        assert_eq!(drain(&mut room, 1), save);
    }

    #[test]
    fn three_players_receive_only_remote_pads_in_controller_order() {
        let mut room = setup(3);
        for i in 0..3 {
            room.receive(i, &[30, 230, 42, 99]).unwrap();
        }
        for i in 0..3 {
            room.receive(i, &[229]).unwrap();
        }
        for i in 0..3 {
            drain(&mut room, i);
        }
        room.receive(2, &[2, 12, 7, 8, 9]).unwrap();
        // Player 3 releases on the next tick before player 2's first tick arrives.
        room.receive(2, &[2, 12, 0, 0, 0]).unwrap();
        room.receive(0, &[2, 10, 1, 2, 3]).unwrap();
        assert!(drain(&mut room, 0).is_empty());
        room.receive(1, &[2, 11, 4, 5, 6]).unwrap();
        assert_eq!(drain(&mut room, 1), [2, 12, 1, 2, 3, 7, 8, 9]);
        assert_eq!(drain(&mut room, 0), [2, 12, 4, 5, 6, 7, 8, 9]);
        assert_eq!(drain(&mut room, 2), [2, 11, 1, 2, 3, 4, 5, 6]);

        room.receive(1, &[0, 11]).unwrap();
        assert!(drain(&mut room, 2).is_empty());
        room.receive(0, &[0, 10]).unwrap();
        // The other two pads stay held while the release reaches both peers.
        assert_eq!(drain(&mut room, 0), [2, 12, 4, 5, 6, 0, 0, 0]);
        assert_eq!(drain(&mut room, 1), [2, 12, 1, 2, 3, 0, 0, 0]);
        assert_eq!(drain(&mut room, 2), [0, 11]);
    }
}
