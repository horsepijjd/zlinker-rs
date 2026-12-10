use super::*;
#[test]
fn original_names_and_rename_announcements() {
    let mut s = setup(3);
    for name in ["a", "9", "_-^=+[]", "AbC123-[]", "UNKNOWN"] {
        assert!(valid_name(name));
    }
    for name in ["", "TENLETTERS", "A B", "A.B", "A/B", "É"] {
        assert!(!valid_name(name));
    }
    cmd(&mut s, 1, "/NiCk abc123-[]");
    assert_eq!(s.name(1), "ABC123-[]");
    let notice = drain(&mut s, 2);
    assert!(notice.contains("P1 IS NOW KNOWN AS ABC123-[]"));
    assert!(!notice.to_ascii_uppercase().contains("/NICK"));
    cmd(&mut s, 0, "/VERIFY ABCDEFGHIJ 10.0.0.3");
    assert!(!s.acl.verified.contains_key("ABCDEFGHIJ"));
    let addr = "10.9.0.1:2000".parse().unwrap();
    s.connect(9, addr, false);
    s.receive(9, b"ID\xde138n\x01F").unwrap();
    assert_eq!(s.receive(9, b"ABCDEFGHIJ"), Ok(0));
    s.receive(9, b"ABCDEFGHIJ\0").unwrap();
    assert!(s.users[&9].restricted);
    cmd(&mut s, 9, "/nick r");
    assert!(!s.users[&9].restricted);
    add(&mut s, 10, false);
    s.receive(10, b"\x02TOOLONG123>HELLO\0").unwrap();
    assert!(s.users[&10].restricted);
    s.receive(10, b"\x02TOOLONG123 IS NOW KNOWN AS SHORT\0")
        .unwrap();
    assert_eq!(s.name(10), "SHORT");
    cmd(&mut s, 10, "/NICK abc123-[]");
    assert!(s.closing.contains(&10));
}

#[test]
fn lobby_reports_role_members_and_readiness_without_command_echo() {
    let mut s = setup(3);
    cmd(&mut s, 0, "/MOD P1");
    cmd(&mut s, 0, "/VERIFY P2");
    assert_eq!(s.access(0), "ADMIN");
    assert_eq!(s.access(1), "MOD");
    assert_eq!(s.access(2), "VERIFIED");
    cmd(&mut s, 0, "/CREATE CARTRIDGE");
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 0, "/PW SECRET");
    cmd(&mut s, 1, "/GAMEINFO");
    let mut info = drain(&mut s, 1);
    assert!(info.contains("PAGE 1/3: /GAMEINFO 2"));
    for page in [2, 3] {
        cmd(&mut s, 1, &format!("/GAMEINFO {page}"));
        info.push_str(&drain(&mut s, 1));
    }
    for field in [
        "GAME #0 CARTRIDGE",
        "1.38n",
        "PASSWORD YES",
        "P1 P0",
        "P2 P1",
        "STATES ON",
        "SAVE P0",
    ] {
        assert!(info.contains(field), "{info}");
    }
    assert!(!info.contains("SECRET"));
    cmd(&mut s, 2, "/GAMEINFO 0");
    assert!(drain(&mut s, 2).contains("P2 P1"));
    cmd(&mut s, 2, "/INFO P1");
    assert!(drain(&mut s, 2).contains("ACCESS MOD | GAME #0 CARTRIDGE"));
    cmd(&mut s, 0, "/INFO P2");
    assert!(drain(&mut s, 0).contains("ACCESS VERIFIED | LOBBY"));
    cmd(&mut s, 1, "/R");
    assert!(drain(&mut s, 1).contains("READINESS IS DISABLED\0"));
    cmd(&mut s, 2, "/R");
    assert!(drain(&mut s, 2).contains("YOU ARE IN THE LOBBY\0"));
    cmd(&mut s, 1, "/LMSG HI");
    assert!(drain(&mut s, 2).contains("P1>HI\0"));
    cmd(&mut s, 1, "/MSG P2 HELLO");
    assert!(drain(&mut s, 2).contains("P1>HELLO\0"));
    s.config.as_mut().unwrap().motd = "WELCOME TEST".into();
    s.connect(7, "10.1.1.1:10".parse().unwrap(), false);
    s.receive(7, b"ID\xde138n\x01F").unwrap();
    s.receive(7, b"SEVEN\0").unwrap();
    let greeting = drain(&mut s, 7);
    assert!(greeting.contains("WELCOME TEST") && greeting.contains("+0\tCARTRIDGE"));
    assert!(!greeting.contains("GAMES:\0") && !greeting.contains("NO MATCHING GAMES"));
}

#[test]
fn stock_controller_conflicts_prevent_entry_and_enhanced_joins_assign_a_free_pad() {
    let mut s = setup(2);
    add(&mut s, 2, false);
    add(&mut s, 3, false);
    cmd(&mut s, 2, "/CREATE STOCK");
    assert!(drain(&mut s, 2).contains("CREATED #0 STOCK"));
    cmd(&mut s, 3, "/J 0");
    assert!(drain(&mut s, 3).contains("UNCHECK THE OCCUPIED CONTROLLERS"));
    assert_eq!(s.game(3), None);
    cmd(&mut s, 3, "/O");
    assert!(drain(&mut s, 3).contains("NO MATCHING GAMES"));
    s.receive(3, &[4]).unwrap(); // release pad 2
    s.receive(3, &[5]).unwrap(); // select pad 3
    s.receive(3, &[7]).unwrap(); // and pad 5
    cmd(&mut s, 3, "/J 0");
    assert_eq!(s.game(3), Some(0));
    assert!(drain(&mut s, 3).contains("JOINED #0"));
    assert!(s
        .game_info(0)
        .iter()
        .any(|l| l.starts_with("P2 P3 ") && l.ends_with("PADS 3,5")));
    s.receive(0, &[5]).unwrap(); // extra solo pad
    cmd(&mut s, 0, "/CREATE ENHANCED");
    assert_eq!(s.room(0).unwrap().players[&0].pads, 1);
    let created = drain(&mut s, 0);
    assert!(created.contains("\x38J\0") && !created.contains("CREATED #"));
    cmd(&mut s, 1, "/J 1");
    assert_eq!(s.room(1).unwrap().players[&1].pads, 2);
    let joined = drain(&mut s, 1);
    assert!(joined.contains("\x38J\0") && !joined.contains("JOINED #"));
}

#[test]
fn stock_block_caps_active_players_and_requires_clearing_both_late_pads() {
    let mut s = setup(0);
    s.config.as_mut().unwrap().stock_netplay = StockNetplay::Block;
    for id in 0..4 {
        add(&mut s, id, false);
    }
    cmd(&mut s, 0, "/CREATE STOCK");
    assert_eq!(s.games[&0].settings.max, 3);
    cmd(&mut s, 0, "/P 5");
    assert!(drain(&mut s, 0).contains("YOUR VERSION OF ZSNES, EACH ROOM CAN HAVE UP TO 3 PLAYERS"));
    assert_eq!(s.games[&0].settings.max, 3);

    for (id, pad) in [(1, 3), (2, 5)] {
        s.receive(id, &[4]).unwrap();
        s.receive(id, &[pad]).unwrap();
        cmd(&mut s, id, "/J 0");
        assert_eq!(s.game(id), Some(0));
    }
    s.receive(3, &[4]).unwrap();
    cmd(&mut s, 3, "/J 0");
    assert_eq!(s.game(3), None);
    assert!(drain(&mut s, 3).contains("YOUR VERSION OF ZSNES, EACH ROOM CAN HAVE UP TO 3 PLAYERS"));
    assert_eq!(s.games[&0].player_count(), 3);
    assert!(!s.master_report().contains("STOCK"));

    for pad in [6, 7] {
        s.receive(1, &[pad]).unwrap();
        assert!(drain(&mut s, 1).contains("UNCHECK CONTROLLERS 4 AND 5"));
    }
    assert_eq!(s.room(0).unwrap().occupied(), 0b00111);
    s.receive(1, &[6]).unwrap();
    s.receive(0, b"\x0acart.sfc\0").unwrap();
    assert!(!s.room(0).unwrap().locked);
    assert!(drain(&mut s, 0).contains("ALL PLAYERS MUST UNCHECK"));
    s.receive(1, &[7]).unwrap();
    s.receive(0, b"\x0acart.sfc\0").unwrap();
    assert!(s.room(0).unwrap().loading.is_some());
}

