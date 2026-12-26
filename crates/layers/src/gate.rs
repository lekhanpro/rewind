//! The way to a few agreed hosts for commands that have no network.
//!
//! Such a command is in a network of its own that leads nowhere, see `service::job`. This process listens in there as a
//! proxy for HTTP and HTTPS and makes the connections itself, so what does not ask the proxy reaches nothing. The proxy
//! goes by the name that a program asks for. It looks the name up itself, once, and connects to nothing but the
//! addresses it has checked, so a name that leads to this machine or its neighbours leads nowhere, also when it changes
//! where it points.
//!
//! What goes through a connection for HTTPS is encrypted, so nobody here sees it.

use crate::{lock, service::Net};
use anyhow::Result;
use async_trait::async_trait;
use rw_core::Site;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinSet,
    time::{sleep, timeout},
};

#[cfg(test)]
#[path = "gate_tests.rs"]
mod tests;

/// The first lines of a request.
const MAX_HEAD: usize = 64 << 10;
const CONNECTIONS: usize = 128;
/// To say what is wanted, to look up a name, and to connect.
const PATIENCE: Duration = Duration::from_secs(15);
/// Hosts named after a command that were not let through.
const MAX_NAMED: usize = 8;

/// How names are looked up and connections made. Whatever it finds is checked before it is used.
#[async_trait]
pub trait Dial: Send + Sync {
    async fn find(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>>;
    async fn dial(&self, to: SocketAddr) -> io::Result<TcpStream>;
}

/// As every other program on this machine does it.
pub struct System;

#[async_trait]
impl Dial for System {
    async fn find(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((name, port)).await?.collect())
    }
    async fn dial(&self, to: SocketAddr) -> io::Result<TcpStream> {
        TcpStream::connect(to).await
    }
}

