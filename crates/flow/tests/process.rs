//! Scripts in a process of their own, which is this test started again.

use rw_core::CancellationToken;
use rw_flow::fake::{Fake, Play};
use rw_flow::*;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() {
    script_process();
    if std::env::args().nth(1).as_deref() == Some("confined") {
        return confined();
    }
    if std::env::args().any(|a| a == "--list") {
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        runs_like_on_a_thread().await;
        println!("runs_like_on_a_thread ok");
        cannot_hang().await;
        println!("cannot_hang ok");
        is_gone_when_it_is_over().await;
        println!("is_gone_when_it_is_over ok");
        sees_nothing_of_ours().await;
        println!("sees_nothing_of_ours ok");
        previews_of_all().await;
        println!("previews_of_all ok");
    });
}

fn flow(dir: &Path) -> Flow {
    Flow {
        agents: Arc::new(Fake::new(|t, _| {
            let first = t.prompt.lines().next().unwrap_or_default();
            Play::says(first.to_uppercase()).takes(if first == "slow" { 60_000 } else { 1 })
        })),
        library: Arc::new(Library::new(dir, &dir.join("home"), &dir.join("config"))),
        folder: dir.join("runs"),
        limits: Limits {
            share: Duration::ZERO,
            ..Limits::default()
        },
    }
}

fn script(name: &str, body: &str) -> Script {
    let head = format!("export const meta = {{ name: '{name}', description: 'd' }}\n");
    Script::parse(&format!("{name}.js"), &(head + body)).unwrap()
}

async fn run(flow: &Flow, body: &str) -> Arc<Outcome> {
    let start = Start {
        args: Some(json!(null)),
        ..Start::default()
    };
    let mut r = flow
        .start(&script("t", body), start, CancellationToken::new())
        .unwrap();
    r.outcome().await.unwrap()
}

/// The processes of scripts below this one.
fn children() -> Vec<String> {
    let me = std::process::id();
    let all = std::fs::read_dir("/proc").unwrap().flatten();
    let stat = |e: std::fs::DirEntry| {
        let text = std::fs::read_to_string(e.path().join("stat")).ok()?;
        let rest = text.rsplit_once(") ")?.1.to_string();
        let mut parts = rest.split(' ');
        let (state, parent) = (parts.next()?, parts.next()?);
        (parent == me.to_string() && state != "Z").then(|| e.path().display().to_string())
    };
    all.filter_map(stat).collect()
}

async fn none_left() {
    let began = Instant::now();
    while !children().is_empty() {
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "{:?}",
            children()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn runs_like_on_a_thread() {
    let dir = tempfile::tempdir().unwrap();
    let mut flow = flow(dir.path());
    // Memory runs out slowly on a busy machine.
    flow.limits.busy = Duration::from_secs(60);
    let child = script("child", "return await agent('inner ' + args)");
    flow.library.save(&child, &Owner::Project, false).unwrap();
    let body = "log('hi', args)\nconst a = await parallel([() => agent('a'), () => agent('b', { nonsense: 1 })])\n\
        const none = await workflow('nope').catch(e => e.message)\n\
        return { a, none, inner: await workflow('child', 1), args, cut: '😀'.slice(0, 1), long: 'x'.repeat(3e6).length }";
    let out = run(&flow, body).await;
    assert_eq!(out.error, "");
    assert_eq!(
        (&out.result["a"], &out.result["inner"], &out.result["args"]),
        (&json!(["A", "B"]), &json!("INNER 1"), &json!(null))
    );
    assert_eq!(
        (&out.result["cut"], &out.result["long"]),
        (&json!("\u{fffd}"), &json!(3_000_000))
    );
    assert!(
        out.result["none"]
            .as_str()
            .unwrap()
            .starts_with("There is no workflow `nope`")
    );
    let mut again = flow
        .resume(&out.id, Again::default(), CancellationToken::new())
        .unwrap();
    let again = again.outcome().await.unwrap();
    assert_eq!((again.reused, &again.result), (3, &out.result));
    for (body, error) in [
        (
            "\nawait agent('a')\nreturn a.b",
            "t.js:4: ReferenceError: a is not defined",
        ),
        ("return = 1", "t.js:2: SyntaxError"),
        (
            "const a = []; for (;;) a.push('x'.repeat(1e5) + a.length)",
            "out of memory",
        ),
        (
            "let a = 1\nfor (let i = 0; i < 125; i++) a = [a]\nreturn a",
            "recursion limit",
        ),
    ] {
        let out = run(&flow, body).await;
        assert!(
            out.how == How::Failed && out.error.contains(error),
            "{body}: {}",
            out.error
        );
    }
    none_left().await;
}

async fn cannot_hang() {
    let dir = tempfile::tempdir().unwrap();
    let mut flow = flow(dir.path());
    flow.limits.busy = Duration::from_millis(500);
    for body in [
        "return ('a'.repeat(4e6)).indexOf('a'.repeat(2e6) + 'b')",
        "return ('a'.repeat(4e6)).split('a'.repeat(2e6) + 'b').length",
    ] {
        let began = Instant::now();
        let e = flow
            .preview(&script("t", body), None, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("computed for more than 0.5 seconds"), "{e}");
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "{:?}",
            began.elapsed()
        );
        none_left().await;
        // Later in a run it ends in the same way.
        let out = run(&flow, &format!("await agent('a')\n{body}")).await;
        assert!(
            out.how == How::Failed && out.error.contains("computed for more than"),
            "{}",
            out.error
        );
        none_left().await;
    }
    // An ordinary loop still names its line.
    let out = run(&flow, "const a = []\nwhile (true) {\n  a.at(0)\n}").await;
    assert!(
        out.error
            .starts_with("t.js:4: The script ran for 0.5 seconds"),
        "{}",
        out.error
    );

    // Whoever waits for a preview can give up at any moment.
    flow.limits.busy = Duration::from_secs(60);
    let hangs = script(
        "t",
        "return ('a'.repeat(4e6)).indexOf('a'.repeat(2e6) + 'b')",
    );
    let preview = flow.preview(&hangs, None, None);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), preview)
            .await
            .is_err()
    );
    none_left().await;
    // The same for one that was started.
    let mut r = flow
        .start(&hangs, Start::default(), CancellationToken::new())
        .unwrap();
    while children().is_empty() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    r.controls.send(Control::Stop);
    assert_eq!(r.outcome().await.unwrap().how, How::Stopped);
    none_left().await;
}

