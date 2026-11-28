use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameMode {
    Normal,
    Chat,
    Tcp(u16),
    Udp(u16),
}

impl GameMode {
    pub fn parse(s: &str) -> Option<Self> {
        let upper = s.to_ascii_uppercase();
        let mut words = upper.split_whitespace();
        let first = words.next()?;
        let mode = if first == "P2P" { words.next()? } else { first };
        let port = words.next();
        if words.next().is_some() {
            return None;
        }
        match mode {
            "NORMAL" if first == mode && port.is_none() => Some(Self::Normal),
            "CHAT" if first == mode && port.is_none() => Some(Self::Chat),
            "TCP" | "UDP" => {
                let port = if let Some(port) = port { port.parse().ok()? } else { 7845 };
                (port != 0).then_some(if mode == "TCP" { Self::Tcp(port) } else { Self::Udp(port) })
            }
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Chat => "CHAT",
            Self::Tcp(_) => "TCP",
            Self::Udp(_) => "UDP",
        }
    }

    pub fn direct(self) -> Option<(bool, u16)> {
        match self {
            Self::Tcp(port) => Some((false, port)),
            Self::Udp(port) => Some((true, port)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartMode {
    Host,
    Any,
    None,
}

impl StartMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Host => "HOST",
            Self::Any => "ANY",
            Self::None => "NONE",
        }
    }

    pub fn allows(self, creator: bool) -> bool {
        self == Self::Any || self == Self::Host && creator
    }
}

#[derive(Clone)]
pub struct RoomSettings {
    pub max: usize,
    pub password: String,
    pub con: String,
    pub states: String,
    pub force_rom: bool,
    pub same_delay: bool,
    pub save_seat: usize,
    pub start_mode: StartMode,
}

impl Default for RoomSettings {
    fn default() -> Self {
        Self {
            max: 5,
            password: String::new(),
            con: "ANY".into(),
            states: "ON".into(),
            force_rom: false,
            same_delay: true,
            save_seat: 1,
            start_mode: StartMode::Host,
        }
    }
}

impl RoomSettings {
    pub fn set(&mut self, command: &str, arg: &str) -> Result<(), &'static str> {
        let invalid = "INVALID OR DISABLED ROOM SETTING";
        let upper = arg.to_ascii_uppercase();
        let on = match upper.as_str() {
            "ON" | "TRUE" | "1" => Some(true),
            "OFF" | "FALSE" | "0" => Some(false),
            _ => None,
        };
        match command {
            "/P" => self.max = arg.parse().ok().filter(|v| (1..=5).contains(v)).ok_or(invalid)?,
            "/PW" if arg.len() <= 32 && !arg.chars().any(char::is_control) => self.password = arg.into(),
            "/CON" if matches!(upper.as_str(), "ANY" | "TCP" | "UDP") => self.con = upper,
            "/STATE" if matches!(upper.as_str(), "ON" | "OFF" | "NONE") => self.states = upper,
            "/ROM" => self.force_rom = on.ok_or("USE /ROM ON OR OFF")?,
            "/SAMEDELAY" => self.same_delay = on.ok_or(invalid)?,
            "/SAVE" => self.save_seat = if upper == "NONE" { 0 } else {
                arg.parse().ok().filter(|v| (1..=5).contains(v)).ok_or("USE /SAVE SEAT (1-5) OR NONE")?
            },
            "/STARTMODE" => self.start_mode = match upper.as_str() {
                "HOST" | "ME" => StartMode::Host,
                "ANY" => StartMode::Any,
                "NONE" => StartMode::None,
                _ => return Err("USE /STARTMODE HOST, ANY OR NONE"),
            },
            _ => return Err(invalid),
        }
        Ok(())
    }
}

