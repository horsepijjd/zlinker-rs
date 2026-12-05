use super::{Id, Server, OPERATOR};
use crate::matterbridge::{Access, Bridge, Message};

impl Server {
    pub fn set_matterbridge(&mut self, bridge: Option<Bridge>) {
        self.matterbridge = bridge;
    }

    fn bridge_access(&self, id: Id) -> Access {
        if id == OPERATOR {
            return Access::Admin;
        }
        match self.access(id) {
            "ADMIN" => Access::Admin,
            "MOD" => Access::Mod,
            "VERIFIED" => Access::Verified,
            _ => Access::All,
        }
    }

    fn bridge_allowed(&self, id: Id, game: Option<u32>) -> bool {
        let minimum = game.map_or(Access::Admin, |_| {
            self.config.as_ref().unwrap().matterbridge.room_access
        });
        self.matterbridge.is_some() && self.bridge_access(id) >= minimum && !self.muted(id)
    }

    fn bridge_gateway(&self, game: Option<u32>) -> Option<&str> {
        match game {
            Some(n) => self.games.get(&n)?.bridge_gateway.as_deref(),
            None => self.lobby_gateway.as_deref(),
        }
    }

    fn bridge_all_chat(&self, game: Option<u32>) -> bool {
        game.and_then(|n| self.games.get(&n))
            .is_some_and(|game| game.bridge_all_chat)
    }

    pub(super) fn announce_bridge(&mut self, id: Id) {
        let game = self.game(id);
        if game.is_some() || self.bridge_allowed(id, game) {
            if let Some(gateway) = self.bridge_gateway(game) {
                self.tell(id, &self.message("reply.bridge_connected", &[&gateway]));
                if self.bridge_all_chat(game) {
                    self.say(id, "notice.bridge_all_on");
                }
            }
        }
    }

    pub(super) fn bridge_command(&mut self, id: Id, arg: &str) {
        let game = self.game(id);
        if self.matterbridge.is_none() {
            self.say(id, "notice.bridge_disabled");
            return;
        }
        if !self.bridge_allowed(id, game) {
            self.say(id, "notice.bridge_denied");
            return;
        }
        let (subcommand, value) = super::word(arg);
        if arg.is_empty() || subcommand.eq_ignore_ascii_case("PAGE") && !value.is_empty() {
            let page = if arg.is_empty() { 1 } else { value.parse().unwrap_or(0) };
            let current = self.bridge_gateway(game).unwrap_or("OFF");
            let mut lines = vec![self.message("reply.bridge_status", &[&current])];
            for gateway in self.config.as_ref().unwrap().matterbridge.gateways.clone() {
                lines.push(format!("/BRIDGE {gateway}"));
            }
            lines.push(self.message("notice.bridge_off_syntax", &[]));
            if game.is_some() {
                let mode = if self.bridge_all_chat(game) {
                    "ON"
                } else {
                    "OFF"
                };
                lines.push(self.message("reply.bridge_all_status", &[&mode]));
            }
            self.report_page(id, "/BRIDGE PAGE", "", page, lines);
            return;
        }
        if subcommand.eq_ignore_ascii_case("ALL") && !value.is_empty() {
            let Some(n) = game.filter(|_| self.bridge_gateway(game).is_some()) else {
                self.say(id, "notice.bridge_all_requires_linked_room");
                return;
            };
            let Some(all_chat) = super::enabled(value) else {
                self.say(id, "notice.bridge_all_syntax");
                return;
            };
            self.games.get_mut(&n).unwrap().bridge_all_chat = all_chat;
            let key = if all_chat {
                "notice.bridge_all_on"
            } else {
                "notice.bridge_all_off"
            };
            let notice = self.message(key, &[]);
            self.deliver_bridge_chat(game, &notice);
            return;
        }
        let gateway = if arg.eq_ignore_ascii_case("OFF") {
            None
        } else {
            let Some(gateway) = self
                .config
                .as_ref()
                .unwrap()
                .matterbridge
                .gateways
                .iter()
                .find(|name| name.eq_ignore_ascii_case(arg))
                .cloned()
            else {
                self.say(id, "notice.bridge_unknown_gateway");
                return;
            };
            Some(gateway)
        };
        let notice = match &gateway {
            Some(name) => self.message("reply.bridge_connected", &[&name]),
            None => self.message("notice.bridge_disconnected", &[]),
        };
        if let Some(n) = game {
            let room = self.games.get_mut(&n).unwrap();
            if room.bridge_gateway != gateway {
                room.bridge_all_chat = false;
            }
            room.bridge_gateway = gateway;
        } else {
            self.lobby_gateway = gateway;
        }
        self.deliver_bridge_chat(game, &notice);
        if self.bridge_all_chat(game) {
            let notice = self.message("notice.bridge_all_on", &[]);
            self.deliver_bridge_chat(game, &notice);
        }
    }

    pub(super) fn publish_bridge_chat(&self, id: Id, lobby: bool, text: &str, action: bool) {
        let game = if lobby { None } else { self.game(id) };
        if !(self.bridge_allowed(id, game) || (self.bridge_all_chat(game) && !self.muted(id)))
            || (self.playing(id) && self.room(id).is_some_and(|room| room.player_chat_closed))
        {
            return;
        }
        if let (Some(bridge), Some(gateway)) = (&self.matterbridge, self.bridge_gateway(game)) {
            let text = if action {
                format!("* {text}")
            } else {
                text.to_owned()
            };
            let _ =
                bridge
                    .outgoing
                    .try_send(Message::new(gateway.into(), self.name(id).into(), text));
        }
    }

    pub fn poll_matterbridge(&mut self) {
        for _ in 0..64 {
            let Some(message) = self
                .matterbridge
                .as_ref()
                .and_then(|bridge| bridge.incoming.try_recv().ok())
            else {
                break;
            };
            let username: String = message.username.chars().take(32).collect();
            let text: String = message.text.chars().take(200).collect();
            let line = format!("[MB] {username}> {text}");
            if self.bridge_gateway(None) == Some(&message.gateway) {
                self.deliver_bridge_chat(None, &line);
            }
            let rooms: Vec<_> = self
                .games
                .iter()
                .filter(|(_, game)| game.bridge_gateway.as_deref() == Some(&message.gateway))
                .map(|(&n, _)| n)
                .collect();
            for n in rooms {
                if !self.rooms[&super::Place::Game(n)].player_chat_closed {
                    self.deliver_bridge_chat(Some(n), &line);
                }
            }
        }
    }

    fn deliver_bridge_chat(&mut self, game: Option<u32>, line: &str) {
        let recipients: Vec<_> = self
            .users
            .iter()
            .filter(|(&id, user)| {
                self.game(id) == game
                    && !user.awaiting_name
                    && !user.restricted
                    && (game.is_some() || self.bridge_access(id) == Access::Admin)
            })
            .map(|(&id, _)| id)
            .collect();
        for id in recipients {
            self.tell(id, line);
        }
        if self.operator_game == game {
            self.tell(OPERATOR, line);
        }
    }
}
