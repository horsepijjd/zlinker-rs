use super::*;
use crate::logging::{self, Level};
use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
mod cartridge;
mod commands;
pub mod config;
mod direct;
mod bridge;
mod protocol;
mod reopen;
#[cfg(test)]
mod tests;
use config::{now, Acl, Config, GameMode, Restriction, RoomSettings, StartMode};

const STOCK_PLAYER_LIMIT: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Place {
    Solo(Id),
    Game(u32),
}
struct User {
    uid: u32,
    name: Option<String>,
    ip: IpAddr,
    udp: bool,
    version: [u8; 5],
    enhanced: bool,
    place: Place,
    p2p: bool,
    ready: bool,
    ignored: BTreeSet<Id>,
    seen: Instant,
    probe: Option<(u8, Instant)>,
    next_probe: Instant,
    nonce: u8,
    ping: Option<u128>,
    mail: VecDeque<String>,
    personal_delay: u8,
    pending_join: Option<(u32, String)>,
    awaiting_name: bool,
    restricted: bool,
    delay_chosen: bool,
    frame60: bool,
    reopen_capable: bool,
    declined_start: bool,
    pending_leave: bool,
    has_played: bool,
    game_mode: GameMode,
    direct_encryption: Option<(u8, bool)>,
    room_defaults: RoomSettings,
    admission: Option<(u32, Id, String, Instant)>,
    cart_pref: Option<bool>,
    cart_offset: Option<(u32, bool)>,
    last_chat: Option<(Instant, bool)>,
    last_create: Option<(Instant, bool)>,
}
struct Game {
    bridge_gateway: Option<String>,
    bridge_all_chat: bool,
    creator: Id,
    name: String,
    rom: Option<Vec<u8>>,
    settings: RoomSettings,
    direct: Option<(bool, u16)>,
    direct_encryption: Option<(u8, bool)>,
    direct_handoff: bool,
    started_once: bool,
    reopen: reopen::Reopen,
    spectators_allowed: bool,
    spectators: BTreeSet<Id>,
    chat: bool,
    per_vblank: bool,
    banned: BTreeSet<IpAddr>,
    seats: Vec<Id>,
    last_join: Option<(IpAddr, Instant, usize)>,
}
const OPERATOR: Id = Id::MAX;
pub struct Server {
    broker: direct::Broker,
    operator_events: bool,
    operator_game: Option<u32>,
    operator_ignored: BTreeSet<Id>,
    operator_room_only: bool,
    private: Room,
    config: Option<Config>,
    matterbridge: Option<crate::matterbridge::Bridge>,
    lobby_gateway: Option<String>,
    acl: Acl,
    users: BTreeMap<Id, User>,
    addresses: BTreeMap<Id, (SocketAddr, bool)>,
    rooms: BTreeMap<Place, Room>,
    games: BTreeMap<u32, Game>,
    next_user: u32,
    next_game: u32,
    pub closing: BTreeSet<Id>,
    pub reasons: BTreeMap<Id, String>,
    pub connection_encryption: BTreeMap<Id, String>,
}
impl Default for Server {
    fn default() -> Self {
        Self::new(None, None, Acl::default())
    }
}
fn allocate(next: &mut u32, limit: u32, used: impl Fn(u32) -> bool) -> Option<u32> {
    for _ in 0..limit {
        let n = *next;
        *next = if n == limit - 1 { 0 } else { n + 1 };
        if !used(n) {
            return Some(n);
        }
    }
    None
}
fn word(s: &str) -> (&str, &str) {
    let s = s.trim();
    s.split_once(char::is_whitespace)
        .map(|(a, b)| (a, b.trim()))
        .unwrap_or((s, ""))
}
fn version_label(v: &[u8; 5]) -> String {
    format!(
        "{}.{}",
        v[0] as char,
        String::from_utf8_lossy(&v[1..4]).trim()
    )
}
fn latency_ticks(ms: u128, per_vblank: bool) -> u8 {
    let rate = if per_vblank { 60 } else { 30 };
    ((ms * rate + 999) / 1000).clamp(1, 19) as u8
}
pub(super) fn valid_name(s: &str) -> bool {
    (1..=9).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_^=+[]".contains(&b))
}
fn enabled(s: &str) -> Option<bool> {
    match s.to_ascii_uppercase().as_str() {
        "ON" => Some(true),
        "OFF" => Some(false),
        _ => None,
    }
}
impl Server {
    pub fn new(size: Option<usize>, config: Option<Config>, acl: Acl) -> Self {
        Self {
            broker: Default::default(),
            operator_events: false,
            operator_game: None,
            operator_ignored: BTreeSet::new(),
            operator_room_only: false,
            private: Room::new(size, Messages::default()),
            config,
            matterbridge: None,
            lobby_gateway: None,
            acl,
            users: BTreeMap::new(),
            addresses: BTreeMap::new(),
            rooms: BTreeMap::new(),
            games: BTreeMap::new(),
            next_user: 0,
            next_game: 0,
            closing: BTreeSet::new(),
            reasons: BTreeMap::new(),
            connection_encryption: BTreeMap::new(),
        }
    }
    pub fn set_messages(&mut self, messages: Messages) {
        self.private.messages = messages;
    }

    pub fn message(&self, key: &str, args: &[&dyn std::fmt::Display]) -> String {
        self.private.messages.render(key, args)
    }

    pub fn rejection(&self, reason: &str) -> String {
        let key = format!("error.{}", reason.to_ascii_lowercase().replace([' ', '/'], "_"));
        self.private.messages.get(&key).map(str::to_owned).unwrap_or_else(|| {
            self.message("error.connection_rejected", &[&reason.to_ascii_uppercase()])
        })
    }

