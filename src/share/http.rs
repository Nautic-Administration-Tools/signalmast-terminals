//! HTTP/1.1 with one request for each connection. A stranger can reach this, so everything has a
//! size and a deadline, and an unwanted body is not read at all.
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

const HEAD: usize = 16 << 10;
const HEAD_TIME: Duration = Duration::from_secs(10);
const BODY_TIME: Duration = Duration::from_secs(30);

pub struct Request {
    stream: TcpStream,
    pub method: String,
    pub path: String,
    headers: Vec<(String, String)>,
    /// What came after the headers in the same packet.
    start: Vec<u8>,
}
/// Read once, but not beyond the deadline.
fn read(s: &mut TcpStream, buf: &mut [u8], end: Instant) -> Result<usize> {
    let left = end.saturating_duration_since(Instant::now());
    ensure!(!left.is_zero(), "The request takes too long");
    s.set_read_timeout(Some(left))?;
    Ok(s.read(buf)?)
}
impl Request {
    /// None for a connection that closes without a request.
    pub fn read(mut stream: TcpStream) -> Result<Option<Self>> {
        // On Windows a connection takes this over from the listener.
        stream.set_nonblocking(false)?;
        stream.set_write_timeout(Some(BODY_TIME))?;
        let end = Instant::now() + HEAD_TIME;
        let mut got = Vec::new();
        let mut buf = [0; 4096];
        loop {
            let n = read(&mut stream, &mut buf, end)?;
            if n == 0 {
                return Ok(None);
            }
            got.extend(&buf[..n]);
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let mut head = httparse::Request::new(&mut headers);
            if let httparse::Status::Complete(at) = head.parse(&got)? {
                let text = |v: Option<&str>| v.unwrap_or_default().to_owned();
                let (method, path) = (text(head.method), text(head.path));
                let headers = head.headers.iter().map(|h| {
                    let value = std::str::from_utf8(h.value).context("Unreadable header")?;
                    Ok((h.name.to_ascii_lowercase(), value.trim().to_owned()))
                });
                return Ok(Some(Self {
                    method,
                    path,
                    headers: headers.collect::<Result<_>>()?,
                    start: got.split_off(at),
                    stream,
                }));
            }
            ensure!(got.len() < HEAD, "The headers are too large");
        }
    }
    pub fn header(&self, name: &str) -> &str {
        let found = self.headers.iter().find(|(n, _)| n == name);
        found.map_or("", |(_, v)| v)
    }
    /// None when it is larger than `most`. An error when it does not arrive completely.
    pub fn body(&mut self, most: usize) -> Result<Option<Vec<u8>>> {
        let sizes = self.headers.iter().filter(|(n, _)| n == "content-length");
        let mut sizes: Vec<_> = sizes.map(|(_, v)| v.as_str()).collect();
        sizes.dedup();
        ensure!(
            self.header("transfer-encoding").is_empty() && sizes.len() == 1,
            "A body needs one Content-Length"
        );
        let Ok(size) = sizes[0].parse::<usize>() else {
            bail!("Content-Length is not a number")
        };
        if size > most {
            return Ok(None);
        }
        if self.header("expect").eq_ignore_ascii_case("100-continue") {
            self.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?
        }
        let mut body = std::mem::take(&mut self.start);
        let end = Instant::now() + BODY_TIME;
        let mut buf = [0; 16 << 10];
        while body.len() < size {
            let n = read(&mut self.stream, &mut buf, end)?;
            ensure!(n > 0, "The connection closed too early");
            body.extend(&buf[..n])
        }
        body.truncate(size);
        Ok(Some(body))
    }
    pub fn respond(mut self, code: u16, headers: &[(&str, &str)], body: &[u8]) -> Result<()> {
        let reason = match code {
            200 => "OK",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            409 => "Conflict",
            412 => "Precondition Failed",
            413 => "Content Too Large",
            503 => "Service Unavailable",
            _ => "Error",
        };
        let mut head = format!(
            "HTTP/1.1 {code} {reason}\r\nConnection: close\r\nContent-Type: application/json\r\n\
             Cache-Control: no-store\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (name, value) in headers {
            head += &format!("{name}: {value}\r\n")
        }
        head += "\r\n";
        self.stream.write_all(head.as_bytes())?;
        if self.method != "HEAD" {
            self.stream.write_all(body)?
        }
        self.stream.flush()?;
        // Closing with unread data resets the connection, and the answer could get lost. Take a
        // little of an unwanted body, for a moment.
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
        let end = Instant::now() + Duration::from_secs(1);
        let mut buf = [0; 16 << 10];
        while matches!(read(&mut self.stream, &mut buf, end), Ok(n) if n > 0) {}
        Ok(())
    }
}
