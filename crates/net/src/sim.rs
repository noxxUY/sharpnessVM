//! The other side of the simulated internet: DNS answers, and just enough of HTTP, SMTP and FTP for a program to go on
//! with what it wanted to do. Nothing here can reach a network: it turns bytes into bytes.

use std::net::Ipv4Addr;
use std::time::Instant;

use crate::inspect::{self, Item, Request};
use crate::record::{Log, Names, TcpLog};

/// Most bytes given to a service at once, which bounds the replies that wait.
pub const PIECE: usize = 2048;
const MAX_LINE: usize = 1000;
const MAX_DNS: usize = 4096;
const TTL: u32 = 60;

// ---------------------------------------------------------------- DNS

/// Answers a DNS query. None if it does not deserve an answer.
pub fn dns_reply(m: &[u8], names: &mut Names) -> Option<Vec<u8>> {
    if m.len() < 12 || m[2] & 0x80 != 0 {
        return None;
    }
    let question = inspect::dns_question(m);
    let mut r = m[..question.as_ref().map_or(12, |q| q.end)].to_vec();
    // Response, recursion available; the operation and "recursion desired" are the client's.
    r[2] = 0x80 | m[2] & 0x79;
    r[3] = 0x80;
    r[4..12].fill(0);
    let Some(q) = question else {
        r[3] |= 1; // format error
        return Some(r);
    };
    r[5] = 1;
    if m[2] & 0x78 != 0 {
        r[3] |= 4; // not implemented
        return Some(r);
    }
    let mut answer = |kind: u16, data: &[u8]| {
        r[7] += 1;
        r.extend_from_slice(&[0xC0, 12]);
        r.extend_from_slice(&kind.to_be_bytes());
        r.extend_from_slice(&[0, 1]);
        r.extend_from_slice(&TTL.to_be_bytes());
        r.extend_from_slice(&(data.len() as u16).to_be_bytes());
        r.extend_from_slice(data);
    };
    let first = q.name.split('.').next().unwrap_or("");
    match q.kind {
        // Windows looks for a proxy and a tunnel under these names; finding them would change how it connects.
        _ if first == "wpad" || first == "isatap" => r[3] |= 3,
        // Windows compares this one with the address it expects to decide that it is online.
        1 | 255 if q.name == "dns.msftncsi.com" => answer(1, &[131, 107, 255, 255]),
        1 | 255 if q.name == "localhost" => answer(1, &[127, 0, 0, 1]),
        1 | 255 if !q.name.is_empty() => answer(1, &names.address_for(&q.name).octets()),
        12 => match pointer(&q.name).and_then(|ip| names.name_of(ip)).and_then(wire_name) {
            Some(n) => answer(12, &n),
            None => r[3] |= 3, // no such name
        },
        15 => answer(15, b"\x00\x0a\x04mail\xc0\x0c"),
        _ => {} // the name exists, but not this type
    }
    Some(r)
}

/// The address in a reverse lookup name.
fn pointer(name: &str) -> Option<Ipv4Addr> {
    let ip: Ipv4Addr = name.strip_suffix(".in-addr.arpa")?.parse().ok()?;
    let [a, b, c, d] = ip.octets();
    Some(Ipv4Addr::new(d, c, b, a))
}

fn wire_name(name: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(name.len() + 2);
    for l in name.split('.') {
        if l.is_empty() || l.len() > 63 || l.contains('\\') {
            return None;
        }
        out.push(l.len() as u8);
        out.extend_from_slice(l.as_bytes());
    }
    out.push(0);
    Some(out)
}

// ---------------------------------------------------------------- HTTP

const GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff!\xf9\x04\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
const HTML: &[u8] = b"<!DOCTYPE html><html><head><title>Welcome</title></head><body><p>It works.</p></body></html>\n";
const ZIP: &[u8] = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
const PDF: &[u8] = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj 2 0 obj<</Type/Pages/Kids[]/Count 0>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n";

/// A DOS program that ends at once; Windows does not run it.
fn program() -> Vec<u8> {
    let mut b = vec![0; 64];
    b[..2].copy_from_slice(b"MZ");
    b[2] = 69; // bytes in the last page
    b[4] = 1; // pages
    b[8] = 4; // header size, in units of 16 bytes
    b.extend_from_slice(&[0xB8, 0x00, 0x4C, 0xCD, 0x21]);
    b
}

