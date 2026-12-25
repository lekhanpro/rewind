use rw_core::CancellationToken;
use rw_mcp::{Hub, ServerConfig, State};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn fake(name: &str, mode: &str, dir: &Path) -> ServerConfig {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_server.py");
    ServerConfig {
        name: name.into(),
        command: Some("python3".into()),
        args: vec![script.into(), mode.into(), dir.to_str().unwrap().into()],
        ..Default::default()
    }
}

async fn one(mode: &str) -> (Hub, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let hub = Hub::connect(vec![fake("f", mode, dir.path())]).await;
    hub.settled().await;
    (hub, dir)
}

async fn call(hub: &Hub, tool: &str, text: &str) -> anyhow::Result<(String, bool)> {
    let args = json!({"text": text});
    hub.call(&format!("mcp__f__{tool}"), &args, CancellationToken::new())
        .await
}

fn failure(hub: &Hub) -> String {
    match &hub.status()[0].state {
        State::Failed(why) => why.clone(),
        other => panic!("{other:?}"),
    }
}

fn log(dir: &TempDir) -> Vec<Value> {
    let text = std::fs::read_to_string(dir.path().join("log")).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn starts(dir: &TempDir) -> String {
    std::fs::read_to_string(dir.path().join("starts")).unwrap()
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(10), "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn alive(pid: &str) -> bool {
    // A zombie waiting for its new parent is as good as gone.
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|s| !s.rsplit(") ").next().unwrap_or("Z").starts_with('Z'))
}

#[tokio::test]
async fn old_and_new_servers() {
    for (mode, version) in [
        ("old", "2025-06-18"),
        ("modern", "2026-07-28"),
        ("mute", "2025-06-18"),
        ("touchy", "2025-06-18"),
        ("slowstart", "2026-07-28"),
        ("noise", "2025-06-18"),
    ] {
        let (hub, dir) = one(mode).await;
        let s = &hub.status()[0];
        assert_eq!(s.state, State::Ready, "{mode}");
        assert_eq!(s.protocol.as_deref(), Some(version), "{mode}");
        assert_eq!((s.tools, hub.tools().len()), (10, 10), "{mode}");
        assert!(s.server.as_deref().unwrap().starts_with("Fake"));
        assert_eq!(
            call(&hub, "echo", "hé\nllo").await.unwrap(),
            ("hé\nllo".into(), true)
        );
        assert_eq!(
            call(&hub, "fail", "").await.unwrap(),
            ("no such file".into(), false)
        );
        let state = if version == "2026-07-28" {
            "state later"
        } else {
            "state None"
        };
        assert_eq!(call(&hub, "asks", "").await.unwrap().0, state);
        assert!(
            call(&hub, "picture", "")
                .await
                .unwrap()
                .0
                .starts_with("[image, image/png, 2 KB")
        );
        hub.shutdown().await;
        if version != "2026-07-28" {
            let log = log(&dir);
            let refused = log.iter().find(|m| m["id"] == 900).unwrap();
            assert_eq!(
                refused["error"]["code"], -32601,
                "the server's own request is answered"
            );
        }
        assert!(call(&hub, "echo", "x").await.is_err());
    }
}

#[tokio::test]
async fn bad_servers_do_not_disturb_a_good_one() {
    let dirs: Vec<_> = (0..6).map(|_| tempfile::tempdir().unwrap()).collect();
    let mut configs: Vec<_> = ["silent", "dies", "deaf", "future", "old"]
        .iter()
        .zip(&dirs)
        .map(|(mode, dir)| fake(mode, mode, dir.path()))
        .collect();
    configs[0].startup_timeout_secs = Some(4);
    configs[2].startup_timeout_secs = Some(4);
    configs[1].env.insert("DB_TOKEN".into(), "hunter22".into());
    let named = |name: &str| ServerConfig {
        name: name.into(),
        command: Some("/nowhere/at-all".into()),
        ..Default::default()
    };
    configs.push(named("missing"));
    configs.push(fake("old", "old", dirs[5].path()));
    configs.push(ServerConfig {
        args: vec!["${RW_NOT_SET_ANYWHERE}".into()],
        ..named("unset")
    });
    let start = Instant::now();
    let hub = Hub::connect(configs).await;
    assert!(
        start.elapsed() < Duration::from_millis(3500),
        "connect waited too long"
    );
    assert_eq!(hub.tools().len(), 10);
    let args = json!({"text": "hi"});
    let r = hub
        .call("mcp__old__echo", &args, CancellationToken::new())
        .await;
    assert_eq!(r.unwrap().0, "hi");

    hub.settled().await;
    assert!(
        start.elapsed() < Duration::from_secs(12),
        "{:?}",
        start.elapsed()
    );
    let why: Vec<_> = hub
        .status()
        .into_iter()
        .map(|s| match s.state {
            State::Failed(why) => why,
            other => format!("{other:?}"),
        })
        .collect();
    for (got, want) in why.iter().zip([
        "did not get ready within 4 seconds",
        "exit status: 1). It said:\nno database at [hidden]",
        "did not get ready within 4 seconds",
        "versions Rewind does not know: 2099-01-01",
        "Ready",
        "cannot find the command `/nowhere/at-all`",
        "same name",
        "RW_NOT_SET_ANYWHERE is not set",
    ]) {
        assert!(got.contains(want), "{got:?} lacks {want:?}");
    }
    assert_eq!(starts(&dirs[1]), "2", "a crash is tried once more");
    let start = Instant::now();
    hub.shutdown().await;
    assert!(start.elapsed() < Duration::from_secs(6));
}

