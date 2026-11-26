// Run one scenario per process so the OS peak belongs to that workload.
use super::*;
use std::time::Instant;
#[test]
#[ignore]
fn benchmark() {
    use std::env;
    let scenario = env::var("ZLINKER_BENCH").unwrap();
    let mut s = setup(128);
    let rounds = if scenario == "moderation-disk" {
        100
    } else if matches!(scenario.as_str(), "saves" | "states") {
        2000
    } else {
        12000
    };
    let state = env::temp_dir().join(format!("zlinker-benchmark-{}.txt", std::process::id()));
    if scenario == "moderation-disk" {
        s.config.as_mut().unwrap().state = Some(state.clone());
    }
    if matches!(
        scenario.as_str(),
        "listing" | "chat" | "pings" | "directory"
    ) {
        for g in 0..32 {
            cmd(&mut s, g * 4, "/CREATE CART");
            for i in 1..4 {
                cmd(&mut s, g * 4 + i, &format!("/J {g}"));
            }
        }
    }
    if matches!(
        scenario.as_str(),
        "settings" | "saves" | "states" | "frames"
    ) {
        cmd(&mut s, 0, "/CREATE CART");
        for i in 1..5 {
            cmd(&mut s, i, "/J 0");
        }
        s.config.as_mut().unwrap().ready = scenario == "settings";
    }
    if scenario == "frames" {
        start(&mut s, &[0, 1, 2, 3, 4]);
    }
    let save = vec![7; 131072];
    let mut chunk = vec![7; 2048];
    chunk[0] = 1;
    for id in 0..128 {
        s.output(id).unwrap().clear();
    }
    let start = Instant::now();
    for i in 0..rounds {
        match scenario.as_str() {
            "connections" => {
                add(&mut s, 128, i % 2 == 0);
                s.disconnect(128);
            }
            "rooms" => {
                s.receive(0, b"\x0acart.sfc\0").unwrap();
                let n = s.game(0).unwrap();
                cmd(&mut s, 1, &format!("/J {n}"));
                cmd(&mut s, 0, "/S");
                s.receive(0, &[12]).unwrap();
                s.receive(1, &[12]).unwrap();
                cmd(&mut s, 0, "/ROOMBAN P1");
                cmd(&mut s, 0, "/L");
                cmd(&mut s, 0, "/CREATE MANUAL");
                cmd(&mut s, 0, "/L");
                cmd(&mut s, 0, "/RESETIDS");
            }
            "directory" => {
                assert!(!s.master_report().is_empty());
                if s.game(3).is_some() {
                    cmd(&mut s, 3, "/L");
                }
                cmd(&mut s, 3, "/ROOMS 0");
                cmd(&mut s, 3, "/MYIP");
            }
            "listing" => {
                cmd(&mut s, 0, "/G");
                cmd(&mut s, 0, "/O RU");
            }
            "chat" => {
                for m in [
                    "/LOBBY OFF",
                    "/MSG P3 HEY",
                    "/LMSG HI",
                    "/LME WAVES",
                    "/IGNORE P2",
                    "/IGNORE P2",
                    "/INFO P3",
                    "/NICK TEMP",
                    "/NICK P0",
                    "/GAMEINFO",
                    "/LOBBY ON",
                ] {
                    cmd(&mut s, 0, m)
                }
            }
            "settings" => {
                for m in [
                    "/P 5",
                    "/SAVE 2",
                    "/STATE OFF",
                    "/PW FOO",
                    "/CON UDP",
                    "/SAMEDELAY OFF",
                    "/DELAY 7",
                    "/R",
                    "/R",
                    "/SAMEDELAY ON",
                ] {
                    cmd(&mut s, 0, m)
                }
            }
            "moderation-disk" => {
                for m in [
                    "/MOD P1",
                    "/SILENCE P2 1M",
                    "/BAN P2 1H",
                    "/UNBAN P2",
                    "/UNMUTE P2",
                    "/BANLIST",
                    "/VERIFY P3",
                    "/UNVERIFY P3",
                    "/UNMOD P1",
                ] {
                    cmd(&mut s, 0, m);
                    s.closing.clear();
                }
            }
            "announcements" => {
                cmd(&mut s, 0, "/CREATE CART");
                cmd(&mut s, 0, "/ANNOUNCE HI");
                cmd(&mut s, 0, "/ANNOUNCEALL HI");
                let n = s.game(0).unwrap();
                cmd(&mut s, 0, &format!("/ANNOUNCEGAME {n} HI"));
                cmd(&mut s, 0, "/L");
            }
            "frames" => {
                for p in 0..5 {
                    s.receive(p, &[2, 0, i as u8, p as u8, 0]).unwrap();
                }
            }
            "saves" => {
                for p in 0..5 {
                    s.receive(p, &[if p == 0 { 233 } else { 234 }, 0, 0, 2, 0])
                        .unwrap();
                }
                s.receive(0, &save).unwrap();
            }
            "states" => {
                let size: usize = 274047;
                s.receive(0, &[14, size as u8, (size >> 8) as u8, (size >> 16) as u8])
                    .unwrap();
                for offset in (0..size).step_by(2047) {
                    let length = 1 + (size - offset).min(2047);
                    assert_eq!(s.receive(0, &chunk[..length]).unwrap(), length);
                }
            }
            "pings" => {
                let t = Instant::now();
                for u in s.users.values_mut() {
                    u.next_probe = t;
                }
                s.tick(t);
                for id in 0..128 {
                    let n = s.users[&id].nonce;
                    s.receive(id, &[53, n]).unwrap();
                }
            }
            "timeouts" => {
                let mut stale = setup(8);
                stale.tick(Instant::now() + Duration::from_secs(1000));
                assert_eq!(stale.closing.len(), 8);
                for id in 0..8 {
                    stale.disconnect(id);
                }
            }
            _ => panic!("unknown benchmark"),
        }
        let drain_count = if matches!(scenario.as_str(), "pings" | "chat" | "announcements") {
            128
        } else {
            5
        };
        for id in 0..drain_count {
            s.output(id).unwrap().clear();
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    println!("BENCH {scenario} {rounds} {elapsed:.6}");
    if scenario == "moderation-disk" {
        std::fs::remove_file(state).unwrap();
    }
}