/// Status, type and body for a request.
fn page(r: &Request) -> (&'static str, &'static str, Vec<u8>) {
    let ok = "200 OK";
    // Requests to a proxy have the whole address in the path.
    let path = match r.info.path.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, p)| p),
        None => r.info.path.trim_start_matches('/'),
    };
    let path = path.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    // How systems and browsers decide that they are online.
    match path.as_str() {
        "connecttest.txt" => return (ok, "text/plain", b"Microsoft Connect Test".to_vec()),
        "ncsi.txt" => return (ok, "text/plain", b"Microsoft NCSI".to_vec()),
        "generate_204" | "gen_204" => return ("204 No Content", "text/plain", Vec::new()),
        "success.txt" => return (ok, "text/plain", b"success\n".to_vec()),
        "check_network_status.txt" => return (ok, "text/plain", b"NetworkManager is online\n".to_vec()),
        "hotspot-detect.html" | "library/test/success.html" => {
            return (ok, "text/html", b"<HTML><HEAD><TITLE>Success</TITLE></HEAD><BODY>Success</BODY></HTML>".to_vec());
        }
        _ => {}
    }
    let file = path.rsplit('/').next().unwrap_or("");
    let (kind, body): (_, Vec<u8>) = match file.rsplit_once('.').map_or("", |(_, e)| e) {
        "txt" | "log" | "csv" | "ini" | "ps1" | "bat" | "cmd" | "vbs" | "sh" | "py" => ("text/plain", b"\r\n".to_vec()),
        "json" => ("application/json", b"{}".to_vec()),
        "xml" => ("text/xml", b"<?xml version=\"1.0\"?><root/>".to_vec()),
        "js" => ("application/javascript", b";\n".to_vec()),
        "css" => ("text/css", b"\n".to_vec()),
        "gif" | "png" | "jpg" | "jpeg" | "ico" | "bmp" | "webp" => ("image/gif", GIF.to_vec()),
        "zip" | "jar" | "docx" | "xlsx" => ("application/zip", ZIP.to_vec()),
        "pdf" => ("application/pdf", PDF.to_vec()),
        "exe" | "dll" | "scr" | "sys" | "com" => ("application/x-msdownload", program()),
        "bin" | "dat" | "cab" | "msi" | "crl" | "crt" | "7z" | "rar" | "gz" => ("application/octet-stream", Vec::new()),
        _ if r.json => ("application/json", b"{}".to_vec()),
        _ => ("text/html", HTML.to_vec()),
    };
    (ok, kind, body)
}

fn http_reply(r: &Request, out: &mut Vec<u8>) {
    if r.info.method == "CONNECT" {
        out.extend_from_slice(b"HTTP/1.1 200 Connection established\r\n\r\n");
        return;
    }
    let (status, kind, body) = page(r);
    let connection = if r.keep_alive { "keep-alive" } else { "close" };
    let head = format!(
        "HTTP/1.1 {status}\r\nServer: nginx\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n",
        body.len()
    );
    out.extend_from_slice(head.as_bytes());
    if r.info.method != "HEAD" {
        out.extend_from_slice(&body);
    }
}

// ---------------------------------------------------------------- services

enum Smtp {
    Command,
    /// Answers still expected from the client before it is let in.
    Login(u8),
    Message,
}

enum Kind {
    /// HTTP and TLS, on any port; whatever else arrives is listened to without a word.
    Any,
    Smtp(Smtp),
    Ftp(Ipv4Addr),
    /// Messages preceded by their length.
    Dns,
}

/// One TCP connection's other end.
pub struct Service {
    kind: Kind,
    /// Input waiting for the rest of its line or message.
    input: Vec<u8>,
    pub out: Vec<u8>,
    /// Close when `out` is sent.
    pub close: bool,
    /// The reason to close is that TLS began.
    pub tls: bool,
    pub closed_at: Option<Instant>,
}

impl Service {
    pub fn new(address: Ipv4Addr, port: u16) -> Self {
        let (kind, greeting): (_, &[u8]) = match port {
            21 => (Kind::Ftp(address), b"220 FTP server ready\r\n"),
            25 | 587 | 2525 => (Kind::Smtp(Smtp::Command), b"220 mail ESMTP ready\r\n"),
            53 => (Kind::Dns, b""),
            _ => (Kind::Any, b""),
        };
        Self { kind, input: Vec::new(), out: greeting.to_vec(), close: false, tls: false, closed_at: None }
    }