#[test]
fn stock_warn_allows_late_pads_and_five_active_players_with_custom_notices() {
    let config = std::env::temp_dir().join(format!("zlinker-stock-{}.conf", std::process::id()));
    let messages = config.with_extension("properties");
    std::fs::write(&config, "stock_netplay=warn\n").unwrap();
    std::fs::write(&messages, concat!(
        "notice.stock_controllers_warning=LOCAL PAD WARNING\n",
        "notice.stock_players_warning=LOCAL PLAYER WARNING\n",
    )).unwrap();
    let mut s = Server::new(None, Some(Config::read(&config).unwrap()), Acl::default());
    s.set_messages(Messages::read(&messages).unwrap());
    std::fs::remove_file(config).unwrap();
    std::fs::remove_file(messages).unwrap();

    for id in 0..5 {
        add(&mut s, id, false);
    }
    cmd(&mut s, 0, "/P 5");
    assert!(drain(&mut s, 0).contains("LOCAL PLAYER WARNING"));
    cmd(&mut s, 0, "/CREATE STOCK");
    for (id, pad) in [(1, 3), (2, 5), (3, 6), (4, 7)] {
        s.receive(id, &[4]).unwrap();
        s.receive(id, &[pad]).unwrap();
        assert_eq!(drain(&mut s, id).contains("LOCAL PAD WARNING"), id >= 3);
        cmd(&mut s, id, "/J 0");
        assert_eq!(s.game(id), Some(0));
        assert_eq!(drain(&mut s, id).contains("LOCAL PLAYER WARNING"), id >= 3);
        assert_eq!(drain(&mut s, 0).contains("LOCAL PLAYER WARNING"), id >= 3);
    }
    assert_eq!(s.games[&0].player_count(), 5);
    assert_eq!(s.room(0).unwrap().occupied(), 0b11111);
}

#[test]
fn stock_block_preserves_five_players_and_overflow_spectators_for_n_clients() {
    let mut s = setup(0);
    s.config.as_mut().unwrap().stock_netplay = StockNetplay::Block;
    for id in 0..6 {
        add(&mut s, id, true);
    }
    cmd(&mut s, 0, "/CREATE ENHANCED");
    cmd(&mut s, 0, "/SPECTATOR ON");
    for id in 1..6 {
        cmd(&mut s, id, "/J 0");
        assert_eq!(s.game(id), Some(0));
    }
    assert_eq!(s.games[&0].player_count(), 5);
    assert_eq!(s.games[&0].spectators, [5].into());
    assert_eq!(s.room(0).unwrap().occupied(), 0b11111);
}

#[test]
fn commands_echo_formatted_actions_once_and_room_details_stay_out_of_chat() {
    let mut s = setup(3);
    cmd(&mut s, 1, "/CREATE TEST");
    cmd(&mut s, 2, "/J 0");
    drain(&mut s, 1);
    drain(&mut s, 2);
    cmd(&mut s, 1, "/me waves");
    for id in [1, 2] {
        assert_eq!(drain(&mut s, id), "\x02*P1 waves\0");
    }
    s.receive(1, b"\x02*P1 waves\0").unwrap(); // older clients already show their own action
    assert!(drain(&mut s, 1).is_empty());
    assert_eq!(drain(&mut s, 2), "\x02*P1 waves\0");
    cmd(&mut s, 0, "/ROOMS 0");
    let view = drain(&mut s, 0);
    assert!(view.contains("D0\0") && view.contains(":CREATOR P1\0"));
    assert!(view.ends_with("PADS 2\x008d\0") && !view.contains('\x02'));
    cmd(&mut s, 1, "/GAMEINFO");
    let mut report = drain(&mut s, 1);
    for page in [2, 3] {
        cmd(&mut s, 1, &format!("/GAMEINFO {page}"));
        report.push_str(&drain(&mut s, 1));
    }
    for field in [
        "CREATOR P1",
        "VERSION 1.38n",
        "CONNECTION ANY",
        "STATUS OPEN",
        "PLAYERS 2/5",
        "ROM UNASSIGNED",
        "PASSWORD NO",
        "STATES ON",
        "SAVE P1",
        "DELAY SHARED",
        "BACK BUFFER ON",
        "READINESS OFF",
    ] {
        assert!(report.contains(&format!("\x02{field}\0")), "{report}");
    }
}

#[test]
fn frame_units_and_legacy_room_negotiation() {
    assert_eq!(
        [0, 16, 17, 50, 100, 301, 5000].map(|ms| latency_ticks(ms, true)),
        [1, 1, 2, 3, 6, 19, 19]
    );
    let mut s = setup(1);
    s.connect(4, "10.2.2.2:1234".parse().unwrap(), false);
    s.receive(4, b"ID\xde138n\x01F").unwrap();
    s.receive(4, b"FOUR\0").unwrap();
    s.users.get_mut(&4).unwrap().ping = Some(100);
    s.receive(4, b"\x0acart.sfc\0").unwrap();
    assert!(drain(&mut s, 4).contains("F1\0"));
    cmd(&mut s, 0, "/J 0");
    assert!(drain(&mut s, 4).contains("F0\0"));
    assert_eq!(s.users[&4].personal_delay, 3);
    cmd(&mut s, 0, "/L");
    assert!(drain(&mut s, 4).contains("F1\0"));
    assert_eq!(s.users[&4].personal_delay, 6);
    cmd(&mut s, 4, "/S");
    assert!(drain(&mut s, 4).contains("9cart.sfc\0"));
    s.receive(4, &[11]).unwrap();
    start(&mut s, &[4]);
    assert!(s.playing(4));
    s.receive(4, &[2, 1, 1, 2, 3]).unwrap();
    assert_eq!(s.output(4).unwrap().drain(..).collect::<Vec<_>>(), [0, 0]);
}
#[path = "bench.rs"]
mod bench;
use std::net::{Ipv4Addr, SocketAddr};
fn setup(count: usize) -> Server {
    let cfg = Config {
        require_rom: false,
        admins: [IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))].into(),
        ..Config::default()
    };
    let mut s = Server::new(None, Some(cfg), Acl::default());
    for i in 0..count {
        add(&mut s, i, true)
    }
    s
}
fn add(s: &mut Server, id: Id, enhanced: bool) {
    let ip = Ipv4Addr::new(10, 0, (id / 250) as u8, (id % 250 + 1) as u8);
    assert!(s.connect(id, SocketAddr::new(ip.into(), 2000), id % 2 == 1));
    let hello = if enhanced {
        b"ID\xde138n\x01N"
    } else {
        b"ID\xde136 \x01\x01"
    };
    assert_eq!(s.receive(id, &hello[..5]), Ok(0));
    s.receive(id, hello).unwrap();
    if enhanced {
        let msg = format!("P{id}\0").into_bytes();
        s.receive(id, &msg).unwrap();
    }
    drain(s, id);
}
fn drain(s: &mut Server, id: Id) -> String {
    String::from_utf8_lossy(&s.output(id).unwrap().drain(..).collect::<Vec<_>>()).into()
}

