//! Nothing outlives Rewind, nor the call that started it, whatever the moment. A sandbox takes a while to start, and in
//! that time nobody inside looks after itself yet, so most of these cut it off right there, again and again.
//! `REWIND_TEST_ROUNDS` sets how often.

use crate::{Layers, Options, service::Net, tests::vars};
use rw_core::{CancellationToken, Exec, Files, LayerId};
use std::{
    fs,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, sync::mpsc};

const PLACE: &str = "REWIND_TEST_PLACE";
const WAY: &str = "REWIND_TEST_WAY";
const AFTER: &str = "REWIND_TEST_AFTER";

fn rounds(usual: u64) -> u64 {
    let set = std::env::var("REWIND_TEST_ROUNDS").ok();
    set.and_then(|n| n.parse().ok()).unwrap_or(usual)
}

/// Uneven, below `most`, and the same in every run.
fn uneven(n: u64, most: u64) -> u64 {
    n.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23) % most
}

fn open(dir: &Path) -> Layers {
    for name in ["home/project", "data"] {
        fs::create_dir_all(dir.join(name)).unwrap();
    }
    let (project, home) = (dir.join("home/project"), dir.join("home"));
    let opts = Options::default();
    Layers::open_as(&project, &dir.join("data"), opts, &home, vars()).unwrap()
}

/// What it printed, or why it did not start.
async fn exec(layers: &Layers, layer: LayerId, command: &str, timeout_secs: u64) -> String {
    let (tx, mut rx) = mpsc::channel(64);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let cmd = Exec {
        command: command.into(),
        timeout_secs,
        network: false,
    };
    let done = layers.exec(layer, cmd, tx, CancellationToken::new()).await;
    done.map_or_else(|e| format!("{e:#}"), |r| r.output)
}

/// The processes that have `dir` in their command line. Every sandbox on it does, and what runs in there when asked to.
fn there(dir: &Path) -> Vec<String> {
    let mark = dir.as_os_str().as_bytes();
    let me = std::process::id().to_string();
    let all = fs::read_dir("/proc").unwrap().flatten();
    all.filter(|e| e.file_name() != *me)
        .filter_map(|e| {
            let line = fs::read(e.path().join("cmdline")).ok()?;
            let found = line.windows(mark.len()).any(|w| w == mark);
            let words =
                String::from_utf8_lossy(&line[line.len().saturating_sub(60)..]).into_owned();
            let name = e.file_name().into_string().ok()?;
            found.then(|| format!("{name} ...{}", words.replace('\0', " ")))
        })
        .collect()
}

