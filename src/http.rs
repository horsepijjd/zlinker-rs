use crate::json::invalid;
use std::collections::BTreeMap;
use std::io::{self, BufRead, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub(crate) struct TimedSocket {
    socket: TcpStream,
    deadline: Instant,
}

impl TimedSocket {
    pub(crate) fn new(socket: TcpStream, deadline: Instant) -> Self {
        Self { socket, deadline }
    }

    fn remaining(&self) -> io::Result<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(remaining.max(Duration::from_millis(1)))
    }
}

impl Read for TimedSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(buf)
    }
}

impl Write for TimedSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

pub(crate) fn line(reader: &mut impl BufRead, limit: usize) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    reader.take(limit as u64).read_until(b'\n', &mut line)?;
    if !line.ends_with(b"\n") {
        return Err(invalid("incomplete or oversized line"));
    }
    Ok(line)
}

pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) body: Vec<u8>,
}

pub(crate) fn read_response(
    input: &mut impl BufRead,
    head: bool,
    max_body: usize,
    extra_headers: &[&str],
) -> io::Result<Response> {
    let mut remaining = 16 * 1024;
    let (status, headers) = loop {
        let status_line = line(input, remaining.min(4096))?;
        remaining -= status_line.len();
        let status_line = std::str::from_utf8(&status_line).map_err(io::Error::other)?;
        let mut fields = status_line.split_ascii_whitespace();
        if !matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
            return Err(invalid("invalid HTTP response"));
        }
        let status = fields
            .next()
            .filter(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|code| code.parse::<u16>().ok())
            .filter(|code| (100..600).contains(code) && *code != 101)
            .ok_or_else(|| invalid("invalid or unsupported HTTP status"))?;
        let mut headers = BTreeMap::new();
        loop {
            let header = line(input, remaining)?;
            remaining -= header.len();
            if header == b"\r\n" {
                break;
            }
            let separator = header
                .iter()
                .position(|&byte| byte == b':')
                .ok_or_else(|| invalid("invalid HTTP header"))?;
            let key = std::str::from_utf8(&header[..separator]).map_err(io::Error::other)?;
            let key = key.to_ascii_lowercase();
            if !matches!(key.as_str(), "content-length" | "transfer-encoding")
                && !extra_headers.contains(&key.as_str())
            {
                continue;
            }
            let value = std::str::from_utf8(&header[separator + 1..]).map_err(io::Error::other)?;
            if headers.insert(key, value.trim_ascii().to_owned()).is_some() {
                return Err(invalid("duplicate HTTP header"));
            }
        }
        if status >= 200 {
            break (status, headers);
        }
    };

    let mut body = Vec::new();
    if !head && !matches!(status, 204 | 304) {
        if let Some(encoding) = headers.get("transfer-encoding") {
            if !encoding.eq_ignore_ascii_case("chunked") || headers.contains_key("content-length") {
                return Err(invalid("unsupported HTTP response framing"));
            }
            read_chunks(input, &mut body, max_body)?;
        } else if let Some(length) = headers.get("content-length") {
            let len = length
                .parse::<usize>()
                .ok()
                .filter(|&n| n <= max_body && length.bytes().all(|b| b.is_ascii_digit()))
                .ok_or_else(|| invalid("invalid HTTP content length"))?;
            body.resize(len, 0);
            input.read_exact(&mut body)?;
        } else {
            input.take((max_body + 1) as u64).read_to_end(&mut body)?;
            if body.len() > max_body {
                return Err(invalid("oversized HTTP response"));
            }
        }
    }
    Ok(Response {
        status,
        headers,
        body,
    })
}

fn read_chunks(input: &mut impl BufRead, body: &mut Vec<u8>, max_body: usize) -> io::Result<()> {
    loop {
        let header = line(input, 1024)?;
        let text = std::str::from_utf8(&header).map_err(io::Error::other)?;
        let size = text.trim_ascii_end().split(';').next().unwrap_or("");
        let size = usize::from_str_radix(size, 16)
            .ok()
            .filter(|&n| n <= max_body - body.len() && size.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| invalid("invalid HTTP chunk size"))?;
        if size == 0 {
            let mut limit = 4096;
            loop {
                let trailer = line(input, limit)?;
                limit -= trailer.len();
                if trailer == b"\r\n" {
                    return Ok(());
                }
            }
        }
        let start = body.len();
        body.resize(start + size, 0);
        input.read_exact(&mut body[start..])?;
        let mut end = [0; 2];
        input.read_exact(&mut end)?;
        if end != *b"\r\n" {
            return Err(invalid("invalid HTTP chunk terminator"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_informational_and_close_delimited_responses() {
        let mut input = &b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.0 200 OK\r\n\r\n[]"[..];
        let response = read_response(&mut input, false, 2, &[]).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"[]");
    }

    #[test]
    fn rejects_oversized_or_incomplete_response_bodies() {
        for mut input in [
            b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n[ ]".as_slice(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[".as_slice(),
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n[]\r\n1\r\n \r\n0\r\n\r\n"
                .as_slice(),
            b"HTTP/1.0 200 OK\r\n\r\n[ ]".as_slice(),
        ] {
            assert!(read_response(&mut input, false, 2, &[]).is_err());
        }
    }
}
