use super::*;
use crate::{Layers, Options};
use rw_core::{CancellationToken, Exec, ExecResult, Files};
use std::{collections::HashMap, sync::atomic::*};
use tokio::sync::mpsc;

/// Names that lead where the test says. Every connection to an address of the internet ends at a server of the test, and
/// is written down.
#[derive(Default)]
struct Roads {
    /// Asked for more than once, a name can lead somewhere else.
    names: Mutex<HashMap<String, Vec<Vec<IpAddr>>>>,
    looked: Mutex<Vec<String>>,
    dialled: Mutex<Vec<SocketAddr>>,
    server: AtomicU16,
}

const FAR: &str = "93.184.216.34";

impl Roads {
    fn name(&self, name: &str, leads: &[&str]) {
        let leads = leads
            .iter()
            .map(|l| l.split(' ').map(|ip| ip.parse().unwrap()).collect());
        lock(&self.names).insert(name.into(), leads.collect());
    }
    fn dialled(&self) -> Vec<String> {
        lock(&self.dialled).iter().map(|a| a.to_string()).collect()
    }
}

#[async_trait]
impl Dial for Roads {
    async fn find(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        lock(&self.looked).push(name.into());
        let mut names = lock(&self.names);
        let leads = names.get_mut(name).ok_or(io::ErrorKind::NotFound)?;
        let now = match leads.len() {
            1 => leads[0].clone(),
            _ => leads.remove(0),
        };
        Ok(now.into_iter().map(|ip| (ip, port).into()).collect())
    }
    async fn dial(&self, to: SocketAddr) -> io::Result<TcpStream> {
        lock(&self.dialled).push(to);
        TcpStream::connect(("127.0.0.1", self.server.load(Ordering::Relaxed))).await
    }
}

/// Answers every request with what it was sent. `/away` leads to another host.
async fn server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(Some((head, mut body))) = read_head(&mut client).await else {
                    return;
                };
                let head = String::from_utf8_lossy(&head).into_owned();
                let length = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "));
                let length = length.map_or(0, |l| l.parse().unwrap());
                let mut buf = [0; 1024];
                while body.len() < length {
                    let n = client.read(&mut buf).await.unwrap();
                    body.extend_from_slice(&buf[..n]);
                }
                let (first, to) = match head.contains(" /away ") {
                    true => ("302 Found", "Location: http://evil.test/x\r\n"),
                    false => ("200 OK", ""),
                };
                let said = format!("GOT {head}{}", String::from_utf8_lossy(&body));
                let answer = format!(
                    "HTTP/1.1 {first}\r\n{to}Content-Length: {}\r\n\r\n{said}",
                    said.len()
                );
                let _ = client.write_all(answer.as_bytes()).await;
            });
        }
    });
    port
}

struct Bench {
    layers: Layers,
    roads: Arc<Roads>,
    _temp: tempfile::TempDir,
}

async fn bench() -> Bench {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    std::fs::create_dir(base.join("project")).unwrap();
    let opts = Options::default();
    let layers = Layers::open(&base.join("project"), &base.join("data"), opts).unwrap();
    let roads = Arc::new(Roads::default());
    roads.server.store(server().await, Ordering::Relaxed);
    roads.name("good.test", &[FAR]);
    roads.name("evil.test", &["93.184.216.35"]);
    layers.dial_with(roads.clone());
    layers.begin(1, &[]).await.unwrap();
    Bench {
        layers,
        roads,
        _temp: temp,
    }
}

impl Bench {
    async fn sh(&self, hosts: &[&str], command: &str) -> ExecResult {
        let (tx, _rx) = mpsc::channel(1);
        let command = Exec {
            command: command.into(),
            timeout_secs: 30,
            network: false,
        };
        let hosts: Vec<_> = hosts.iter().map(|h| Site::parse(h).unwrap()).collect();
        let stop = CancellationToken::new();
        let done = self.layers.exec_reaching(1, command, &hosts, tx, stop);
        done.await.unwrap()
    }

