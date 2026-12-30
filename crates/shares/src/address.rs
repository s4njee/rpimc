//! Which of a server's addresses to use. A server on two networks announces
//! an address on each, and a name lookup returns only one of them, maybe one
//! this machine can't reach. So: collect them all and take what answers.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

use tokio::net::{TcpStream, UdpSocket};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout, timeout_at};

const MDNS: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353);
/// Over busy Wi-Fi an answer can take a few hundred milliseconds.
const LISTEN: Duration = Duration::from_millis(1500);
const CONNECT: Duration = Duration::from_secs(3);

/// Every private address the network gives for `host` ("freya.local").
/// Empty when nothing answers.
pub async fn addresses(host: &str) -> Vec<Ipv4Addr> {
    let mut found = Vec::new();
    let Some(query) = query(host) else {
        return found;
    };
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else {
        return found;
    };
    // From an ordinary port, answers come straight back to it.
    if socket.send_to(&query, MDNS).await.is_err() {
        return found;
    }
    let start = Instant::now();
    let mut again = Some(start + LISTEN / 3);
    let mut packet = [0; 9000];
    loop {
        let until = again.unwrap_or(start + LISTEN);
        match timeout_at(until, socket.recv_from(&mut packet)).await {
            Ok(Ok((len, _))) => {
                for address in answers(&packet[..len], host) {
                    if address.is_private() && !found.contains(&address) {
                        found.push(address);
                    }
                }
            }
            Ok(Err(_)) => return found,
            // Multicast gets lost: ask once more.
            Err(_) if again.take().is_some() => {
                let _ = socket.send_to(&query, MDNS).await;
            }
            Err(_) => return found,
        }
    }
}

/// The first of `candidates` to accept a connection on one of `ports`: the
/// fastest path when several work.
pub async fn reachable(candidates: &[Ipv4Addr], ports: &[u16]) -> Option<Ipv4Addr> {
    let mut tries = JoinSet::new();
    for &address in candidates {
        for &port in ports {
            tries.spawn(async move {
                let connected = timeout(CONNECT, TcpStream::connect((address, port))).await;
                matches!(connected, Ok(Ok(_))).then_some(address)
            });
        }
    }
    while let Some(result) = tries.join_next().await {
        if let Ok(Some(address)) = result {
            return Some(address);
        }
    }
    None
}

/// A DNS question for `host`'s A records.
fn query(host: &str) -> Option<Vec<u8>> {
    let mut packet = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in host.split('.') {
        let len = u8::try_from(label.len())
            .ok()
            .filter(|len| (1..64).contains(len))?;
        packet.push(len);
        packet.extend(label.as_bytes());
    }
    packet.extend([0, 0, 1, 0, 1]);
    Some(packet)
}

/// `host`'s A records in a DNS message; nothing from a malformed one.
fn answers(packet: &[u8], host: &str) -> Vec<Ipv4Addr> {
    let mut found = Vec::new();
    let _ = read_answers(packet, host, &mut found);
    found
}

fn read_answers(packet: &[u8], host: &str, found: &mut Vec<Ipv4Addr>) -> Option<()> {
    let count = |at: usize| Some(usize::from(u16_at(packet, at)?));
    let mut at = 12;
    for _ in 0..count(4)? {
        at = name(packet, at)?.1 + 4;
    }
    for _ in 0..count(6)? + count(8)? + count(10)? {
        let (owner, next) = name(packet, at)?;
        let (kind, class) = (u16_at(packet, next)?, u16_at(packet, next + 2)?);
        let len = usize::from(u16_at(packet, next + 8)?);
        let data = packet.get(next + 10..next + 10 + len)?;
        // The top class bit is mDNS's "replace what you have cached".
        if kind == 1 && class & 0x7fff == 1 && owner.eq_ignore_ascii_case(host) {
            found.push(Ipv4Addr::from(<[u8; 4]>::try_from(data).ok()?));
        }
        at = next + 10 + len;
    }
    Some(())
}

fn u16_at(packet: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*packet.get(at)?, *packet.get(at + 1)?]))
}

/// The name at `at`, and where the message goes on after it.
fn name(packet: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut after = None;
    // Longer than any name: a packet's pointers may form a loop.
    for _ in 0..128 {
        let len = usize::from(*packet.get(at)?);
        match len {
            0 => return Some((out, after.unwrap_or(at + 1))),
            1..64 => {
                if !out.is_empty() {
                    out.push('.');
                }
                out += &String::from_utf8_lossy(packet.get(at + 1..at + 1 + len)?);
                at += 1 + len;
            }
            192.. => {
                after.get_or_insert(at + 2);
                at = usize::from(u16_at(packet, at)? & 0x3fff);
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer whose record points back at the question's name.
    fn answer(host: &str, address: [u8; 4]) -> Vec<u8> {
        let mut packet = query(host).unwrap();
        packet[2] = 0x84;
        packet[7] = 1;
        packet.extend([0xc0, 12, 0, 1, 0x80, 1, 0, 0, 0, 120, 0, 4]);
        packet.extend(address);
        packet
    }

    #[test]
    fn reads_a_records_for_the_host_only() {
        let packet = answer("Freya.local", [192, 168, 1, 217]);
        assert_eq!(
            answers(&packet, "freya.local"),
            [Ipv4Addr::new(192, 168, 1, 217)]
        );
        assert!(answers(&packet, "nas.local").is_empty());
        assert!(answers(&query("freya.local").unwrap(), "freya.local").is_empty());
    }

    #[test]
    fn malformed_packets_are_ignored() {
        let packet = answer("freya.local", [192, 168, 1, 217]);
        for len in 0..packet.len() {
            assert!(answers(&packet[..len], "freya.local").is_empty(), "{len}");
        }
        // A name that points at itself.
        let mut looped = packet.clone();
        looped[12..14].copy_from_slice(&[0xc0, 12]);
        assert!(answers(&looped, "freya.local").is_empty());
        assert!(query("bad..local").is_none());
    }

    #[tokio::test]
    async fn an_address_that_does_not_answer_is_passed_over() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let (dead, alive) = (Ipv4Addr::new(127, 0, 0, 2), Ipv4Addr::LOCALHOST);
        assert_eq!(reachable(&[dead, alive], &[port]).await, Some(alive));
        assert_eq!(reachable(&[dead], &[port]).await, None);
        assert_eq!(reachable(&[], &[port]).await, None);
    }
}