#[test]
fn configured_room_defaults_are_copied_to_each_session_and_new_room() {
    let path = std::env::temp_dir().join(format!("zlinker-defaults-{}.conf", std::process::id()));
    std::fs::write(&path, concat!(
        "modes=normal,chat\ndefault_mode=chat\nrom_transfer=all\n",
        "default_players=3\ndefault_password=SECRET\ndefault_connection=UDP\n",
        "default_states=OFF\ndefault_rom_transfer=on\ndefault_same_delay=off\n",
        "default_save=NONE\ndefault_delay=9\ndefault_startmode=NONE\n",
    )).unwrap();
    let config = Config::read(&path);
    std::fs::remove_file(&path).unwrap();
    let mut s = Server::new(None, Some(config.unwrap()), Acl::default());
    add(&mut s, 0, true);
    add(&mut s, 1, true);
    assert_eq!(s.users[&0].game_mode, GameMode::Chat);
    cmd(&mut s, 0, "/MODE TCP");
    assert!(drain(&mut s, 0).contains("GAME MODE DISABLED BY SERVER"));
    cmd(&mut s, 0, "/MODE P2P UDP 27886");
    assert!(drain(&mut s, 0).contains("GAME MODE DISABLED BY SERVER"));
    cmd(&mut s, 0, "/P 4");
    cmd(&mut s, 0, "/STARTMODE ANY");
    assert!(drain(&mut s, 0).contains("SESSION DEFAULT UPDATED"));
    cmd(&mut s, 0, "/CREATE CHAT ROOM");
    cmd(&mut s, 0, "/GAMEINFO");
    let mut report = drain(&mut s, 0);
    cmd(&mut s, 0, "/GAMEINFO 2");
    report.push_str(&drain(&mut s, 0));
    assert!(report.contains("CONNECTION CHAT") && report.contains("STARTMODE ANY"));
    let settings = &s.games[&0].settings;
    assert_eq!((settings.max, settings.password.as_str(), settings.con.as_str()), (4,"SECRET","UDP"));
    assert_eq!(settings.states, "OFF");
    assert!(settings.force_rom && !settings.same_delay);
    assert_eq!(s.room(0).unwrap().owner, None);
    assert_eq!(s.users[&0].personal_delay, 9);
    cmd(&mut s, 0, "/STARTMODE HOST");
    cmd(&mut s, 0, "/L");
    cmd(&mut s, 0, "/CREATE NEXT");
    cmd(&mut s, 1, "/CREATE INDEPENDENT");
    assert_eq!(s.games[&1].settings.start_mode, StartMode::Any);
    assert_eq!(s.games[&2].settings.start_mode, StartMode::None);
    assert_eq!(s.games[&2].settings.max, 3);
}

#[test]
fn startmode_enforces_guest_and_creator_rom_load_and_start() {
    let mut s = setup(2);
    s.receive(0, b"\x0acart.sfc\0").unwrap();
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 1, "/S");
    assert!(drain(&mut s, 1).contains("START BLOCKED"));
    s.receive(1, b"\x0acart.sfc\0").unwrap();
    assert!(drain(&mut s, 1).contains("STARTMODE"));
    assert!(s.room(0).unwrap().loading.is_none());
    cmd(&mut s, 0, "/STARTMODE NONE");
    cmd(&mut s, 0, "/S");
    assert!(drain(&mut s, 0).contains("START BLOCKED"));
    s.receive(0, &[30, 230, 2, 3]).unwrap();
    assert_eq!(s.room(0).unwrap().players[&0].mode, Mode::Returning);
    s.receive(0, &[253]).unwrap();
    cmd(&mut s, 0, "/STARTMODE ANY");
    cmd(&mut s, 1, "/S");
    assert_eq!(s.room(0).unwrap().loading.as_ref().unwrap().initiator, 1);
}

#[test]
fn startmode_host_is_reported_in_help_and_game_info() {
    let mut s = setup(1);
    cmd(&mut s, 0, "/HELP STARTMODE");
    assert!(drain(&mut s, 0).contains("/STARTMODE HOST|ANY|NONE"));
    cmd(&mut s, 0, "/STARTMODE INVALID");
    assert!(drain(&mut s, 0).contains("USE /STARTMODE HOST, ANY OR NONE"));
    cmd(&mut s, 0, "/STARTMODE HOST");
    cmd(&mut s, 0, "/CREATE HOST ROOM");
    cmd(&mut s, 0, "/GAMEINFO 1 M");
    assert!(drain(&mut s, 0).contains("STARTMODE HOST"));
}

#[test]
fn chat_flood_control_shares_a_cooldown_across_chat_commands() {
    let mut s = setup(3);
    let cfg = s.config.as_mut().unwrap();
    cfg.chat_flood_seconds = 2;
    cfg.max_chat_length = 10;
    cmd(&mut s, 1, "MESSAGE IS TOO LONG");
    assert!(drain(&mut s, 1).contains("MESSAGE EXCEEDS THE SERVER LENGTH LIMIT"));
    cmd(&mut s, 1, "FIRST");
    cmd(&mut s, 1, "/LME SECOND");
    cmd(&mut s, 1, "/MSG P2 THIRD");
    let recipient = drain(&mut s, 2);
    assert!(recipient.contains("FIRST") && !recipient.contains("SECOND") && !recipient.contains("THIRD"));
    assert_eq!(drain(&mut s, 1).matches("PLEASE WAIT BEFORE SENDING").count(), 1);
    s.users.get_mut(&1).unwrap().last_chat = Some((Instant::now() - Duration::from_secs(2), false));
    cmd(&mut s, 1, "/MSG P2 AFTER");
    assert!(drain(&mut s, 2).contains("AFTER"));
}

#[test]
fn room_creation_and_repeated_joins_respect_configured_limits() {
    let mut s = setup(3);
    let cfg = s.config.as_mut().unwrap();
    cfg.create_game_flood_seconds = 2;
    cfg.max_game_name_length = 8;
    cfg.max_games = 1;
    cfg.join_flood_limit = 2;
    cfg.join_flood_seconds = 10;
    cmd(&mut s, 1, "/CREATE LONG ROOM NAME");
    assert!(drain(&mut s, 1).contains("GAME NAME EXCEEDS"));
    cmd(&mut s, 1, "/CREATE ONE");
    cmd(&mut s, 1, "/L");
    cmd(&mut s, 1, "/CREATE TWO");
    assert!(s.games.is_empty() && drain(&mut s, 1).contains("PLEASE WAIT BEFORE CREATING"));
    cmd(&mut s, 0, "/CREATE HOST");
    cmd(&mut s, 2, "/CREATE ROOM");
    assert!(drain(&mut s, 2).contains("SERVER GAME LIMIT"));
    let room = s.game(0).unwrap();
    let join = format!("/J {room}");
    for _ in 0..2 {
        cmd(&mut s, 1, &join);
        assert_eq!(s.game(1), Some(room));
        cmd(&mut s, 1, "/L");
    }
    cmd(&mut s, 1, &join);
    assert_eq!(s.game(1), None);
    assert!(drain(&mut s, 1).contains("PLEASE WAIT BEFORE JOINING"));
    s.games.get_mut(&room).unwrap().last_join.as_mut().unwrap().1 -= Duration::from_secs(10);
    cmd(&mut s, 1, &join);
    assert_eq!(s.game(1), Some(room));
}