    fn say(&mut self, id: Id, key: &str) {
        let message = self.private.messages.text(key).to_owned();
        if !message.is_empty() {
            self.tell(id, &message);
        }
    }
    pub fn master_report(&self) -> String {
        let mut report = format!(
            "{}\n",
            self.users
                .values()
                .filter(|u| !u.restricted && !u.awaiting_name)
                .count()
        );
        for (n, g) in &self.games {
            if self.has_open_seat(*n) && g.settings.password.is_empty() {
                let version = String::from_utf8_lossy(&self.users[&g.creator].version[..4]);
                report.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    n,
                    g.seats.len(),
                    g.settings.max,
                    version.trim(),
                    g.settings.con,
                    g.name
                ));
                if self
                    .config
                    .as_ref()
                    .is_some_and(|c| c.master_url.is_some() && c.master_token.is_none())
                {
                    for field in self.game_info(*n).iter().skip(1).filter(|field| !field.is_empty()) {
                        report.push('\t');
                        report.extend(field.chars().filter(|c| !c.is_control()).take(160));
                    }
                }
                report.push('\n');
            }
        }
        report
    }
    pub fn private_mode(&self) -> bool {
        self.config.is_none()
    }
    pub fn limit(&self) -> usize {
        self.config.as_ref().map_or(16, |c| c.max_users)
    }
    pub fn game_count(&self) -> usize {
        self.games.len()
    }
    pub fn connect(&mut self, id: Id, addr: SocketAddr, udp: bool) -> bool {
        if self
            .acl
            .bans
            .get(&addr.ip())
            .map_or(false, |r| r.until > now())
        {
            return false;
        }
        if id == OPERATOR {
            return false;
        }
        self.addresses.insert(id, (addr, udp));
        true
    }
    fn room(&self, id: Id) -> Option<&Room> {
        if self.config.is_none() {
            Some(&self.private)
        } else {
            self.rooms.get(&self.users.get(&id)?.place)
        }
    }
    fn room_mut(&mut self, id: Id) -> Option<&mut Room> {
        if self.config.is_none() {
            Some(&mut self.private)
        } else {
            self.rooms.get_mut(&self.users.get(&id)?.place)
        }
    }
    pub fn contains(&self, id: Id) -> bool {
        self.room(id).map_or(false, |r| r.contains(id))
    }
    pub fn playing(&self, id: Id) -> bool {
        self.room(id).map_or(false, |r| r.playing(id))
    }
    pub fn output(&mut self, id: Id) -> Option<&mut VecDeque<u8>> {
        self.room_mut(id)?.output(id)
    }
    pub fn take_tcp_data(&mut self, id: Id) -> Option<(bool, Vec<u8>)> {
        self.room_mut(id)?.take_tcp_data(id)
    }
    pub fn receive_tcp_data_control(&mut self, id: Id, data: &[u8]) -> Result<usize> {
        if self.playing(id) && data[0] & !0x8a == 0 {
            return Err("controller frame on TCP Data control channel");
        }
        let joined = self.contains(id);
        let consumed = self.receive(id, data)?;
        if !joined && self.contains(id) {
            self.room_mut(id).unwrap().enable_tcp_data(id);
        }
        Ok(consumed)
    }
    pub fn receive_tcp_data_frame(&mut self, id: Id, data: &[u8]) -> Result<()> {
        let room = self.room(id).ok_or("TCP Data frame before netplay hello")?;
        let player = room.players.get(&id).ok_or("TCP Data frame before netplay hello")?;
        if data[0] & !0x8a != 0 {
            return Err("invalid TCP Data frame flags");
        }
        if player.mode == Mode::Returning {
            return Ok(());
        }
        if player.mode != Mode::Playing || room.message_len(id, data)? != data.len() {
            return Err("invalid TCP Data controller frame");
        }
        self.receive(id, data)?;
        Ok(())
    }
    pub fn enable_udp(&mut self, id: Id) {
        if let Some(r) = self.room_mut(id) {
            r.enable_udp(id)
        }
    }
    pub fn udp_frames(&mut self, id: Id) -> Option<&mut VecDeque<Vec<u8>>> {
        self.room_mut(id)?.udp_frames(id)
    }
    pub fn set_version(&mut self, s: &str) -> Result<()> {
        if s != "auto" && self.users.values().any(|u| &u.version[..3] != s.as_bytes()) {
            return Err("current players use a different version");
        }
        self.private.set_version(s)
    }
    pub fn set_available(&mut self, mask: u8) -> Result<()> {
        if self.rooms.values().any(|r| r.occupied() & !mask != 0) {
            return Err("occupied controllers must stay enabled");
        }
        self.private.set_available(mask)?;
        for r in self.rooms.values_mut() {
            r.disabled_pads = self.private.disabled_pads;
        }
        Ok(())
    }
    fn hello(&mut self, id: Id, data: &[u8]) -> Result<usize> {
        if data.len() < 9 {
            return Ok(0);
        }
        let (addr, udp) = *self.addresses.get(&id).ok_or("unknown endpoint")?;
        if self
            .acl
            .bans
            .get(&addr.ip())
            .map_or(false, |r| r.until > now())
        {
            return Err("banned from server");
        }
        let cfg = self.config.as_ref().unwrap();
        let mut r = Room::new(self.private.legacy_sram, self.private.messages.clone());
        r.required_version = self.private.required_version;
        r.disabled_pads = self.private.disabled_pads;
        if data[6] == b' ' {
            r.stock_netplay = cfg.stock_netplay;
        }
        r.receive(id, &data[..9])?;
        let uid = allocate(&mut self.next_user, cfg.user_ids, |n| {
            self.users.values().any(|u| u.uid == n)
        })
        .ok_or("all user IDs in use")?;
        let enhanced = data[6].eq_ignore_ascii_case(&b'n');
        let place = Place::Solo(id);
        let start = Instant::now();
        self.users.insert(
            id,
            User {
                uid,
                name: None,
                ip: addr.ip(),
                udp,
                version: data[3..8].try_into().unwrap(),
                enhanced,
                place,
                p2p: false,
                ready: false,
                ignored: BTreeSet::new(),
                seen: start,
                probe: None,
                next_probe: start,
                nonce: 0,
                ping: None,
                mail: VecDeque::new(),
                personal_delay: cfg.default_delay.unwrap_or(3),
                pending_join: None,
                awaiting_name: enhanced,
                restricted: false,
                delay_chosen: cfg.default_delay.is_some(),
                frame60: enhanced && data[8] == b'F',
                reopen_capable: false,
                declined_start: false,
                pending_leave: false,
                has_played: false,
                game_mode: cfg.default_mode,
                direct_encryption: None,
                room_defaults: cfg.room_defaults.clone(),
                admission: None,
                cart_pref: None,
                cart_offset: None,
                last_chat: None,
                last_create: None,
            },
        );
        if enhanced {
            // Follow the legacy version/sound header with the server identity, before room controls.
            let after_header = r.output(id).unwrap().split_off(9);
            r.send(id, b"HELLO\0")?;
            r.output(id).unwrap().extend(after_header);
        }
        self.rooms.insert(place, r);
        self.say(id, "lobby_hint");

        if !self.private.messages.text("motd").is_empty() {
            self.say(id, "motd");
        } else if let Some(motd) = self
            .config
            .as_ref()
            .map(|c| c.motd.clone())
            .filter(|m| !m.is_empty())
        {
            self.tell(id, &motd);
        }
        Ok(9)
    }
    fn name(&self, id: Id) -> &str {
        if id == OPERATOR {
            return "SERVER CONSOLE";
        }
        self.users
            .get(&id)
            .and_then(|u| u.name.as_deref())
            .unwrap_or("UNKNOWN")
    }
    fn self_reservation_active(&self, ip: IpAddr, name: &str, seen: u64) -> bool {
        let timeout = self.config.as_ref().unwrap().self_verify_timeout_seconds;
        timeout == 0 || now().saturating_sub(seen) < timeout || self.users.values().any(|user| {
            user.ip == ip && user.name.as_deref() == Some(name)
        })
    }

    fn update_acl(&mut self, acl: Acl) -> bool {
        if self.config.as_ref().unwrap().state.as_ref().is_some_and(|path| acl.save(path).is_err()) {
            return false;
        }
        self.acl = acl;
        true
    }

    fn identify(&mut self, id: Id, name: &str) -> bool {
        let n = name.to_ascii_uppercase();
        let ip = self.users[&id].ip;
        let admin_blank = n.is_empty() && self.role(ip) == 2;
        let cfg = self.config.as_ref().unwrap();
        let too_long = cfg.max_user_name_length != 0 && n.len() > cfg.max_user_name_length;
        let invalid = !admin_blank
            && (too_long || !valid_name(&n)
                || !cfg.numeric_nicks
                    && n.bytes().all(|c| c.is_ascii_digit()));
        if invalid
            || self
                .users
                .iter()
                .any(|(&i, u)| i != id && u.name.as_ref() == Some(&n))
            || self
                .acl
                .verified
                .get(&n)
                .map_or_else(|| self.acl.self_verified.iter().any(|(&owner, (name, seen))| {
                    ip != owner && *name == n && self.self_reservation_active(owner, name, *seen)
                }), |ips| !ips.contains(&ip))
        {
            let policy = &self.config.as_ref().unwrap().bad_name;
            if self.users[&id].name.is_some() || invalid && policy != "retry" {
                if invalid && policy == "ban" {
                    let ip = self.users[&id].ip;
                    let mut acl = self.acl.clone();
                    acl.bans.insert(
                        ip,
                        Restriction {
                            name: "INVALID-NAME".into(),
                            by: ip,
                            until: u64::MAX,
                        },
                    );
                    if self
                        .config
                        .as_ref()
                        .unwrap()
                        .state
                        .as_ref()
                        .map_or(true, |path| acl.save(path).is_ok())
                    {
                        self.acl = acl;
                    }
                }
                self.reject(id, &self.message(if too_long {
                        "notice.nick_exceeds_server_limit"
                    } else if invalid {
                        "notice.invalid_nick_1_9_a_z_0_9_or"
                    } else {
                        "notice.name_unavailable"
                    }, &[]));
            } else {
                self.users.get_mut(&id).unwrap().restricted = true;
                self.view(id, "I");
                if too_long {
                    self.say(id, "notice.nick_exceeds_server_limit");
                } else if invalid {
                    self.say(id, "notice.nicks_use_1_9_letters_digits_or");
                }
                self.say(id, "notice.name_unavailable_use_nick_name_to_enter");
            }
            return false;
        }
        let prior = self.users[&id].name.clone();
        let first = prior.is_none();
        let expired: Vec<_> = self.acl.self_verified.iter().filter_map(|(&ip, (name, seen))| {
            (*name == n && !self.self_reservation_active(ip, name, *seen)).then_some(ip)
        }).collect();
        for ip in expired {
            self.acl.self_verified.remove(&ip);
        }
        if prior.as_deref() != Some(&n) {
            if let Some((name, seen)) = self.acl.self_verified.get(&ip) {
                if *name == n && self.self_reservation_active(ip, name, *seen) {
                    let mut acl = self.acl.clone();
                    acl.self_verified.insert(ip, (n.clone(), now()));
                    self.update_acl(acl);
                }
            }
        }
        let u = self.users.get_mut(&id).unwrap();
        u.name = Some(n);
        u.restricted = false;
        let enhanced = u.enhanced;
        if first || prior.as_deref() != Some(self.name(id)) {
            logging::event(Level::Info, format_args!("peer {id} identified as {}", self.name(id)));
        }
        if enhanced {
            self.view(id, &format!("N{}", self.name(id)));
        }
        if let Some(old) = prior.filter(|old| old != self.name(id)) {
            let message = self.message("reply.rename", &[&old, &self.name(id)]);
            self.chat_notice(id, self.game(id).is_none(), &message, true);
        }
        if first && enhanced {
            self.view(
                id,
                if self.config.as_ref().unwrap().require_rom {
                    "CAPS JOINROM=1"
                } else {
                    "CAPS JOINROM=0"
                },
            );
            self.view(id, "GICAP");
            self.view(id, "L");
            self.announce_mode(id);
            self.view_rooms(id);
        }
        if first {
            self.announce_bridge(id);
        }
        true
    }
    pub fn reject(&mut self, id: Id, reason: &str) {
        self.reasons.insert(id, reason.to_owned());
        self.closing.insert(id);
    }
    fn view(&mut self, id: Id, text: &str) {
        if self.users[&id].enhanced && self.room(id).unwrap().players[&id].mode == Mode::Lobby {
            let mut wire = vec![56];
            wire.extend_from_slice(text.as_bytes());
            wire.push(0);
            if self.room_mut(id).unwrap().send(id, &wire).is_err() {
                self.closing.insert(id);
            }
        }
    }
    fn announce_mode(&mut self, id: Id) {
        let mode = self.users[&id].game_mode;
        let text = match mode.direct() {
            Some((_, port)) => format!("PM {} {port}", mode.name()),
            None => format!("PM {}", mode.name()),
        };
        self.view(id, &text);
    }
    fn view_rooms(&mut self, id: Id) {
        if self.game(id).is_some() || !self.text_safe(id) || self.playing(id) {
            return;
        }
        self.view(id, "C");
        for n in self.games.keys().copied().collect::<Vec<_>>() {
            let g = &self.games[&n];
            let status = if self.game_started(n) {
                "Playing"
            } else {
                "Waiting"
            };
            let line = format!(
                "+{n}\t{}\t{}/{}\t{status}\t{}\t{}",
                g.name,
                g.player_count(),
                g.settings.max,
                self.name(g.creator),
                version_label(&self.users[&g.creator].version)
            );
            self.view(id, &line);
        }
        self.view(id, "E");
    }
    fn target(&self, s: &str) -> Option<Id> {
        if let Some(n) = s.strip_prefix('#').and_then(|s| s.parse::<u32>().ok()) {
            return self
                .users
                .iter()
                .find(|(_, u)| u.uid == n)
                .map(|(&id, _)| id);
        }
        self.users
            .iter()
            .find(|(_, u)| u.name.as_ref().map_or(false, |n| n.eq_ignore_ascii_case(s)))
            .map(|(&id, _)| id)
            .or_else(|| {
                s.parse::<u32>()
                    .ok()
                    .and_then(|n| self.users.iter().find(|(_, u)| u.uid == n).map(|(&i, _)| i))
            })
    }
    fn text_safe(&self, id: Id) -> bool {
        let r = self.room(id).unwrap();
        r.playing(id)
            || (r.players[&id].mode == Mode::Lobby && !r.locked && r.state_sender.is_none())
    }
    fn tell(&mut self, id: Id, s: &str) {
        if id == OPERATOR {
            if self.operator_events {
                Self::operator_chat(s);
            }
            return;
        }
        if !self.users.contains_key(&id) {
            return;
        }
        // Native in-game chat buffers are smaller than the lobby scrollback.
        for part in s.as_bytes().chunks(70) {
            let line: String = part
                .iter()
                .map(|&b| {
                    if b.is_ascii_graphic() || b == b' ' {
                        b as char
                    } else {
                        ' '
                    }
                })
                .collect();
            if !self.text_safe(id) {
                let u = self.users.get_mut(&id).unwrap();
                if u.mail.len() < 128 {
                    u.mail.push_back(line)
                } else {
                    self.closing.insert(id);
                }
                continue;
            }
            let mut msg = vec![if self.playing(id) { 4 } else { 2 }];
            msg.extend(line.bytes());
            msg.push(0);
            if self.room_mut(id).unwrap().send(id, &msg).is_err() {
                self.closing.insert(id);
            }
        }
    }
    fn report_page(&mut self, id: Id, command: &str, args: &str, page: usize, lines: Vec<String>) {
        let playing = id != OPERATOR && self.playing(id);
        // Leave one line for navigation in both chat displays.
        let rows = if playing { 2 } else if command == "/GAMEINFO" { 8 } else { 11 };
        let width = if playing { 40 } else { 28 };
        let lines: Vec<String> = lines.iter().flat_map(|line| {
            let mut rest = line.as_str();
            let mut wrapped = Vec::new();
            while !rest.is_empty() {
                let end = rest.char_indices().nth(width).map_or(rest.len(), |(i, _)| i);
                let split = if end < rest.len() { rest[..end].rfind(' ').filter(|i| *i > 0).unwrap_or(end) } else { end };
                wrapped.push(rest[..split].to_owned());
                rest = rest[split..].trim_start();
            }
            wrapped
        }).collect();
        let pages = lines.len().div_ceil(rows).max(1);
        if page == 0 || page > pages {
            let message = self.message("notice.page_out_of_range", &[&pages]);
            self.tell(id, &message);
            return;
        }
        let target = if page < pages { page + 1 } else { 1 };
        let mut navigation = if pages == 1 {
            String::new()
        } else if playing {
            format!("{command} {target}{args} ({page}/{pages})")
        } else {
            format!("PAGE {page}/{pages}: {command} {target}{args}")
        };
        if navigation.len() > width {
            navigation = format!("PAGE {page}/{pages}  NEXT {target}");
        }
        if !playing && !navigation.is_empty() {
            self.tell(id, &navigation);
        }
        for line in lines.iter().skip((page - 1) * rows).take(rows) {
            self.tell(id, line);
        }
        if playing && !navigation.is_empty() {
            self.tell(id, &navigation);
        }
    }
    fn role(&self, ip: IpAddr) -> u8 {
        if self.config.as_ref().unwrap().admins.contains(&ip) {
            2
        } else if self.acl.mods.contains(&ip) {
            1
        } else {
            0
        }
    }
    fn access(&self, id: Id) -> &'static str {
        let u = &self.users[&id];
        match self.role(u.ip) {
            2 => "ADMIN",
            1 => "MOD",
            _ if u
                .name
                .as_ref()
                .and_then(|name| self.acl.verified.get(name))
                .map_or(false, |ips| ips.contains(&u.ip)) =>
            {
                "VERIFIED"
            }
            _ if self.acl.self_verified.get(&u.ip).is_some_and(|(name, seen)| {
                u.name.as_deref() == Some(name) && self.self_reservation_active(u.ip, name, *seen)
            }) => "VERIFIED",
            _ => "NONE",
        }
    }
    fn location(&self, id: Id) -> String {
        self.game(id).map_or_else(
            || "LOBBY".into(),
            |n| format!("GAME #{n} {}", self.games[&n].name),
        )
    }
    fn game_info(&self, n: u32) -> Vec<String> {
        let g = &self.games[&n];
        let r = &self.rooms[&Place::Game(n)];
        let host = &self.users[&g.creator];
        let mut lines = vec![
            self.message("report.game", &[&n, &g.name]),
            self.message("report.creator", &[&self.name(g.creator)]),
            self.message("report.version", &[&version_label(&host.version)]),
            self.message("report.connection", &[&g.connection()]),
            self.message("report.status", &[&self.private.messages.text(if self.game_started(n) { "report.started" } else { "report.open" })]),
            self.message("report.players", &[&g.player_count(), &g.settings.max]),
            self.message("report.rom", &[&g.rom
                    .as_deref()
                    .map(String::from_utf8_lossy)
                    .unwrap_or("UNASSIGNED".into())]),
            self.message("report.password", &[&if g.settings.password.is_empty() { "NO" } else { "YES" }]),
            self.message("report.rom_transfer", &[&if self.cart_allowed(n) && g.settings.force_rom { "ON" } else { "OFF" }]),
            self.message("report.states", &[&g.settings.states]),
            self.message("report.startmode", &[&g.settings.start_mode.name()]),
            self.message("report.save", &[&r.owner.map_or("NONE", |i| self.name(i))]),
            self.message("report.delay", &[&if g.settings.same_delay { "SHARED" } else { "INDIVIDUAL" }]),
            self.message("report.back_buffer", &[&if r.back_state_changed { "OFF" } else { "ON" }]),
            self.message("report.readiness", &[&if self.config.as_ref().unwrap().ready { "ON" } else { "OFF" }]),
        ];
        for (seat, &i) in g.seats.iter().enumerate() {
            let pads = (0..5)
                .filter(|pad| r.players[&i].pads & (1 << pad) != 0)
                .map(|pad| (pad + 1).to_string())
                .collect::<Vec<_>>()
                .join(",");
            let ready = if self.users[&i].ready {
                format!(" {}", self.private.messages.text("report.ready_suffix"))
            } else { String::new() };
            lines.push(self.message("report.seat", &[
                &(seat + 1),
                &self.name(i),
                &if self.users[&i].udp { "UDP" } else { "TCP" },
                &((if g.settings.same_delay {
                    host.personal_delay
                } else {
                    self.users[&i].personal_delay
                }) * if g.per_vblank { 1 } else { 2 }),
                &ready,
                &if g.spectators.contains(&i) { "SPECTATOR" } else if pads.is_empty() { "NONE" } else { &pads },
            ]));
        }
        lines
    }
    fn game(&self, id: Id) -> Option<u32> {
        if id == OPERATOR {
            return self.operator_game;
        }
        match self.users.get(&id)?.place {
            Place::Game(n) => Some(n),
            _ => None,
        }
    }
    fn game_started(&self, n: u32) -> bool {
        let game = &self.games[&n];
        self.rooms[&Place::Game(n)].locked || game.direct_handoff
            || game.started_once && !game.reopen.open()
    }
    fn has_open_seat(&self, n: u32) -> bool {
        let game = &self.games[&n];
        !self.game_started(n)
            && !self.broker.pairs.contains_key(&n)
            && (!self.needs_spectator(n) || game.spectators_allowed && game.spectators.len() < 8)
    }
    fn needs_spectator(&self, n: u32) -> bool {
        let game = &self.games[&n];
        let room = &self.rooms[&Place::Game(n)];
        game.player_count() >= game.settings.max || room.occupied() | room.disabled_pads() == 31
    }
    fn allows(&self, id: Id, g: u32) -> bool {
        let u = &self.users[&id];
        let game = &self.games[&g];
        let r = &self.rooms[&Place::Game(g)];
        let spectator = self.needs_spectator(g);
        (game.settings.same_delay || u.enhanced)
            && (!spectator || u.enhanced)
            && (!game.reopen.open() || u.reopen_capable)
            && (self.room(id).unwrap().players[&id].extended
                || (self.room(id).unwrap().players[&id].pads & (r.occupied() | r.disabled_pads()))
                    == 0)
            && (game.direct.is_none() || u.cart_pref.is_some())
            && self.has_open_seat(g)
            && !game.banned.contains(&u.ip)
            && r.version == Some(u.version)
            && (game.direct.is_some() || game.settings.con == "ANY" || (game.settings.con == "UDP") == u.udp)
    }
    fn list(&mut self, id: Id, open: bool, fields: &str) {
        let (first, rest) = word(fields);
        let (page, fields) = first.parse::<usize>().map_or((1, fields), |n| (n, rest));
        let filter = if fields.is_empty() { String::new() } else { format!(" {fields}") };
        let fields = if fields.is_empty() {
            "ZRUVPSTQWY".into()
        } else {
            fields.to_ascii_uppercase()
        };
        if fields.len() > 10 || fields.chars().any(|ch| !"ZRUVPSTQWY".contains(ch)) {
            self.say(id, "notice.fields_z_r_u_v_p_s_t_q_w");
            return;
        }
        let mut lines = Vec::new();
        for (&n, g) in &self.games {
            if open
                && (self.game(id) == Some(n)
                    || (id != OPERATOR && !self.allows(id, n))
                    || !g.settings.password.is_empty()
                    || !self.has_open_seat(n))
            {
                continue;
            }
            let host = &self.users[&g.creator];
            let mut cols = Vec::new();
            for f in fields.chars() {
                let value = match f {
                    'Z' => format!("#{n}"),
                    'R' => g.name.clone(),
                    'U' => self.name(g.creator).to_string(),
                    'V' => version_label(&host.version),
                    'P' => format!("{}/{}", g.player_count(), g.settings.max),
                    'S' => self.message(if self.game_started(n) { "report.started" } else { "report.open" }, &[]),
                    'T' if g.direct.is_some() || g.chat || g.settings.con != "ANY" => g.connection(),
                    'Q' => self.message(if g.settings.password.is_empty() { "report.password_no" } else { "report.password_yes" }, &[]),
                    'W' if !g.settings.same_delay => self.message("report.individual", &[]),
                    'Y' if g.settings.states != "ON" => self.message("report.state", &[&g.settings.states]),
                    _ => continue,
                };
                cols.push(value)
            }
            if !cols.is_empty() {
                lines.push(cols.join(" "))
            }
        }
        if lines.is_empty() {
            self.say(id, "notice.no_matching_games");
        } else {
            let mut lines: Vec<_> = lines.iter().map(|s| self.message("report.line", &[s])).collect();
            if id == OPERATOR || !self.playing(id) {
                lines.insert(0, self.message("notice.games", &[]));
            }
            self.report_page(id, if open { "/O" } else { "/G" }, &filter, page, lines);
        }
    }
    fn flood_gate(&mut self, id: Id, chat: bool) -> bool {
        let cfg = self.config.as_ref().unwrap();
        let seconds = if chat { cfg.chat_flood_seconds } else { cfg.create_game_flood_seconds };
        if seconds == 0 || id == OPERATOR || self.role(self.users[&id].ip) != 0 {
            return true;
        }
        let user = self.users.get_mut(&id).unwrap();
        let last = if chat { &mut user.last_chat } else { &mut user.last_create };
        if let Some((time, warned)) = last {
            if time.elapsed() < Duration::from_secs(seconds) {
                if !*warned {
                    *warned = true;
                    let kind = if chat { "chat" } else { "game creation" };
                    logging::event(Level::Warn, format_args!("peer {id} hit {kind} flood control"));
                    self.say(id, if chat { "notice.chat_flood" } else { "notice.create_game_flood" });
                }
                return false;
            }
        }
        *last = Some((Instant::now(), false));
        true
    }

    fn chat_allowed(&mut self, id: Id, lobby: bool, text: &str) -> bool {
        let cfg = self.config.as_ref().unwrap();
        let limit = if lobby { cfg.max_chat_length } else { cfg.max_game_chat_length };
        if id != OPERATOR && limit != 0 && text.len() > limit {
            self.say(id, "notice.chat_exceeds_server_limit");
            return false;
        }
        self.flood_gate(id, true)
    }

    fn broadcast_chat(&mut self, id: Id, lobby: bool, text: &str, action: bool, echo: bool) {
        if !self.chat_allowed(id, lobby, text) {
            return;
        }
        let msg = format!(
            "{}{}{}",
            if action { "*" } else { "" },
            self.name(id),
            if action {
                format!(" {text}")
            } else {
                format!(">{text}")
            }
        );
        logging::chat(format_args!("{} chat {msg}", if lobby { "lobby" } else { "room" }));
        self.chat_notice(id, lobby, &msg, echo);
        self.publish_bridge_chat(id, lobby, text, action);
    }
    fn operator_chat(msg: &str) {
        let text = msg.replace(char::is_control, " ");
        println!("op-chat {text}");
    }
    fn chat_notice(&mut self, id: Id, lobby: bool, msg: &str, include_sender: bool) {
        if self.operator_events
            && !self.operator_ignored.contains(&id)
            && (lobby && (!self.operator_room_only || self.operator_game.is_none())
                || !lobby && self.operator_game == self.game(id))
        {
            Self::operator_chat(&if lobby && self.operator_game.is_some() {
                self.message("reply.lobby_message", &[&msg])
            } else {
                msg.to_owned()
            });
        }
        let game = self.game(id);
        let recipients: Vec<_> = self
            .users
            .iter()
            .filter(|(&i, u)| {
                ((i == id && include_sender)
                    || (i != id
                        && !u.ignored.contains(&id)
                        && if lobby {
                            self.game(i).is_none() || !u.p2p
                        } else {
                            self.game(i) == game
                        }))
                    && !u.restricted
                    && !u.awaiting_name
            })
            .map(|(&i, _)| i)
            .collect();
        for i in recipients {
            if lobby && self.game(i).is_some() {
                self.tell(i, &self.message("reply.lobby_message", &[&msg]));
            } else {
                self.tell(i, msg)
            }
        }
    }
    fn new_game(&mut self, id: Id, name: &str, rom: Option<Vec<u8>>) {
        let u = &self.users[&id];
        if !self.config.as_ref().unwrap().mode_allowed(u.game_mode) {
            self.say(id, "notice.game_mode_disabled_by_server");
            return;
        }
        if u.game_mode.direct().is_some() && (u.has_played || u.cart_pref.is_none()) {
            self.say(id, if u.has_played {
                "notice.restart_zsnes_to_create_a_direct_game"
            } else {
                "notice.direct_mode_requires_an_updated_n_client"
            });
            return;
        }
        if self.broker.pairs.values().any(|p| p.guest == id) {
            self.say(id, "notice.direct_connection_check_in_progress");
            return;
        }
        if name.is_empty()
            || name.chars().any(char::is_control)
            || name.len() > (if rom.is_some() { 127 } else { 64 })
            || self.game(id).is_some()
            || self.room(id).unwrap().locked
        {
            self.say(id, "notice.create_from_the_lobby_with_a_name_1_64_characters");
            return;
        }
        if self.room(id).unwrap().disabled_pads() == 31 {
            self.say(id, "notice.no_controllers_available");
            return;
        }
        let cfg = self.config.as_ref().unwrap();
        if cfg.max_game_name_length != 0 && name.len() > cfg.max_game_name_length {
            self.say(id, "notice.game_name_exceeds_server_limit");
            return;
        }
        if cfg.max_games != 0 && self.games.len() >= cfg.max_games {
            self.say(id, "notice.server_game_limit_reached");
            return;
        }
        if !self.flood_gate(id, false) {
            return;
        }
        if self.users[&id].game_mode.direct().is_some() {
            self.probe_game(id, name, rom);
        } else {
            self.finish_game(id, name, rom);
        }
    }
    fn finish_game(&mut self, id: Id, name: &str, rom: Option<Vec<u8>>) {
        let direct = self.users[&id].game_mode.direct();
        let cfg = self.config.as_ref().unwrap();
        if cfg.max_games != 0 && self.games.len() >= cfg.max_games {
            if direct.is_some() {
                self.view(id, "PX");
            }
            self.say(id, "notice.server_game_limit_reached");
            return;
        }
        let mut settings = self.users[&id].room_defaults.clone();
        if let Some((udp, _)) = direct {
            settings.max = 2;
            settings.con = if udp { "UDP" } else { "TCP" }.into();
        }
        if self.room(id).unwrap().stock_netplay == StockNetplay::Block {
            settings.max = settings.max.min(STOCK_PLAYER_LIMIT);
        }
        if cfg.no_states { settings.states = "NONE".into(); }
        if !self.users[&id].enhanced { settings.same_delay = true; }
        let Some(n) = allocate(&mut self.next_game, cfg.game_ids, |n| {
            self.games.contains_key(&n)
        }) else {
            if direct.is_some() {
                self.view(id, "PX");
            }
            self.say(id, "notice.game_ids_full");
            return;
        };
        let mut r = self.rooms.remove(&Place::Solo(id)).unwrap();
        let first_pad = 1 << ((!r.disabled_pads() & 31).trailing_zeros());
        if r.players[&id].extended && r.players[&id].pads != first_pad {
            r.player(id).pads = first_pad;
            if r.configure(id, 0).is_err() {
                self.closing.insert(id);
            }
        }
        self.rooms.insert(Place::Game(n), r);
        self.users.get_mut(&id).unwrap().place = Place::Game(n);
        self.games.insert(
            n,
            Game {
                bridge_gateway: None,
                bridge_all_chat: false,
                creator: id,
                name: name.into(),
                rom,
                settings,
                direct,
                direct_encryption: self.users[&id].direct_encryption,
                direct_handoff: false,
                started_once: false,
                reopen: Default::default(),
                spectators_allowed: false,
                spectators: BTreeSet::new(),
                chat: self.users[&id].game_mode == GameMode::Chat,
                per_vblank: false,
                banned: BTreeSet::new(),
                seats: vec![id],
                last_join: None,
            },
        );
        self.frame_rate(n);
        if self.games[&n].settings.save_seat == 0 { self.set_save(n, None); }
        if !self.games[&n].settings.same_delay || self.users[&id].delay_chosen { self.set_delays(n); }
        self.view(id, "J");
        logging::event(Level::Info, format_args!("peer {id} created room #{n} {name}"));
        if !self.users[&id].enhanced {
            self.tell(id, &self.message("reply.created", &[&n, &name]));
        }
    }
    fn frame_rate(&mut self, n: u32) {
        let Some(g) = self.games.get(&n) else { return };
        if self.rooms.get(&Place::Game(n)).map_or(true, |r| r.locked) {
            return;
        }
        let seats = g.seats.clone();
        let per_vblank = seats.iter().all(|i| self.users[i].frame60);
        let rate_changed = per_vblank != g.per_vblank;
        self.games.get_mut(&n).unwrap().per_vblank = per_vblank;
        let flag = if per_vblank { "F1" } else { "F0" };
        for i in seats {
            if self.users[&i].frame60 {
                self.view(i, flag);
            }
            let u = self.users.get_mut(&i).unwrap();
            if rate_changed && !u.delay_chosen {
                if let Some(ms) = u.ping {
                    u.personal_delay = latency_ticks(ms, per_vblank);
                }
            }
        }
        if rate_changed {
            self.set_delays(n);
        }
    }
    fn move_lobby(&mut self, id: Id, to: Place) {
        let spectator = matches!(to, Place::Game(n) if self.needs_spectator(n));
        let from = self.users[&id].place;
        let mut src = self.rooms.remove(&from).unwrap();
        let stock_netplay = src.stock_netplay;
        let old = src.occupied();
        let back = src.back_state_changed;
        let old_delay = src.latency;
        let mut p = src.players.remove(&id).unwrap();
        let old_remote = p.frozen_remote.take().unwrap_or(old & !p.pads);
        if src.owner == Some(id) {
            src.owner = src.players.keys().next().copied()
        }
        if let Place::Game(n) = from {
            let game = self.games.get_mut(&n).unwrap();
            game.seats.retain(|i| *i != id);
            game.spectators.remove(&id);
        }
        let ids = src.ids();
        for other in ids {
            let remote = old & !src.players[&other].pads;
            if src.playing(other) && p.pads != 0 {
                src.player(other).frozen_remote.get_or_insert(remote);
                src.player(other).release_remote = true;
            } else if !src.locked {
                let role = src.role_byte(other);
                if src
                    .configure(other, remote)
                    .and_then(|_| src.send(other, &[role]))
                    .is_err()
                {
                    self.closing.insert(other);
                }
            }
        }
        for (pad, state) in src.last_pad.iter_mut().enumerate() {
            if p.pads & (1 << pad) != 0 {
                *state = [0; 3]
            }
        }
        if src.drain_frames().is_err() {
            self.closing.extend(src.ids());
        }
        if !src.players.is_empty() {
            self.rooms.insert(from, src);
        }
        let version = self.users[&id].version;
        let r = self
            .rooms
            .entry(to)
            .or_insert_with(|| Room::new(self.private.legacy_sram, self.private.messages.clone()));
        r.disabled_pads = self.private.disabled_pads;
        r.stock_netplay = stock_netplay;
        let used = r.occupied();
        if p.mode == Mode::Playing {
            r.back_state_changed = back;
            r.latency = old_delay;
            p.frozen_remote = Some(old_remote);
            p.release_remote = true;
            r.locked = true;
        } else if spectator {
            p.pads = 0;
        } else if p.extended && matches!(to, Place::Game(_)) {
            p.pads = 1
                << (0..5)
                    .find(|&n| (used | r.disabled_pads()) & (1 << n) == 0)
                    .unwrap_or(0);
        }
        p.spectator = spectator;
        if used == 0 && r.players.is_empty() {
            r.owner = Some(id)
        }
        r.version = Some(version);
        r.players.insert(id, p);
        let u = self.users.get_mut(&id).unwrap();
        u.place = to;
        u.pending_leave = false;
        u.ready = false;
        if u.ping.is_none() && !u.delay_chosen {
            u.personal_delay = r.latency.unwrap_or(3);
        }
        if let Place::Game(n) = to {
            let game = self.games.get_mut(&n).unwrap();
            game.seats.push(id);
            if spectator {
                game.spectators.insert(id);
            }
        }
        if !r.playing(id) {
            for i in r.ids() {
                let previous = if i == id {
                    old_remote
                } else {
                    used & !r.players[&i].pads
                };
                if r.configure(i, previous).is_err() {
                    self.closing.insert(i);
                }
            }
            if back != r.back_state_changed && r.send(id, &[8]).is_err() {
                self.closing.insert(id);
            }
            if old_delay != r.latency || back != r.back_state_changed {
                let ticks = r
                    .latency
                    .unwrap_or(if r.back_state_changed { 10 } else { 3 });
                if r.send(id, &[20, ticks]).is_err() {
                    self.closing.insert(id);
                }
            }
            if u.enhanced
                && matches!(to, Place::Solo(_))
                && r.send(id, &[54, u.personal_delay, u.personal_delay])
                    .is_err()
            {
                self.closing.insert(id);
            }
            let role = r.role_byte(id);
            if r.send(id, &[role]).is_err() {
                self.closing.insert(id);
            }
        } else if r.drain_frames().is_err() {
            self.closing.insert(id);
        }
        if let Place::Game(n) = from {
            self.frame_rate(n);
        }
        if let Place::Game(n) = to {
            self.frame_rate(n);
        }
        self.view(
            id,
            if matches!(to, Place::Game(_)) {
                "J"
            } else {
                "L"
            },
        );
        self.announce_bridge(id);
    }
    fn leave_game(&mut self, id: Id) {
        let Some(n) = self.game(id) else { return };
        let g = &self.games[&n];
        let destroy = g.creator == id;
        if destroy && g.direct.is_some() {
            self.cancel_pair(n);
            self.view(id, "PX");
        }
        let g = &self.games[&n];
        let movers = if destroy { g.seats.clone() } else { vec![id] };
        let r = &self.rooms[&Place::Game(n)];
        if r.players[&id].spectator && r.loading.is_some() {
            if self.remove_loading_spectator(n, id).is_err() {
                self.closing.insert(id);
            }
            return;
        }
        if r.locked && !r.players.values().all(|p| p.mode == Mode::Playing) {
            self.users.get_mut(&id).unwrap().pending_leave = true;
            return;
        }
        for i in movers {
            self.move_lobby(i, Place::Solo(i));
            if !self.users[&i].enhanced {
                self.say(i, "notice.back_in_lobby_g_for_games");
            }
        }
        logging::event(Level::Info, format_args!("peer {id} left room #{n}"));
        if destroy {
            self.rooms.remove(&Place::Game(n));
            self.games.remove(&n);
            if self.operator_game == Some(n) {
                self.operator_game = None;
            }
        }
    }

    fn remove_loading_spectator(&mut self, n: u32, id: Id) -> Result<()> {
        let room = self.rooms.get_mut(&Place::Game(n)).unwrap();
        room.loading.as_mut().unwrap().waiting.retain(|&i| i != id);
        self.move_lobby(id, Place::Solo(id));
        self.rooms.get_mut(&Place::Game(n)).unwrap().finish_rom_load()
    }
    pub fn disconnect(&mut self, id: Id) {
        self.broker.creating.remove(&id);
        self.addresses.remove(&id);
        self.operator_ignored.remove(&id);
        if self.config.is_none() {
            if self.private.contains(id) && self.private.leave(id).is_err() {
                self.closing.extend(self.private.ids());
                self.private.reset()
            }
            return;
        }
        if !self.users.contains_key(&id) {
            return;
        }
        if let Some(n) = self.game(id) {
            self.leave_game(id);
            if self.game(id).is_some() {
                let g = self.games.remove(&n).unwrap();
                if self.operator_game == Some(n) {
                    self.operator_game = None;
                }
                self.rooms.remove(&Place::Game(n));
                for i in g.seats {
                    self.users.remove(&i);
                    self.closing.insert(i);
                }
            }
        }
        self.rooms.remove(&Place::Solo(id));
        self.users.remove(&id);
        for u in self.users.values_mut() {
            u.ignored.remove(&id);
        }
    }
}

impl Game {
    fn player_count(&self) -> usize {
        self.seats.len() - self.spectators.len() + usize::from(self.direct_handoff)
    }

    fn connection(&self) -> String {
        match self.direct {
            Some((udp, port)) => {
                let (encryption, forced) = self.direct_encryption.unwrap_or_default();
                let transport = if udp { "UDP" } else { "TCP" };
                let mode = match encryption { 1 => "ALL", 2 => "DATA", _ => "OFF" };
                format!("P2P {transport} {port} ENCRYPTION {mode}{}", if forced { " FORCED" } else { "" })
            }
            None if self.chat => "CHAT".into(),
            None => self.settings.con.clone(),
        }
    }
}
impl Room {
    fn role_byte(&self, id: Id) -> u8 {
        match self.owner {
            Some(i) if i == id => 42,
            Some(_) => 41,
            None => 50,
        }
    }
}
