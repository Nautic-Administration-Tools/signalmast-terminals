//! HTTP file server: listing, download with ranges, and optional uploads with PUT.
use super::{
    folder::{Folder, Item, Problem},
    net::{self, Running, Shared, LONGEST, MONTHS, STALL},
    Login,
};
use anyhow::{ensure, Context};
use std::{
    fmt::Write as _,
    io::{self, Read, Seek, SeekFrom, Write},
    net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{atomic::Ordering::Relaxed, Arc},
    time::{Duration, Instant},
};

const CLIENTS: usize = 32;
const MAX_HEAD: usize = 16 << 10;
const HEAD_TIME: Duration = Duration::from_secs(15);

pub struct Options {
    /// None lets everybody in.
    pub login: Option<Login>,
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    /// Body bytes that arrived together with the head.
    rest: Vec<u8>,
}
impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn read_head(stream: &mut TcpStream, shared: &Shared) -> anyhow::Result<Request> {
    let start = Instant::now();
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    let end = loop {
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        ensure!(data.len() < MAX_HEAD, "request too long");
        let left = HEAD_TIME.checked_sub(start.elapsed()).unwrap_or_default();
        ensure!(!left.is_zero(), "request took too long");
        let n = net::receive(stream, &mut chunk, left, shared)?;
        ensure!(n > 0, "connection closed");
        data.extend(&chunk[..n]);
    };
    let head = std::str::from_utf8(&data[..end]).context("request is not text")?;
    let mut lines = head.split("\r\n");
    let mut words = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        anyhow::bail!("not an HTTP request")
    };
    ensure!(version.starts_with("HTTP/1."), "not an HTTP/1 request");
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').context("broken header")?;
        ensure!(
            !name.is_empty() && !name.contains([' ', '\t']),
            "broken header"
        );
        headers.push((name.to_owned(), value.trim().to_owned()));
    }
    for once in ["host", "content-length", "authorization", "range"] {
        let count = headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(once))
            .count();
        ensure!(count <= 1, "repeated header");
    }
    Ok(Request {
        method: method.into(),
        target: target.into(),
        headers,
        rest: data[end + 4..].to_vec(),
    })
}

/// A web page elsewhere can point its own name at this computer and then read what is served
/// here. Only accept addresses and the names of this computer.
fn own_name(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(name, _)| name),
    };
    if name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok() {
        return true;
    }
    let var = |key: &str| std::env::var(key).unwrap_or_default();
    let own = var(if cfg!(windows) {
        "COMPUTERNAME"
    } else {
        "HOSTNAME"
    });
    !own.is_empty()
        && [
            "".into(),
            ".local".into(),
            format!(".{}", var("USERDNSDOMAIN")),
        ]
        .iter()
        .any(|end| end != "." && name.eq_ignore_ascii_case(&format!("{own}{end}")))
}

fn unhex(text: &[u8]) -> Option<u8> {
    let digit = |c: u8| (c as char).to_digit(16);
    Some((digit(*text.first()?)? * 16 + digit(*text.get(1)?)?) as u8)
}

/// Decoded names, and whether the address ends like a folder.
fn parts(target: &str) -> Option<(Vec<String>, bool)> {
    let path = target.split(['?', '#']).next()?.strip_prefix('/')?;
    let mut parts = Vec::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        let raw = part.as_bytes();
        let mut bytes = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'%' {
                bytes.push(unhex(&raw[i + 1..])?);
                i += 3;
            } else {
                bytes.push(raw[i]);
                i += 1;
            }
        }
        parts.push(String::from_utf8(bytes).ok()?);
    }
    Some((parts, path.is_empty() || path.ends_with('/')))
}

pub fn encode(name: &str) -> String {
    name.bytes().fold(String::new(), |mut s, b| {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            s.push(b as char)
        } else {
            let _ = write!(s, "%{b:02X}");
        }
        s
    })
}
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Only types that a browser shows without running anything. The rest is a download.
fn content_type(name: &str) -> (&'static str, bool) {
    let end = name.rsplit_once('.').map_or("", |(_, e)| e);
    match end.to_ascii_lowercase().as_str() {
        "txt" | "log" | "cfg" | "conf" | "ini" | "md" | "csv" | "json" | "xml" | "yaml" | "yml"
        | "html" | "htm" | "sh" | "ks" => ("text/plain; charset=utf-8", true),
        "png" => ("image/png", true),
        "jpg" | "jpeg" => ("image/jpeg", true),
        "gif" => ("image/gif", true),
        "webp" => ("image/webp", true),
        "pdf" => ("application/pdf", true),
        _ => ("application/octet-stream", false),
    }
}