/// Open as long as this lives, with every connection through it.
pub struct Door {
    port: u16,
    rules: Arc<Rules>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Door {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Rules {
    hosts: Vec<Site>,
    dial: Arc<dyn Dial>,
    /// What was not let through, and why.
    refused: Mutex<Vec<(String, &'static str)>>,
}

const NOT_AGREED: &str = "nobody has agreed to it";
const NEAR: &str = "it leads to this machine or its own network";

impl Door {
    pub async fn open(net: &Arc<Net>, hosts: &[Site], dial: Arc<dyn Dial>) -> Result<Door> {
        let listener = net.listen().await?;
        let port = listener.local_addr()?.port();
        let rules = Arc::new(Rules {
            hosts: hosts.to_vec(),
            dial,
            refused: Mutex::default(),
        });
        let task = tokio::spawn(welcome(listener, rules.clone()));
        Ok(Door { port, rules, task })
    }

    /// Tells programs of the proxy. There is no variable that all of them read.
    pub fn variables(&self) -> Vec<(&'static str, String)> {
        let at = format!("http://127.0.0.1:{}", self.port);
        let near = "localhost,127.0.0.1,::1";
        let mut out: Vec<_> = ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"]
            .map(|name| (name, at.clone()))
            .into();
        // Programs in the sandbox, such as a server that is being tried, are reached directly.
        out.extend(["NO_PROXY", "no_proxy"].map(|name| (name, near.into())));
        out.push(("NODE_USE_ENV_PROXY", "1".into()));
        out
    }

    /// For the output of the command. None when everything was let through.
    pub fn refused(&self) -> Option<String> {
        let refused = lock(&self.rules.refused);
        let named = refused.iter().take(MAX_NAMED);
        let named: Vec<_> = named.map(|(host, why)| format!("{host} ({why})")).collect();
        (!named.is_empty()).then(|| {
            let more = match refused.len() > MAX_NAMED {
                true => " and others",
                false => "",
            };
            format!(
                "[The sandbox did not let it reach {}{more}]",
                named.join(", ")
            )
        })
    }
}

async fn welcome(listener: TcpListener, rules: Arc<Rules>) {
    let places = Arc::new(Semaphore::new(CONNECTIONS));
    // Ends all connections when this is dropped.
    let mut all = JoinSet::new();
    loop {
        while all.try_join_next().is_some() {}
        let Ok(place) = places.clone().acquire_owned().await else {
            return;
        };
        let Ok((client, _)) = listener.accept().await else {
            sleep(Duration::from_millis(200)).await;
            continue;
        };
        let rules = rules.clone();
        all.spawn(async move {
            let _place = place;
            // Whoever broke it off knows.
            let _ = rules.serve(client).await;
        });
    }
}

/// What a program asks of the proxy.
#[derive(Debug, PartialEq)]
struct Asked {
    host: String,
    port: u16,
    /// What to send on. None for a connection that is only passed through.
    head: Option<String>,
    /// The length of what follows the head.
    body: u64,
}

/// A number and words for the answer.
type No = (u16, String);

impl Rules {
    async fn serve(&self, mut client: TcpStream) -> io::Result<()> {
        let _ = client.set_nodelay(true);
        let (head, rest) = match timeout(PATIENCE, read_head(&mut client)).await {
            Ok(Ok(Some(read))) => read,
            Ok(Ok(None)) => return refuse(&mut client, (431, "too long".into())).await,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Ok(()),
        };
        let asked = match parse(&head) {
            Ok(asked) => asked,
            Err(no) => return refuse(&mut client, no).await,
        };
        let mut server = match self.reach(&asked.host, asked.port).await {
            Ok(server) => server,
            Err(no) => return refuse(&mut client, no).await,
        };
        let _ = server.set_nodelay(true);
        let Some(head) = asked.head else {
            let yes = b"HTTP/1.1 200 Connection established\r\n\r\n";
            client.write_all(yes).await?;
            server.write_all(&rest).await?;
            copy_bidirectional(&mut client, &mut server).await?;
            return Ok(());
        };
        // One request and its answer. Another one could be for another host.
        let (from, mut to) = client.split();
        let (mut answer, mut server) = server.split();
        let send = async {
            server.write_all(head.as_bytes()).await?;
            let mut body = rest.as_slice().chain(from).take(asked.body);
            copy(&mut body, &mut server).await
        };
        let answered = async {
            copy(&mut answer, &mut to).await?;
            to.shutdown().await
        };
        tokio::pin!(send, answered);
        tokio::select! {
            done = &mut answered => done,
            // It may have answered before it had everything.
            _ = &mut send => answered.await,
        }
    }

    /// Connects to a host that is agreed to, at an address that has been looked at.
    async fn reach(&self, host: &str, port: u16) -> Result<TcpStream, No> {
        if !self.hosts.iter().any(|h| h.covers(host, port)) {
            return Err(self.turn_down(host, port, NOT_AGREED));
        }
        let found = timeout(PATIENCE, self.dial.find(host, port)).await;
        let found = found.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
        let found = found.map_err(|e| (502, format!("{host} was not found: {e}")))?;
        let near = Near::look();
        let far = found.iter().filter(|a| !near.has(a.ip()));
        // The port is the one that was agreed to, whatever comes with the address.
        let far: Vec<_> = far.map(|a| SocketAddr::new(a.ip(), port)).collect();
        if far.is_empty() && !found.is_empty() {
            return Err(self.turn_down(host, port, NEAR));
        }
        let mut why = "it has no address".to_string();
        for to in far.into_iter().take(4) {
            match timeout(PATIENCE, self.dial.dial(to)).await {
                Ok(Ok(server)) => return Ok(server),
                Ok(Err(e)) => why = e.to_string(),
                Err(_) => why = "no answer".into(),
            }
        }
        Err((502, format!("{host} cannot be reached: {why}")))
    }

    fn turn_down(&self, host: &str, port: u16, why: &'static str) -> No {
        // It comes from the program and goes to the model.
        let known = |c: &char| c.is_ascii_alphanumeric() || "-_.:[]".contains(*c);
        let shown: String = host.chars().filter(known).take(253).collect();
        let shown = format!("{shown}:{port}");
        let mut refused = lock(&self.refused);
        let new = !refused.iter().any(|(host, _)| *host == shown);
        if new && refused.len() <= MAX_NAMED {
            refused.push((shown.clone(), why));
        }
        (
            403,
            format!("The sandbox does not let {shown} through: {why}."),
        )
    }
}

async fn refuse(client: &mut TcpStream, (code, why): No) -> io::Result<()> {
    let words = match code {
        403 => "Forbidden",
        411 => "Length Required",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        _ => "Bad Request",
    };
    let answer = format!(
        "HTTP/1.1 {code} {words}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{why}\n",
        why.len() + 1
    );
    client.write_all(answer.as_bytes()).await?;
    client.shutdown().await?;
    // Closing with something unread would take the answer back.
    let mut rest = [0; 4096];
    let drain = async { while matches!(client.read(&mut rest).await, Ok(1..)) {} };
    let _ = timeout(Duration::from_secs(1), drain).await;
    Ok(())
}

/// The first lines, and what came after them already. None when they are too long.
async fn read_head(client: &mut TcpStream) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let (mut head, mut buf) = (vec![], [0; 4096]);
    loop {
        let n = client.read(&mut buf).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let from = head.len().saturating_sub(3);
        head.extend_from_slice(&buf[..n]);
        let end = head[from..].windows(4).position(|w| w == b"\r\n\r\n");
        if let Some(end) = end {
            let rest = head.split_off(from + end + 4);
            return Ok((head.len() <= MAX_HEAD).then_some((head, rest)));
        }
        if head.len() > MAX_HEAD {
            return Ok(None);
        }
    }
}

/// Strict, as whatever is read here in one way and by the server in another would be a way around the rules.
fn parse(head: &[u8]) -> Result<Asked, No> {
    let bad = |why: &str| (400, why.to_string());
    let head = std::str::from_utf8(head).map_err(|_| bad("not text"))?;
    let head = head.strip_suffix("\r\n\r\n").ok_or(bad("cut off"))?;
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or_default();
    if head
        .replace("\r\n", "")
        .contains(|c: char| c.is_control() && c != '\t')
    {
        return Err(bad("control characters"));
    }
    let words: Vec<&str> = first.split(' ').collect();
    let [method, target, "HTTP/1.0" | "HTTP/1.1"] = words[..] else {
        return Err(bad("not a request of HTTP/1"));
    };
    let token = |s: &str| {
        let known = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
        !s.is_empty() && s.bytes().all(known)
    };
    if !token(method) {
        return Err(bad("not a method"));
    }
    if method == "CONNECT" {
        let (host, port) = target.rsplit_once(':').ok_or(bad("no port"))?;
        return Ok(Asked {
            host: host.into(),
            port: port.parse().map_err(|_| bad("no port"))?,
            head: None,
            body: 0,
        });
    }
    let scheme = target.get(..7).unwrap_or_default();
    if !scheme.eq_ignore_ascii_case("http://") {
        return Err(bad("this is a proxy, for http:// and for CONNECT"));
    }
    let rest = &target[7..];
    let (at, path) = rest.split_at(rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len()));
    let (host, port) = match at.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().map_err(|_| bad("not a port"))?),
        None => (at, 80),
    };
    let mut headers = vec![];
    for line in lines {
        // A line that begins with a space goes on with the one before, for some.
        let (name, value) = line.split_once(':').ok_or(bad("not a header"))?;
        if !token(name) {
            return Err(bad("not a header"));
        }
        headers.push((name.to_ascii_lowercase(), name, value.trim()));
    }
    let all = |name: &str| -> Vec<&str> {
        let of = headers.iter().filter(|h| h.0 == name);
        of.map(|h| h.2).collect()
    };
    if !all("transfer-encoding").is_empty() {
        let why = "what is sent over http:// needs a Content-Length here".into();
        return Err((411, why));
    }
    let body = match all("content-length")[..] {
        [] => 0,
        [n] if n.bytes().all(|b| b.is_ascii_digit()) => n.parse().map_err(|_| bad("length"))?,
        _ => return Err(bad("not a length")),
    };
    let host = host.to_string();
    let slash = if path.starts_with('/') { "" } else { "/" };
    let path = path.split('#').next().unwrap_or_default();
    // The server is told the host that was agreed to, not the one that the program would like.
    let shown = match port {
        80 => host.clone(),
        _ => format!("{host}:{port}"),
    };
    let mut head = format!("{method} {slash}{path} HTTP/1.1\r\nHost: {shown}\r\n");
    let dropped = all("connection").join(",").to_ascii_lowercase();
    let dropped: Vec<&str> = dropped.split(',').map(str::trim).collect();
    let ours = [
        "host",
        "connection",
        "keep-alive",
        "upgrade",
        "te",
        "trailer",
    ];
    for (small, name, value) in &headers {
        let leave = ours.contains(&&**small)
            || small.starts_with("proxy-")
            || dropped.contains(&&**small) && small != "content-length";
        if !leave {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    head.push_str("Connection: close\r\n\r\n");
    Ok(Asked {
        host,
        port,
        head: Some(head),
        body,
    })
}

/// This machine and the networks that it is in.
struct Near(Vec<(u128, u128)>);

/// Addresses of both kinds in one, the old ones as the new kind writes them.
fn number(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(ip) => ip.to_ipv6_mapped().to_bits(),
        IpAddr::V6(ip) => ip.to_bits(),
    }
}

