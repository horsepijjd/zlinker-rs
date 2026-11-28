use crate::room::public::{config::Config, Server};
use crate::logging::{self, Level};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::{Duration, Instant};

pub struct Publisher {
    proof: Option<(String, String)>,
    reports: SyncSender<(String, usize)>,
    next: Instant,
    last_sent: Instant,
    previous: Option<(String, usize)>,
}
impl Publisher {
    pub fn start(cfg: &Config, port: u16) -> Option<Self> {
        if !cfg.master_enabled {
            return None;
        }
        let url = cfg.master_url.clone()?;
        let proof = if cfg.master_token.is_none() {
            let bytes = random_bytes()
                .map_err(|e| logging::event(Level::Error, format_args!("directory randomness: {e}")))
                .ok()?;
            let hex = |s: &[u8]| s.iter().map(|b| format!("{b:02x}")).collect::<String>();
            Some((hex(&bytes[..16]), hex(&bytes[16..])))
        } else {
            None
        };
        let token = match &proof {
            Some((nonce, key)) => format!("AUTO\t{port}\t{}\t{nonce}\t{key}", cfg.master_name),
            None => cfg.master_token.clone()?,
        };
        let user_limit = cfg.max_users;
        let (reports, queue) = sync_channel::<(String, usize)>(1);
        std::thread::spawn(move || {
            for (report, games) in queue {
                let result = (|| -> std::io::Result<bool> {
                    let mut child = Command::new("curl")
                        .args([
                            "--disable",
                            "--silent",
                            "--show-error",
                            "--fail",
                            "--max-time",
                            "6",
                            "--proto",
                            "=https,http",
                            "--header",
                            &format!("X-ZBattle-Stats: {user_limit} {games}"),
                            "--data-binary",
                            "@-",
                            "--url",
                            &url,
                        ])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()?;
                    let written = writeln!(
                        child.stdin.take().unwrap(),
                        "{token}\n{}",
                        report.trim_end_matches('\n')
                    );
                    let status = child.wait()?;
                    Ok(written.is_ok() && status.success())
                })();
                if !matches!(result, Ok(true)) {
                    logging::event(Level::Warn, format_args!("master directory update failed: check URL, token and curl"));
                }
            }
        });
        let now = Instant::now();
        Some(Self {
            proof,
            reports,
            next: now,
            last_sent: now,
            previous: None,
        })
    }
    pub fn answer(&self, request: &[u8]) -> Option<&str> {
        let (nonce, key) = self.proof.as_ref()?;
        (request == format!("ZB2?{nonce}\n").as_bytes()).then_some(key)
    }
    pub fn tick(&mut self, room: &Server, t: Instant) {
        if t < self.next {
            return;
        }
        self.next = t + Duration::from_secs(2);
        let snapshot = (room.master_report(), room.game_count());
        if self.previous.as_ref() == Some(&snapshot) && t - self.last_sent < Duration::from_secs(20)
        {
            return;
        }
        if self.reports.try_send(snapshot.clone()).is_ok() {
            self.previous = Some(snapshot);
            self.last_sent = t;
        }
    }
}

pub fn random_bytes() -> std::io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    #[cfg(windows)]
    {
        #[link(name = "advapi32")]
        extern "system" {
            fn SystemFunction036(buf: *mut u8, len: u32) -> u8;
        }
        if unsafe { SystemFunction036(bytes.as_mut_ptr(), bytes.len() as u32) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(not(windows))]
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(bytes)
}
