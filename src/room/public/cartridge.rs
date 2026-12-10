use super::*;

// Each missing player acknowledges its own offset before the loader sends another block.
const MAX_CART: u32 = 8 * 1024 * 1024 + 512;
impl Server {
    pub(super) fn check_join(&mut self, id: Id, n: u32, password: &str) {
        let cfg = self.config.as_ref().unwrap();
        let ip = self.users[&id].ip;
        if cfg.join_flood_limit != 0 && cfg.join_flood_seconds != 0 && self.role(ip) != 2 {
            let game = self.games.get_mut(&n).unwrap();
            let now = Instant::now();
            let repeat = game.last_join.as_mut().filter(|(address, first, _)| {
                *address == ip && now.duration_since(*first) < Duration::from_secs(cfg.join_flood_seconds)
            });
            if let Some((_, _, count)) = repeat {
                if *count >= cfg.join_flood_limit {
                    if *count == cfg.join_flood_limit {
                        *count = count.saturating_add(1);
                        logging::event(Level::Warn, format_args!("peer {id} hit join flood control for room #{n}"));
                        self.say(id, "notice.join_flood");
                    }
                    return;
                }
                *count += 1;
            } else {
                game.last_join = Some((ip, now, 1));
            }
        }
        let g = &self.games[&n];
        if self.config.as_ref().unwrap().require_rom && self.users[&id].enhanced {
            if let Some(name) = &g.rom {
                let transfer = self.cart_allowed(n) && g.settings.force_rom;
                let wire = format!(
                    "VERIFYROM {} {}",
                    u8::from(transfer),
                    String::from_utf8_lossy(name)
                );
                self.users.get_mut(&id).unwrap().admission =
                    Some((n, g.creator, password.into(), Instant::now()));
                self.view(id, &wire);
                return;
            }
        }
        self.admit(id, n)
    }
    fn admit(&mut self, id: Id, n: u32) {
        if self.games[&n].direct.is_some() {
            self.join_direct(id, n);
            return;
        }
        self.move_lobby(id, Place::Game(n));
        logging::event(Level::Info, format_args!("peer {id} joined room #{n}"));
        let g = &self.games[&n];
        if g.settings.save_seat > 1 && g.settings.save_seat == g.seats.len() {
            self.set_save(n, Some(id));
        }
        self.set_delays(n);
        let spectator = self.games[&n].spectators.contains(&id);
        if !self.users[&id].enhanced {
            self.tell(id, &self.message("reply.joined", &[&n]));
            if spectator {
                self.say(id, "notice.joined_as_spectator");
            }
        }
        if !spectator && self.rooms[&Place::Game(n)].stock_netplay == StockNetplay::Warn
            && self.games[&n].player_count() > STOCK_PLAYER_LIMIT
        {
            for i in self.games[&n].seats.clone() {
                self.say(i, "notice.stock_players_warning");
            }
        }
        if self.games[&n].reopen.open() {
            self.resume_open_room(n);
        }
    }
    pub(super) fn cart_allowed(&self, n: u32) -> bool {
        let policy = &self.config.as_ref().unwrap().rom_policy;
        policy == "all" || policy == "rom_rooms" && self.games[&n].rom.is_some()
    }
    fn cart_send(&mut self, id: Id, body: &[u8]) -> Result<()> {
        let mut wire = vec![58];
        wire.extend_from_slice(&(body.len() as u16).to_le_bytes());
        wire.extend_from_slice(body);
        self.room_mut(id).ok_or("player left")?.send(id, &wire)
    }
    fn request_block(&mut self, loader: Id, seat: usize, offset: u32) -> Result<()> {
        let mut req = vec![b'Q', seat as u8];
        req.extend_from_slice(&offset.to_le_bytes());
        self.cart_send(loader, &req)
    }
    pub(super) fn begin_cart(&mut self, id: Id) -> Result<bool> {
        let n = self.game(id).unwrap();
        let Some(load) = &self.room(id).unwrap().loading else {
            return Ok(false);
        };
        let source = load.initiator;
        if source == id
            || !load.waiting.contains(&id)
            || !self.cart_allowed(n)
            || self.users[&id].cart_offset.is_some()
        {
            return Ok(false);
        }
        let (Some(a), Some(b)) = (self.users[&id].cart_pref, self.users[&source].cart_pref) else {
            return Ok(false);
        };
        if !self.games[&n].settings.force_rom && !(a && b) {
            return Ok(false);
        }
        let seat = self.games[&n].seats.iter().position(|&i| i == id).unwrap();
        self.users.get_mut(&id).unwrap().cart_offset = Some((0, false));
        self.request_block(source, seat, 0)?;
        Ok(true)
    }
    pub(super) fn cart_packet(&mut self, id: Id, data: &[u8]) -> Result<()> {
        if data == b"O" {
            if &self.users[&id].version[..4] == b"138n" {
                self.users.get_mut(&id).unwrap().reopen_capable = true;
            }
            return Ok(());
        }
        if data == b"Y" {
            self.users.get_mut(&id).unwrap().has_played = true;
            return Ok(());
        }
        if let [b'J', ok @ 0..=1] = data {
            let Some((n, creator, pw, _)) = self.users.get_mut(&id).unwrap().admission.take()
            else {
                return Ok(());
            };
            if *ok == 0 {
                self.say(id, "notice.join_cancelled_local_rom_required");
            } else if self.game(id).is_none()
                && self.games.get(&n).is_some_and(|g| {
                    g.creator == creator && (g.settings.password.is_empty() || g.settings.password == pw)
                })
                && self.allows(id, n)
            {
                self.admit(id, n);
            } else {
                self.say(id, "notice.game_unavailable");
            }
            return Ok(());
        }
        if let [b'C', pref @ 0..=1] = data {
            self.users.get_mut(&id).unwrap().cart_pref = Some(*pref != 0);
            return Ok(());
        }
        if let [b'E', mode @ 0..=2, forced @ 0..=1] = data {
            if self.game(id).is_none() {
                self.users.get_mut(&id).unwrap().direct_encryption = Some((*mode, *forced == 1));
            }
            return Ok(());
        }
        let Some(n) = self.game(id) else {
            return Ok(());
        };
        let Some(load) = &self.room(id).unwrap().loading else {
            return Ok(());
        };
        let source = load.initiator;
        match data[0] {
            b'A' if data.len() == 5 && load.waiting.contains(&id) => {
                let off = u32::from_le_bytes(data[1..5].try_into().unwrap());
                if self.users[&id].cart_offset == Some((off, true)) {
                    self.users.get_mut(&id).unwrap().cart_offset = Some((off, false));
                    let seat = self.games[&n].seats.iter().position(|&i| i == id).unwrap();
                    self.request_block(source, seat, off)?;
                }
            }
            b'D' if data.len() >= 10 && id == source => {
                let Some(&dest) = self.games[&n].seats.get(data[1] as usize) else {
                    return Ok(());
                };
                let off = u32::from_le_bytes(data[2..6].try_into().unwrap());
                let total = u32::from_le_bytes(data[6..10].try_into().unwrap());
                if !load.waiting.contains(&dest)
                    || self.users[&dest].cart_offset != Some((off, false))
                {
                    return Ok(());
                }
                let next = off + (data.len() - 10) as u32;
                if total == 0 || total > MAX_CART || next > total || next == off {
                    self.users.get_mut(&dest).unwrap().cart_offset = None;
                    self.room_mut(dest).unwrap().dispatch(dest, &[13])?;
                } else {
                    self.users.get_mut(&dest).unwrap().cart_offset = Some((next, next < total));
                    self.cart_send(dest, data)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
