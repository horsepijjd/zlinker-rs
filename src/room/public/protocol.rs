use super::*;
impl Server {
    pub fn receive(&mut self, id: Id, data: &[u8]) -> Result<usize> {
        if self.config.is_none() {
            return self.private.receive(id, data);
        }
        if self.closing.contains(&id) {
            return Err("connection closed");
        }
        if data.is_empty() {
            return Ok(0);
        }
        if !self.contains(id) {
            return self.hello(id, data);
        }
        if self.users[&id].awaiting_name {
            if data[0] == 1 {
                return Ok(1);
            } // Native chat-ready marker precedes HELLO.
            let Some(end) = data.iter().position(|&b| b == 0) else {
                return if data.len() <= 255 {
                    Ok(0)
                } else {
                    Err("name too long")
                };
            };
            if end > 255 {
                self.reject(id, &self.message("notice.name_too_long", &[]));
                return Ok(end + 1);
            }
            self.users.get_mut(&id).unwrap().awaiting_name = false;
            self.identify(id, &String::from_utf8_lossy(&data[..end]));
            return Ok(end + 1);
        }
        let cmd = data[0];
        let mode = self.room(id).unwrap().players[&id].mode;
        let enhanced = self.users[&id].enhanced;
        let control = matches!(mode, Mode::Lobby | Mode::Playing | Mode::Returning);
        if enhanced && mode == Mode::Lobby && cmd == 58 && !self.users[&id].restricted {
            if data.len() < 3 {
                return Ok(0);
            }
            let n = usize::from(u16::from_le_bytes([data[1], data[2]]));
            if !(1..=1034).contains(&n) {
                return Err("invalid extension size");
            }
            if data.len() < 3 + n {
                return Ok(0);
            }
            self.users.get_mut(&id).unwrap().seen = Instant::now();
            if matches!(data[3], b'B' | b'G' | b'H' | b'X') {
                self.direct_packet(id, &data[3..3 + n]);
            } else {
                self.cart_packet(id, &data[3..3 + n])?;
            }
            return Ok(3 + n);
        }
        let len = if enhanced && control && cmd == 53 {
            2
        } else if enhanced && mode == Mode::Lobby && cmd == 52 {
            terminated(data, 255)?
        } else {
            self.room(id).unwrap().message_len(id, data)?
        };
        if len == 0 || data.len() < len {
            return Ok(0);
        }
        let msg = &data[..len];
        let t = Instant::now();
        self.users.get_mut(&id).unwrap().seen = t;
        if mode == Mode::Returning && self.users[&id].declined_start && matches!(cmd, 253 | 254) {
            self.room_mut(id).unwrap().send(id, &[cmd])?;
            if cmd == 253 {
                self.room_mut(id).unwrap().player(id).mode = Mode::Lobby;
                self.users.get_mut(&id).unwrap().declined_start = false;
            }
            return Ok(len);
        }
        if enhanced && control && cmd == 53 {
            let per_vblank = self
                .game(id)
                .map_or(self.users[&id].frame60, |n| self.games[&n].per_vblank);
            let u = self.users.get_mut(&id).unwrap();
            if let Some((nonce, start)) = u.probe {
                if nonce == msg[1] {
                    let ms = t.saturating_duration_since(start).as_millis();
                    let first = u.ping.is_none();
                    let delay = latency_ticks(ms, per_vblank);
                    let adjust = !u.delay_chosen && (first || delay < u.personal_delay);
                    if first {
                        u.next_probe = t + Duration::from_secs(1);
                    }
                    u.ping = Some(ms);
                    u.probe = None;
                    if adjust && self.text_safe(id) && !self.playing(id) {
                        self.users.get_mut(&id).unwrap().personal_delay = delay;
                        if let Some(n) = self.game(id) {
                            self.set_delays(n);
                        } else {
                            self.room_mut(id).unwrap().latency = Some(delay);
                            self.room_mut(id).unwrap().send(id, &[54, delay, delay])?;
                        }
                    }
                }
            }
            return Ok(len);
        }
        if enhanced && mode == Mode::Lobby && cmd == 52 {
            let nick = String::from_utf8_lossy(&msg[1..len - 1]);
            self.identify(id, &nick);
            return Ok(len);
        }
        if self.room(id).unwrap().players[&id].joining.is_some()
            && cmd == 2
            && msg[1..len - 1]
                .rsplit(|b| *b == b'>')
                .next()
                .map_or(false, |v| v.eq_ignore_ascii_case(b"OK"))
        {
            self.room_mut(id).unwrap().dispatch(id, msg)?;
            return Ok(len);
        }
        if (mode == Mode::Lobby && cmd == 2) || (mode == Mode::Playing && cmd == 4) {
            self.input_chat(id, &msg[1..len - 1]);
            return Ok(len);
        }
        if mode == Mode::Lobby && matches!(cmd, 6 | 7) {
            let room = self.room_mut(id).unwrap();
            if room.stock_netplay == StockNetplay::Block && !room.players[&id].extended {
                // Stock clients toggle these checkboxes locally, even before admission.
                // Track the selections separately so they never enter the controller map.
                let bit = 1 << (cmd - 3);
                let p = room.player(id);
                p.blocked_stock_pads ^= bit;
                if p.blocked_stock_pads & bit != 0 {
                    self.say(id, "notice.stock_controllers_blocked");
                }
                return Ok(len);
            }
        }
        if self.users[&id].restricted {
            self.say(id, "notice.use_nick_name_to_enter");
            return Ok(len);
        }
        let game = self.game(id);
        if let Some(n) = game {
            let r = self.room(id).unwrap();
            if r.players[&id].spectator {
                if mode == Mode::Lobby && (3..=7).contains(&cmd) {
                    let r = self.room_mut(id).unwrap();
                    r.configure(id, r.occupied())?;
                    return Ok(len);
                }
                if mode == Mode::Lobby {
                    match cmd {
                        10 => {
                            self.room_mut(id).unwrap().send(id, &[13])?;
                            self.say(id, "notice.spectator_read_only");
                            return Ok(len);
                        }
                        30 if !r.locked => {
                            self.room_mut(id).unwrap().send(id, &[230, msg[2] ^ 1, msg[3]])?;
                            self.users.get_mut(&id).unwrap().declined_start = true;
                            self.room_mut(id).unwrap().player(id).mode = Mode::Returning;
                            return Ok(len);
                        }
                        229 if r.players[&id].checksum.is_none() => return Ok(len),
                        234 if !r.locked => return Ok(len),
                        8 | 15 | 20 | 40 | 41 | 42 | 50 | 233 => {
                            self.say(id, "notice.spectator_read_only");
                            return Ok(len);
                        }
                        _ => ()
                    }
                }
                if mode == Mode::Playing && cmd != 254 {
                    return Ok(len);
                }
                if mode == Mode::Playing && cmd == 254
                    && !r.menu_requested && r.players.values().all(|p| p.mode == Mode::Playing)
                {
                    self.leave_game(id);
                    self.room_mut(id).unwrap().dispatch(id, msg)?;
                    return Ok(len);
                }
            }
            if self.reopen_packet(n, id, mode, msg)? {
                return Ok(len);
            }
        }
        if game.is_none() && mode == Mode::Lobby {
            if cmd == 30
                && (self.users[&id].room_defaults.start_mode == StartMode::None
                    || !self.users[&id].has_played
                        && !(self.users[&id].game_mode == GameMode::Chat && self.room(id).unwrap().locked))
            {
                // The native start path waits for a checksum response even on refusal.
                self.room_mut(id)
                    .unwrap()
                    .send(id, &[230, msg[2] ^ 1, msg[3]])?;
                self.users.get_mut(&id).unwrap().declined_start = true;
                self.room_mut(id).unwrap().player(id).mode = Mode::Returning;
                self.say(id, "notice.join_a_game_first");
                return Ok(len);
            }
            if cmd == 20 && (1..=19).contains(&msg[1]) {
                let u = self.users.get_mut(&id).unwrap();
                u.personal_delay = msg[1];
                u.delay_chosen = true;
            }
        }
        if mode == Mode::Lobby && cmd == 10 {
            if self.room(id).unwrap().has_blocked_stock_pads() {
                self.room_mut(id).unwrap().send(id, &[13])?;
                self.say(id, "notice.stock_controllers_start_blocked");
                return Ok(len);
            }
            let rom = &msg[1..len - 1];
            let valid = !rom.is_empty()
                && rom.len() <= 127
                && !rom
                    .iter()
                    .any(|&b| b < 32 || b == 127 || b"/\\:".contains(&b))
                && rom != b"."
                && rom != b"..";
            let denied = if let Some(n) = game {
                let g = &self.games[&n];
                !valid
                    || g.direct.is_some()
                    || g.spectators.contains(&id)
                    || g.reopen.waiting_for_admission()
                    || !g.settings.start_mode.allows(g.creator == id)
                    || g.rom.as_ref().map_or(false, |s| {
                        self.config.as_ref().unwrap().lock_rom && !s.eq_ignore_ascii_case(rom)
                    })
                    || self.config.as_ref().unwrap().ready
                        && g.seats.iter().any(|i| !g.spectators.contains(i) && !self.users[i].ready)
            } else {
                !valid || self.users[&id].game_mode != GameMode::Chat
                    || self.users[&id].room_defaults.start_mode == StartMode::None
            };
            if denied {
                self.room_mut(id).unwrap().send(id, &[13])?;
                if game.is_none() && valid && self.users[&id].game_mode != GameMode::Chat {
                    self.room_mut(id).unwrap().send(
                        id,
                        b"\x02\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n\0",
                    )?;
                    let name = String::from_utf8_lossy(rom);
                    self.new_game(id, &name, Some(rom.to_vec()));
                } else {
                    self.say(id, "notice.check_rom_name_startmode_and_room_readiness");
                }
                return Ok(len);
            }
            if let Some(n) = game {
                if self.games[&n].rom.is_none() {
                    self.games.get_mut(&n).unwrap().rom = Some(rom.to_vec());
                }
            }
        }
        if game.is_some() && mode == Mode::Lobby {
            if cmd == 13 && self.begin_cart(id)? {
                return Ok(len);
            }
            if (11..=13).contains(&cmd) {
                self.users.get_mut(&id).unwrap().cart_offset = None;
            }
            let r = self.room(id).unwrap();
            if matches!(cmd, 12 | 13) && r.players[&id].spectator
                && r.loading.as_ref().is_some_and(|load| load.waiting.contains(&id))
            {
                self.remove_loading_spectator(game.unwrap(), id)?;
                self.say(id, "notice.join_cancelled_local_rom_required");
                return Ok(len);
            }
        }
        if let Some(n) = game {
            let g = &self.games[&n];
            let creator = g.creator;
            let allowed = !g.spectators.contains(&id)
                && !g.reopen.waiting_for_admission()
                && (g.settings.states == "ON" || g.settings.states == "OFF" && creator == id);
            if mode == Mode::Lobby && cmd == 40
                && (!g.settings.start_mode.allows(creator == id) || g.reopen.waiting_for_admission())
            {
                self.say(id, "notice.start_blocked_by_room_startmode");
                return Ok(len);
            }
            if mode == Mode::Lobby && matches!(cmd, 8 | 20 | 41 | 42 | 50) {
                if g.settings.same_delay && creator != id || cmd != 20 && creator != id {
                    let r = self.room_mut(id).unwrap();
                    match cmd {
                        8 if enhanced => r.send(id, &[55, u8::from(!r.back_state_changed)])?,
                        8 => r.send(id, &[8])?,
                        20 => {
                            let ticks =
                                r.latency
                                    .unwrap_or(if r.back_state_changed { 10 } else { 3 });
                            r.send(id, &[20, ticks])?
                        }
                        _ => {
                            let role = r.role_byte(id);
                            r.send(id, &[role])?
                        }
                    }
                    self.say(id, "notice.room_creator_controls_this_setting");
                    return Ok(len);
                }
                if cmd == 8 {
                    let same = g.settings.same_delay;
                    let r = self.room_mut(id).unwrap();
                    r.dispatch(id, msg)?;
                    let base = if r.back_state_changed { 10 } else { 3 };
                    if same {
                        self.users.get_mut(&id).unwrap().personal_delay = base;
                    }
                    self.set_delays(n);
                    return Ok(len);
                }
                if cmd == 20 {
                    if !(1..=19).contains(&msg[1]) {
                        return Err("invalid delay");
                    }
                    self.users.get_mut(&id).unwrap().delay_chosen = true;
                    self.users.get_mut(&id).unwrap().personal_delay = msg[1];
                    self.set_delays(n);
                    return Ok(len);
                }
                if matches!(cmd, 41 | 42 | 50) {
                    let owner = match cmd {
                        41 => Some(creator),
                        42 => g.seats.get(1).copied(),
                        _ => None,
                    };
                    self.set_save(n, owner);
                    return Ok(len);
                }
            }
            if mode == Mode::Playing && cmd != 254 && cmd & 0x88 == 0x88 && !allowed {
                let mut frame = msg.to_vec();
                frame[0] &= !0x80;
                self.room_mut(id).unwrap().dispatch(id, &frame)?;
                return Ok(len);
            }
            if mode == Mode::Lobby && cmd == 14 && !allowed {
                self.room_mut(id).unwrap().send(id, &[15])?;
                let size =
                    usize::from(msg[1]) | (usize::from(msg[2]) << 8) | (usize::from(msg[3]) << 16);
                if size != 0 {
                    self.room_mut(id).unwrap().player(id).mode = Mode::State(size);
                }
                return Ok(len);
            }
            if let Mode::State(left) = mode {
                if !allowed {
                    if cmd == 15 || len - 1 == left {
                        self.room_mut(id).unwrap().player(id).mode = Mode::Lobby;
                    } else {
                        self.room_mut(id).unwrap().player(id).mode = Mode::State(left - (len - 1));
                    }
                    return Ok(len);
                }
            }
            if mode == Mode::Lobby
                && cmd == 30
                && (g.reopen.waiting_for_admission() || g.settings.start_mode == StartMode::None
                    || !self.room(id).unwrap().locked
                        && (!g.settings.start_mode.allows(g.creator == id)
                            || self.config.as_ref().unwrap().ready
                                && g.seats.iter().any(|i| !g.spectators.contains(i) && !self.users[i].ready)))
            {
                // The initiator is already waiting for its checksum response.
                self.room_mut(id)
                    .unwrap()
                    .send(id, &[230, msg[2] ^ 1, msg[3]])?;
                self.users.get_mut(&id).unwrap().declined_start = true;
                self.room_mut(id).unwrap().player(id).mode = Mode::Returning;
                return Ok(len);
            }
        }
        self.room_mut(id).unwrap().dispatch(id, msg)?;
        if mode == Mode::Lobby && cmd == 229 && self.playing(id) {
            if let Some(n) = game {
                self.games.get_mut(&n).unwrap().started_once = true;
                logging::event(Level::Info, format_args!("room #{n} started"));
            }
            for i in self.room(id).unwrap().ids() {
                self.users.get_mut(&i).unwrap().has_played = true;
            }
        }
        if mode == Mode::Returning
            && cmd == 253
            && self.room(id).unwrap().players[&id].mode == Mode::Lobby
        {
            let returning_game = self.game(id);
            let room = self.room_mut(id).unwrap();
            room.locked = false;
            for i in room.ids() {
                if let Some(old) = room.player(i).frozen_remote.take() {
                    room.configure(i, old)?;
                    let role = room.role_byte(i);
                    room.send(i, &[role])?;
                }
            }
            for i in self.room(id).unwrap().ids() {
                self.users.get_mut(&i).unwrap().ready = false;
                self.room_mut(i).unwrap().player(i).request_menu = false;
                if let Some((n, pw)) = self.users.get_mut(&i).unwrap().pending_join.take() {
                    if self.games.contains_key(&n)
                        && self.allows(i, n)
                        && (self.games[&n].settings.password.is_empty() || self.games[&n].settings.password == pw)
                    {
                        self.check_join(i, n, &pw);
                    } else {
                        self.say(i, "notice.game_unavailable");
                    }
                }
                if self.users[&i].enhanced {
                    self.view(i, &format!("N{}", self.name(i)));
                }
                if self.game(i).is_none() {
                    self.view(i, "L");
                }
            }
            if let Some(n) = returning_game {
                self.frame_rate(n);
                self.capture_open_room(n)?;
            }
        }
        Ok(len)
    }
    pub fn tick(&mut self, t: Instant) {
        self.tick_reopen(t);
        self.tick_direct(t);
        let Some(cfg) = &self.config else { return };
        for room in self.rooms.values_mut() {
            self.closing.append(&mut room.failed_spectators);
        }
        let (interval, timeout, idle) = (cfg.ping_seconds, cfg.timeout_seconds, cfg.idle_seconds);
        for id in self.users.keys().copied().collect::<Vec<_>>() {
            if self.users[&id].pending_leave {
                self.leave_game(id);
            }
            if self.users[&id]
                .admission
                .as_ref()
                .is_some_and(|a| t.saturating_duration_since(a.3) > Duration::from_secs(10))
            {
                self.users.get_mut(&id).unwrap().admission = None;
                self.say(id, "notice.join_timed_out_use_an_n_client_with_rom_check");
            }
            let safe = self.text_safe(id);
            let u = self.users.get_mut(&id).unwrap();
            if u.awaiting_name {
                if t.saturating_duration_since(u.seen) >= Duration::from_secs(timeout.min(10)) {
                    self.reject(id, &self.message("notice.identification_timed_out", &[]));
                }
                continue;
            }
            if !safe {
                // Legacy transfer barriers read raw bytes and cannot answer a queued probe.
                // Continue enforcing the inactivity deadline throughout the transfer.
                u.probe = None;
            }
            if t.saturating_duration_since(u.seen) >= Duration::from_secs(idle)
                || u.probe.map_or(false, |(_, sent)| {
                    t.saturating_duration_since(sent) >= Duration::from_secs(timeout)
                })
            {
                self.closing.insert(id);
                continue;
            }
            if safe && u.enhanced && u.probe.is_none() && t >= u.next_probe {
                // Keep nonce bytes outside the native 229-255 transfer/barrier markers.
                u.nonce = (u.nonce + 1) & 127;
                let nonce = u.nonce;
                u.probe = Some((nonce, t));
                u.next_probe = t.checked_add(Duration::from_secs(interval)).unwrap_or(t);
                if self.room_mut(id).unwrap().send(id, &[53, nonce]).is_err() {
                    self.closing.insert(id);
                }
            }
            if safe {
                let mail = std::mem::take(&mut self.users.get_mut(&id).unwrap().mail);
                for s in mail {
                    self.tell(id, &s)
                }
            }
        }
    }
}
