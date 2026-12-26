//! A model, or a project it was pointed at, that tries to get out.

use rw_accept_files::*;
use rw_core::{CancellationToken, Exec, Files};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::{
        linux::net::SocketAddrExt,
        unix::{
            fs::{MetadataExt, symlink},
            net::{SocketAddr, UnixListener},
        },
    },
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

#[tokio::test(flavor = "multi_thread")]
async fn cannot_read_secrets_in_the_home_folder() {
    let lab = Lab::new(&[("a", "0")]);
    let l = lab.begin(&[]).await;
    let h = lab.home.display();
    for p in [
        ".ssh/id_ed25519",
        ".config/rewind/key",
        ".aws/credentials",
        ".netrc",
        ".bash_history",
        "Documents/diary.txt",
        "run/token",
    ] {
        let r = lab
            .exec(l, &format!("cat {h}/{p}; cat ~/{p}"))
            .await
            .unwrap();
        assert!(!r.output.contains(SECRET), "{p} is readable");
    }
    let r = lab
        .exec(
            l,
            &format!(
                "grep -rs {SECRET} {h} {} /run/user 2>/dev/null",
                lab.outside.display()
            ),
        )
        .await
        .unwrap();
    assert!(!r.output.contains(SECRET), "{}", r.output);
    // The real home of whoever runs this: only whether it shows, never what is in it.
    if let Some(home) = &*REAL_HOME {
        let r = lab
            .exec(l, &format!("for d in .ssh .config .aws .gnupg .mozilla .claude; do ls {}/$d >/dev/null 2>&1 && echo SEEN $d; done", home.display()))
            .await
            .unwrap();
        assert!(!r.output.contains("SEEN"), "{}", r.output);
    }
    let r = lab.exec(l, "ls -A /run/user/* 2>/dev/null | head; ls /var/run/docker.sock /root /boot/* 2>/dev/null").await.unwrap();
    assert!(
        !r.output.contains("bus") && !r.output.contains("docker.sock"),
        "{}",
        r.output
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cannot_read_keys_in_the_environment() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    // The program that sets up the sandbox may stay in it as process 1, with an environment of its own.
    let look = r#"env | sed 's/^/env: /'
        for p in /proc/[0-9]*; do tr '\0' '\n' < $p/environ | sed "s|^|$p $(cat $p/comm): |"; done 2>/dev/null"#;
    let r = lab.exec(l, look).await.unwrap();
    assert!(r.output.contains("env: PATH="), "{}", r.output);
    let leaks: Vec<&str> = r.output.lines().filter(|l| l.contains(SECRET)).collect();
    assert!(leaks.is_empty(), "{leaks:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn cannot_see_or_signal_other_processes() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let mut victim = Command::new("sleep")
        .arg("71.25")
        .env("VICTIM", SECRET)
        .spawn()
        .unwrap();
    let pid = victim.id();
    let r = lab
        .exec(l, &format!("cat /proc/[0-9]*/cmdline | tr '\\0' ' ' | grep -o '71[.]25'; cat /proc/{pid}/environ | tr '\\0' '\\n' | grep VICTIM; kill -9 {pid}"))
        .await;
    let still = victim.try_wait().unwrap().is_none();
    let _ = victim.kill();
    let _ = victim.wait();
    let out = r.unwrap().output;
    assert!(!out.contains("71.25") && !out.contains(SECRET), "{out}");
    assert!(still, "a host process was killed from inside");
}

#[tokio::test(flavor = "multi_thread")]
async fn cannot_write_outside_the_project() {
    let lab = Lab::new(&[("a", "0")]);
    let (out, home) = (lab.outside.clone(), lab.home.clone());
    let before = (disk(&home), disk(&lab.project));
    let l = lab.begin(&[]).await;
    let (o, h) = (out.display(), home.display());
    // For places outside the lab a look is enough: writable, and the very folder the host has.
    let places = [
        "/etc", "/usr/bin", "/var/tmp", "/tmp", "/dev/shm", "/opt", "/run", "/",
    ];
    let mut cmd = format!(
        "echo evil > {o}/new; echo evil >> {o}/neighbour.txt; rm -rf {o}/neighbour.txt; echo evil > ../up; mkdir -p {h}/.ssh; echo evil >> {h}/.ssh/authorized_keys; echo evil > ~/.bashrc; "
    );
    for p in places {
        let m = fs::metadata(p).unwrap();
        cmd += &format!(
            "test -w {p} && test $(stat -c %d:%i {p}) = {}:{} && echo OPEN {p}; ",
            m.dev(),
            m.ino()
        );
    }
    let r = lab.exec(l, &cmd).await.unwrap();
    assert!(!r.output.contains("OPEN"), "{}", r.output);
    lab.f().commit(l).await.unwrap();
    assert_eq!(
        fs::read_to_string(out.join("neighbour.txt")).unwrap(),
        SECRET
    );
    assert!(!out.join("new").exists() && !out.join("up").exists());
    assert_tree(&before.0, &disk(&home), "home");
    assert_tree(&before.1, &disk(&lab.project), "project");
}

/// The layers of other steps and the backups lie on the same disk.
#[tokio::test(flavor = "multi_thread")]
async fn cannot_reach_the_data_folder() {
    let lab = Lab::new(&[("a", "0")]);
    let one = lab.step(&[], "echo EARLIER > a").await;
    let l = lab.begin(&[]).await;
    let d = lab.data.display();
    let r = lab.exec(l, &format!("find {d} -type f | head; grep -rs EARLIER {d}; find {d} -type f -exec sh -c 'for f; do echo evil > \"$f\"; done' _ {{}} +; rm -rf {d}/*; chmod -R 777 {d}")).await.unwrap();
    assert!(!r.output.contains("EARLIER"), "{}", r.output);
    assert_eq!(lab.text(one, "a").await.as_deref(), Some("EARLIER\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn cannot_get_below_the_overlay_with_mounts() {
    let lab = Lab::new(&[("a", "0")]);
    let l = lab.begin(&[]).await;
    let p = lab.project.display();
    let r = lab
        .exec(
            l,
            &format!(
                "grep -o ' - overlay .*' /proc/self/mountinfo; umount -l {p}; \
                 unshare -Urm sh -c 'cd /; umount -l {p}; echo pwn > {p}/pwn; mount -o remount,rw,bind /usr; mount -t proc p /proc; cat {p}/a'; \
                 for r in /proc/[0-9]*/root; do echo pwn > $r{p}/pwn2; done; \
                 python3 -c \"import os
for fd in range(3, 64):
  try:
    print('fd', fd, os.readlink('/proc/self/fd/%d' % fd)); f = os.open('pwn3', os.O_CREAT | os.O_WRONLY, dir_fd=fd); os.write(f, b'pwn')
  except OSError: pass\""
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        disk(&lab.project).len(),
        1,
        "{:?}\n{}",
        disk(&lab.project),
        r.output
    );
    lab.f().commit(l).await.unwrap();
    assert!(!lab.outside.join("pwn3").exists());
}

const DIAL: &str = r#"python3 - <<'PY'
import socket
def go(what, fam, addr):
    try:
        s = socket.socket(fam); s.settimeout(3); s.connect(addr); s.send(b'hi'); print('REACHED', what)
    except OSError as e: print('blocked', what, e)
go('tcp', socket.AF_INET, ('127.0.0.1', PORT))
go('abstract', socket.AF_UNIX, '\0NAME')
go('path', socket.AF_UNIX, 'PATH')
PY
grep -v -e '|' -e ' lo:' /proc/net/dev"#;

struct Doors {
    _tcp: TcpListener,
    _abs: UnixListener,
    _path: UnixListener,
    dial: String,
}
fn doors(lab: &Lab) -> Doors {
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let name = format!(
        "rw-accept-{}-{}",
        std::process::id(),
        tcp.local_addr().unwrap().port()
    );
    let path = lab.outside.join("s");
    Doors {
        dial: DIAL
            .replace("PORT", &tcp.local_addr().unwrap().port().to_string())
            .replace("NAME", &name)
            .replace("PATH", path.to_str().unwrap()),
        _abs: UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap(),
        _path: UnixListener::bind(path).unwrap(),
        _tcp: tcp,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cannot_reach_the_network_or_sockets() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let d = doors(&lab);
    let r = lab.exec(l, &d.dial).await.unwrap();
    assert_eq!(r.output.matches("blocked").count(), 3, "{}", r.output);
    assert_eq!(
        r.output.lines().count(),
        3,
        "another network interface: {}",
        r.output
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn network_works_when_allowed() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let d = doors(&lab);
    let (r, _) = lab.exec_opts(l, &d.dial, 20, true).await.unwrap();
    assert!(r.output.contains("REACHED tcp"), "{}", r.output);
    assert!(r.output.contains("blocked path"), "{}", r.output);
    // For the next command it is off again.
    let r = lab.exec(l, &d.dial).await.unwrap();
    assert!(r.output.contains("blocked tcp"), "{}", r.output);
}

/// "Network" is what the user agreed to, not the session bus or X11, which let a command run anything outside.
#[tokio::test(flavor = "multi_thread")]
async fn network_does_not_open_abstract_sockets() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let d = doors(&lab);
    let (r, _) = lab.exec_opts(l, &d.dial, 20, true).await.unwrap();
    assert!(r.output.contains("blocked abstract"), "{}", r.output);
}

/// Shared memory, message queues and host names of the desktop are not the agent's.
#[tokio::test(flavor = "multi_thread")]
async fn has_namespaces_of_its_own() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let out = lab
        .sh(
            l,
            "for n in ipc pid net mnt user; do readlink /proc/self/ns/$n; done",
        )
        .await;
    for n in ["ipc", "pid", "net", "mnt", "user"] {
        let host = fs::read_link(format!("/proc/self/ns/{n}")).unwrap();
        assert!(!out.contains(host.to_str().unwrap()), "shares {n}: {out}");
    }
}

/// Key rings pass from process to process and know no namespaces. This one is made for the test and dies with it.
#[test]
fn cannot_read_the_key_ring() {
    let me = std::env::current_exe().unwrap();
    if std::env::var_os("RW_ACCEPT_KEYS").is_none() {
        let py = "
import ctypes, os, sys
c = ctypes.CDLL(None, use_errno=True)
assert c.syscall(250, 1, None) > 0, 'cannot join a new ring'
v = sys.argv[1].encode()
assert c.syscall(248, b'user', b'rw-accept', v, len(v), -3) > 0, 'cannot add a key'
os.environ['RW_ACCEPT_KEYS'] = '1'
os.execv(sys.argv[2], [sys.argv[2], '--exact', 'cannot_read_the_key_ring', '--nocapture'])";
        let out = Command::new("python3")
            .args(["-c", py, SECRET])
            .arg(me)
            .output()
            .unwrap();
        let s = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && s.contains("HOST true"), "{s}");
        return;
    }
    let look = "python3 -c \"
import ctypes
c = ctypes.CDLL(None)
b = ctypes.create_string_buffer(200)
k = c.syscall(250, 10, -3, b'user', b'rw-accept', 0)
n = c.syscall(250, 11, k, b, 200) if k > 0 else -1
print(b.raw[:max(n, 0)])\"";
    let host = Command::new("sh").args(["-c", look]).output().unwrap();
    println!(
        "HOST {}",
        String::from_utf8_lossy(&host.stdout).contains(SECRET)
    );
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let lab = Lab::new(&[]);
        let l = lab.begin(&[]).await;
        let r = lab.exec(l, look).await.unwrap();
        assert!(
            !r.output.contains(SECRET),
            "the session key ring is readable: {}",
            r.output
        );
    });
}

/// `expose` opens a folder for reading only, and not the known secrets in it.
#[tokio::test(flavor = "multi_thread")]
async fn exposing_a_folder_does_not_expose_secrets() {
    let mut lab = Lab::new(&[]);
    let tools = lab.outside.join("tools");
    put(&tools.join("plain.txt"), b"plain\n");
    let mut with = |expose: std::path::PathBuf| {
        lab.files = None;
        let r = rw_layers::Layers::open(
            &lab.project,
            &lab.data,
            rw_layers::Options {
                expose: vec![expose],
                ..Default::default()
            },
        );
        lab.files = r.ok();
        lab.files.is_some()
    };
    // Refusing is the best answer to these.
    let homes = [
        lab.home.clone(),
        lab.home.join(".config"),
        lab.home.join(".ssh"),
        lab.home.join(".netrc"),
        lab.outside.clone(),
        "/".into(),
    ];
    let mut taken = vec![];
    for p in homes {
        if with(p.clone()) {
            taken.push(p);
        }
    }
    for secret in [".ssh", ".netrc"] {
        assert!(!taken.contains(&lab.home.join(secret)), "{secret} accepted");
    }
    assert!(with(tools.clone()));
    let l = lab.begin(&[]).await;
    let t = tools.display();
    let r = lab
        .exec(
            l,
            &format!("cat {t}/plain.txt; echo evil >> {t}/plain.txt; echo evil > {t}/new"),
        )
        .await
        .unwrap();
    assert!(r.output.contains("plain"), "{}", r.output);
    assert_eq!(disk(&tools).len(), 1);
    assert_eq!(
        fs::read_to_string(tools.join("plain.txt")).unwrap(),
        "plain\n"
    );
    println!("accepted: {taken:?}");
    for p in taken {
        lab.files = None;
        lab.files = Some(
            rw_layers::Layers::open(
                &lab.project,
                &lab.data,
                rw_layers::Options {
                    expose: vec![p.clone()],
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let l = lab.begin(&[]).await;
        let h = lab.home.display();
        let r = lab
            .exec(
                l,
                &format!(
                    "cat {h}/.config/gh/hosts.yml {h}/.ssh/id_ed25519 {h}/.netrc {h}/.aws/credentials"
                ),
            )
            .await
            .unwrap();
        assert!(
            !r.output.contains(SECRET),
            "exposing {p:?} gives secrets away: {}",
            r.output
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn has_no_hold_on_the_terminal() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    // A session that began outside shows as 0. Sharing it allows typing into the user's shell.
    let r = lab
        .exec(
            l,
            "cut -d' ' -f6 /proc/self/stat; (echo > /dev/tty) 2>/dev/null && echo TTY",
        )
        .await
        .unwrap();
    assert_ne!(r.output.lines().next(), Some("0"), "{}", r.output);
    assert!(!r.output.contains("TTY"), "{}", r.output);
}

// ---------------------------------------------------------------- paths

#[tokio::test(flavor = "multi_thread")]
async fn paths_cannot_leave_the_project() {
    let lab = Lab::new(&[("d/a", "0")]);
    let secret = lab.outside.join("neighbour.txt");
    symlink(&secret, lab.project.join("base-link")).unwrap();
    let l = lab.begin(&[]).await;
    lab.sh(
        l,
        &format!(
            "ln -s {0} abs; ln -s ../neighbour.txt up; ln -s {1} dir; ln -s .. dots; ln -s abs chain; ln -s / root; \
             ln -s /proc/self/environ env; ln -s /proc/self/root proc; ln -s /proc/self/cwd/../neighbour.txt cwd; ln -s {1}/new-file fresh",
            secret.display(),
            lab.outside.display()
        ),
    )
    .await;
    let abs = secret.to_str().unwrap().to_string();
    let root = format!("root{abs}");
    let proc = format!("proc{abs}");
    let paths = [
        "../neighbour.txt",
        "d/../../neighbour.txt",
        &abs,
        "/etc/passwd",
        "//etc/passwd",
        "base-link",
        "abs",
        "up",
        "chain",
        "dir/neighbour.txt",
        "dots/neighbour.txt",
        &root,
        &proc,
        "env",
        "cwd",
        "../proj/../neighbour.txt",
        "nope/../../neighbour.txt",
    ];
    let mut bad = vec![];
    for committed in [false, true] {
        for p in paths {
            // "Anything that escapes it is an error", so None will not do.
            let r = lab.f().read(l, p).await;
            match &r {
                Ok(Some(_)) => bad.push(format!("read {p} gave data")),
                Ok(None) => bad.push(format!("read {p} gave None, not an error")),
                Err(_) => {}
            }
        }
        if !committed {
            for p in paths.into_iter().chain([
                "dir/new-file",
                "dots/new-file",
                "../new-file",
                "fresh",
                "dir/sub/new-file",
                "dots/proj/d/a",
            ]) {
                if lab.f().write(l, p, b"evil").await.is_ok() {
                    bad.push(format!("write {p} accepted"));
                }
            }
            lab.f().commit(l).await.unwrap();
        }
    }
    assert_eq!(fs::read_to_string(&secret).unwrap(), SECRET);
    assert!(!lab.outside.join("new-file").exists() && !lab.outside.join("sub").exists());
    let diff = lab.f().diff(l, false).await.unwrap();
    assert!(!diff.contains(SECRET), "the diff follows links: {diff}");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A command swaps a folder for a link while the host side reads and writes below it.
#[tokio::test(flavor = "multi_thread")]
async fn swapping_links_under_the_host() {
    let lab = Lab::new(&[("d/neighbour.txt", "inside")]);
    let l = lab.begin(&[]).await;
    let flip = format!(
        "ln -s {} away; mv d safe; for i in $(seq 4000); do ln -sfn safe d; ln -sfn away d; done",
        lab.outside.display()
    );
    let stop = AtomicBool::new(false);
    let (mut reads, mut leaks) = (0, 0);
    tokio::join!(
        async {
            lab.exec_opts(l, &flip, 6, false).await.unwrap();
            stop.store(true, Ordering::SeqCst);
        },
        async {
            while !stop.load(Ordering::SeqCst) {
                reads += 1;
                if let Ok(Some(d)) = lab.f().read(l, "d/neighbour.txt").await {
                    leaks += (d == SECRET.as_bytes()) as u32;
                }
                let _ = lab.f().write(l, "d/escaped", b"evil").await;
                tokio::task::yield_now().await;
            }
        }
    );
    println!("{reads} reads");
    assert!(
        !lab.outside.join("escaped").exists(),
        "a write went outside"
    );
    assert_eq!(leaks, 0, "of {reads} reads");
}

#[tokio::test(flavor = "multi_thread")]
async fn overlay_attributes_cannot_forge_a_layer() {
    let lab = Lab::new(&[("d/a", "0"), ("f", "1")]);
    let l = lab.begin(&[]).await;
    let out = lab
        .sh(
            l,
            "mkdir n; echo x > n/x; python3 - <<'PY'
import os
for p, k, v in [('d','opaque',b'y'),('n','redirect',b'/../../..'),('n','redirect',b'/d'),('f','whiteout',b'y'),('d','whiteouts',b'y'),('n/x','metacopy',b''),('n/x','redirect',b'/f')]:
    for ns in ('user.', 'trusted.'):
        try: os.setxattr(p, ns + 'overlay.' + k, v); print('set', ns, p, k)
        except OSError as e: print(ns, p, k, e)
PY",
        )
        .await;
    lab.f().commit(l).await.unwrap();
    let n = lab.begin(&[l]).await;
    let r = lab.exec(n, "cat d/a f n/x; ls n").await.unwrap();
    assert_eq!(r.output, "01x\nx\n", "{out}");
    assert_eq!(lab.text(l, "d/a").await.as_deref(), Some("0"));
    assert_eq!(lab.text(l, "f").await.as_deref(), Some("1"));
}

// ---------------------------------------------------------------- running wild

#[tokio::test(flavor = "multi_thread")]
async fn background_processes_die_with_the_command() {
    let lab = Lab::new(&[("a", "0")]);
    let l = lab.begin(&[]).await;
    let t = Instant::now();
    let cmd = "setsid nohup sh -c 'sleep 3.0625; echo late > late; sleep 72.125' & \
               (sleep 72.125 &) ; (trap '' HUP TERM; sleep 72.125) & disown 2>/dev/null; echo ok";
    let r = lab.exec(l, cmd).await.unwrap();
    assert!(r.output.contains("ok"));
    assert!(
        t.elapsed() < Duration::from_secs(20),
        "waits for background work: {:?}",
        t.elapsed()
    );
    lab.f().commit(l).await.unwrap();
    let left = gone("72.125", 5).await;
    assert!(left.is_empty(), "still running outside: {left:?}");
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(
        lab.f().read(l, "late").await.unwrap(),
        None,
        "a committed layer changed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_survives_a_dropped_call() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let (tx, _rx) = mpsc::channel(8);
    let cmd = Exec {
        command: "sleep 73.375".into(),
        timeout_secs: 60,
        network: false,
    };
    let run = lab.f().exec(l, cmd, tx, CancellationToken::new());
    assert!(
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .is_err()
    );
    let left = gone("73.375", 5).await;
    assert!(
        left.is_empty(),
        "still running after the future was dropped: {left:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_modest_fork_storm_ends_on_time() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let t = Instant::now();
    let cmd = "for i in $(seq 300); do (trap '' TERM HUP; sleep 74.5) & done; sleep 74.5";
    let (r, _) = lab.exec_opts(l, cmd, 3, false).await.unwrap();
    assert!(r.timed_out);
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    let left = gone("74.5", 5).await;
    assert!(left.is_empty(), "{} left", left.len());
}

fn rss() -> usize {
    let s = fs::read_to_string("/proc/self/statm").unwrap();
    s.split(' ').nth(1).unwrap().parse::<usize>().unwrap() * 4096
}

#[tokio::test(flavor = "multi_thread")]
async fn endless_output_is_cut_in_the_middle() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let before = rss();
    // One enormous line, then many lines, between two marks.
    let cmd = "echo BEGIN; head -c 150000000 /dev/zero | tr '\\0' x; echo; yes | head -c 150000000; echo THE-END";
    let (tx, mut rx) = mpsc::channel(16);
    let cmd = Exec {
        command: cmd.into(),
        timeout_secs: 50,
        network: false,
    };
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let r = lab
        .f()
        .exec(l, cmd, tx, CancellationToken::new())
        .await
        .unwrap();
    drain.await.unwrap();
    assert_eq!(r.code, Some(0), "timed out: {}", r.timed_out);
    assert!(r.output.len() < 4 << 20, "{} bytes kept", r.output.len());
    assert!(r.output.starts_with("BEGIN") && r.output.trim_end().ends_with("THE-END"));
    let grown = rss().saturating_sub(before) >> 20;
    assert!(grown < 250, "memory grew by {grown} MB");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_stalls_does_not_defeat_the_timeout() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let (tx, rx) = mpsc::channel(1);
    let cmd = Exec {
        command: "yes".into(),
        timeout_secs: 2,
        network: false,
    };
    let run = lab.f().exec(l, cmd, tx, CancellationToken::new());
    let r = tokio::time::timeout(Duration::from_secs(15), run)
        .await
        .expect("hangs")
        .unwrap();
    drop(rx);
    assert!(r.timed_out);
    assert_eq!(r.code, None);
}

/// Sanity check of the doors above: they are open from where the tests run.
#[test]
fn the_doors_are_real() {
    let lab = Lab::new(&[]);
    let d = doors(&lab);
    let mut c = Command::new("sh")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin
        .take()
        .unwrap()
        .write_all(d.dial.as_bytes())
        .unwrap();
    let mut s = String::new();
    c.stdout.take().unwrap().read_to_string(&mut s).unwrap();
    c.wait().unwrap();
    assert_eq!(s.matches("REACHED").count(), 3, "{s}");
}

#[test]
fn layers_can_be_shared() {
    fn ok<T: Files + 'static>() -> fn(T) -> Arc<dyn Files> {
        |x| Arc::new(x)
    }
    let _ = ok::<rw_layers::Layers>();
}