    /// What the inspector found in the guest's data.
    pub fn item(&mut self, item: &Item) {
        match item {
            Item::Tls(_) => {
                self.out.extend_from_slice(&[0x15, 3, 1, 0, 2, 2, 40]); // fatal alert: handshake failure
                (self.close, self.tls) = (true, true);
            }
            Item::Continue if matches!(self.kind, Kind::Any) => {
                self.out.extend_from_slice(b"HTTP/1.1 100 Continue\r\n\r\n");
            }
            Item::Http(r) if matches!(self.kind, Kind::Any) && !self.close => {
                http_reply(r, &mut self.out);
                self.close = !r.keep_alive;
            }
            _ => {}
        }
    }

    /// The guest's data as it came, up to [`PIECE`] bytes.
    pub fn bytes(&mut self, data: &[u8], log: &mut Log, tcp: Option<&TcpLog>) {
        if self.close {
            return;
        }
        match self.kind {
            Kind::Any => {}
            Kind::Dns => self.dns(data, log, tcp),
            Kind::Smtp(_) | Kind::Ftp(_) => {
                for b in data {
                    if *b != b'\n' {
                        // The end of a line that is too long is ignored.
                        if self.input.len() < MAX_LINE {
                            self.input.push(*b);
                        }
                        continue;
                    }
                    let line = std::mem::take(&mut self.input);
                    self.line(line.trim_ascii_end());
                    if self.close {
                        return;
                    }
                }
            }
        }
    }

    fn dns(&mut self, data: &[u8], log: &mut Log, tcp: Option<&TcpLog>) {
        self.input.extend_from_slice(data);
        while let [h, l, rest @ ..] = &self.input[..] {
            let n = u16::from_be_bytes([*h, *l]) as usize;
            if n > MAX_DNS {
                self.close = true;
                return;
            }
            let Some(message) = rest.get(..n) else { return };
            if let Some(t) = tcp {
                log.tcp_dns(t, message, false);
            }
            if let Some(r) = dns_reply(message, &mut log.names) {
                if let Some(t) = tcp {
                    log.tcp_dns(t, &r, true);
                }
                self.out.extend_from_slice(&(r.len() as u16).to_be_bytes());
                self.out.extend_from_slice(&r);
            }
            self.input.drain(..n + 2);
        }
    }