pub struct Config {
    pub messages: Option<PathBuf>,
    pub logging: Option<PathBuf>,
    pub chat_flood_seconds: u64,
    pub create_game_flood_seconds: u64,
    pub join_flood_limit: usize,
    pub join_flood_seconds: u64,
    pub max_chat_length: usize,
    pub max_game_chat_length: usize,
    pub max_user_name_length: usize,
    pub max_game_name_length: usize,
    pub max_games: usize,
    pub modes: BTreeSet<String>,
    pub default_mode: GameMode,
    pub room_defaults: RoomSettings,
    pub default_delay: Option<u8>,
    pub require_rom: bool,
    pub numeric_nicks: bool,
    pub master_name: String,
    pub master_enabled: bool,
    pub rom_policy: String,
    pub master_url: Option<String>,
    pub master_token: Option<String>,
    pub bad_name: String,
    pub motd: String,
    pub max_users: usize,
    pub user_ids: u32,
    pub game_ids: u32,
    pub ignores: usize,
    pub ready: bool,
    pub lock_rom: bool,
    pub no_states: bool,
    pub silence: bool,
    pub mod_verify: bool,
    pub mod_announce: bool,
    pub mod_ban_seconds: u64,
    pub ping_seconds: u64,
    pub timeout_seconds: u64,
    pub idle_seconds: u64,
    pub admins: BTreeSet<IpAddr>,
    pub state: Option<PathBuf>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            messages: None,
            logging: None,
            chat_flood_seconds: 0,
            create_game_flood_seconds: 0,
            join_flood_limit: 0,
            join_flood_seconds: 10,
            max_chat_length: 0,
            max_game_chat_length: 0,
            max_user_name_length: 0,
            max_game_name_length: 0,
            max_games: 0,
            modes: ["NORMAL", "CHAT", "TCP", "UDP"].into_iter().map(String::from).collect(),
            default_mode: GameMode::Normal,
            room_defaults: RoomSettings::default(),
            default_delay: None,
            require_rom: true,
            numeric_nicks: true,
            master_name: "ZSNES server".into(),
            master_enabled: true,
            rom_policy: "off".into(),
            master_url: None,
            master_token: None,
            bad_name: "retry".into(),
            motd: String::new(),
            max_users: 128,
            user_ids: 65536,
            game_ids: 65536,
            ignores: 64,
            ready: false,
            lock_rom: true,
            no_states: false,
            silence: true,
            mod_verify: true,
            mod_announce: false,
            mod_ban_seconds: 86400,
            ping_seconds: 15,
            timeout_seconds: 45,
            idle_seconds: 900,
            admins: BTreeSet::new(),
            state: None,
        }
    }
}
impl Config {
    pub fn mode_allowed(&self, mode: GameMode) -> bool {
        self.modes.contains(mode.name())
    }

