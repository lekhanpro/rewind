use super::*;
use rw_core::{Exec, ExecResult, Files};
use tempfile::TempDir;
use tokio::sync::mpsc;

struct Bench {
    layers: Layers,
    temp: TempDir,
}

fn bench() -> Bench {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let project = base.join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("page"), "first").unwrap();
    let layers = Layers::open(&project, &base.join("data"), crate::Options::default()).unwrap();
    Bench { layers, temp }
}

impl Bench {
    async fn sh(&self, layer: LayerId, command: &str, network: bool) -> ExecResult {
        let (tx, _rx) = mpsc::channel(1);
        let command = Exec {
            command: command.into(),
            timeout_secs: 20,
            network,
        };
        let done = self
            .layers
            .exec(layer, command, tx, CancellationToken::new());
        done.await.unwrap()
    }
}

async fn wait(job: &Job, port: u16) {
    for _ in 0..200 {
        if job.ports().await.contains(&port) {
            return;
        }
        assert!(!job.has_ended(), "{} {}", job.why(), job.output(0).0);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("nothing listens: {}", job.output(0).0);
}

/// What is at `/page` through a port of this machine.
async fn get(port: u16) -> String {
    let mut to = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    to.write_all(b"GET /page HTTP/1.0\r\n\r\n").await.unwrap();
    let mut text = String::new();
    let _ = to.read_to_string(&mut text).await;
    text.rsplit("\r\n\r\n").next().unwrap_or_default().into()
}

const SERVER: &str = "echo up; echo oops >&2; exec python3 -m http.server 8000 --bind";

#[tokio::test(flavor = "multi_thread")]
async fn commands_and_the_browser_reach_it_and_it_sees_the_files_change() {
    let b = bench();
    let (one, two) = (Net::new().await.unwrap(), Net::new().await.unwrap());
    for id in [1, 2, 3] {
        b.layers.begin(id, &[]).await.unwrap();
    }
    b.layers.share(1, &one);
    b.layers.share(2, &two);
    b.layers.write(1, "page", b"one").await.unwrap();
    // The same port twice, and once only on the new kind of address.
    let start = |net, now, at: &str| {
        let (command, layers) = (format!("{SERVER} {at}"), b.layers.clone());
        let net = Arc::clone(net);
        async move {
            let job = layers.job(&net, None, now, &command).await.unwrap();
            job.unwrap()
        }
    };
    let a = start(&one, Some(1), "127.0.0.1").await;
    let c = start(&two, None, "::1").await;
    wait(&a, 8000).await;
    wait(&c, 8000).await;
    assert!(a.output(0).0.starts_with("up\noops\n"), "{}", a.output(0).0);

    let curl = "curl -s --max-time 5 http://localhost:8000/page";
    assert_eq!(b.sh(1, curl, false).await.output, "one");
    assert_eq!(b.sh(2, curl, false).await.output, "first");
    // Neither another layer nor the network of the machine lead there.
    assert_ne!(b.sh(3, curl, false).await.code, Some(0));
    let (x, y) = (one.open(8000).await.unwrap(), two.open(8000).await.unwrap());
    assert_ne!(x.port, y.port);
    assert_eq!(
        (get(x.port).await, get(y.port).await),
        ("one".into(), "first".into())
    );

    b.sh(1, "echo -n later > page", false).await;
    assert!(a.go(Some(1)).await.unwrap());
    assert_eq!(get(x.port).await, "later");
    // The way out stays closed for everything in there.
    let out =
        "cat /proc/net/route; ls /sys/class/net 2>/dev/null; curl -s --max-time 3 http://1.1.1.1";
    let out = b.sh(1, out, false).await;
    assert!(
        out.code != Some(0) && !out.output.contains("eth"),
        "{}",
        out.output
    );

    let port = x.port;
    drop(x);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());

    // An apply ends them, and the same network takes them again.
    b.layers.commit(1).await.unwrap();
    b.layers.apply(1).await.unwrap();
    assert!(a.has_ended() && c.has_ended() && a.why().is_empty());
    assert_eq!(
        std::fs::read(b.temp.path().join("project/page")).unwrap(),
        b"later"
    );
    let a = start(&one, None, "127.0.0.1").await;
    wait(&a, 8000).await;
    a.stop().await;
    assert!(a.has_ended());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_it_uses_is_limited() {
    let b = bench();
    let net = Net::new().await.unwrap();
    let start = |command: &'static str| b.layers.job(&net, None, None, command);
    let job = start("yes 0123456789 | head -c 40000000; echo end; exit 3").await;
    let job = job.unwrap().unwrap();
    timeout(Duration::from_secs(20), job.ended()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (text, total) = job.output(0);
    assert!(text.len() <= KEEP && text.ends_with("end\n") && total == 40_000_004);
    assert_eq!(job.output(total - 4).0, "end\n");
    assert!(job.why().contains("exit code 3"), "{}", job.why());
    // Too many new files at once.
    b.layers.begin(1, &[]).await.unwrap();
    b.sh(1, "for i in {1..600}; do echo > f$i; done", false)
        .await;
    let job = b.layers.job(&net, None, Some(1), "sleep 100").await;
    assert!(job.unwrap().is_none());
}

/// Not a test of its own: starts a program and waits to be killed.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "started by the test below"]
async fn victim() {
    let Ok(mark) = std::env::var("REWIND_TEST_VICTIM") else {
        return;
    };
    let b = bench();
    let net = Net::new().await.unwrap();
    let command = format!("sleep {mark} & setsid sleep {mark} & echo up; wait");
    let job = b.layers.job(&net, None, None, &command).await.unwrap();
    let job = job.unwrap();
    while !job.output(0).0.contains("up") {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    println!("ready");
    std::future::pending::<()>().await;
}

#[test]
fn nothing_outlives_rewind_even_when_it_is_killed() {
    use std::io::BufRead;
    let mark = format!("{}.25", 100_000 + std::process::id());
    let there = || {
        let all = std::fs::read_dir("/proc").unwrap().flatten();
        let lines = all.filter_map(|e| std::fs::read(e.path().join("cmdline")).ok());
        lines
            .filter(|l| *l == format!("sleep\0{mark}\0").as_bytes())
            .count()
    };
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--nocapture",
            "--exact",
            "service::job::tests::victim",
        ])
        .env("REWIND_TEST_VICTIM", &mark)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = lines.map_while(Result::ok).any(|l| l.ends_with("ready"));
    assert!(ready && there() == 2);
    child.kill().unwrap();
    child.wait().unwrap();
    for _ in 0..100 {
        if there() == 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("it still runs");
}
