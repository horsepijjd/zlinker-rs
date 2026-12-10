use super::*;

impl Server {
    pub fn enable_operator(&mut self, enabled: bool) {
        self.operator_events = enabled;
    }
    pub fn roster(&self) {
        println!("op-begin");
        for (&i, u) in &self.users {
            println!(
                "op-user #{} {} | {} | {}",
                u.uid,
                self.name(i),
                self.access(i),
                self.location(i)
            );
        }
        for (&n, g) in &self.games {
            println!(
                "op-game #{} {} | {}/{} | {}",
                n,
                g.name,
                g.player_count(),
                g.settings.max,
                if self.game_started(n) {
                    "STARTED"
                } else {
                    "OPEN"
                }
            );
        }
        println!("op-end");
    }
    pub fn operator_input(&mut self, line: &str) {
        if self.private_mode() {
            return;
        }
        let (cmd, arg) = word(line);
        match cmd.to_ascii_uppercase().as_str() {
            "/J" => {
                let n = arg
                    .trim_start_matches('#')
                    .parse()
                    .ok()
                    .filter(|n| self.games.contains_key(n));
                if let Some(n) = n {
                    self.operator_game = Some(n);
                    self.tell(OPERATOR, &self.message("reply.observing", &[&n]));
                } else {
                    self.say(OPERATOR, "notice.game_not_found");
                }
            }
            "/L" => {
                self.operator_game = None;
                self.say(OPERATOR, "notice.lobby");
            }
            "/R" => self.say(OPERATOR, if self.operator_game.is_some() {
                    "notice.readiness_requires_a_player_seat"
                } else {
                    "notice.you_are_in_the_lobby"
                }),
            "/CREATE" => {
                let (owner, name) = word(arg);
                if let Some(i) = self.target(owner).filter(|i| {
                    !self.users[i].restricted
                        && !self.users[i].awaiting_name
                        && self.game(*i).is_none()
                }) {
                    self.new_game(i, name, None);
                    self.operator_game = self.game(i);
                    self.say(OPERATOR, if self.operator_game.is_some() {
                            "notice.room_created"
                        } else {
                            "notice.could_not_create_room"
                        });
                } else {
                    self.say(OPERATOR, "notice.use_create_lobby_user_room_name");
                }
            }
            "/HELP" | "/G" | "/GAMES" | "/O" | "/OPENGAMES" | "/USERS" | "/U" | "/GAMEINFO" | "/INFO" | "/MSG" | "/LMSG" | "/LME" | "/ME" | "/BRIDGE"
            | "/SAVE" | "/STATE" | "/PW" | "/CON" | "/SAMEDELAY" | "/STARTMODE" | "/ROM" | "/KICK" | "/ROOMBAN" | "/P"
            | "/S" | "/DELAY" | "/IGNORE" | "/LOBBY" | "/STOPGAME" | "/ANNOUNCE"
            | "/ANNOUNCEGAME" | "/ANNOUNCEALL" | "/RESETIDS" | "/BAN" | "/SBAN" | "/SILENCE"
            | "/UNBAN" | "/UNMUTE" | "/BANLIST" | "/VERIFY" | "/UNVERIFY" | "/MOD" | "/UNMOD" => {
                self.command(OPERATOR, cmd, arg)
            }
            _ if cmd.starts_with('/') => {
                self.say(OPERATOR, "notice.unknown_command_or_player_seat_required")
            }
            _ if !cmd.is_empty() => self.broadcast_chat(
                OPERATOR,
                self.operator_game.is_none(),
                line.trim(),
                false,
                false,
            ),
            _ => (),
        }
    }
    pub(super) fn input_chat(&mut self, id: Id, bytes: &[u8]) {
        let raw = String::from_utf8_lossy(bytes);
        let (prefix, body) = if let Some(action) = raw.strip_prefix('*') {
            word(action)
        } else {
            raw.split_once('>').unwrap_or(("", &raw))
        };
        let (cmd, arg) = word(body);
        if cmd.eq_ignore_ascii_case("/NICK") && arg.is_empty() && self.role(self.users[&id].ip) != 2
        {
            self.say(id, "notice.use_nick_name");
            return;
        }
        if cmd.eq_ignore_ascii_case("/ID") || cmd.eq_ignore_ascii_case("/NICK") {
            self.identify(id, arg);
            return;
        }
        // Stock clients announce a local /nick change as an action without a chat delimiter.
        if !raw.contains('>') {
            if let Some((old, new)) = raw.split_once(" IS NOW KNOWN AS ") {
                if self.users[&id].restricted
                    || self.users[&id].name.is_none()
                    || old.eq_ignore_ascii_case(self.name(id))
                {
                    self.identify(id, new);
                }
                return;
            }
        }
        if self.users[&id].restricted {
            self.say(id, "notice.use_nick_name_to_enter");
            return;
        }
        if self.users[&id].name.is_none() && !self.identify(id, prefix) {
            return;
        }
        if !cmd.starts_with('/') {
            if self.muted(id) {
                self.say(id, "notice.you_are_silenced");
                return;
            }
            if self.playing(id) && self.room(id).unwrap().player_chat_closed {
                self.say(id, "notice.player_chat_closed");
            } else {
                self.broadcast_chat(
                    id,
                    self.game(id).is_none(),
                    body,
                    raw.starts_with('*'),
                    false,
                );
            }
            return;
        }
        self.command(id, cmd, arg);
    }
    fn command(&mut self, id: Id, cmd: &str, arg: &str) {
        let (first, rest) = word(arg);
        let c = cmd.to_ascii_uppercase();
        let game = self.game(id);
        let role = if id == OPERATOR {
            2
        } else {
            self.role(self.users[&id].ip)
        };
        if game.is_some_and(|n| self.games[&n].spectators.contains(&id))
            && matches!(c.as_str(), "/CLOSECHAT" | "/OPENCHAT" | "/STOPGAME" | "/R")
        {
            self.say(id, "notice.spectator_read_only");
            return;
        }
        match c.as_str() {
            "/OPEN" => self.open_started_room(id),
            "/SPECTATOR" => {
                let Some(n) = game.filter(|n| self.games[n].creator == id) else {
                    self.say(id, "notice.room_creator_only");
                    return;
                };
                if self.games[&n].direct.is_some() {
                    self.say(id, "notice.spectator_server_room");
                    return;
                }
                let Some(allow) = enabled(arg) else {
                    self.say(id, "notice.spectator_syntax");
                    return;
                };
                self.games.get_mut(&n).unwrap().spectators_allowed = allow;
                self.say(id, if allow { "notice.spectator_on" } else { "notice.spectator_off" });
            }
            "/BRIDGE" => self.bridge_command(id, arg),
            "/OPENCHAT" | "/CLOSECHAT" if self.playing(id) => {
                let closed = c == "/CLOSECHAT";
                let room = self.room_mut(id).unwrap();
                room.player_chat_closed = closed;
                for i in room.ids() {
                    self.say(i, if closed {
                            "notice.player_chat_closed"
                        } else {
                            "notice.player_chat_open"
                        });
                }
            }
            "/GAMEINFO" => {
                if arg.eq_ignore_ascii_case("WINDOW") && id != OPERATOR && self.users[&id].enhanced {
                    if let Some(n) = game.filter(|_| !self.playing(id) && self.text_safe(id)) {
                        self.view(id, "GI");
                        for line in self.game_info(n) {
                            self.view(id, &format!("GI:{line}"));
                        }
                        self.view(id, "GI.");
                    }
                    return;
                }
                let (page, options) = first.parse::<usize>().ok().filter(|_| game.is_some() || rest.starts_with('#'))
                    .map_or((1, arg), |page| (page, rest));
                let (selector, options_rest) = word(options);
                let explicit_room = selector.starts_with('#') || game.is_none() && selector.parse::<u32>().is_ok();
                let n = if explicit_room { selector.trim_start_matches('#').parse().ok() } else { game };
                let fields = if explicit_room { options_rest } else { options };
                if let Some(n) = n.filter(|n| self.games.contains_key(n)) {
                    let lines = self.game_info(n);
                    if explicit_room && game.is_none() && selector == first && !selector.starts_with('#') && fields.is_empty() {
                        // Keep the long-form report for existing lobby clients querying a room ID.
                        for line in lines { self.tell(id, &line); }
                        return;
                    }
                    let codes = "NHVCSPRQTAMBDKE";
                    let fields = fields.to_ascii_uppercase();
                    if fields.len() > 16 || !fields.chars().all(|ch| codes.contains(ch) || ch == 'U') {
                        self.say(id, "notice.gameinfo_fields");
                        return;
                    }
                    let report = if fields.is_empty() { lines } else {
                        fields.chars().flat_map(|ch| {
                            let i = codes.find(ch).unwrap_or(codes.len());
                            let count = if ch == 'U' { lines.len() - i } else { 1 };
                            lines[i..i+count].iter().cloned()
                        }).collect()
                    };
                    let target = if explicit_room { format!(" #{n}") } else { String::new() };
                    let filter = if fields.is_empty() { String::new() } else { format!(" {fields}") };
                    self.report_page(id, "/GAMEINFO", &(target + &filter), page, report);
                } else if arg.is_empty() && id != OPERATOR && self.users[&id].game_mode == GameMode::Chat {
                    self.say(id, "notice.connection_chat");
                } else {
                    self.say(id, if arg.is_empty() {
                            "notice.you_are_in_the_lobby"
                        } else {
                            "notice.game_not_found"
                        });
                }
            }
            "/MYIP" => self.tell(id, &self.message("reply.myip", &[&self.users[&id].ip])),
            "/ROOMS" if id != OPERATOR && self.users[&id].enhanced && game.is_none() => {
                self.view_rooms(id);
                if let Ok(n) = arg.parse::<u32>() {
                    if self.games.contains_key(&n) && !self.playing(id) && self.text_safe(id) {
                        self.view(id, &format!("D{n}"));
                        for line in self.game_info(n).into_iter().skip(1) {
                            self.view(id, &format!(":{line}"));
                        }
                        self.view(id, "d");
                    }
                }
            }
            "/STOPGAME" if role == 2 => {
                if let Some(n) = first
                    .trim_start_matches('#')
                    .parse()
                    .ok()
                    .filter(|n| self.games.contains_key(n))
                {
                    let owner = self.games[&n].creator;
                    for i in self.games[&n].seats.clone() {
                        self.say(i, "notice.game_stopped_by_admin");
                    }
                    self.leave_game(owner);
                    self.tell(id, &self.message("reply.stop_requested", &[&n]));
                } else {
                    self.say(id, "notice.game_not_found");
                }
            }
            "/HELP" => {
                let (page, topic) = first.parse::<usize>().map_or((1, arg), |page| (page, rest));
                if topic.is_empty() {
                    let lines = (1..=16).map(|i| self.message(&format!("help.overview.{i}"), &[])).collect();
                    self.report_page(id, "/HELP", "", page, lines);
                } else {
                    let name = topic.trim_start_matches('/').to_ascii_lowercase();
                    let topic = match name.as_str() {
                        "games" => "g",
                        "opengames" => "o",
                        "id" => "nick",
                        "u" => "users",
                        other => other,
                    };
                    let key = format!("help.{topic}");
                    if let Some(line) = self.private.messages.get(&key).map(str::to_owned) {
                        if (id == OPERATOR || !self.playing(id)) && page == 1 {
                            self.tell(id, &line);
                        } else {
                            self.report_page(id, "/HELP", &format!(" {}", topic.to_ascii_uppercase()), page, vec![line]);
                        }
                    } else {
                        self.say(id, "help.unknown");
                    }
                }
            }
            "/G" | "/GAMES" | "/O" | "/OPENGAMES" => self.list(id, matches!(c.as_str(), "/O" | "/OPENGAMES"), arg),
            "/U" | "/USERS" => {
                let page = if arg.is_empty() { 1 } else { arg.parse().unwrap_or(0) };
                let lines = self.users.iter().filter_map(|(&user, record)| {
                    let name = record.name.as_deref()?;
                    let location = self.game(user).map_or_else(|| "LOBBY".into(), |n| format!("GAME #{n}"));
                    Some(self.message("report.user_list", &[&name, &location]))
                }).collect();
                self.report_page(id, "/U", "", page, lines);
            }
            "/CREATE" => self.new_game(id, arg, None),
            "/J" => {
                if self.broker.creating.contains_key(&id)
                    || self.broker.pairs.values().any(|p| p.guest == id)
                {
                    self.say(id, "notice.direct_connection_check_in_progress");
                    return;
                }
                let Some(n) = first
                    .trim_start_matches('#')
                    .parse()
                    .ok()
                    .filter(|n| self.games.contains_key(n))
                else {
                    self.say(id, "notice.no_such_game");
                    return;
                };
                if game.is_some() || self.room(id).unwrap().locked && !self.playing(id) {
                    self.say(id, "notice.leave_your_room_and_open_the_netplay_box_first");
                    return;
                }
                let p = &self.room(id).unwrap().players[&id];
                let dest = &self.rooms[&Place::Game(n)];
                if dest.stock_netplay == StockNetplay::Block
                    && dest.version == Some(self.users[&id].version)
                    && self.games[&n].player_count() >= STOCK_PLAYER_LIMIT
                {
                    self.say(id, "notice.stock_players_blocked");
                    return;
                }
                if !p.extended && p.pads & (dest.occupied() | dest.disabled_pads()) != 0 {
                    self.say(id, "notice.cannot_join_uncheck_the_occupied_controllers_first");
                    return;
                }
                if !self.allows(id, n)
                    || !self.games[&n].settings.password.is_empty() && self.games[&n].settings.password != rest
                {
                    self.say(id, "notice.cannot_join_check_password_version_transport_and_slots");
                    return;
                }
                if self.playing(id) {
                    self.users.get_mut(&id).unwrap().pending_join = Some((n, rest.into()));
                    self.room_mut(id).unwrap().player(id).request_menu = true;
                    return;
                }
                self.check_join(id, n, rest);
            }
            "/S" => {
                let Some(n) = game else {
                    self.say(id, "notice.no_game_assigned");
                    return;
                };
                let g = &self.games[&n];
                if g.reopen.open() {
                    if g.creator == id {
                        self.resume_open_room(n);
                    } else {
                        self.say(id, "notice.room_creator_only");
                    }
                    return;
                }
                if g.reopen.waiting_for_admission() {
                    self.say(id, "notice.open_capture_pending");
                    return;
                }
                if g.spectators.contains(&id) {
                    self.say(id, "notice.joined_as_spectator");
                    return;
                }
                if g.direct.is_some() {
                    self.say(id, "notice.wait_for_the_direct_peer");
                    return;
                }
                if !g.settings.start_mode.allows(g.creator == id || id == OPERATOR) {
                    self.say(id, "notice.start_blocked_by_room_startmode");
                    return;
                }
                if g.seats.iter().any(|i| {
                        !self.users[i].enhanced
                            || self.config.as_ref().unwrap().ready && !g.spectators.contains(i) && !self.users[i].ready
                    })
                {
                    self.say(id, "notice.start_needs_ready_n_clients");
                    return;
                }
                let Some(rom) = &g.rom else {
                    self.say(id, "notice.no_game_assigned");
                    return;
                };
                if self.start_assigned(n, if id == OPERATOR { g.creator } else { id }, rom.clone()).is_err() {
                    self.say(id, "notice.game_busy");
                }
            }
            "/DELAY" => {
                if let Some(n) = game {
                    let g = &self.games[&n];
                    if self.rooms[&Place::Game(n)].locked
                        || g.settings.same_delay && g.creator != id && id != OPERATOR
                    {
                        self.say(id, "notice.delay_is_locked");
                        return;
                    }
                } else if id == OPERATOR {
                    self.say(id, "notice.select_a_room_first");
                    return;
                }
                let Some(v) = arg.parse::<u8>().ok().filter(|v| (1..=19).contains(v)) else {
                    self.say(id, "notice.use_delay_1_19");
                    return;
                };
                let target = if id == OPERATOR { self.games[&game.unwrap()].creator } else { id };
                let u = self.users.get_mut(&target).unwrap();
                u.delay_chosen = true;
                u.personal_delay = v;
                if let Some(n) = game {
                    self.set_delays(n);
                } else {
                    self.say(id, "notice.session_default_updated");
                }
            }
            "/L" => {
                if game.is_some() {
                    self.leave_game(id)
                } else {
                    self.say(id, "notice.already_in_lobby")
                }
            }
            "/MSG" | "/IGNORE" | "/INFO" => {
                let Some(other) = self.target(first) else {
                    self.say(id, "notice.user_not_found");
                    return;
                };
                if c == "/INFO" {
                    let u = &self.users[&other];
                    let ping = if u.enhanced {
                        let text = u.ping.map_or_else(|| self.message("reply.ping_pending", &[]),
                            |ms| self.message("reply.ping_ms", &[&ms]));
                        format!(" {text}")
                    } else { String::new() };
                    let uid = if role >= 1 { format!(" {}", self.message("reply.user_id", &[&u.uid])) } else { String::new() };
                    let address = if role == 2 { format!(" {}", u.ip) } else { String::new() };
                    let mut s = self.message("reply.user", &[&self.name(other), &version_label(&u.version),
                        &if u.udp { "UDP" } else { "TCP" }, &ping, &uid, &address]);
                    if let Some(encryption) = self.connection_encryption.get(&other) {
                        s.push_str(&format!(" ENCRYPTION {encryption}"));
                    }
                    let access = self.access(other);
                    let location = self.location(other);
                    let access = self.message("reply.access", &[&access, &location]);
                    if id != OPERATOR && self.playing(id) || !rest.is_empty() {
                        let page = if rest.is_empty() { 1 } else { rest.parse().unwrap_or(0) };
                        self.report_page(id, &format!("/INFO {first}"), "", page, vec![s, access]);
                    } else {
                        self.tell(id, &s);
                        self.tell(id, &access);
                    }
                } else if c == "/IGNORE" {
                    let max = self.config.as_ref().unwrap().ignores;
                    let ignored = if id == OPERATOR {
                        &mut self.operator_ignored
                    } else {
                        &mut self.users.get_mut(&id).unwrap().ignored
                    };
                    let s = if ignored.remove(&other) {
                        "notice.unignored"
                    } else if ignored.len() >= max {
                        "notice.ignore_limit_reached"
                    } else {
                        ignored.insert(other);
                        "notice.ignored"
                    };
                    self.say(id, s);
                } else if self.muted(id) {
                    self.say(id, "notice.you_are_silenced_2")
                } else if !self.users[&other].restricted
                    && !self.users[&other].awaiting_name
                    && !self.users[&other].ignored.contains(&id)
                    && !rest.is_empty()
                    && self.chat_allowed(id, game.is_none(), rest)
                {
                    self.tell(other, &self.message("reply.private_message", &[&self.name(id), &rest]));
                }
            }
            "/MODE" if id != OPERATOR => {
                if game.is_some() {
                    self.say(id, "notice.set_mode_in_the_lobby");
                } else if self.broker.creating.contains_key(&id)
                    || self.broker.pairs.values().any(|p| p.guest == id)
                {
                    self.say(id, "notice.wait_for_the_connection_check");
                } else if let Some(mode) = GameMode::parse(arg) {
                    let u = &self.users[&id];
                    if !self.config.as_ref().unwrap().mode_allowed(mode) {
                        self.say(id, "notice.game_mode_disabled_by_server");
                    } else if mode.direct().is_some() && (u.has_played || self.playing(id)) {
                        self.say(id, "notice.restart_zsnes_to_create_a_direct_game");
                    } else if mode.direct().is_some() && u.cart_pref.is_none() {
                        self.say(id, "notice.direct_mode_requires_an_updated_n_client");
                    } else {
                        self.users.get_mut(&id).unwrap().game_mode = mode;
                        self.announce_mode(id);
                        let text = match mode.direct() {
                            Some((_, port)) => self.message("reply.direct_mode", &[&mode.name(), &port]),
                            None => self.message("reply.mode", &[&mode.name()]),
                        };
                        self.tell(id, &text);
                    }
                } else {
                    self.say(id, "notice.use_mode_normal_chat_tcp_port_or_udp_port");
                }
            }
            "/LOBBY" => {
                if let Some(v) = enabled(arg) {
                    if id == OPERATOR {
                        self.operator_room_only = !v;
                    } else {
                        self.users.get_mut(&id).unwrap().p2p = !v;
                    }
                    self.say(id, if v {
                            "notice.lobby_chat_enabled"
                        } else {
                            "notice.room_chat_only"
                        })
                } else {
                    self.say(id, "notice.lobby_on_or_off")
                }
            }
            "/LMSG" | "/LME" | "/ME" => {
                if !self.muted(id) {
                    self.broadcast_chat(
                        id,
                        c != "/ME" || game.is_none(),
                        arg,
                        c != "/LMSG",
                        c != "/LMSG",
                    )
                }
            }
            "/R" => {
                if let Some(n) = game.filter(|_| self.config.as_ref().unwrap().ready) {
                    let u = self.users.get_mut(&id).unwrap();
                    u.ready = !u.ready;
                    let ready = u.ready;
                    let msg = self.message(if ready { "reply.ready" } else { "reply.not_ready" }, &[&self.name(id)]);
                    for i in self.games[&n].seats.clone() {
                        self.tell(i, &msg)
                    }
                } else {
                    self.say(id, if game.is_some() {
                            "notice.readiness_is_disabled"
                        } else {
                            "notice.you_are_in_the_lobby"
                        })
                }
            }
            "/P" | "/KICK" | "/SAVE" | "/STATE" | "/PW" | "/SAMEDELAY" | "/CON" | "/ROOMBAN" | "/ROM" | "/STARTMODE" => {
                self.room_command(id, &c, arg)
            }
            "/BAN" if game.is_some() && role == 0 => self.room_command(id, "/ROOMBAN", arg),
            "/ANNOUNCE" | "/ANNOUNCEALL" | "/ANNOUNCEGAME" => {
                if role < 2 && !(role == 1 && self.config.as_ref().unwrap().mod_announce) {
                    self.say(id, "notice.permission_denied");
                    return;
                }
                let (ids, msg) = if c == "/ANNOUNCEGAME" {
                    let Some(g) = first.parse().ok().and_then(|n| self.games.get(&n)) else {
                        self.say(id, "notice.game_not_found");
                        return;
                    };
                    (g.seats.clone(), rest)
                } else {
                    (
                        self.users
                            .keys()
                            .filter(|&&i| {
                                c == "/ANNOUNCEALL" || self.game(i).is_none() || !self.users[&i].p2p
                            })
                            .copied()
                            .collect(),
                        arg,
                    )
                };
                if self.operator_events && (id == OPERATOR || c != "/ANNOUNCEGAME") {
                    Self::operator_chat(msg);
                }
                for i in ids {
                    self.tell(i, msg)
                }
            }
            "/RESETIDS" if role == 2 => {
                self.next_user = 0;
                self.next_game = 0;
                self.say(id, "notice.id_counters_reset")
            }
            "/BAN" | "/SBAN" | "/SILENCE" | "/UNBAN" | "/UNMUTE" | "/BANLIST" | "/VERIFY"
            | "/UNVERIFY" | "/MOD" | "/UNMOD" => self.moderate(id, &c, first, rest),
            _ => self.say(id, "notice.unknown_or_unavailable_command"),
        }
    }
    // Every client acknowledges the same ROM before the existing SRAM/checksum barrier.
    pub(super) fn start_assigned(&mut self, n: u32, id: Id, rom: Vec<u8>) -> Result<()> {
        let r = self.rooms.get_mut(&Place::Game(n)).unwrap();
        if r.locked || r.players.values().any(|p| p.joining.is_some()) {
            return Err("room busy");
        }
        let mut request = vec![57];
        request.extend_from_slice(&rom);
        request.push(0);
        if r.players
            .values()
            .any(|p| p.output.len() + request.len() > MAX_QUEUE)
        {
            return Err("slow receiver");
        }
        r.locked = true;
        r.loading = Some(RomLoad {
            initiator: id,
            waiting: r.ids(),
            failed: false,
        });
        r.broadcast(None, &request)
    }
    pub(super) fn muted(&self, id: Id) -> bool {
        id != OPERATOR
            && self
                .acl
                .mutes
                .get(&self.users[&id].ip)
                .map_or(false, |r| r.until > now())
    }
    fn room_command(&mut self, id: Id, command: &str, arg: &str) {
        let game = self.game(id);
        if matches!(command, "/KICK" | "/ROOMBAN") {
            if let Some(n) = game.filter(|n| self.games[n].creator == id || id == OPERATOR) {
                let Some(other) = self.target(arg).filter(|&i| i != id && self.game(i) == Some(n)) else {
                    self.say(id, "notice.room_member_not_found");
                    return;
                };
                if command == "/ROOMBAN" {
                    self.games.get_mut(&n).unwrap().banned.insert(self.users[&other].ip);
                }
                self.say(other, if command == "/ROOMBAN" { "notice.banned_from_this_room" } else { "notice.kicked_from_this_room" });
                self.leave_game(other);
            } else {
                self.say(id, "notice.room_creator_only");
            }
            return;
        }

        let mut settings = if let Some(n) = game {
            let g = &self.games[&n];
            if g.creator != id && id != OPERATOR {
                self.say(id, "notice.room_creator_only");
                return;
            }
            if self.rooms[&Place::Game(n)].locked {
                self.say(id, "notice.change_settings_before_start");
                return;
            }
            if g.direct.is_some() && matches!(command, "/P" | "/CON") {
                self.say(id, "notice.direct_games_use_two_players_and_the_selected_transport");
                return;
            }
            g.settings.clone()
        } else if let Some(user) = self.users.get(&id) {
            user.room_defaults.clone()
        } else {
            self.say(id, "notice.select_a_room_first");
            return;
        };
        if let Err(message) = settings.set(command, arg) {
            self.say(id, match message {
                "USE /ROM ON OR OFF" => "notice.rom_syntax",
                "USE /STARTMODE HOST, ANY OR NONE" => "notice.startmode_syntax",
                "USE /SAVE SEAT (1-5) OR NONE" => "notice.use_save_seat_1_5_or_none",
                _ => "notice.invalid_or_disabled_room_setting",
            });
            return;
        }
        let warn_players = if command == "/P" && settings.max > STOCK_PLAYER_LIMIT {
            let place = game.map_or(Place::Solo(id), Place::Game);
            match self.rooms[&place].stock_netplay {
                StockNetplay::Block => {
                    self.say(id, "notice.stock_players_blocked");
                    return;
                }
                StockNetplay::Warn => true,
                StockNetplay::Off => false,
            }
        } else {
            false
        };
        let cfg = self.config.as_ref().unwrap();
        if command == "/STATE" && cfg.no_states && settings.states != "NONE" {
            self.say(id, "notice.invalid_or_disabled_room_setting");
            return;
        }
        if command == "/ROM" && settings.force_rom &&
            (cfg.rom_policy == "off" || game.is_some_and(|n| !self.cart_allowed(n))) {
            self.say(id, "notice.rom_transfer_disabled_by_server");
            return;
        }
        if let Some(n) = game {
            let seats = &self.games[&n].seats;
            if command == "/P" && settings.max < self.games[&n].player_count() {
                self.say(id, "notice.invalid_or_disabled_room_setting");
                return;
            }
            if command == "/SAMEDELAY" && !settings.same_delay && seats.iter().any(|i| !self.users[i].enhanced) {
                self.say(id, "notice.individual_delay_requires_n_clients");
                return;
            }
            if command == "/SAVE" && settings.save_seat > seats.len() {
                self.say(id, "notice.use_save_seat_1_5_or_none");
                return;
            }
            let save = settings.save_seat.checked_sub(1).and_then(|i| seats.get(i)).copied();
            let rom = settings.force_rom;
            self.games.get_mut(&n).unwrap().settings = settings;
            match command {
                "/SAVE" => self.set_save(n, save),
                "/SAMEDELAY" => self.set_delays(n),
                "/ROM" => {
                    self.say(id, if rom { "notice.rom_transfer_on" } else { "notice.rom_transfer_off" });
                    return;
                }
                _ => {}
            }
            self.say(id, "notice.room_updated");
        } else {
            self.users.get_mut(&id).unwrap().room_defaults = settings;
            self.say(id, "notice.session_default_updated");
        }
        if warn_players {
            self.say(id, "notice.stock_players_warning");
        }
    }
    pub(super) fn set_save(&mut self, n: u32, owner: Option<Id>) {
        let r = self.rooms.get_mut(&Place::Game(n)).unwrap();
        r.owner = owner.filter(|id| !r.players[id].spectator);
        for i in r.ids() {
            let role = r.role_byte(i);
            if r.send(i, &[role]).is_err() {
                self.closing.insert(i);
            }
        }
    }
    pub(super) fn set_delays(&mut self, n: u32) {
        let g = &self.games[&n];
        let r = self.rooms.get_mut(&Place::Game(n)).unwrap();
        let base = if g.settings.same_delay {
            self.users[&g.creator].personal_delay
        } else {
            1
        };
        r.latency = Some(base);
        for i in &g.seats {
            let delay = self.users[i].personal_delay;
            let sent = if self.users[i].enhanced {
                r.send(*i, &[54, base, if g.settings.same_delay { base } else { delay }])
            } else {
                r.send(*i, &[20, base])
            };
            if sent.is_err() {
                self.closing.insert(*i);
            }
        }
    }
    fn moderate(&mut self, id: Id, c: &str, first: &str, rest: &str) {
        let ip = self.users.get(&id).map_or(IpAddr::from([0; 4]), |u| u.ip);
        let role = if id == OPERATOR { 2 } else { self.role(ip) };
        let cfg = self.config.as_ref().unwrap();
        if role == 0 && cfg.self_verify && matches!(c, "/VERIFY" | "/UNVERIFY") {
            let name = self.name(id).to_owned();
            if (!first.is_empty() && !first.eq_ignore_ascii_case(&name)) || !rest.is_empty() || !valid_name(&name) {
                self.say(id, "notice.verify_self_only");
                return;
            }
            let mut acl = self.acl.clone();
            acl.self_verified.retain(|&owner, (nick, seen)| self.self_reservation_active(owner, nick, *seen));
            if c == "/VERIFY" {
                if acl.verified.contains_key(&name) || acl.self_verified.get(&ip).is_some_and(|(nick, _)| *nick != name) {
                    self.say(id, "notice.verify_self_limit");
                    return;
                }
                acl.self_verified.insert(ip, (name, now()));
            } else if !acl.self_verified.get(&ip).is_some_and(|(nick, _)| *nick == name) {
                self.say(id, "notice.verify_self_missing");
                return;
            } else {
                acl.self_verified.remove(&ip);
            }
            if self.update_acl(acl) {
                self.say(id, if c == "/VERIFY" { "notice.verify_self_saved" } else { "notice.verify_self_removed" });
            } else {
                self.say(id, "notice.could_not_save_moderation_state");
            }
            return;
        }
        if role == 0
            || role < 2
                && (matches!(c, "/MOD" | "/UNMOD")
                    || matches!(c, "/VERIFY" | "/UNVERIFY") && !cfg.mod_verify)
            || c == "/SILENCE" && !cfg.silence
        {
            self.say(id, "notice.permission_denied");
            return;
        }
        if c == "/BANLIST" {
            let mut lines = Vec::new();
            for (kind, map) in [("BAN", &self.acl.bans), ("MUTE", &self.acl.mutes)] {
                for (addr, r) in map {
                    if r.until > now() && (role == 2 || r.by == ip) {
                        lines.push(self.message("reply.restriction", &[
                            &kind,
                            &r.name,
                            &if r.until == u64::MAX {
                                self.message("reply.permanent", &[])
                            } else {
                                self.message("reply.restriction_remaining", &[&(r.until - now().min(r.until))])
                            },
                            &if role == 2 {
                                addr.to_string()
                            } else {
                                String::new()
                            },
                        ]))
                    }
                }
            }
            lines.insert(0, self.message("notice.restrictions", &[]));
            let page = if first.is_empty() { 1 } else { first.parse().unwrap_or(0) };
            self.report_page(id, "/BANLIST", "", page, lines);
            return;
        }
        let mut a = self.acl.clone();
        let mut kick = None;
        let target = self.target(first);
        let name = first.to_ascii_uppercase();
        if matches!(c, "/VERIFY" | "/UNVERIFY") {
            if role < 2 && target.map_or(false, |i| self.role(self.users[&i].ip) >= role) {
                self.say(id, "notice.protected_identity");
                return;
            }
            if !valid_name(&name) {
                self.say(id, "notice.invalid_name");
                return;
            }
            let mut ips = Vec::new();
            for s in rest.split_whitespace() {
                match s.parse::<IpAddr>() {
                    Ok(v) => ips.push(v),
                    Err(_) => {
                        self.say(id, "notice.invalid_ip");
                        return;
                    }
                }
            }
            if c == "/VERIFY" && ips.is_empty() {
                if let Some(i) = target {
                    ips.push(self.users[&i].ip)
                } else {
                    self.say(id, "notice.supply_an_ip_for_an_offline_user");
                    return;
                }
            }
            let set = a.verified.entry(name.clone()).or_default();
            if role < 2
                && set
                    .iter()
                    .chain(ips.iter())
                    .any(|addr| self.role(*addr) >= role)
            {
                self.say(id, "notice.protected_identity");
                return;
            }
            if c == "/VERIFY" || ips.is_empty() {
                a.self_verified.retain(|_, (nick, _)| nick != &name);
            }
            if c == "/VERIFY" {
                set.extend(ips);
            } else if ips.is_empty() {
                set.clear()
            } else {
                for addr in ips {
                    set.remove(&addr);
                }
            }
            if set.is_empty() {
                a.verified.remove(&name);
            } else if let Some(i) = target {
                if !set.contains(&self.users[&i].ip) {
                    kick = Some(self.users[&i].ip)
                }
            }
        } else if matches!(c, "/UNBAN" | "/UNMUTE") {
            let restrictions = if c == "/UNBAN" {
                &mut a.bans
            } else {
                &mut a.mutes
            };
            let before = restrictions.len();
            restrictions.retain(|addr, r| {
                !(r.name == name || addr.to_string() == first) || !(role == 2 || r.by == ip)
            });
            if restrictions.len() == before {
                self.say(id, "notice.no_matching_restriction");
                return;
            }
        } else {
            let Some(addr) = target.map(|i| self.users[&i].ip).or_else(|| {
                if c == "/UNMOD" {
                    first.parse().ok()
                } else {
                    None
                }
            }) else {
                self.say(id, "notice.user_not_found");
                return;
            };
            if self.role(addr) >= role {
                self.say(id, "notice.protected_user");
                return;
            }
            if c == "/MOD" {
                a.mods.insert(addr);
            } else if c == "/UNMOD" {
                a.mods.remove(&addr);
            } else {
                let previous = if c == "/SILENCE" {
                    a.mutes.get(&addr)
                } else {
                    a.bans.get(&addr)
                };
                if role < 2 && previous.map_or(false, |r| r.until > now() && r.by != ip) {
                    self.say(id, "notice.restriction_belongs_to_another_moderator");
                    return;
                }
                let Some(seconds) = duration(rest) else {
                    self.say(id, "notice.invalid_duration");
                    return;
                };
                if role == 1 && seconds > cfg.mod_ban_seconds {
                    self.say(id, "notice.exceeds_moderator_limit");
                    return;
                }
                let r = Restriction {
                    name: self.name(target.unwrap()).into(),
                    by: ip,
                    until: now().saturating_add(seconds),
                };
                if c == "/SILENCE" {
                    a.mutes.insert(addr, r);
                } else {
                    if seconds != 0 {
                        a.bans.insert(addr, r);
                    }
                    kick = Some(addr);
                }
            }
        }
        if let Some(path) = &cfg.state {
            if a.save(path).is_err() {
                self.say(id, "notice.could_not_save_moderation_state");
                return;
            }
        }
        self.acl = a;
        logging::event(Level::Info, format_args!("moderation peer {id} applied {c}"));
        if let Some(addr) = kick {
            let affected: Vec<_> = self
                .users
                .iter()
                .filter(|(_, u)| u.ip == addr)
                .map(|(&i, _)| i)
                .collect();
            for i in affected {
                self.reject(i, &self.message(if self.acl.bans.contains_key(&addr) {
                        "notice.banned_from_server"
                    } else {
                        "notice.kicked_from_server"
                    }, &[]));
            }
        }
        self.say(id, "notice.done");
    }
}
fn duration(s: &str) -> Option<u64> {
    if s.is_empty() || s == "-1" {
        return Some(u64::MAX);
    }
    let text = s.to_ascii_uppercase();
    let (n, f) = match text.as_bytes().last()? {
        b'M' => (&text[..text.len() - 1], 60),
        b'H' => (&text[..text.len() - 1], 3600),
        b'D' => (&text[..text.len() - 1], 86400),
        _ => (text.as_str(), 1),
    };
    n.parse::<u64>().ok()?.checked_mul(f)
}