#[test]
fn played_client_cannot_switch_to_or_create_direct_games_after_reconnect() {
    let mut s = setup(2);
    s.receive(0, b"\x3a\x02\0C\0").unwrap();
    s.receive(0, b"\x3a\x01\0Y").unwrap();
    cmd(&mut s, 0, "/MODE TCP");
    assert!(drain(&mut s, 0).contains("RESTART ZSNES"));
    cmd(&mut s, 1, "/MODE P2P UDP 27886");
    assert!(drain(&mut s, 1).contains("DIRECT MODE REQUIRES AN UPDATED N CLIENT"));
    s.receive(1, b"\x3a\x02\0C\0").unwrap();
    cmd(&mut s, 1, "/MODE P2P UDP 27886");
    assert!(drain(&mut s, 1).contains("PM UDP 27886\0"));
    s.finish_game(1, "DIRECT ROOM", None);
    cmd(&mut s, 0, "/GAMEINFO 0");
    assert!(drain(&mut s, 0).contains("CONNECTION P2P UDP 27886"));
    cmd(&mut s, 1, "/L");
    s.receive(1, b"\x3a\x01\0Y").unwrap();
    cmd(&mut s, 1, "/CREATE TOO LATE");
    assert!(drain(&mut s, 1).contains("RESTART ZSNES"));
    assert!(s.games.is_empty());
}

#[test]
fn direct_room_keeps_two_seats_and_only_admits_one_guest() {
    let mut s = setup(3);
    for id in 0..3 {
        s.receive(id, b"\x3a\x02\0C\0").unwrap();
    }
    cmd(&mut s, 0, "/P 5");
    cmd(&mut s, 0, "/MODE P2P UDP 27886");
    s.finish_game(0, "DIRECT ROOM", None);
    cmd(&mut s, 0, "/P 3");
    assert_eq!(s.games[&0].settings.max, 2);
    assert!(s.master_report().contains("0\t1\t2\t138n\tUDP\tDIRECT ROOM"));

    cmd(&mut s, 1, "/J 0");
    let guest = drain(&mut s, 1);
    let ticket = guest.split("PK UDP ").nth(1).unwrap().split('\0').next().unwrap();
    let nonce = ticket.split_whitespace().last().unwrap();
    assert!(!s.master_report().contains("DIRECT ROOM"));
    cmd(&mut s, 2, "/J 0");
    assert!(!drain(&mut s, 2).contains("PK UDP "));
    assert_eq!(s.broker.pairs[&0].guest, 1);

    s.direct_packet(1, format!("X{nonce}").as_bytes());
    assert!(s.master_report().contains("DIRECT ROOM"));
    cmd(&mut s, 1, "/J 0");
    let guest = drain(&mut s, 1);
    let ticket = guest.split("PK UDP ").nth(1).unwrap().split('\0').next().unwrap();
    let nonce = ticket.split_whitespace().last().unwrap();
    s.direct_packet(0, format!("H{nonce}").as_bytes());
    s.direct_packet(1, format!("G{nonce}").as_bytes());
    for id in [0, 1] {
        let packets = drain(&mut s, id);
        assert!(packets.contains("PS ME\0") && packets.contains("PT\0"));
    }
    assert_eq!(s.games[&0].settings.max, 2);
    assert!(!s.master_report().contains("DIRECT ROOM"));
    cmd(&mut s, 2, "/G PS");
    let report = drain(&mut s, 2);
    assert!(report.contains("2/2 STARTED"), "{report:?}");
    cmd(&mut s, 2, "/J 0");
    assert!(!drain(&mut s, 2).contains("PK UDP "));
    assert!(s.broker.pairs.is_empty());
}

#[test]
fn direct_game_advertises_and_enforces_the_hosts_encryption_policy() {
    for (mode, name) in [(1, "ALL"), (2, "DATA")] {
        let mut s = setup(3);
        for id in 0..3 {
            s.receive(id, b"\x3a\x02\0C\0").unwrap();
        }
        s.receive(0, &[0x3a, 3, 0, b'E', mode, 1]).unwrap();
        s.receive(2, b"\x3a\x03\0E\0\0").unwrap();
        cmd(&mut s, 0, "/MODE P2P TCP 27886");
        s.finish_game(0, "SECURE GAME", None);
        cmd(&mut s, 1, "/GAMEINFO 0");
        assert!(drain(&mut s, 1).contains(&format!("CONNECTION P2P TCP 27886 ENCRYPTION {name} FORCED")));
        cmd(&mut s, 1, "/J 0");
        assert!(drain(&mut s, 1).contains("DIRECT GAME ENCRYPTION REQUIREMENTS DO NOT MATCH"));
        assert!(s.broker.pairs.is_empty());
        cmd(&mut s, 2, "/J 0");
        let guest = drain(&mut s, 2);
        let ticket = guest.split("PK TCP ").nth(1).unwrap().split('\0').next().unwrap();
        assert!(ticket.ends_with(&format!(" {mode}")));
        assert_eq!(s.broker.pairs[&0].guest, 2);
    }
}

fn cmd(s: &mut Server, id: Id, body: &str) {
    let mut msg = vec![if s.playing(id) { 4 } else { 2 }];
    msg.extend(format!("P{id}>{body}\0").bytes());
    s.receive(id, &msg).unwrap();
}

#[test]
fn gameinfo_fields_window_and_save_zero() {
    let mut s = setup(2);
    cmd(&mut s, 0, "/CREATE CARTRIDGE");
    cmd(&mut s, 0, "/SAVE 0");
    assert_eq!(s.rooms[&Place::Game(0)].owner, None);
    drain(&mut s, 0);
    cmd(&mut s, 0, "/GAMEINFO 1 HPB");
    assert_eq!(drain(&mut s, 0), "\x02CREATOR P0\0\x02PLAYERS 1/5\0\x02SAVE NONE\0");
    cmd(&mut s, 0, "/GAMEINFO WINDOW");
    let view = drain(&mut s, 0);
    assert!(view.starts_with("8GI\0") && view.ends_with("8GI.\0"));
    assert!(view.contains("8GI:SAVE NONE\0") && !view.contains('\x02'));
}

#[test]
fn stock_game_help_and_lists_emit_at_most_three_rows_per_page() {
    let mut s = setup(2);
    add(&mut s, 2, false);
    cmd(&mut s, 2, "/CREATE PAGING");
    s.room_mut(2).unwrap().players.get_mut(&2).unwrap().mode = Mode::Playing;
    drain(&mut s, 2);
    for command in ["/HELP 2", "/GAMEINFO 3", "/G 1 ZR", "/U 1"] {
        cmd(&mut s, 2, command);
        let report = drain(&mut s, 2);
        let lines: Vec<_> = report.split_terminator('\0').collect();
        assert!(!lines.is_empty() && lines.len() <= 3, "{command}: {report:?}");
        assert!(lines.iter().all(|line| line.starts_with('\x04') && line.len() <= 41), "{report:?}");
    }
}

#[test]
fn second_menu_pages_show_additional_games_users_and_help() {
    let mut s = setup(15);
    for id in 0..14 {
        cmd(&mut s, id, &format!("/CREATE ROOM{id}"));
    }
    for (command, item) in [("/G 2 ZR", "#13 ROOM13"), ("/U 2", "P14 LOBBY"), ("/HELP 2", "/P /PW /CON /SAVE /STATE")] {
        cmd(&mut s, 14, command);
        let report = drain(&mut s, 14);
        assert!(report.contains("PAGE 2/") && report.contains(item), "{report:?}");
    }
}