#[tokio::test]
async fn a_crash_is_reported_and_mended_once() {
    let (hub, dir) = one("old").await;
    let e = call(&hub, "crash", "").await.unwrap_err().to_string();
    assert!(
        e.contains("may or may not")
            && e.contains("exit status: 3")
            && e.contains("it went [31mwrong"),
        "{e}"
    );
    assert_eq!(hub.tools().len(), 10, "the list does not flicker");
    assert_eq!(call(&hub, "echo", "back").await.unwrap().0, "back");
    assert_eq!(starts(&dir), "2");
    call(&hub, "crash", "").await.unwrap_err();
    hub.settled().await;
    assert!(failure(&hub).contains("exit status: 3"));
    assert!(hub.tools().is_empty());
    let e = call(&hub, "echo", "x").await.unwrap_err().to_string();
    assert!(e.contains("not running"), "{e}");
    assert_eq!(starts(&dir), "2");

    assert!(hub.restart("f") && !hub.restart("nobody"));
    until("ready again", || hub.status()[0].state == State::Ready).await;
    assert_eq!(call(&hub, "echo", "x").await.unwrap().0, "x");
    hub.shutdown().await;
}

#[tokio::test]
async fn cancelling_and_timeouts_tell_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = fake("f", "old", dir.path());
    config.timeout_secs = Some(1);
    let hub = Hub::connect(vec![config]).await;
    let cancel = CancellationToken::new();
    let stopper = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        stopper.cancel();
    });
    let start = Instant::now();
    let args = json!({});
    let (slow, quick) = tokio::join!(
        hub.call("mcp__f__slow", &args, cancel),
        call(&hub, "echo", "meanwhile")
    );
    assert_eq!(slow.unwrap_err().to_string(), "cancelled by user");
    assert_eq!(quick.unwrap().0, "meanwhile");
    assert!(start.elapsed() < Duration::from_millis(800));
    let e = call(&hub, "slow", "").await.unwrap_err().to_string();
    assert!(e.contains("after 1 seconds"), "{e}");
    until("both cancellations arrive", || {
        let log = log(&dir);
        let ids = |method: &str, tool: Option<&str>, at: &str| -> Vec<Value> {
            let hits = log
                .iter()
                .filter(|m| m["method"] == method && tool.is_none_or(|t| m["params"]["name"] == t));
            hits.map(|m| m.pointer(at).unwrap().clone()).collect()
        };
        let slow = ids("tools/call", Some("slow"), "/id");
        slow.len() == 2 && slow == ids("notifications/cancelled", None, "/params/requestId")
    })
    .await;
    hub.shutdown().await;
}

#[tokio::test]
async fn tool_changes_arrive() {
    for mode in ["old", "listen"] {
        let (hub, dir) = one(mode).await;
        let mut changes = hub.changes();
        changes.mark_unchanged();
        let before = hub.tools();
        assert!(hub.tool("mcp__f__echo").is_some());
        call(&hub, "change", "").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), changes.changed())
            .await
            .unwrap()
            .unwrap();
        until("the new tool", || hub.tools().len() == 11).await;
        let new = hub
            .tools()
            .into_iter()
            .find(|t| !before.iter().any(|b| b.name == t.name))
            .unwrap();
        assert!(new.name.starts_with("mcp__f__added_later_"), "{}", new.name);
        let info = hub.tool(&new.name).unwrap();
        assert_eq!(
            (info.server.as_str(), info.tool.as_str()),
            ("f", "added.later")
        );
        let lists = log(&dir)
            .iter()
            .filter(|m| m["method"] == "tools/list")
            .count();
        assert!(lists <= 12, "50 announcements led to {lists} requests");
        let asked = log(&dir)
            .iter()
            .any(|m| m["method"] == "subscriptions/listen");
        assert_eq!(asked, mode == "listen");
        hub.shutdown().await;
    }
}