    /// Sends `text` to the proxy from inside, as it is.
    async fn raw(&self, hosts: &[&str], text: &str) -> String {
        let command = format!(
            "at=${{HTTP_PROXY##*:}}; exec 3<>/dev/tcp/127.0.0.1/$at; printf %b '{}' >&3; timeout 5 cat <&3",
            text.replace("\r\n", "\\r\\n").replace('\0', "\\0")
        );
        self.sh(hosts, &command).await.output
    }
}

const GET: &str = "curl -sS --max-time 10";

#[tokio::test(flavor = "multi_thread")]
async fn agreed_hosts_are_reached_by_name_and_no_others() {
    let b = bench().await;
    let done = b
        .sh(&["good.test"], &format!("{GET} http://good.test/a?b"))
        .await;
    assert_eq!(done.code, Some(0), "{}", done.output);
    let got = &done.output;
    assert!(
        got.starts_with("GOT GET /a?b HTTP/1.1\r\nHost: good.test\r\n"),
        "{got}"
    );
    assert!(
        !got.to_lowercase().contains("proxy") && !got.contains("did not let"),
        "{got}"
    );
    // What is sent arrives whole.
    let command = format!(
        "head -c 300000 /dev/zero | tr '\\0' x > f; {GET} -H Expect: --data-binary @f http://good.test/ | wc -c"
    );
    let done = b.sh(&["good.test"], &command).await;
    let count: usize = done.output.trim().parse().expect(&done.output);
    assert!(count > 300_000, "{count}");
    // Through a connection for HTTPS goes whatever the program likes.
    let ask =
        "CONNECT good.test:443 HTTP/1.1\r\nHost: good.test:443\r\n\r\nGET /in HTTP/1.1\r\n\r\n";
    let got = b.raw(&["good.test"], ask).await;
    assert!(
        got.contains("200 Connection established\r\n\r\n") && got.contains("GOT GET /in"),
        "{got}"
    );
    let to = |p: u16| format!("{FAR}:{p}");
    assert_eq!(b.roads.dialled(), [to(80), to(80), to(443)]);

    let done = b
        .sh(&["good.test"], &format!("{GET} http://evil.test/"))
        .await;
    assert!(
        done.output.contains("does not let evil.test:80 through"),
        "{}",
        done.output
    );
    let note = "[The sandbox did not let it reach evil.test:80 (nobody has agreed to it)]";
    assert!(done.output.contains(note), "{}", done.output);
    // Nor is it looked up, as a question for a name can carry something out.
    assert!(!lock(&b.roads.looked).contains(&"evil.test".to_string()));
    // Without any host, and with none of them agreed to, there is no way at all.
    let done = b
        .sh(
            &[],
            &format!("echo \"${{HTTP_PROXY-none}}\"; {GET} http://good.test/"),
        )
        .await;
    assert!(
        done.code != Some(0) && done.output.starts_with("none\n"),
        "{}",
        done.output
    );
    assert_eq!(b.roads.dialled().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn other_ports_addresses_and_tricks_with_names_do_not_get_through() {
    let b = bench().await;
    let connect = |to: &str| format!("CONNECT {to} HTTP/1.1\r\n\r\n");
    let get = |to: &str| format!("GET http://{to}/ HTTP/1.1\r\n\r\n");
    for to in [
        "good.test:22",
        "good.test:8080",
        "evil.test:443",
        "x.good.test:443",
        "good.test.evil.test:443",
        "93.184.216.34:443",
        "[2606:4700::1]:443",
        "127.0.0.1:443",
        "2130706433:443",
        "good.test@evil.test:443",
        "evil.test/good.test:443",
    ] {
        let got = b.raw(&["good.test"], &connect(to)).await;
        assert!(got.starts_with("HTTP/1.1 403"), "{to}: {got}");
    }
    for to in [
        "good.test:22",
        FAR,
        "[::1]:80",
        "good.test@evil.test",
        "evil.test#good.test",
    ] {
        let got = b.raw(&["good.test"], &get(to)).await;
        assert!(got.starts_with("HTTP/1.1 403"), "{to}: {got}");
    }
    for odd in [
        "CONNECT good.test HTTP/1.1\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: good.test\r\n\r\n",
        "GET http://[::1]/ HTTP/1.1\r\n\r\n",
        "GET https://good.test/ HTTP/1.1\r\n\r\n",
        "GET http://good.test/ HTTP/1.1\r\nA: b\n\r\n\r\n",
        "GET http://good.test/ HTTP/1.1\r\n folded: x\r\n\r\n",
        "GET http://good.test/\0 HTTP/1.1\r\n\r\n",
        "POST http://good.test/ HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
        "POST http://good.test/ HTTP/1.1\r\nContent-Length: +1\r\n\r\nab",
    ] {
        let got = b.raw(&["good.test"], odd).await;
        assert!(got.starts_with("HTTP/1.1 400"), "{odd:?}: {got}");
    }
    let chunks = "POST http://good.test/ HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert!(
        b.raw(&["good.test"], chunks)
            .await
            .starts_with("HTTP/1.1 411")
    );
    let long =
        format!("a=$(head -c 70000 /dev/zero | tr '\\0' a); {GET} -H \"X: $a\" http://good.test/");
    assert!(
        b.sh(&["good.test"], &long)
            .await
            .output
            .contains("too long")
    );
    assert!(b.roads.dialled().is_empty(), "{:?}", b.roads.dialled());

    // The host in the address counts, and a second request on the same connection goes nowhere.
    let two = "GET http://good.test/one HTTP/1.1\r\nHost: evil.test\r\n\r\nGET http://evil.test/two HTTP/1.1\r\n\r\n";
    let got = b.raw(&["good.test"], two).await;
    assert!(
        got.contains("Host: good.test\r\n") && !got.contains("evil") && !got.contains("two"),
        "{got}"
    );
    // The server sends it on to another host.
    let done = b
        .sh(&["good.test"], &format!("{GET} -L http://good.test/away"))
        .await;
    assert!(
        done.output
            .contains("evil.test:80 (nobody has agreed to it)"),
        "{}",
        done.output
    );
    assert_eq!(b.roads.dialled().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn names_that_lead_to_this_machine_or_its_network_do_not_get_through() {
    let b = bench().await;
    for (n, ip) in [
        "127.0.0.1",
        "0.0.0.0",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.100.0.1",
        "::1",
        "::",
        "::ffff:127.0.0.1",
        "64:ff9b::7f00:1",
        "fe80::1",
        "fd00::1",
        "2002:7f00:1::",
        "224.0.0.1",
        "255.255.255.255",
    ]
    .iter()
    .enumerate()
    {
        let name = format!("near{n}.test");
        b.roads.name(&name, &[ip]);
        for ask in [
            format!("CONNECT {name}:443 HTTP/1.1\r\n\r\n"),
            format!("GET http://{name}/ HTTP/1.1\r\n\r\n"),
        ] {
            let got = b.raw(&[&name], &ask).await;
            assert!(got.starts_with("HTTP/1.1 403"), "{ip}: {got}");
            assert!(
                got.contains("leads to this machine or its own network"),
                "{got}"
            );
        }
    }
    assert!(b.roads.dialled().is_empty());
    // One that changes after it was looked at, and one that leads to both.
    b.roads.name("turns.test", &[FAR, "127.0.0.1"]);
    b.roads.name("both.test", &["127.0.0.1 93.184.216.34"]);
    let done = b
        .sh(
            &["turns.test", "both.test"],
            &format!("{GET} http://turns.test/; {GET} http://turns.test/; {GET} http://both.test/"),
        )
        .await;
    assert_eq!(
        b.roads.dialled(),
        [format!("{FAR}:80"), format!("{FAR}:80")],
        "{}",
        done.output
    );
    // As this machine looks them up itself.
    b.layers.dial_with(Arc::new(System));
    let real = Rules {
        hosts: vec![],
        dial: Arc::new(System),
        refused: Mutex::default(),
    };
    let found = real.dial.find("localhost", 80).await.unwrap();
    let near = Near::look();
    assert!(
        !found.is_empty() && found.iter().all(|a| near.has(a.ip())),
        "{found:?}"
    );
}

#[test]
fn the_network_of_this_machine_is_near_even_with_public_addresses() {
    let one = |ip: &str| number(ip.parse().unwrap());
    let near = Near(vec![
        (one("93.184.216.34"), !0xff),
        (one("2606:4700:1:2::9"), !0u128 << 64),
    ]);
    for ip in ["93.184.216.34", "93.184.216.7", "2606:4700:1:2::1"] {
        assert!(near.has(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "93.184.217.34",
        "2606:4700:1:3::1",
        "8.8.8.8",
        "::ffff:8.8.8.8",
    ] {
        assert!(!near.has(ip.parse().unwrap()), "{ip}");
    }
    let own = Near::look();
    assert!(!own.0.is_empty() && !own.has("93.184.216.34".parse().unwrap()));
}

#[tokio::test(flavor = "multi_thread")]
async fn who_ignores_the_proxy_reaches_nothing() {
    let b = bench().await;
    let port = b.roads.server.load(Ordering::Relaxed);
    let command = format!(
        "unset HTTP_PROXY HTTPS_PROXY http_proxy https_proxy
         {GET} http://good.test/ && echo OUT
         {GET} --noproxy '*' http://{FAR}/ && echo OUT
         {GET} --noproxy '*' http://127.0.0.1:{port}/ && echo OUT
         python3 - <<'X'
import socket
for kind, to in [(socket.SOCK_DGRAM, ('8.8.8.8', 53)), (socket.SOCK_STREAM, ('{FAR}', 443))]:
    try:
        s = socket.socket(socket.AF_INET, kind); s.settimeout(3); s.connect(to); s.send(b'x'); print('OUT')
    except OSError as e: print('no', e.errno)
X
         echo NETS$(cut -d: -f1 /proc/net/dev | tail -n +3) ';'"
    );
    let done = b.sh(&["good.test"], &command).await;
    assert!(!done.output.contains("OUT"), "{}", done.output);
    assert!(done.output.contains("no 101"), "{}", done.output);
    let nets = done.output.split("NETS").nth(1).unwrap_or_default();
    assert!(nets.starts_with(" lo ;"), "{}", done.output);
    assert!(b.roads.dialled().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn it_works_beside_programs_that_keep_running_and_ends_with_the_command() {
    let b = bench().await;
    let net = Net::new().await.unwrap();
    b.layers.share(1, &net);
    let job = b
        .layers
        .job(&net, None, Some(1), "exec python3 -m http.server 8000")
        .await;
    let job = job.unwrap().unwrap();
    for _ in 0..200 {
        if job.ports().await.contains(&8000) {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    let command = format!(
        "echo $http_proxy > at; for u in localhost:8000 good.test; do {GET} -o /dev/null -w '%{{http_code}} ' http://$u/; done; echo $GOPROXY"
    );
    let done = b.sh(&["good.test"], &command).await;
    assert_eq!(done.output.trim(), "200 200", "{}", done.output);
    // The door is shut again, also for what is in the same network.
    let done = b
        .sh(
            &[],
            &format!("{GET} --proxy $(cat at) http://good.test/; echo $GOPROXY"),
        )
        .await;
    assert!(
        done.output.contains("off") && !done.output.contains("GOT"),
        "{}",
        done.output
    );
    job.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_has_a_door_of_its_own() {
    let b = bench().await;
    let net = Net::new().await.unwrap();
    b.layers.share(1, &net);
    let command = format!(
        "{GET} http://good.test/in; {GET} http://evil.test/; echo; echo $HTTP_PROXY over; sleep 60"
    );
    let hosts = [Site::parse("good.test").unwrap()];
    let term = b
        .layers
        .term(Some(&net), &[], &command, &hosts)
        .await
        .unwrap();
    for _ in 0..200 {
        if term.screen().text().contains("over") {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    let text = term.screen().text();
    assert!(text.contains("GOT GET /in HTTP/1.1"), "{text}");
    let refused = term.refused().unwrap_or_default();
    assert!(
        refused.contains("evil.test:80 (nobody has agreed to it)"),
        "{refused}"
    );
    // The commands of the run do not get in, whatever port they try.
    let at = text.lines().find_map(|l| l.strip_suffix(" over")).unwrap();
    let done = b
        .sh(&[], &format!("{GET} --proxy {at} http://good.test/"))
        .await;
    assert!(
        done.code != Some(0) && !done.output.contains("GOT"),
        "{}",
        done.output
    );
    term.end().await;
}