#[test]
fn self_verified_names_are_ip_scoped_and_expire_without_a_login() {
    let mut s = setup(3);
    let ip = s.users[&1].ip;
    cmd(&mut s, 1, "/VERIFY");
    assert!(s.acl.self_verified.is_empty());
    let cfg = s.config.as_mut().unwrap();
    cfg.self_verify = true;
    cfg.self_verify_timeout_seconds = 60;
    cmd(&mut s, 1, "/VERIFY P2");
    assert!(s.acl.self_verified.is_empty());
    cmd(&mut s, 1, "/VERIFY P1");
    assert_eq!(s.access(1), "VERIFIED");
    cmd(&mut s, 1, "/NICK OTHER");
    cmd(&mut s, 1, "/VERIFY");
    assert_eq!(s.acl.self_verified[&ip].0, "P1");
    assert_eq!(s.access(1), "NONE");
    assert!(s.connect(7, "10.9.0.1:2000".parse().unwrap(), false));
    s.receive(7, b"ID\xde138n\x01F").unwrap();
    s.receive(7, b"P1\0").unwrap();
    assert!(s.users[&7].restricted);
    s.acl.self_verified.get_mut(&ip).unwrap().1 = now().saturating_sub(61);
    cmd(&mut s, 7, "/NICK P1");
    assert_eq!(s.name(7), "P1");
    assert!(!s.acl.self_verified.contains_key(&ip));
    cmd(&mut s, 7, "/VERIFY");
    cmd(&mut s, 7, "/UNVERIFY");
    assert!(s.acl.self_verified.is_empty());
}

#[test]
fn matterbridge_fails_closed_and_scopes_chat_by_gateway_and_access() {
    use crate::matterbridge::{Access, Bridge, Message};
    use std::sync::mpsc::sync_channel;

    let mut s = setup(4);
    cmd(&mut s, 0, "/BRIDGE lounge");
    assert!(drain(&mut s, 0).contains("MATTERBRIDGE IS DISABLED"));

    let (outgoing, posted) = sync_channel(16);
    let (external, incoming) = sync_channel(16);
    s.set_matterbridge(Some(Bridge { outgoing, incoming }));
    let settings = &mut s.config.as_mut().unwrap().matterbridge;
    settings.gateways = vec!["Lobby".into(), "Room".into()];
    settings.room_access = Access::Verified;

    cmd(&mut s, 0, "/VERIFY P1");
    cmd(&mut s, 1, "/BRIDGE Lobby");
    assert!(drain(&mut s, 1).contains("DO NOT HAVE ACCESS"));
    cmd(&mut s, 0, "/BRIDGE LOBBY");
    cmd(&mut s, 3, "regular lobby chat");
    assert!(posted.try_recv().is_err());
    cmd(&mut s, 0, "admin lobby chat");
    let sent = posted.try_recv().unwrap();
    assert_eq!((sent.gateway.as_str(), sent.username.as_str()), ("Lobby", "P0"));

    cmd(&mut s, 1, "/CREATE PLAY");
    cmd(&mut s, 2, "/J 0");
    cmd(&mut s, 2, "/BRIDGE Room");
    assert!(drain(&mut s, 2).contains("DO NOT HAVE ACCESS"));
    cmd(&mut s, 1, "/BRIDGE arbitrary-url");
    assert!(drain(&mut s, 1).contains("UNKNOWN GATEWAY"));
    cmd(&mut s, 1, "/BRIDGE room");
    assert!(drain(&mut s, 2).contains("MATTERBRIDGE LINKED TO Room"));
    cmd(&mut s, 2, "regular room chat");
    assert!(posted.try_recv().is_err());
    cmd(&mut s, 1, "verified room chat");
    assert_eq!(posted.try_recv().unwrap().gateway, "Room");

    for (gateway, text) in [("Lobby", "external lobby"), ("Room", "external room")] {
        external.send(Message::new(gateway.into(), "REMOTE".into(), text.into())).unwrap();
    }
    s.poll_matterbridge();
    let admin = drain(&mut s, 0);
    assert!(admin.contains("external lobby") && !admin.contains("external room"));
    for member in [1, 2] {
        let chat = drain(&mut s, member);
        assert!(chat.contains("external room") && !chat.contains("external lobby"));
    }
    assert!(!drain(&mut s, 3).contains("external"));
    assert!(posted.try_recv().is_err());

    cmd(&mut s, 1, "/BRIDGE OFF");
    cmd(&mut s, 1, "disconnected chat");
    assert!(posted.try_recv().is_err());
}

#[test]
fn matterbridge_all_chat_is_opt_in_and_does_not_grant_bridge_control() {
    use crate::matterbridge::{Access, Bridge};
    use std::sync::mpsc::sync_channel;

    let mut s = setup(3);
    let (outgoing, posted) = sync_channel(8);
    let (_external, incoming) = sync_channel(8);
    s.set_matterbridge(Some(Bridge { outgoing, incoming }));
    let settings = &mut s.config.as_mut().unwrap().matterbridge;
    settings.gateways = vec!["Arcade".into(), "Coop".into()];
    settings.room_access = Access::Admin;

    cmd(&mut s, 0, "/BRIDGE Arcade");
    cmd(&mut s, 0, "/BRIDGE ALL ON");
    assert!(drain(&mut s, 0).contains("LINK A ROOM"));
    cmd(&mut s, 2, "ordinary lobby chat");
    assert!(posted.try_recv().is_err());
    cmd(&mut s, 0, "/CREATE PLAY");
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 0, "/BRIDGE Arcade");
    cmd(&mut s, 1, "/BRIDGE ALL ON");
    assert!(drain(&mut s, 1).contains("DO NOT HAVE ACCESS"));
    cmd(&mut s, 1, "still local");
    assert!(posted.try_recv().is_err());

    cmd(&mut s, 0, "/BRIDGE ALL ON");
    assert!(drain(&mut s, 1).contains("RELAYS CHAT FROM EVERYONE"));
    cmd(&mut s, 2, "/J 0");
    assert!(drain(&mut s, 2).contains("RELAYS CHAT FROM EVERYONE"));
    cmd(&mut s, 1, "/BRIDGE Coop");
    assert!(drain(&mut s, 1).contains("DO NOT HAVE ACCESS"));
    cmd(&mut s, 1, "room chat from a guest");
    let message = posted.try_recv().unwrap();
    assert_eq!(message.gateway, "Arcade");
    assert_eq!(message.username, "P1");
    assert_eq!(message.text, "room chat from a guest");
    cmd(&mut s, 2, "/ME waves");
    assert_eq!(posted.try_recv().unwrap().text, "* waves");
    cmd(&mut s, 1, "/LMSG to the lobby");
    assert!(posted.try_recv().is_err());

    cmd(&mut s, 0, "/BRIDGE ALL OFF");
    cmd(&mut s, 1, "local after disabling");
    assert!(posted.try_recv().is_err());
    cmd(&mut s, 0, "/BRIDGE ALL ON");
    cmd(&mut s, 0, "/BRIDGE Coop");
    cmd(&mut s, 1, "local after switching");
    assert!(posted.try_recv().is_err());
}

fn start(s: &mut Server, ids: &[Id]) {
    for &i in ids {
        s.receive(i, &[30, 230, 2, 3]).unwrap();
    }
    for &i in ids {
        s.receive(i, &[229]).unwrap();
    }
    for &i in ids {
        drain(s, i);
    }
}