async fn is_gone_when_it_is_over() {
    let dir = tempfile::tempdir().unwrap();
    let flow = flow(dir.path());
    let mut r = flow
        .start(
            &script("t", "return await agent('slow')"),
            Start::default(),
            CancellationToken::new(),
        )
        .unwrap();
    while !matches!(r.events.recv().await, Some(FlowEvent::AgentStarted { .. })) {}
    let there = children();
    assert_eq!(there.len(), 1, "{there:?}");
    // Killed from outside, which is told as what it is.
    let pid = there[0].rsplit('/').next().unwrap();
    assert!(
        std::process::Command::new("kill")
            .args(["-9", pid])
            .status()
            .unwrap()
            .success()
    );
    let out = tokio::time::timeout(Duration::from_secs(10), async {
        r.controls.send(Control::StopAgent(1));
        r.outcome().await.unwrap()
    });
    let out = out.await.unwrap();
    assert!(
        out.error
            .contains("The script engine broke off: its process ended with signal: 9"),
        "{}",
        out.error
    );
    none_left().await;
}

async fn sees_nothing_of_ours() {
    // SAFETY: nothing else reads the environment at this moment.
    unsafe { std::env::set_var("SECRET_KEY", "precious") };
    let dir = tempfile::tempdir().unwrap();
    let flow = flow(dir.path());
    let mut r = flow
        .start(
            &script("t", "return await agent('slow')"),
            Start::default(),
            CancellationToken::new(),
        )
        .unwrap();
    while !matches!(r.events.recv().await, Some(FlowEvent::AgentStarted { .. })) {}
    let there = children().remove(0);
    assert_eq!(std::fs::read(format!("{there}/environ")).unwrap(), b"");
    let status = std::fs::read_to_string(format!("{there}/status")).unwrap();
    let is = |line: &str| {
        status
            .lines()
            .any(|l| l.split_whitespace().collect::<Vec<_>>().join(" ") == line)
    };
    assert!(is("NoNewPrivs: 1") && is("Seccomp: 2"), "{status}");
    r.controls.send(Control::Stop);
    r.outcome().await.unwrap();

    let itself = std::env::current_exe().unwrap();
    let done = std::process::Command::new(itself)
        .arg("confined")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&done.stdout),
        "refused\n",
        "{done:?}"
    );
}

/// What the engine could do if somebody took it over.
fn confined() {
    let file = std::fs::File::open("/dev/null").unwrap();
    confine();
    let tries = [
        std::fs::read("/etc/passwd").is_ok(),
        std::fs::write("/dev/shm/rw-flow-test", "x").is_ok(),
        file.try_clone().is_ok(),
        std::net::TcpListener::bind("127.0.0.1:0").is_ok(),
        std::os::unix::net::UnixStream::pair().is_ok(),
        std::process::Command::new("/bin/true").status().is_ok(),
    ];
    // Closed by us, so that closing it again is no error.
    std::mem::forget(file);
    println!(
        "{}",
        if tries.contains(&true) {
            format!("{tries:?}")
        } else {
            "refused".into()
        }
    );
}

async fn previews_of_all() {
    let dir = tempfile::tempdir().unwrap();
    let flow = flow(dir.path());
    for name in ["review", "migrate", "research"] {
        let script = flow.library.find(name).unwrap().script;
        let began = Instant::now();
        let p = flow
            .preview(&script, Some("a to b".into()), None)
            .await
            .unwrap();
        println!("  {name}: {} in {:?}", p.agents_text(), began.elapsed());
        assert_eq!((p.open_ended, &p.unsure), (false, &None), "{name}");
    }
}
