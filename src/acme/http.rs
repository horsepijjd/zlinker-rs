use crate::http::{line, TimedSocket};
use std::io::{self, BufReader, ErrorKind, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};

pub(super) struct ChallengeListener {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl ChallengeListener {
    pub fn start(addr: (IpAddr, u16), path: String, token: String) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((socket, _)) => {
                        let _ = answer(socket, &path, &token);
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20))
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for ChallengeListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn answer(socket: TcpStream, path: &str, token: &str) -> io::Result<()> {
    socket.set_nonblocking(false)?;
    let mut input = BufReader::new(TimedSocket::new(
        socket,
        Instant::now() + Duration::from_secs(2),
    ));
    let request = line(&mut input, 4096)?;
    let text = std::str::from_utf8(&request).map_err(io::Error::other)?;
    let mut fields = text.split_ascii_whitespace();
    let valid = fields.next() == Some("GET")
        && fields.next() == Some(path)
        && matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1"))
        && fields.next().is_none();
    let mut budget = 8192;
    loop {
        let header = line(&mut input, budget)?;
        if header == b"\r\n" {
            break;
        }
        budget -= header.len();
    }
    let (status, body) = if valid {
        ("200 OK", token)
    } else {
        ("404 Not Found", "")
    };
    write!(input.get_mut(), "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}