#[test]
fn overflow_spectator_receives_inputs_without_owning_a_controller() {
    let mut s = setup(4);
    cmd(&mut s, 0, "/CREATE GAME");
    cmd(&mut s, 0, "/P 2");
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 1, "/SPECTATOR ON");
    assert!(drain(&mut s, 1).contains("CREATOR"));
    cmd(&mut s, 2, "/J 0");
    assert!(s.game(2).is_none());
    cmd(&mut s, 0, "/SPECTATOR ON");
    cmd(&mut s, 2, "/J 0");
    assert!(s.games[&0].spectators.contains(&2));
    assert_eq!(s.games[&0].player_count(), 2);
    let joined = drain(&mut s, 2);
    assert!(joined.contains("\x38J\0") && !joined.contains("YOU ARE SPECTATING"));
    cmd(&mut s, 2, "/S");
    assert!(drain(&mut s, 2).contains("YOU ARE SPECTATING"));
    s.receive(2, &[5]).unwrap();
    assert_eq!(s.room(2).unwrap().players[&2].pads, 0);
    assert!(s.output(2).unwrap().iter().copied().collect::<Vec<_>>().ends_with(&[51, 0, 3]));
    cmd(&mut s, 0, "/SPECTATOR OFF");
    cmd(&mut s, 3, "/J 0");
    assert!(s.game(3).is_none());

    cmd(&mut s, 0, "/STARTMODE ANY");
    drain(&mut s, 0);
    s.receive(2, b"\x0achanged.sfc\0").unwrap();
    s.receive(2, &[40]).unwrap();
    s.receive(2, &[8]).unwrap();
    s.receive(2, &[14, 2, 0, 0]).unwrap();
    s.receive(2, &[1, 0xfe, 0x00]).unwrap();
    assert!(s.room(0).unwrap().loading.is_none());
    assert!(s.room(0).unwrap().state_sender.is_none());
    assert!(!s.room(0).unwrap().locked);
    assert!(s.output(0).unwrap().is_empty());

    start(&mut s, &[0, 1, 2]);
    s.receive(0, &[2, 0, 1, 2, 3]).unwrap();
    s.receive(1, &[2, 0, 4, 5, 6]).unwrap();
    assert_eq!(s.output(2).unwrap().drain(..).collect::<Vec<_>>(), [2, 0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(s.output(0).unwrap().drain(..).collect::<Vec<_>>(), [2, 0, 4, 5, 6]);
    s.receive(2, &[0x88, 19]).unwrap();
    cmd(&mut s, 2, "/CLOSECHAT");
    assert!(!s.room(0).unwrap().player_chat_closed);
    assert!(s.room(0).unwrap().load_requester.is_none());
    s.receive(2, &[254]).unwrap();
    s.receive(2, &[253]).unwrap();
    assert!(s.game(2).is_none() && s.playing(0) && s.playing(1));
}

#[test]
fn only_creator_reopens_started_room_and_resume_waits_for_full_checkpoint() {
    let mut s = setup(4);
    for id in [0, 1, 2] {
        s.receive(id, &[58, 1, 0, b'O']).unwrap();
    }
    s.receive(0, b"\x0async.sfc\0").unwrap();
    cmd(&mut s, 1, "/J 0");
    start(&mut s, &[0, 1]);
    cmd(&mut s, 1, "/OPEN");
    assert!(drain(&mut s, 1).contains("CREATOR"));
    for id in [0, 1] {
        s.receive(id, &[254]).unwrap();
    }
    for id in [0, 1] {
        s.receive(id, &[253]).unwrap();
    }
    assert!(s.game_started(0));
    assert!(!s.has_open_seat(0));
    cmd(&mut s, 2, "/J 0");
    assert!(s.game(2).is_none());
    drain(&mut s, 0);
    cmd(&mut s, 0, "/OPEN");
    assert_eq!(s.output(0).unwrap().pop_front(), Some(59));

    let snapshot: Vec<_> = (0..2055).map(|i| i as u8).collect();
    s.receive(0, &[14, 7, 8, 0]).unwrap();
    let first = [&[1][..], &snapshot[..2047]].concat();
    assert_eq!(s.receive(0, &first[..100]), Ok(0));
    assert_eq!(s.receive(0, &first), Ok(first.len()));
    assert!(s.game_started(0));
    let last = [&[1][..], &snapshot[2047..]].concat();
    s.receive(0, &last).unwrap();
    assert!(s.has_open_seat(0));
    cmd(&mut s, 3, "/J 0");
    assert!(s.game(3).is_none());
    cmd(&mut s, 2, "/J 0");
    assert_eq!(s.game(2), Some(0));
    assert!(s.game_started(0));
    for id in [0, 1, 2] {
        s.receive(id, &[11]).unwrap();
    }
    for id in [0, 1, 2] {
        s.receive(id, &[30, 230, 2, 3]).unwrap();
    }
    for id in [0, 1, 2] {
        drain(&mut s, id);
        s.receive(id, &[229]).unwrap();
    }
    let checkpoint = [&[59, 7, 8, 0][..], &first, &last].concat();
    for id in [0, 1, 2] {
        assert_eq!(s.output(id).unwrap().drain(..).collect::<Vec<_>>(), checkpoint);
        assert!(!s.playing(id));
        s.receive(id, &[60]).unwrap();
    }
    assert!([0, 1, 2].into_iter().all(|id| s.playing(id)));
    assert!(!s.has_open_seat(0));

    cmd(&mut s, 0, "/OPEN");
    for id in [0, 1, 2] {
        s.receive(id, &[0, 0]).unwrap();
    }
    for id in [0, 1, 2] {
        s.receive(id, &[254]).unwrap();
    }
    for id in [0, 1, 2] {
        s.receive(id, &[253]).unwrap();
    }
    assert_eq!(s.output(0).unwrap().back(), Some(&59));
}

#[test]
fn spectator_without_the_rom_does_not_cancel_the_players_load() {
    let mut s = setup(3);
    s.receive(0, b"\x0async.sfc\0").unwrap();
    cmd(&mut s, 0, "/P 2");
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 0, "/SPECTATOR ON");
    cmd(&mut s, 2, "/J 0");
    cmd(&mut s, 0, "/S");
    s.receive(0, &[11]).unwrap();
    s.receive(1, &[11]).unwrap();
    s.receive(2, &[13]).unwrap();
    assert!(s.game(2).is_none());
    assert!(s.room(0).unwrap().loading.is_none());
    assert!(s.room(0).unwrap().locked);
    assert_eq!(s.output(0).unwrap().back(), Some(&11));
    assert_eq!(s.output(1).unwrap().back(), Some(&11));
    start(&mut s, &[0, 1]);
    assert!(s.playing(0) && s.playing(1));
}
#[test]
fn simultaneous_games_leave_and_continue_solo() {
    let mut s = setup(5);
    cmd(&mut s, 0, "/CREATE FIRST");
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 2, "/CREATE SECOND");
    cmd(&mut s, 3, "/J 1");
    start(&mut s, &[0, 1]);
    start(&mut s, &[2, 3]);
    s.receive(0, &[2, 1, 11, 12, 13]).unwrap();
    s.receive(2, &[2, 1, 77, 78, 79]).unwrap();
    s.receive(1, &[0, 1]).unwrap();
    assert_eq!(
        s.output(1).unwrap().drain(..).collect::<Vec<_>>(),
        [2, 1, 11, 12, 13]
    );
    assert!(s.output(3).unwrap().is_empty());
    cmd(&mut s, 0, "/L");
    assert!(!s.games.contains_key(&0));
    for i in 0..2 {
        assert!(s.playing(i));
        drain(&mut s, i);
        s.receive(i, &[0, 1]).unwrap();
        assert_eq!(
            s.output(i).unwrap().drain(..).collect::<Vec<_>>(),
            [2, 0, 0, 0, 0]
        );
    }
    s.receive(3, &[0, 1]).unwrap();
    assert_eq!(
        s.output(3).unwrap().drain(..).collect::<Vec<_>>(),
        [2, 1, 77, 78, 79]
    );
}
#[test]
fn room_discovery_filter_ids_and_message_scope() {
    let mut s = setup(5);
    add(&mut s, 5, false);
    assert_eq!(s.name(5), "UNKNOWN");
    cmd(&mut s, 5, "HELLO");
    assert_eq!(s.name(5), "P5");
    cmd(&mut s, 0, "/CREATE CART");
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 0, "/PW X");
    drain(&mut s, 4);
    cmd(&mut s, 4, "/O R");
    assert!(!drain(&mut s, 4).contains("CART"));
    cmd(&mut s, 4, "/G RU");
    assert!(drain(&mut s, 4).contains("CART P0"));
    cmd(&mut s, 4, "/J 0");
    assert!(s.game(4).is_none());
    cmd(&mut s, 4, "/J 0 X");
    assert_eq!(s.game(4), Some(0));
    cmd(&mut s, 4, "/LOBBY OFF");
    drain(&mut s, 4);
    cmd(&mut s, 3, "HELLO");
    assert!(drain(&mut s, 4).is_empty());
    cmd(&mut s, 3, "/MSG P4 PRIVATE");
    assert!(drain(&mut s, 4).contains("PRIVATE"));
    cmd(&mut s, 4, "/IGNORE P3");
    drain(&mut s, 4);
    cmd(&mut s, 3, "/MSG P4 MUTED");
    assert!(drain(&mut s, 4).is_empty());
    cmd(&mut s, 0, "/RESETIDS");
    cmd(&mut s, 3, "/CREATE OTHER");
    assert_eq!(s.game(3), Some(1));
    s.disconnect(0);
    assert!(s.game(4).is_none());
    assert!(s.game(3).is_some());
}
#[test]
fn moderation_privacy_expiry_and_name_verification() {
    let mut s = setup(4);
    cmd(&mut s, 0, "/MOD P1");
    cmd(&mut s, 1, "/INFO P2");
    let out = drain(&mut s, 1);
    assert!(out.contains("ID 2"));
    assert!(!out.contains("10.0.0.3"));
    cmd(&mut s, 0, "/VERIFY P3");
    s.disconnect(3);
    add(&mut s, 4, true);
    cmd(&mut s, 4, "/ID P3");
    assert_eq!(s.name(4), "P4");
    cmd(&mut s, 1, "/BAN P2 1D");
    assert!(s.closing.contains(&2));
    cmd(&mut s, 1, "/BANLIST");
    assert!(!drain(&mut s, 1).contains("10.0.0.3"));
    cmd(&mut s, 0, "/BANLIST");
    assert!(drain(&mut s, 0).contains("10.0.0.3"));
    cmd(&mut s, 0, "/UNBAN P2");
    assert!(s.acl.bans.is_empty());
    cmd(&mut s, 1, "/BAN P0 0");
    assert!(!s.closing.contains(&0));
}
#[test]
fn ping_requires_matching_nonce_and_stock_idle_expires() {
    let mut s = setup(2);
    add(&mut s, 3, false);
    let t = Instant::now();
    s.tick(t);
    let n = s.users[&0].probe.unwrap().0;
    s.receive(0, &[53, n.wrapping_add(1)]).unwrap();
    assert!(s.users[&0].ping.is_none());
    s.receive(0, &[53, n]).unwrap();
    assert!(s.users[&0].ping.is_some());
    s.tick(t + Duration::from_secs(46));
    assert!(s.closing.contains(&1));
    assert!(!s.closing.contains(&3));
    s.tick(t + Duration::from_secs(901));
    assert!(s.closing.contains(&3));
}
#[test]
fn rom_created_room_and_room_authority() {
    let mut s = setup(3);
    s.receive(0, b"\x0acart.sfc\0").unwrap();
    assert_eq!(s.game(0), Some(0));
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 1, "/SAVE 2");
    assert_eq!(s.room(0).unwrap().owner, Some(0));
    s.receive(0, &[42]).unwrap();
    assert_eq!(s.room(0).unwrap().owner, Some(1));
    s.receive(0, b"\x0aalien.sfc\0").unwrap();
    assert!(s.room(0).unwrap().loading.is_none());
    cmd(&mut s, 0, "/STATE NONE");
    s.receive(1, &[14, 3, 0, 0]).unwrap();
    s.receive(1, &[1, 2, 3, 4]).unwrap();
    assert!(s.room(0).unwrap().state_sender.is_none());
    assert_eq!(s.room(0).unwrap().players[&1].mode, Mode::Lobby);
}