    pub fn read(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let mut c = Self::default();
        let mut configured_mode = false;
        for line in fs::read_to_string(path)?
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            let (k, v) = line.split_once('=').ok_or("expected key=value")?;
            let v = v.trim();
            match k.trim() {
                "messages" if !v.is_empty() => c.messages = Some(path.with_file_name(v)),
                "logging" => c.logging = (!v.is_empty()).then(|| path.with_file_name(v)),
                "chat_flood_seconds" => c.chat_flood_seconds = v.parse()?,
                "create_game_flood_seconds" => c.create_game_flood_seconds = v.parse()?,
                "join_flood_limit" => c.join_flood_limit = v.parse()?,
                "join_flood_seconds" => c.join_flood_seconds = v.parse()?,
                "max_chat_length" => c.max_chat_length = v.parse()?,
                "max_game_chat_length" => c.max_game_chat_length = v.parse()?,
                "max_user_name_length" => c.max_user_name_length = v.parse()?,
                "max_game_name_length" => c.max_game_name_length = v.parse()?,
                "max_games" => c.max_games = v.parse()?,
                "modes" => {
                    c.modes = v.split(',').map(|mode| mode.trim().to_ascii_uppercase()).collect();
                    if c.modes.iter().any(|m| !matches!(m.as_str(), "NORMAL" | "CHAT" | "TCP" | "UDP")) {
                        return Err("modes must list normal, chat, tcp or udp".into());
                    }
                }
                "default_mode" => {
                    c.default_mode = GameMode::parse(v).ok_or("invalid default_mode")?;
                    configured_mode = true;
                }
                "default_delay" => {
                    c.default_delay = Some(v.parse().ok().filter(|v| (1..=19).contains(v)).ok_or("invalid default_delay")?);
                }
                "default_players" => c.room_defaults.set("/P", v)?,
                "default_password" => c.room_defaults.set("/PW", v)?,
                "default_connection" => c.room_defaults.set("/CON", v)?,
                "default_states" => c.room_defaults.set("/STATE", v)?,
                "default_rom_transfer" => c.room_defaults.set("/ROM", v)?,
                "default_same_delay" => c.room_defaults.set("/SAMEDELAY", v)?,
                "default_save" => c.room_defaults.set("/SAVE", v)?,
                "default_startmode" => c.room_defaults.set("/STARTMODE", v)?,
                "master_url"
                    if v.starts_with("https://")
                        || v.starts_with("http://127.0.0.1:")
                            && v[17..]
                                .split('/')
                                .next()
                                .map_or(false, |port| port.parse::<u16>().is_ok()) =>
                {
                    c.master_url = Some(v.into())
                }
                "master_token"
                    if (32..=128).contains(&v.len())
                        && v.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) =>
                {
                    c.master_token = Some(v.into())
                }
                "require_rom" => c.require_rom = v.parse()?,
                "numeric_nicks" => c.numeric_nicks = v.parse()?,
                "master_enabled" => c.master_enabled = v.parse()?,
                "master_name"
                    if !v.is_empty()
                        && v.len() <= 60
                        && v.is_ascii()
                        && !v.bytes().any(|b| b.is_ascii_control()) =>
                {
                    c.master_name = v.into()
                }
                "rom_transfer" if matches!(v, "off" | "rom_rooms" | "all") => {
                    c.rom_policy = v.into()
                }
                "bad_name" if matches!(v, "retry" | "kick" | "ban") => c.bad_name = v.into(),
                "motd" if v.is_ascii() && !v.bytes().any(|b| b.is_ascii_control()) => {
                    c.motd = v.into()
                }
                "max_users" => c.max_users = v.parse()?,
                "user_ids" => c.user_ids = v.parse()?,
                "game_ids" => c.game_ids = v.parse()?,
                "ignore_limit" => c.ignores = v.parse()?,
                "ready" => c.ready = v.parse()?,
                "lock_rom" => c.lock_rom = v.parse()?,
                "no_states" => c.no_states = v.parse()?,
                "silence" => c.silence = v.parse()?,
                "mod_verify" => c.mod_verify = v.parse()?,
                "mod_announce" => c.mod_announce = v.parse()?,
                "mod_ban_seconds" => c.mod_ban_seconds = v.parse()?,
                "ping_seconds" => c.ping_seconds = v.parse()?,
                "timeout_seconds" => c.timeout_seconds = v.parse()?,
                "idle_seconds" => c.idle_seconds = v.parse()?,
                "admin" => {
                    c.admins.insert(v.parse()?);
                }
                "state" if Path::new(v).file_name().is_some() => {
                    c.state = Some(path.with_file_name(v))
                }
                "state" => return Err("state must name a file".into()),
                _ => return Err(format!("unknown setting {k}").into()),
            }
        }
        if c.master_token.is_some() && c.master_url.is_none() {
            return Err("configure both master_url and master_token".into());
        }
        if !c.mode_allowed(c.default_mode) {
            if configured_mode { return Err("default_mode is disabled".into()); }
            c.default_mode = [GameMode::Chat, GameMode::Tcp(7845), GameMode::Udp(7845)]
                .into_iter().find(|&m| c.mode_allowed(m)).ok_or("enable at least one mode")?;
        }
        if c.no_states { c.room_defaults.states = "NONE".into(); }
        if c.max_users == 0
            || c.max_users > 4096
            || c.game_ids == 0
            || c.user_ids == 0
            || c.ping_seconds == 0
            || c.timeout_seconds == 0
            || c.idle_seconds == 0
        {
            return Err("invalid limits".into());
        }
        Ok(c)
    }
}
#[derive(Clone)]
pub struct Restriction {
    pub name: String,
    pub by: IpAddr,
    pub until: u64,
}
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
#[derive(Clone, Default)]
pub struct Acl {
    pub mods: BTreeSet<IpAddr>,
    pub verified: BTreeMap<String, BTreeSet<IpAddr>>,
    pub bans: BTreeMap<IpAddr, Restriction>,
    pub mutes: BTreeMap<IpAddr, Restriction>,
}
impl Acl {
    pub fn load(path: &Path) -> io::Result<Self> {
        let mut a = Self::default();
        let data = match fs::read_to_string(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(a),
            r => r?,
        };
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "invalid moderation state");
        for line in data.lines() {
            let args: Vec<_> = line.split_whitespace().collect();
            match args.as_slice() {
                ["mod", ip] => {
                    a.mods.insert(ip.parse().map_err(|_| bad())?);
                }
                ["verify", name, ip] => {
                    a.verified
                        .entry(name.to_string())
                        .or_default()
                        .insert(ip.parse().map_err(|_| bad())?);
                }
                [kind, ip, name, by, until] if *kind == "ban" || *kind == "mute" => {
                    let map = if *kind == "ban" {
                        &mut a.bans
                    } else {
                        &mut a.mutes
                    };
                    map.insert(
                        ip.parse().map_err(|_| bad())?,
                        Restriction {
                            name: name.to_string(),
                            by: by.parse().map_err(|_| bad())?,
                            until: until.parse().map_err(|_| bad())?,
                        },
                    );
                }
                _ => return Err(bad()),
            }
        }
        Ok(a)
    }
    pub fn save(&self, path: &Path) -> io::Result<()> {
        use std::io::Write;
        let name = path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "expected a state filename")
        })?;
        let tmp = path.with_file_name(format!("{}.tmp", name.to_string_lossy()));
        let mut f = fs::File::create(&tmp)?;
        for ip in &self.mods {
            writeln!(f, "mod {ip}")?
        }
        for (n, ips) in &self.verified {
            for ip in ips {
                writeln!(f, "verify {n} {ip}")?
            }
        }
        for (k, m) in [("ban", &self.bans), ("mute", &self.mutes)] {
            for (ip, r) in m {
                if r.until > now() {
                    writeln!(f, "{k} {ip} {} {} {}", r.name, r.by, r.until)?
                }
            }
        }
        f.sync_all()?;
        drop(f);
        fs::rename(tmp, path)
    }
}
