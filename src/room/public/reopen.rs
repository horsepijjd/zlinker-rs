use super::*;

const MAX_CHECKPOINT: usize = 1024 * 1024;
const CHECKPOINT: u8 = 59;
const CHECKPOINT_READY: u8 = 60;

#[derive(Default)]
pub(super) enum Reopen {
    #[default]
    Closed,
    Returning,
    Capture {
        bytes: Vec<u8>,
        deadline: Instant,
    },
    Open(Vec<u8>),
    Resume {
        bytes: Vec<u8>,
        ack: Option<BTreeSet<Id>>,
    },
}

impl Reopen {
    pub(super) fn open(&self) -> bool {
        matches!(self, Self::Open(_))
    }

    pub(super) fn waiting_for_admission(&self) -> bool {
        matches!(self, Self::Returning | Self::Capture { .. } | Self::Open(_))
    }
}

impl Server {
    pub(super) fn open_started_room(&mut self, id: Id) {
        let Some(n) = self.game(id).filter(|n| self.games[n].creator == id) else {
            self.say(id, "notice.room_creator_only");
            return;
        };
        let game = &self.games[&n];
        let room = &self.rooms[&Place::Game(n)];
        let playing = room
            .players
            .values()
            .all(|player| player.mode == Mode::Playing);
        let paused = !room.locked
            && room
                .players
                .values()
                .all(|player| player.mode == Mode::Lobby);
        if !matches!(game.reopen, Reopen::Closed)
            || !game.started_once
            || game.rom.is_none()
            || game.settings.states == "NONE"
            || !(playing || paused)
            || game.seats.iter().any(|i| !self.users[i].reopen_capable)
        {
            self.say(id, "notice.open_requires_running_138n");
            return;
        }
        self.games.get_mut(&n).unwrap().reopen = Reopen::Returning;
        if paused {
            if self.capture_open_room(n).is_err() {
                self.closing.insert(id);
            }
            return;
        }
        for player in self
            .rooms
            .get_mut(&Place::Game(n))
            .unwrap()
            .players
            .values_mut()
        {
            player.request_menu = true;
        }
    }

    pub(super) fn capture_open_room(&mut self, n: u32) -> Result<()> {
        let game = self.games.get_mut(&n).unwrap();
        if matches!(game.reopen, Reopen::Returning) {
            game.reopen = Reopen::Capture {
                bytes: Vec::new(),
                deadline: Instant::now() + Duration::from_secs(30),
            };
            self.rooms
                .get_mut(&Place::Game(n))
                .unwrap()
                .send(game.creator, &[CHECKPOINT])?;
        }
        Ok(())
    }

    pub(super) fn reopen_packet(&mut self, n: u32, id: Id, mode: Mode, msg: &[u8]) -> Result<bool> {
        let game = self.games.get_mut(&n).unwrap();
        let room = self.rooms.get_mut(&Place::Game(n)).unwrap();
        match &mut game.reopen {
            Reopen::Capture { bytes, .. } if id == game.creator => match (mode, msg[0]) {
                (Mode::Lobby, 14) => {
                    let size =
                        usize::from(msg[1]) | usize::from(msg[2]) << 8 | usize::from(msg[3]) << 16;
                    if size == 0 || size > MAX_CHECKPOINT {
                        game.reopen = Reopen::Closed;
                        self.say(id, "notice.open_capture_failed");
                    } else {
                        room.player(id).mode = Mode::State(size);
                    }
                    return Ok(true);
                }
                (_, 15) => {
                    game.reopen = Reopen::Closed;
                    room.player(id).mode = Mode::Lobby;
                    self.say(id, "notice.open_capture_failed");
                    return Ok(true);
                }
                (Mode::State(left), 1) => {
                    let size = msg.len() - 1;
                    bytes.extend_from_slice(&msg[1..]);
                    if left == size {
                        room.player(id).mode = Mode::Lobby;
                        game.reopen = Reopen::Open(std::mem::take(bytes));
                        for peer in room.ids() {
                            self.say(peer, "notice.open_ready");
                        }
                    } else {
                        room.player(id).mode = Mode::State(left - size);
                    }
                    return Ok(true);
                }
                _ => (),
            },
            Reopen::Resume { bytes, ack } if mode == Mode::Lobby => {
                if msg[0] == 229 {
                    if room
                        .players
                        .values()
                        .any(|player| player.checksum.is_none())
                    {
                        return Err("premature checkpoint resume");
                    }
                    room.player(id).ready = true;
                    if ack.is_none() && room.players.values().all(|player| player.ready) {
                        let size = (bytes.len() as u32).to_le_bytes();
                        room.broadcast(None, &[CHECKPOINT, size[0], size[1], size[2]])?;
                        for chunk in bytes.chunks(2047) {
                            let mut packet = vec![1];
                            packet.extend_from_slice(chunk);
                            room.broadcast(None, &packet)?;
                        }
                        *ack = Some(BTreeSet::new());
                    }
                    return Ok(true);
                }
                if msg[0] == CHECKPOINT_READY {
                    if let Some(ack) = ack {
                        ack.insert(id);
                        if ack.len() == room.players.len() {
                            room.dispatch(id, &[229])?;
                            game.reopen = Reopen::Closed;
                            for i in room.ids() {
                                self.users.get_mut(&i).unwrap().has_played = true;
                            }
                        }
                    }
                    return Ok(true);
                }
            }
            _ => (),
        }
        Ok(false)
    }

    pub(super) fn resume_open_room(&mut self, n: u32) {
        let game = &self.games[&n];
        if !game.reopen.open() {
            return;
        }
        if self
            .start_assigned(n, game.creator, game.rom.clone().unwrap())
            .is_ok()
        {
            let reopen = &mut self.games.get_mut(&n).unwrap().reopen;
            if let Reopen::Open(bytes) = std::mem::take(reopen) {
                *reopen = Reopen::Resume { bytes, ack: None };
            }
        }
    }

    pub(super) fn tick_reopen(&mut self, now: Instant) {
        for (&n, game) in &mut self.games {
            let room = &self.rooms[&Place::Game(n)];
            match &game.reopen {
                Reopen::Capture { deadline, .. } if now >= *deadline => {
                    if matches!(room.players[&game.creator].mode, Mode::State(_)) {
                        self.closing.insert(game.creator);
                    }
                    game.reopen = Reopen::Closed;
                }
                Reopen::Resume { .. } if !room.locked => {
                    if let Reopen::Resume { bytes, .. } = std::mem::take(&mut game.reopen) {
                        game.reopen = Reopen::Open(bytes);
                    }
                }
                _ => (),
            }
        }
    }
}
