// SPDX-License-Identifier: AGPL-3.0-only
//! Reads TXT records, which prove that a shop owns a host.
//!
//! This asks the resolver of the operating system one kind of question, so it needs
//! no library. The answer is only as good as that resolver, and that is enough: the
//! record holds a random value, and whoever can forge it can also redirect the host.

use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;

/// The label before the host.
pub const RECORD: &str = "_lynerrum";

const WAIT: Duration = Duration::from_secs(3);
const TXT: u16 = 16;
const IN: u16 = 1;
const MOST_TEXTS: usize = 50;

type Answer = Pin<Box<dyn Future<Output = io::Result<Vec<String>>> + Send>>;

/// Finds the TXT records of a name. Tests put their own function here.
#[derive(Clone)]
pub struct Lookup(Arc<dyn Fn(String) -> Answer + Send + Sync>);

impl fmt::Debug for Lookup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Lookup")
    }
}

impl Default for Lookup {
    fn default() -> Self {
        Self(Arc::new(|name| {
            Box::pin(async move { system(&name).await })
        }))
    }
}

impl Lookup {
    pub fn new(find: impl Fn(&str) -> Vec<String> + Send + Sync + 'static) -> Self {
        Self(Arc::new(move |name| {
            let found = find(&name);
            Box::pin(async move { Ok(found) })
        }))
    }

    /// An empty list if the name has none.
    pub async fn txt(&self, name: &str) -> io::Result<Vec<String>> {
        (self.0)(name.to_owned()).await
    }
}