#[tokio::test]
async fn huge_results_and_odd_input() {
    let (hub, _dir) = one("old").await;
    let (text, ok) = call(&hub, "big", "5000000").await.unwrap();
    assert!(ok && text.len() < 41_000 && text.contains("bytes cut"));
    let e = call(&hub, "big", "20000000").await.unwrap_err().to_string();
    assert!(e.contains("larger than 16 MB"), "{e}");
    assert_eq!(call(&hub, "echo", "fine").await.unwrap().0, "fine");
    let none = CancellationToken::new();
    let r = hub
        .call("mcp__f__echo", &json!("{\"te"), none.clone())
        .await;
    assert!(r.unwrap_err().to_string().contains("must be a JSON object"));
    let r = hub.call("mcp__f__echo", &Value::Null, none.clone()).await;
    assert_eq!(r.unwrap().0, "nothing");
    let r = hub.call("mcp__f__nope", &Value::Null, none).await;
    assert!(r.unwrap_err().to_string().contains("no tool"));
    hub.shutdown().await;

    let (hub, _dir) = one("input").await;
    let (text, ok) = call(&hub, "asks", "").await.unwrap();
    assert!(!ok && text.contains("elicitation/create"), "{text}");
    hub.shutdown().await;

    let (hub, _dir) = one("loop").await;
    assert_eq!(hub.tools().len(), 1);
    assert!(hub.status()[0].notes[0].contains("circles"));
    hub.shutdown().await;
}

#[tokio::test]
async fn only_named_variables_are_passed_on() {
    // Cargo sets this one for the test, which makes it a stand-in for a secret of ours.
    assert!(std::env::var("CARGO_MANIFEST_DIR").is_ok());
    let dir = tempfile::tempdir().unwrap();
    let mut config = fake("f", "old", dir.path());
    config
        .env
        .insert("GIVEN".into(), "${CARGO_PKG_NAME}!".into());
    config.env.insert("DB_TOKEN".into(), "hunter22".into());
    let hub = Hub::connect(vec![config]).await;
    let env = call(&hub, "env", "").await.unwrap().0;
    let env: Value = serde_json::from_str(&env).unwrap();
    assert!(
        hub.prompt()
            .ends_with("The server f says about its tools: Be nice.")
    );
    assert_eq!(env["GIVEN"], "rw-mcp!");
    assert!(
        env.get("PATH").is_some() && env.get("CARGO_MANIFEST_DIR").is_none(),
        "{env}"
    );
    let (text, ok) = call(&hub, "leak", "").await.unwrap();
    assert_eq!((text.as_str(), ok), ("bad key [hidden] (error -1)", false));
    hub.shutdown().await;
}

fn pids(dir: &TempDir) -> Vec<String> {
    let text = std::fs::read_to_string(dir.path().join("pids")).unwrap_or_default();
    text.lines().map(String::from).collect()
}

#[tokio::test]
async fn shutdown_leaves_nothing_behind() {
    let (hub, dir) = one("child").await;
    let all = pids(&dir);
    assert!(all.len() == 2 && all.iter().all(|p| alive(p)));
    let start = Instant::now();
    hub.shutdown().await;
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(hub.status()[0].state, State::Stopped);
    until("both processes are gone", || !all.iter().any(|p| alive(p))).await;
    hub.shutdown().await;
}

#[test]
fn a_dropped_runtime_kills_them_too() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (hub, dir) = runtime.block_on(one("child"));
    let all = pids(&dir);
    drop(runtime);
    drop(hub);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!all.iter().any(|p| alive(p)));
}

#[tokio::test]
async fn a_shared_hub_works_from_many_tasks() {
    let (hub, _dir) = one("modern").await;
    let hub = std::sync::Arc::new(hub);
    let calls: Vec<_> = (0..200)
        .map(|i| {
            let hub = hub.clone();
            tokio::spawn(async move { call(&hub, "echo", &i.to_string()).await.unwrap().0 })
        })
        .collect();
    for (i, c) in calls.into_iter().enumerate() {
        assert_eq!(c.await.unwrap(), i.to_string());
    }
    hub.shutdown().await;
}
