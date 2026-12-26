//! Whose program is at the other end of a connection on this machine. The loopback address is open to every user, so an
//! address with a secret in it is not enough: whoever gets to see it could finish somebody's login with an account of
//! their own. The kernel knows the owner of each connection, and tells everybody in `/proc/net/tcp`:
//! docs.kernel.org/networking/proc_net_tcp.html, read on 2026-12-26.

use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::net::TcpStream;

/// Whether the program at the other end runs as the same user as Rewind. Also yes for the system itself, which passes
/// connections on for WSL and some containers. No when that cannot be told.
pub async fn from_this_user(stream: &TcpStream) -> bool {
    owned_by(stream, rustix::process::geteuid().as_raw()).await
}

pub(crate) async fn owned_by(stream: &TcpStream, user: u32) -> bool {
    let (Ok(theirs), Ok(ours)) = (stream.peer_addr(), stream.local_addr()) else {
        return false;
    };
    for _ in 0..3 {
        let read = || {
            let table = |name| std::fs::read_to_string(name).unwrap_or_default();
            // One made for IPv6 can speak IPv4 as well, and is then only in the second.
            table("/proc/net/tcp") + &table("/proc/net/tcp6")
        };
        let tables = tokio::task::spawn_blocking(read).await.unwrap_or_default();
        if let Some(owner) = owner(&tables, theirs, ours) {
            return owner == user || owner == 0;
        }
        // The table can miss a line while it changes.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

/// The user of the connection from `from` to `to`, in the lines of these tables.
fn owner(tables: &str, from: SocketAddr, to: SocketAddr) -> Option<u32> {
    // An end that has been closed belongs to nobody any more, and is listed with user 0.
    const ESTABLISHED: &str = "01";
    let (from, to) = (written(from), written(to));
    let is = |all: &[String; 2], word: &str| all.iter().any(|a| a == word);
    tables.lines().find_map(|line| {
        let words: Vec<_> = line.split_whitespace().take(8).collect();
        let [_, local, remote, state, _, _, _, user] = words[..] else {
            return None;
        };
        let this = is(&from, local) && is(&to, remote) && state == ESTABLISHED;
        this.then(|| user.parse().ok())?
    })
}

/// As the tables write an address: numbers of 32 bits in the order of this machine. IPv4 also as a part of IPv6.
fn written(address: SocketAddr) -> [String; 2] {
    let hex = |bytes: &[u8]| -> String {
        let (words, _) = bytes.as_chunks::<4>();
        let word = |w: &[u8; 4]| format!("{:08X}", u32::from_ne_bytes(*w));
        words.iter().map(word).collect()
    };
    let port = address.port();
    let (short, long) = match address.ip().to_canonical() {
        IpAddr::V4(ip) => (hex(&ip.octets()), hex(&ip.to_ipv6_mapped().octets())),
        IpAddr::V6(ip) => (hex(&ip.octets()), hex(&ip.octets())),
    };
    [format!("{short}:{port:04X}"), format!("{long}:{port:04X}")]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    #[cfg(target_endian = "little")]
    fn reads_the_table_of_the_kernel() {
        let line = |local: &str, remote: &str, state: &str, user: u32| {
            format!(
                "   0: {local} {remote} {state} 00000000:00000000 00:00000000 00000000 {user:>5}        0 1 1 0 20 4\n"
            )
        };
        let (a, b) = ("0100007F:C350", "0100007F:05AF");
        let from: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let to: SocketAddr = "127.0.0.1:1455".parse().unwrap();
        // The other end of the same connection is ours, and says nothing.
        let table = line(b, a, "01", 7) + &line(a, "0100007F:05B0", "01", 8) + &line(a, b, "01", 9);
        assert_eq!(owner(&table, from, to), Some(9));
        // Closed right after sending: listed with user 0, which must not pass for the system.
        for state in ["04", "05", "06", "07"] {
            assert_eq!(owner(&line(a, b, state, 0), from, to), None, "{state}");
        }
        let mapped = "0000000000000000FFFF0000";
        let table = line(&format!("{mapped}{a}"), &format!("{mapped}{b}"), "01", 5);
        assert_eq!(owner(&table, from, to), Some(5));
        let six = |port: &str| format!("000000000000000000000000{:08X}:{port}", 0x0100_0000);
        let table = line(&six("C350"), &six("05AF"), "01", 6);
        let (from, to) = ("[::1]:50000".parse(), "[::1]:1455".parse());
        assert_eq!(owner(&table, from.unwrap(), to.unwrap()), Some(6));
        assert_eq!(owner("", "1.1.1.1:1".parse().unwrap(), to_any()), None);
    }

    fn to_any() -> SocketAddr {
        "127.0.0.1:1".parse().unwrap()
    }

    #[tokio::test]
    async fn knows_our_own_programs() {
        for address in ["127.0.0.1:0", "[::1]:0"] {
            let Ok(listener) = TcpListener::bind(address).await else {
                continue; // There is no IPv6 here.
            };
            let near = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (there, _) = listener.accept().await.unwrap();
            assert!(from_this_user(&there).await);
            let me = rustix::process::geteuid().as_raw();
            assert!(me == 0 || !owned_by(&there, me + 1).await);
            // Gone before anybody looked.
            drop(near);
            assert!(!from_this_user(&there).await);
        }
    }
}