fn bad(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

async fn system(name: &str) -> io::Result<Vec<String>> {
    let config = tokio::fs::read_to_string("/etc/resolv.conf")
        .await
        .unwrap_or_default();
    let mut last = bad("no resolver answered");
    for server in servers(&config) {
        match ask(server, name).await {
            Ok(texts) => return Ok(texts),
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn servers(config: &str) -> Vec<SocketAddr> {
    let mut found: Vec<SocketAddr> = config
        .lines()
        .filter_map(|line| line.trim().strip_prefix("nameserver"))
        .filter_map(|address| address.trim().parse::<IpAddr>().ok())
        .take(3)
        .map(|address| SocketAddr::new(address, 53))
        .collect();
    if found.is_empty() {
        found.push(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 53));
    }
    found
}

async fn ask(server: SocketAddr, name: &str) -> io::Result<Vec<String>> {
    let mut id = [0u8; 2];
    getrandom::fill(&mut id).map_err(|_| bad("no random numbers"))?;
    let question = question(id, name)?;
    let local: SocketAddr = if server.is_ipv4() {
        SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0)
    } else {
        SocketAddr::new(std::net::Ipv6Addr::UNSPECIFIED.into(), 0)
    };
    let socket = UdpSocket::bind(local).await?;
    // Only answers from this server arrive.
    socket.connect(server).await?;
    socket.send(&question).await?;
    let mut buffer = vec![0u8; 4_096];
    let length = timeout(WAIT, socket.recv(&mut buffer)).await??;
    let answer = buffer.get(..length).unwrap_or_default();
    match read(answer, &question)? {
        Some(texts) => Ok(texts),
        // Too long for one packet.
        None => timeout(WAIT, by_tcp(server, &question)).await?,
    }
}

async fn by_tcp(server: SocketAddr, question: &[u8]) -> io::Result<Vec<String>> {
    let mut stream = TcpStream::connect(server).await?;
    let length = u16::try_from(question.len()).map_err(|_| bad("the name is too long"))?;
    stream.write_all(&length.to_be_bytes()).await?;
    stream.write_all(question).await?;
    let length = stream.read_u16().await?;
    let mut answer = vec![0u8; usize::from(length)];
    stream.read_exact(&mut answer).await?;
    read(&answer, question)?.ok_or_else(|| bad("the answer is cut off"))
}

/// The question in the form of RFC 1035: a header of 12 bytes, then the name.
fn question(id: [u8; 2], name: &str) -> io::Result<Vec<u8>> {
    // "Recursion desired", and one question.
    let mut out = vec![id[0], id[1], 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        let length = u8::try_from(label.len())
            .ok()
            .filter(|l| (1..=63).contains(l));
        out.push(length.ok_or_else(|| bad("a part of the name is too long or empty"))?);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    if out.len() > 12 + 255 {
        return Err(bad("the name is too long"));
    }
    out.extend_from_slice(&TXT.to_be_bytes());
    out.extend_from_slice(&IN.to_be_bytes());
    Ok(out)
}

/// The texts in an answer. `None` if it was cut off. The bytes come from a stranger,
/// so every read is checked.
fn read(answer: &[u8], question: &[u8]) -> io::Result<Option<Vec<String>>> {
    let short = || bad("the answer is too short");
    let number = |at: usize| -> io::Result<u16> {
        let pair = answer.get(at..at + 2).ok_or_else(short)?;
        Ok(u16::from_be_bytes([pair[0], pair[1]]))
    };
    if answer.get(..2) != question.get(..2) || number(2)? & 0x8000 == 0 {
        return Err(bad("this answers another question"));
    }
    let flags = number(2)?;
    if flags & 0x0200 != 0 {
        return Ok(None);
    }
    match flags & 0x000f {
        0 => {}
        // The name does not exist.
        3 => return Ok(Some(Vec::new())),
        _ => return Err(bad("the resolver reports an error")),
    }
    let asked = question.get(12..).unwrap_or_default();
    let same = answer
        .get(12..12 + asked.len())
        .is_some_and(|found| found.eq_ignore_ascii_case(asked));
    if number(4)? != 1 || !same {
        return Err(bad("this answers another question"));
    }
    let mut at = 12 + asked.len();
    let mut texts = Vec::new();
    for _ in 0..number(6)? {
        at = after_name(answer, at)?;
        let (kind, class, length) = (number(at)?, number(at + 2)?, usize::from(number(at + 8)?));
        at += 10;
        let data = answer.get(at..at + length).ok_or_else(short)?;
        at += length;
        // Aliases come in the same answer, before the texts.
        if kind == TXT && class == IN && texts.len() < MOST_TEXTS {
            texts.push(text(data)?);
        }
    }
    Ok(Some(texts))
}

/// Skips a name. It ends with a zero, or with a reference to an earlier name.
fn after_name(answer: &[u8], mut at: usize) -> io::Result<usize> {
    loop {
        match answer.get(at) {
            Some(0) => return Ok(at + 1),
            Some(length) if length & 0xc0 == 0xc0 => return Ok(at + 2),
            Some(length) if length & 0xc0 == 0 => at += 1 + usize::from(*length),
            _ => return Err(bad("a name in the answer is broken")),
        }
    }
}

/// One record is a row of pieces of at most 255 bytes.
fn text(mut data: &[u8]) -> io::Result<String> {
    let mut out = Vec::with_capacity(data.len());
    while let Some((length, rest)) = data.split_first() {
        let (piece, rest) = rest
            .split_at_checked(usize::from(*length))
            .ok_or_else(|| bad("a text in the answer is broken"))?;
        out.extend_from_slice(piece);
        data = rest;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(question: &[u8], flags: u16, records: &[(u16, &[u8])]) -> Vec<u8> {
        let mut out = question.to_vec();
        out[2..4].copy_from_slice(&flags.to_be_bytes());
        out[6..8].copy_from_slice(&u16::try_from(records.len()).unwrap().to_be_bytes());
        for (kind, data) in records {
            out.extend_from_slice(&[0xc0, 12]);
            out.extend_from_slice(&kind.to_be_bytes());
            out.extend_from_slice(&[0, 1, 0, 0, 0, 60]);
            out.extend_from_slice(&u16::try_from(data.len()).unwrap().to_be_bytes());
            out.extend_from_slice(data);
        }
        out
    }

    #[test]
    fn texts_are_read_and_joined() {
        let asked = question([1, 2], "_lynerrum.shop.test").unwrap();
        let found = answer(
            &asked,
            0x8180,
            &[(5, b"\x01a\x00"), (16, b"\x02ab\x01c"), (16, b"\x01d")],
        );
        assert_eq!(read(&found, &asked).unwrap().unwrap(), ["abc", "d"]);
        let none = answer(&asked, 0x8183, &[]);
        assert!(read(&none, &asked).unwrap().unwrap().is_empty());
        let cut = answer(&asked, 0x8380, &[]);
        assert!(read(&cut, &asked).unwrap().is_none());
    }

    #[test]
    fn a_strange_answer_is_an_error_and_never_a_crash() {
        let asked = question([1, 2], "_lynerrum.shop.test").unwrap();
        let good = answer(&asked, 0x8180, &[(16, b"\x02ab\x01c")]);
        for length in 0..good.len() {
            assert!(read(&good[..length], &asked).is_err(), "{length}");
        }
        let other = question([1, 3], "_lynerrum.shop.test").unwrap();
        assert!(read(&good, &other).is_err());
        let other = question([1, 2], "_lynerrum.shoq.test").unwrap();
        assert!(read(&good, &other).is_err());
        for at in 12..good.len() {
            for byte in [0, 63, 192, 255] {
                let mut bad = good.clone();
                bad[at] = byte;
                let _ = read(&bad, &asked);
            }
        }
    }

    #[test]
    fn resolvers_come_from_the_system() {
        let found = servers("# x\nnameserver 192.0.2.1\nsearch a\nnameserver 2001:db8::1\n");
        assert_eq!(found.len(), 2);
        assert_eq!(servers("").len(), 1);
    }
}