#[derive(Debug, PartialEq)]
enum Span {
    Whole,
    Part(u64, u64),
    Outside,
}
/// First and last byte. Several ranges at once get the whole file, which the standard allows.
fn range(value: Option<&str>, size: u64) -> Span {
    let Some((first, last)) = value
        .and_then(|v| v.strip_prefix("bytes="))
        .and_then(|v| v.split_once('-'))
    else {
        return Span::Whole;
    };
    let number = |s: &str| {
        let s = s.trim();
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().unwrap_or(u64::MAX))
    };
    match (first.trim(), number(first), number(last)) {
        ("", _, Some(0)) => Span::Outside,
        ("", _, Some(_)) if size == 0 => Span::Outside,
        ("", _, Some(n)) => Span::Part(size.saturating_sub(n), size - 1),
        (_, Some(a), None) if last.trim().is_empty() => {
            if a < size {
                Span::Part(a, size - 1)
            } else {
                Span::Outside
            }
        }
        (_, Some(a), Some(b)) if a <= b => {
            if a < size {
                Span::Part(a, b.min(size - 1))
            } else {
                Span::Outside
            }
        }
        _ => Span::Whole,
    }
}

fn http_date(item: &Item) -> String {
    let (y, mo, d, h, mi, s) = net::utc(item.modified);
    let days = item
        .modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_secs() / 86400);
    let day = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days % 7) as usize];
    let month = MONTHS[mo.clamp(1, 12) as usize - 1];
    format!("{day}, {d:02} {month} {y} {h:02}:{mi:02}:{s:02} GMT")
}
fn etag(item: &Item) -> String {
    let nanos = item
        .modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_nanos());
    format!("\"{:x}-{nanos:x}\"", item.size)
}

fn nonce() -> String {
    let mut bytes = [0u8; 16];
    // Without randomness the page works, only its script stays off.
    if getrandom::fill(&mut bytes).is_err() {
        return "none".into();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn page(parts: &[String], items: &[Item], uploads: bool, nonce: &str) -> String {
    let here = escape(&format!("/{}", parts.join("/")));
    let mut html = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{here}</title>\
         <style nonce=\"{nonce}\">body{{font:15px sans-serif;margin:2em}}td{{padding:.2em 1.5em .2em 0}}td+td{{text-align:right;color:#666}}</style>\
         </head><body><h1>{here}</h1><table>"
    );
    if !parts.is_empty() {
        html += "<tr><td><a href=\"../\">Up</a></td><td></td><td></td></tr>";
    }
    for i in items {
        let slash = if i.folder { "/" } else { "" };
        let (y, mo, d, h, mi, _) = net::utc(i.modified);
        let size = if i.folder {
            String::new()
        } else {
            i.size.to_string()
        };
        let _ = write!(
            html,
            "<tr><td><a href=\"./{}{slash}\">{}{slash}</a></td><td>{size}</td><td>{y}-{mo:02}-{d:02} {h:02}:{mi:02} UTC</td></tr>",
            encode(&i.name),
            escape(&i.name)
        );
    }
    html += "</table>";
    if uploads {
        let _ = write!(
            html,
            "<p><label>Upload a file <input type=\"file\" id=\"f\"></label> <span id=\"s\"></span></p><script nonce=\"{nonce}\">\
             f.onchange=async()=>{{const x=f.files[0];if(!x)return;s.textContent='Uploading...';\
             try{{const r=await fetch('./'+encodeURIComponent(x.name),{{method:'PUT',body:x}});\
             if(r.ok)location.reload();else s.textContent=await r.text()}}catch(e){{s.textContent='Upload failed'}}}}</script>"
        );
    }
    html + "</body></html>"
}

struct Client<'a> {
    stream: TcpStream,
    shared: &'a Shared,
}
impl Client<'_> {
    fn head(&mut self, status: &str, length: u64, extra: &[(&str, &str)]) -> io::Result<()> {
        let mut text = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\
             X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
             Cache-Control: no-cache\r\n"
        );
        for (name, value) in extra {
            let _ = write!(text, "{name}: {value}\r\n");
        }
        text += "\r\n";
        self.stream.write_all(text.as_bytes())
    }
    fn text(&mut self, status: &str, body: &str, extra: &[(&str, &str)]) -> io::Result<()> {
        let mut all = vec![("Content-Type", "text/plain; charset=utf-8")];
        all.extend(extra);
        let body = format!("{body}\n");
        self.head(status, body.len() as u64, &all)?;
        self.stream.write_all(body.as_bytes())
    }
    fn problem(&mut self, p: &Problem) -> io::Result<&'static str> {
        let status = match p {
            Problem::Missing => "404 Not Found",
            Problem::ReadOnly => "403 Forbidden",
            Problem::Exists => "409 Conflict",
            Problem::TooLarge => "413 Content Too Large",
            Problem::Failed(_) => "500 Internal Server Error",
        };
        self.text(status, &p.to_string(), &[])?;
        Ok(status)
    }
    /// An unread request body would reset the connection and lose the answer.
    fn finish(mut self) {
        let _ = self.stream.shutdown(Shutdown::Write);
        let start = Instant::now();
        let mut buffer = [0; 16384];
        while !self.shared.stopped() && start.elapsed() < Duration::from_secs(3) {
            match net::receive(
                &mut self.stream,
                &mut buffer,
                Duration::from_millis(500),
                self.shared,
            ) {
                Ok(n) if n > 0 => {}
                _ => break,
            }
        }
    }
}