#[test]
fn queued_inputs_survive_a_peer_leaving_and_solo_rejoin() {
    let mut s = setup(4);
    cmd(&mut s, 0, "/CREATE FIRST");
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 2, "/J 0");
    cmd(&mut s, 3, "/CREATE NEXT");
    start(&mut s, &[0, 1, 2]);
    for button in [41, 42] {
        s.receive(1, &[2, 0, button, 0, 0]).unwrap();
        s.receive(0, &[0, 0]).unwrap();
    }
    cmd(&mut s, 2, "/L");
    let data = s.output(0).unwrap().drain(..).collect::<Vec<_>>();
    assert_eq!(data, [2, 0, 41, 0, 0, 0, 0, 0, 2, 0, 42, 0, 0, 0, 0, 0]);
    assert!(s.playing(2));
    cmd(&mut s, 2, "/J 1");
    drain(&mut s, 2);
    s.receive(2, &[0, 0]).unwrap();
    assert_ne!(s.output(2).unwrap()[0] & 8, 0);
    s.receive(2, &[254]).unwrap();
    s.receive(2, &[253]).unwrap();
    assert_eq!(s.game(2), Some(1));
    assert!(s.playing(0));
}

#[test]
fn readiness_refusal_only_returns_the_initiator_and_leave_waits_for_load() {
    let mut s = setup(2);
    s.config.as_mut().unwrap().ready = true;
    s.receive(0, b"\x0acart.sfc\0").unwrap();
    cmd(&mut s, 1, "/J 0");
    s.receive(1, &[30, 230, 2, 3]).unwrap();
    assert!(s.users[&1].declined_start);
    s.receive(1, &[254]).unwrap();
    s.receive(1, &[253]).unwrap();
    assert!(!s.room(0).unwrap().locked);
    for i in 0..2 {
        cmd(&mut s, i, "/R");
    }
    cmd(&mut s, 0, "/S");
    cmd(&mut s, 1, "/L");
    assert!(s.users[&1].pending_leave);
    assert!(s.closing.is_empty());
    for i in 0..2 {
        s.receive(i, &[12]).unwrap();
    }
    s.tick(Instant::now());
    assert!(s.game(1).is_none());
    assert_eq!(s.game(0), Some(0));
}