impl Near {
    fn look() -> Near {
        let mut out = vec![];
        let mut all = std::ptr::null_mut();
        // SAFETY: the kernel's list is made by the first call, only read here, and freed by the last.
        unsafe {
            if libc::getifaddrs(&mut all) != 0 {
                return Near(out);
            }
            let mut at = all;
            while let Some(one) = at.as_ref() {
                if let Some(ip) = ip_of(one.ifa_addr) {
                    let bits = match ip_of(one.ifa_netmask).map(number) {
                        // The mask of an old address says nothing about what it is written into.
                        Some(mask) if ip.is_ipv4() => mask | !0 << 32,
                        Some(mask) => mask,
                        None => !0,
                    };
                    // One for everything says nothing about who is near.
                    let own = match ip {
                        IpAddr::V4(_) => bits as u32 == 0,
                        IpAddr::V6(_) => bits == 0,
                    };
                    out.push((number(ip), if own { !0 } else { bits }));
                }
                at = one.ifa_next;
            }
            libc::freeifaddrs(all);
        }
        Near(out)
    }

    fn has(&self, ip: IpAddr) -> bool {
        let n = number(ip);
        !is_public(ip) || self.0.iter().any(|(own, mask)| n & mask == own & mask)
    }
}

/// # Safety
/// `at` is null or points to an address of the kind that it says it is.
unsafe fn ip_of(at: *const libc::sockaddr) -> Option<IpAddr> {
    // SAFETY: the caller vouches for it, and nothing is read that is of another kind.
    unsafe {
        match i32::from(at.as_ref()?.sa_family) {
            libc::AF_INET => {
                let at = at.cast::<libc::sockaddr_in>().read_unaligned();
                Some(Ipv4Addr::from(u32::from_be(at.sin_addr.s_addr)).into())
            }
            libc::AF_INET6 => {
                let at = at.cast::<libc::sockaddr_in6>().read_unaligned();
                Some(Ipv6Addr::from(at.sin6_addr.s6_addr).into())
            }
            _ => None,
        }
    }
}

/// Whether it is one of the internet, as far as the address itself tells.
fn is_public(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V4(ip) => ip,
        IpAddr::V6(ip) => {
            let s = ip.segments();
            let inner = |a: u16, b: u16| Ipv4Addr::from_bits((a as u32) << 16 | b as u32);
            return match s {
                // Old addresses in the new kind: as such, and as networks without the old kind translate them.
                [0, 0, 0, 0, 0, 0xffff, a, b] | [0x64, 0xff9b, 0, 0, 0, 0, a, b] => {
                    is_public(inner(a, b).into())
                }
                // Tunnels, and what stands in books.
                [0x2002, ..] | [0x2001, 0 | 0xdb8, ..] | [0x3fff, ..] => false,
                _ => s[0] & 0xe000 == 0x2000,
            };
        }
    };
    let [a, b, c, _] = ip.octets();
    let special = ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || matches!(
            (a, b, c),
            (0 | 224.., ..) | (100, 64..128, _) | (192, 0, 0) | (198, 18 | 19, _)
        );
    !special
}