fn get(c: &mut Client, r: &Request, folder: &Folder) -> io::Result<String> {
    let only_head = r.method == "HEAD";
    let Some((parts, slash)) = parts(&r.target) else {
        return Ok(c.problem(&Problem::Missing)?.into());
    };
    let item = match folder.info(&parts) {
        Ok(item) => item,
        Err(p) => return Ok(c.problem(&p)?.into()),
    };
    if item.folder {
        if !slash {
            let path: String = parts.iter().map(|p| format!("/{}", encode(p))).collect();
            c.text(
                "301 Moved Permanently",
                "This is a folder",
                &[("Location", &format!("{path}/"))],
            )?;
            return Ok("301".into());
        }
        let items = match folder.list(&parts) {
            Ok(items) => items,
            Err(p) => return Ok(c.problem(&p)?.into()),
        };
        let nonce = nonce();
        let html = page(&parts, &items, folder.rules.uploads, &nonce);
        let policy = format!("default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'; connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'");
        c.head(
            "200 OK",
            html.len() as u64,
            &[
                ("Content-Type", "text/html; charset=utf-8"),
                ("Content-Security-Policy", &policy),
            ],
        )?;
        if !only_head {
            net::send(&mut c.stream, html.as_bytes(), c.shared)?;
            c.shared.sent.fetch_add(html.len() as u64, Relaxed);
        }
        return Ok("200".into());
    }
    let (mut file, item) = match folder.open(&parts) {
        Ok(found) if !slash => found,
        Ok(_) => return Ok(c.problem(&Problem::Missing)?.into()),
        Err(p) => return Ok(c.problem(&p)?.into()),
    };
    let (tag, date) = (etag(&item), http_date(&item));
    // A resumed download continues only if the file is still the same.
    let same = r.header("If-Range").is_none_or(|v| v == tag || v == date);
    let span = range(r.header("Range").filter(|_| same), item.size);
    let (kind, shown) = content_type(&item.name);
    let mut extra = vec![
        ("Content-Type", kind),
        ("Accept-Ranges", "bytes"),
        ("ETag", &tag),
        ("Last-Modified", &date),
        ("Content-Security-Policy", "default-src 'none'; sandbox"),
    ];
    if !shown {
        extra.push(("Content-Disposition", "attachment"));
    }
    let note;
    let (status, first, length) = match span {
        Span::Whole => ("200 OK", 0, item.size),
        Span::Part(a, b) => {
            note = format!("bytes {a}-{b}/{}", item.size);
            extra.push(("Content-Range", &note));
            ("206 Partial Content", a, b - a + 1)
        }
        Span::Outside => {
            note = format!("bytes */{}", item.size);
            c.text(
                "416 Range Not Satisfiable",
                "Outside the file",
                &[("Content-Range", &note)],
            )?;
            return Ok("416".into());
        }
    };
    c.head(status, length, &extra)?;
    if only_head {
        return Ok(status[..3].into());
    }
    file.seek(SeekFrom::Start(first))?;
    let mut left = length;
    let mut buffer = vec![0; 64 << 10];
    let start = Instant::now();
    while left > 0 {
        if c.shared.stopped() || start.elapsed() > LONGEST {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let most = buffer
            .len()
            .min(usize::try_from(left).unwrap_or(usize::MAX));
        let n = file.read(&mut buffer[..most])?;
        if n == 0 {
            return Err(io::Error::other("the file became shorter"));
        }
        net::send(&mut c.stream, &buffer[..n], c.shared)?;
        c.shared.sent.fetch_add(n as u64, Relaxed);
        left -= n as u64;
    }
    Ok(format!("{}, {length} bytes sent", &status[..3]))
}

fn put(c: &mut Client, r: &mut Request, folder: &Folder) -> io::Result<String> {
    let found = parts(&r.target).filter(|(parts, slash)| !slash && !parts.is_empty());
    let Some((parts, _)) = found else {
        return Ok(c.problem(&Problem::Missing)?.into());
    };
    let length = r
        .header("Content-Length")
        .filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse::<u64>().ok());
    let Some(length) = length.filter(|_| r.header("Transfer-Encoding").is_none()) else {
        c.text("411 Length Required", "Send the size of the file", &[])?;
        return Ok("411".into());
    };
    if r.header("Content-Range").is_some() {
        c.text("400 Bad Request", "Send the whole file", &[])?;
        return Ok("400".into());
    }
    if folder.rules.uploads && length > folder.rules.largest {
        return Ok(c.problem(&Problem::TooLarge)?.into());
    }
    let mut upload = match folder.create(&parts) {
        Ok(upload) => upload,
        Err(p) => return Ok(c.problem(&p)?.into()),
    };
    if r.header("Expect")
        .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
    {
        c.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    let mut left = length;
    let mut rest = std::mem::take(&mut r.rest);
    let mut buffer = vec![0; 64 << 10];
    let start = Instant::now();
    while left > 0 {
        if c.shared.stopped() || start.elapsed() > LONGEST {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let most = buffer
            .len()
            .min(usize::try_from(left).unwrap_or(usize::MAX));
        let n = if rest.is_empty() {
            net::receive(&mut c.stream, &mut buffer[..most], STALL, c.shared)?
        } else {
            let n = rest.len().min(most);
            buffer[..n].copy_from_slice(&rest[..n]);
            rest.drain(..n);
            n
        };
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Err(p) = upload.write(&buffer[..n]) {
            return Ok(c.problem(&p)?.into());
        }
        c.shared.received.fetch_add(n as u64, Relaxed);
        left -= n as u64;
    }
    match upload.finish() {
        Ok(n) => {
            c.text("201 Created", "Saved", &[])?;
            Ok(format!("201, {n} bytes received"))
        }
        Err(p) => Ok(c.problem(&p)?.into()),
    }
}

fn answer(
    c: &mut Client,
    r: &mut Request,
    folder: &Folder,
    options: &Options,
) -> io::Result<String> {
    if !r.header("Host").is_none_or(own_name) {
        c.text(
            "421 Misdirected Request",
            "Use the address shown in Signalmast",
            &[],
        )?;
        return Ok("421, unknown host name".into());
    }
    if let Some(login) = &options.login {
        let given = r
            .header("Authorization")
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
            .and_then(|(_, code)| unbase64(code.trim()));
        if !given
            .as_ref()
            .is_some_and(|g| login.matches_pair(g.as_slice()))
        {
            if given.is_some() {
                // Slow down guessing.
                std::thread::sleep(Duration::from_secs(1));
            }
            c.text(
                "401 Unauthorized",
                "Enter the user and password shown in Signalmast",
                &[(
                    "WWW-Authenticate",
                    "Basic realm=\"Signalmast files\", charset=\"UTF-8\"",
                )],
            )?;
            let why = if given.is_some() {
                "401, wrong password"
            } else {
                "401, password needed"
            };
            return Ok(why.into());
        }
    }
    match r.method.as_str() {
        "GET" | "HEAD" => get(c, r, folder),
        "PUT" => put(c, r, folder),
        _ => {
            c.text(
                "405 Method Not Allowed",
                "Not supported",
                &[("Allow", "GET, HEAD, PUT")],
            )?;
            Ok("405".into())
        }
    }
}

fn unbase64(text: &str) -> Option<zeroize::Zeroizing<Vec<u8>>> {
    let mut out = zeroize::Zeroizing::new(Vec::new());
    let (mut bits, mut count) = (0u32, 0);
    for c in text.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(v);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(out)
}

fn client(stream: TcpStream, peer: SocketAddr, folder: &Folder, o: &Options, shared: &Shared) {
    let mut c = Client { stream, shared };
    let mut request = match read_head(&mut c.stream, shared) {
        Ok(r) => r,
        Err(e) => {
            // Browsers open spare connections and close them again without a request.
            if e.to_string() != "connection closed" && !shared.stopped() {
                shared.log(format!("{}  bad request: {e}", peer.ip()));
                let _ = c.text("400 Bad Request", "Bad request", &[]);
                c.finish();
            }
            return;
        }
    };
    let result = answer(&mut c, &mut request, folder, o);
    let result = result.unwrap_or_else(|_| "stopped before the end".into());
    let method: String = request.method.chars().take(10).collect();
    let shown = parts(&request.target).map_or(request.target.clone(), |(p, slash)| {
        let end = if slash && !p.is_empty() { "/" } else { "" };
        format!("/{}{end}", p.join("/"))
    });
    let shown: String = shown.chars().take(200).collect();
    shared.log(format!("{}  {method} {shown}  {result}", peer.ip()));
    c.finish();
}

pub fn start(
    listener: TcpListener,
    folder: Arc<Folder>,
    options: Options,
    shared: Arc<Shared>,
) -> io::Result<Running> {
    let s = shared.clone();
    net::serve(listener, shared, CLIENTS, move |stream, peer| {
        client(stream, peer, &folder, &options, &s)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_follow_the_standard() {
        for (value, want) in [
            ("bytes=0-0", Span::Part(0, 0)),
            ("bytes=2-", Span::Part(2, 9)),
            ("bytes=-3", Span::Part(7, 9)),
            ("bytes=-99", Span::Part(0, 9)),
            ("bytes=5-99", Span::Part(5, 9)),
            ("bytes=5-99999999999999999999999", Span::Part(5, 9)),
            ("bytes=10-", Span::Outside),
            ("bytes=-0", Span::Outside),
            ("bytes=5-2", Span::Whole),
            ("bytes=0-1,4-5", Span::Whole),
            ("lines=1-2", Span::Whole),
            ("bytes=x-2", Span::Whole),
            ("bytes=+1-2", Span::Whole),
        ] {
            assert_eq!(range(Some(value), 10), want, "{value}");
        }
        assert_eq!(range(Some("bytes=0-"), 0), Span::Outside);
        assert_eq!(range(None, 10), Span::Whole);
    }

    #[test]
    fn only_own_host_names() {
        for good in ["127.0.0.1:8080", "[::1]:8080", "localhost", "10.0.0.5"] {
            assert!(own_name(good), "{good}");
        }
        for bad in [
            "evil.example",
            "localhost.evil.example:80",
            "127.0.0.1.nip.io",
            "",
        ] {
            assert!(!own_name(bad), "{bad}");
        }
    }

    #[test]
    fn dates_and_names() {
        let item = Item {
            name: "a".into(),
            folder: false,
            size: 5,
            modified: std::time::UNIX_EPOCH + Duration::from_secs(784_111_777),
        };
        assert_eq!(http_date(&item), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(
            parts("/a%20b/%2e%2e/c%2Fd?x#y").unwrap().0,
            ["a b", "..", "c/d"]
        );
        for bad in ["a", "http://x/", "/%", "/%4", "/%zz", "/%ff"] {
            assert!(parts(bad).is_none(), "{bad}");
        }
        assert_eq!(
            unbase64("c2lnbmFsbWFzdDp4w6k=").unwrap().as_slice(),
            "signalmast:xé".as_bytes()
        );
    }

    #[test]
    fn hostile_names_stay_text() {
        let item = Item {
            name: "<img src=x onerror=alert(1)>&'\".txt".into(),
            folder: false,
            size: 1,
            modified: std::time::UNIX_EPOCH,
        };
        let html = page(&["<b>".into()], &[item], false, "n");
        assert!(!html.contains("<img") && !html.contains("<b>") && !html.contains("<script"));
        assert!(
            html.contains("href=\"./%3Cimg%20src%3Dx%20onerror%3Dalert%281%29%3E%26%27%22.txt\"")
        );
    }
}