#[test]
fn persisted_permissions_restore_and_expired_bans_admit_the_address() {
    let path = std::env::temp_dir().join(format!("zlinker-persistence-{}.txt", std::process::id()));
    let mut s = setup(4);
    s.config.as_mut().unwrap().state = Some(path.clone());
    cmd(&mut s, 0, "/MOD P1");
    cmd(&mut s, 0, "/VERIFY P2");
    cmd(&mut s, 1, "/SILENCE P2 1M");
    cmd(&mut s, 1, "/BAN P3 1H");
    let acl = Acl::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    let addr = s.addresses[&3].0;
    let mut restarted = Server::new(None, Some(Config::default()), acl);
    assert_eq!(restarted.role(s.users[&1].ip), 1);
    assert!(restarted.acl.verified["P2"].contains(&s.users[&2].ip));
    assert!(restarted.acl.mutes.contains_key(&s.users[&2].ip));
    assert!(!restarted.connect(8, addr, false));
    restarted.acl.bans.get_mut(&addr.ip()).unwrap().until = now();
    assert!(restarted.connect(8, addr, true));
}

#[test]
fn duplicate_login_requires_rename_and_duplicate_rename_disconnects() {
    let mut s = setup(2);
    let id = 9;
    s.connect(id, "10.0.0.10:2000".parse().unwrap(), false);
    s.receive(id, b"ID\xde138n\x01N").unwrap();
    assert!(drain(&mut s, id).contains("HELLO\0"));
    assert_eq!(s.receive(id, b"P"), Ok(0));
    s.receive(id, b"P1\0").unwrap();
    assert!(s.users[&id].restricted);
    cmd(&mut s, id, "/CREATE FORBIDDEN");
    assert!(s.games.is_empty());
    cmd(&mut s, id, "/NICK NEW");
    cmd(&mut s, id, "/CREATE ALLOWED");
    assert_eq!(s.game(id), Some(0));
    cmd(&mut s, id, "/NICK P1");
    assert_eq!(s.reasons[&id], "NAME UNAVAILABLE");
    cmd(&mut s, 0, "/STOPGAME 0");
    assert!(s.games.is_empty());
    cmd(&mut s, 1, "/MYIP");
    assert!(drain(&mut s, 1).contains("YOUR IP 10.0.0.2"));
    cmd(&mut s, 0, "/NICK");
    assert_eq!(s.name(0), "");
    add(&mut s, 10, false);
    s.receive(10, b"\x02>/CREATE NO-NAME\0").unwrap();
    assert!(s.users[&10].restricted && s.game(10).is_none());
}
#[test]
fn estimated_delay_preserves_a_manual_setting_and_stopgame_requires_admin() {
    let mut s = setup(3);
    cmd(&mut s, 0, "/CREATE FIRST");
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 0, "/DELAY 7");
    s.tick(Instant::now());
    let n = s.users[&0].nonce;
    s.receive(0, &[53, n]).unwrap();
    assert_eq!(s.room(0).unwrap().latency, Some(7));
    cmd(&mut s, 2, "/STOPGAME 0");
    assert!(s.games.contains_key(&0));
    cmd(&mut s, 0, "/STOPGAME 0");
    assert!(s.game(1).is_none());
}

#[test]
fn numeric_names_target_before_ids_and_optional_numeric_ban() {
    let mut s = setup(3);
    cmd(&mut s, 0, "/NICK 1");
    assert_eq!(s.target("1"), Some(0));
    assert_eq!(s.target("#1"), Some(1));
    assert_eq!(s.target("2"), Some(2));
    s.config.as_mut().unwrap().numeric_nicks = false;
    cmd(&mut s, 2, "/NICK 42");
    assert!(s.closing.contains(&2));
}
#[test]
fn missing_cartridges_use_per_recipient_consent_and_fragmented_binary_blocks() {
    let mut s = setup(3);
    let caps = |s: &mut Server, i, p| {
        s.receive(i, &[58, 2, 0, b'C', p]).unwrap();
    };
    caps(&mut s, 0, 1);
    caps(&mut s, 1, 1);
    caps(&mut s, 2, 0);
    cmd(&mut s, 0, "/CREATE cart");
    cmd(&mut s, 1, "/J 0");
    cmd(&mut s, 2, "/J 0");
    cmd(&mut s, 0, "/ROM ON");
    assert!(!s.games[&0].settings.force_rom);
    s.config.as_mut().unwrap().rom_policy = "all".into();
    s.receive(0, b"\x0async.sfc\0").unwrap();
    s.receive(2, &[11]).unwrap();
    for i in 0..3 {
        drain(&mut s, i);
    }
    s.receive(1, &[13]).unwrap();
    assert_eq!(
        s.output(0).unwrap().drain(..).collect::<Vec<_>>(),
        b"\x3a\x06\0Q\x01\0\0\0\0"
    );
    let packet = b"\x3a\x0c\0D\x01\0\0\0\0\x04\0\0\0\xff\x0d";
    assert_eq!(s.receive(0, &packet[..7]), Ok(0));
    s.receive(0, packet).unwrap();
    assert_eq!(s.output(1).unwrap().drain(..).collect::<Vec<_>>(), packet);
    s.receive(1, b"\x3a\x05\0A\x02\0\0\0").unwrap();
    assert!(s
        .output(0)
        .unwrap()
        .make_contiguous()
        .ends_with(b"Q\x01\x02\0\0\0"));
    let last = b"\x3a\x0c\0D\x01\x02\0\0\0\x04\0\0\0\x02\0";
    s.receive(0, last).unwrap();
    s.receive(1, &[11]).unwrap();
    assert!(s.room(0).unwrap().loading.is_none());
    assert_eq!(s.output(1).unwrap().back(), Some(&11));
}

#[test]
fn assigned_rom_admission_waits_for_the_client_when_required() {
    let mut s = setup(3);
    s.config.as_mut().unwrap().require_rom = true;
    s.receive(0, b"\x0acart.sfc\0").unwrap();
    cmd(&mut s, 1, "/J 0");
    assert!(drain(&mut s, 1).contains("VERIFYROM 0 cart.sfc"));
    assert_eq!(s.game(1), None);
    s.receive(1, &[58, 2, 0, b'J', 0]).unwrap();
    assert_eq!(s.game(1), None);
    s.config.as_mut().unwrap().rom_policy = "rom_rooms".into();
    cmd(&mut s, 0, "/ROM ON");
    cmd(&mut s, 1, "/J 0");
    assert!(drain(&mut s, 1).contains("VERIFYROM 1 cart.sfc"));
    // A capacity change during the client-side test still takes effect.
    cmd(&mut s, 0, "/P 1");
    s.receive(1, &[58, 2, 0, b'J', 1]).unwrap();
    assert_eq!(s.game(1), None);
    cmd(&mut s, 0, "/P 5");
    cmd(&mut s, 1, "/J 0");
    s.receive(1, &[58, 2, 0, b'J', 1]).unwrap();
    assert_eq!(s.game(1), Some(0));
    s.config.as_mut().unwrap().require_rom = false;
    cmd(&mut s, 2, "/J 0");
    assert_eq!(s.game(2), Some(0));
}

#[test]
fn chat_mode_solo_rom_starts_without_advertising_or_leaving_the_lobby() {
    let mut s = setup(2);
    cmd(&mut s, 0, "/MODE CHAT");
    drain(&mut s, 0);
    s.receive(0, b"\x0acart.sfc\0").unwrap();
    assert!(s.output(0).unwrap().contains(&11));
    start(&mut s, &[0]);
    assert!(s.playing(0));
    assert_eq!(s.game(0), None);
    assert!(s.games.is_empty());
    cmd(&mut s, 1, "/LMSG TEST");
    assert!(drain(&mut s, 0).contains("P1>TEST"));
}