/// Gives what is still there after a while.
fn left(dir: &Path) -> Vec<String> {
    let start = Instant::now();
    loop {
        let all = there(dir);
        if all.is_empty() || start.elapsed() > Duration::from_secs(10) {
            return all;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Not a test of its own: starts commands without end, and dies in the middle of it.
#[test]
#[ignore = "started by the test below"]
fn victim() {
    let Ok(dir) = std::env::var(PLACE) else {
        return;
    };
    let dir = Path::new(&dir);
    let after: u64 = std::env::var(AFTER).unwrap().parse().unwrap();
    let way = std::env::var(WAY).unwrap();
    let runtime = Runtime::new().unwrap();
    runtime.block_on(async {
        let layers = open(dir);
        // The first one finds out what this machine can do, which takes a while.
        layers.begin(9, &[]).await.unwrap();
        exec(&layers, 9, "true", 60).await;
        for id in 1..=3 {
            layers.begin(id, &[]).await.unwrap();
            let (layers, dir) = (layers.clone(), dir.display().to_string());
            tokio::spawn(async move {
                let command = format!("setsid sh -c 'sleep 300; : {dir}' & sleep 300; : {dir}");
                exec(&layers, id, &command, 0).await;
            });
        }
        tokio::time::sleep(Duration::from_micros(after)).await;
        let signal = |n| {
            // SAFETY: a signal to this process itself.
            unsafe { libc::kill(libc::getpid(), n) };
        };
        match &*way {
            "kill" => signal(libc::SIGKILL),
            "terminal" => signal(libc::SIGHUP),
            "terminate" => signal(libc::SIGTERM),
            "abort" => std::process::abort(),
            "exit" => std::process::exit(0),
            _ => panic!("as told"),
        }
        tokio::time::sleep(Duration::from_secs(9)).await;
    });
}

#[test]
fn nothing_outlives_rewind_however_it_ends() {
    let ways = [
        "kill",
        "exit",
        "kill",
        "panic",
        "kill",
        "terminal",
        "kill",
        "terminate",
        "abort",
    ];
    let mut bad = vec![];
    let rounds = rounds(18);
    for n in 0..rounds {
        let temp = tempfile::tempdir().unwrap();
        let way = ways[n as usize % ways.len()];
        let after = uneven(n, 90_000);
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "process::lives::victim"])
            .env(PLACE, temp.path())
            .env(WAY, way)
            .env(AFTER, after.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.success(), way == "exit", "{way}: {status}");
        let left = left(temp.path());
        if !left.is_empty() {
            bad.push(format!("{way} after {after} us: {left:?}"));
        }
        end(temp.path());
    }
    let count = bad.len();
    assert!(bad.is_empty(), "{count} of {rounds}: {bad:#?}");
}

/// Those of a test that failed, which nobody else would end.
fn end(dir: &Path) {
    for line in there(dir) {
        let pid = line.split(' ').next().and_then(|p| p.parse().ok());
        // SAFETY: a signal to a process that has the folder of this test in its command line.
        pid.map(|p: i32| unsafe { libc::kill(p, libc::SIGKILL) });
    }
}

#[test]
fn a_call_that_is_dropped_leaves_nothing_and_the_next_one_can_start() {
    let temp = tempfile::tempdir().unwrap();
    let layers = open(temp.path());
    let mut bad = vec![];
    let rounds = rounds(18);
    let new = || Runtime::new().unwrap();
    let mut runtime = new();
    runtime.block_on(async {
        layers.begin(1, &[]).await.unwrap();
        exec(&layers, 1, "true", 60).await;
    });
    for n in 0..rounds {
        let after = Duration::from_micros(uneven(n, 90_000));
        runtime.block_on(async {
            let long = exec(&layers, 1, "sleep 300", 0);
            assert!(tokio::time::timeout(after, long).await.is_err());
        });
        if n % 3 == 2 {
            // With all the threads that had to do with it.
            std::mem::replace(&mut runtime, new()).shutdown_background();
        }
        let next = runtime.block_on(exec(&layers, 1, "echo fine", 60));
        if next != "fine\n" {
            bad.push(format!("after {after:?}: {:?}", next));
        }
        let left = left(temp.path());
        if !left.is_empty() {
            bad.push(format!("after {after:?}: {left:?}"));
            end(temp.path());
        }
    }
    let count = bad.len();
    assert!(bad.is_empty(), "{count} of {rounds}: {bad:#?}");
}

#[test]
fn a_program_that_is_dropped_while_it_starts_leaves_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let layers = open(temp.path());
    let limits = Options::default().limits;
    let rounds = rounds(12);
    let new = || Runtime::new().unwrap();
    let mut runtime = new();
    for n in 0..rounds {
        let after = Duration::from_micros(uneven(n, 60_000));
        runtime.block_on(async {
            // The network as well, which is made by a sandbox of its own.
            let start = async {
                let _net = Net::new().await.unwrap();
                let _one = layers.serve(None, "sleep 300", limits).await.unwrap();
                std::future::pending::<()>().await;
            };
            let _ = tokio::time::timeout(after, start).await;
        });
        if n % 2 == 1 {
            std::mem::replace(&mut runtime, new()).shutdown_background();
        }
    }
    let left = left(temp.path());
    assert!(left.is_empty(), "{} of {rounds}: {left:#?}", left.len());
}