    fn line(&mut self, line: &[u8]) {
        let word = line.split(|b| *b == b' ').next().unwrap_or(&[]).to_ascii_uppercase();
        let word = std::str::from_utf8(&word).unwrap_or("");
        let reply = match &mut self.kind {
            Kind::Smtp(state) => match (&*state, word) {
                (Smtp::Message, _) if line == b"." => {
                    *state = Smtp::Command;
                    "250 2.0.0 Ok: queued"
                }
                (Smtp::Message, _) => return,
                (Smtp::Login(2), _) => {
                    *state = Smtp::Login(1);
                    "334 UGFzc3dvcmQ6" // "Password:"
                }
                (Smtp::Login(_), _) => {
                    *state = Smtp::Command;
                    "235 2.7.0 Authentication successful"
                }
                (_, "EHLO") => "250-mail\r\n250-SIZE 35882577\r\n250-AUTH LOGIN PLAIN\r\n250 8BITMIME",
                (_, "AUTH") => {
                    // The first answer may come with the command.
                    let answers = line.split(|b| *b == b' ').filter(|w| !w.is_empty()).count();
                    let login = line.to_ascii_uppercase().windows(5).any(|w| w == b"LOGIN");
                    match (login, answers) {
                        (true, 0..=2) => {
                            *state = Smtp::Login(2);
                            "334 VXNlcm5hbWU6" // "Username:"
                        }
                        (true, _) => {
                            *state = Smtp::Login(1);
                            "334 UGFzc3dvcmQ6"
                        }
                        (false, 0..=2) => {
                            *state = Smtp::Login(1);
                            "334 "
                        }
                        _ => "235 2.7.0 Authentication successful",
                    }
                }
                (_, "HELO" | "MAIL" | "RCPT" | "RSET" | "NOOP") => "250 2.1.0 Ok",
                (_, "DATA") => {
                    *state = Smtp::Message;
                    "354 End data with <CR><LF>.<CR><LF>"
                }
                (_, "QUIT") => {
                    self.close = true;
                    "221 2.0.0 Bye"
                }
                _ => "502 5.5.2 Command not recognized",
            },
            Kind::Ftp(address) => match word {
                "USER" => "331 Password required",
                "PASS" => "230 Logged in",
                "SYST" => "215 UNIX Type: L8",
                "PWD" | "XPWD" => "257 \"/\" is the current directory",
                "TYPE" | "MODE" | "STRU" | "NOOP" | "OPTS" => "200 Ok",
                "CWD" | "CDUP" | "MKD" | "DELE" | "RMD" => "250 Ok",
                // The data connection is accepted like any other, and what it brings is recorded.
                "PASV" => {
                    let [a, b, c, d] = address.octets();
                    let r = format!("227 Entering Passive Mode ({a},{b},{c},{d},195,80)\r\n");
                    self.out.extend_from_slice(r.as_bytes());
                    return;
                }
                "EPSV" => "229 Entering Extended Passive Mode (|||50000|)",
                "STOR" | "APPE" | "STOU" => "150 Ok to send data\r\n226 Transfer complete",
                "RETR" | "LIST" | "NLST" | "SIZE" | "MLSD" => "550 No such file",
                "QUIT" => {
                    self.close = true;
                    "221 Goodbye"
                }
                _ => "502 Command not implemented",
            },
            _ => return,
        };
        self.out.extend_from_slice(reply.as_bytes());
        self.out.extend_from_slice(b"\r\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(names: &mut Names, name: &str, kind: u16) -> (u8, u8, Vec<Ipv4Addr>, Vec<u8>) {
        let mut m = vec![0xAB, 0xCD, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        m.extend_from_slice(&wire_name(name).unwrap());
        m.extend_from_slice(&kind.to_be_bytes());
        m.extend_from_slice(&[0, 1]);
        let r = dns_reply(&m, names).unwrap();
        assert_eq!(r[..2], [0xAB, 0xCD]);
        let (q, code, ips) = inspect::dns_addresses(&r).unwrap();
        assert_eq!(q.name, name.to_lowercase());
        (code, r[7], ips, r)
    }

    #[test]
    fn dns_answers_make_sense() {
        let n = &mut Names::default();
        let (code, count, ips, _) = ask(n, "Evil.Example.com", 1);
        assert_eq!((code, count, ips.len()), (0, 1, 1));
        assert_eq!(ask(n, "evil.example.com", 1).2, ips);
        assert_ne!(ask(n, "other.example.com", 1).2, ips);
        assert_eq!(ask(n, "dns.msftncsi.com", 1).2, [Ipv4Addr::new(131, 107, 255, 255)]);
        for kind in [28, 16, 33, 65, 4242] {
            let (code, count, ..) = ask(n, "evil.example.com", kind);
            assert_eq!((code, count), (0, 0), "type {kind}");
        }
        assert_eq!(ask(n, "evil.example.com", 15).1, 1);
        assert_eq!(ask(n, "wpad.home", 1).0, 3);
        let [a, b, c, d] = ips[0].octets();
        let (code, count, _, r) = ask(n, &format!("{d}.{c}.{b}.{a}.in-addr.arpa"), 12);
        assert_eq!((code, count), (0, 1));
        assert!(r.ends_with(b"\x04evil\x07example\x03com\x00"));
        assert_eq!(ask(n, "1.1.1.1.in-addr.arpa", 12).0, 3);
        // Malformed, a response, and an update.
        assert_eq!(dns_reply(&[1, 2, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 200], n).unwrap()[3] & 0xF, 1);
        assert!(dns_reply(&[1, 2, 0x80, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1], n).is_none());
        assert_eq!(dns_reply(&[1, 2, 0x28, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1], n).unwrap()[3] & 0xF, 4);
    }

    fn talk(port: u16, input: &[u8]) -> String {
        let mut s = Service::new(Ipv4Addr::new(198, 18, 0, 9), port);
        s.bytes(input, &mut Log::new(None), None);
        String::from_utf8(s.out).unwrap()
    }

    #[test]
    fn mail_and_file_transfer_go_on_to_the_end() {
        let mail = talk(25, b"EHLO me\r\nAUTH LOGIN\r\ndXNlcg==\r\ncGFzcw==\r\nMAIL FROM:<a>\r\nRCPT TO:<b>\r\nDATA\r\nQUIT\r\n..\r\n.\r\nQUIT\r\nNOOP\r\n");
        let codes: Vec<_> = mail.lines().map(|l| &l[..3]).collect();
        assert_eq!(codes, ["220", "250", "250", "250", "250", "334", "334", "235", "250", "250", "354", "250", "221"]);
        let ftp = talk(21, b"USER a\r\nPASS b\r\nPASV\r\nSTOR x\r\nQUIT\r\n");
        assert!(ftp.contains("227 Entering Passive Mode (198,18,0,9,195,80)"));
        assert!(ftp.ends_with("226 Transfer complete\r\n221 Goodbye\r\n"));
    }
}
