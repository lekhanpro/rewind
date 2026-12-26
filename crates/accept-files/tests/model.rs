//! Random operations over a tree of layers, checked against a plain in-memory model.

use rw_accept_files::*;
use rw_core::{ApplyPlan, Change, ChangeKind, Files, LayerId};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const FILES: &[&str] = &[
    "a.txt",
    "b.rs",
    "sp ace.md",
    "ünï-文.txt",
    "-dash",
    "q'uo\"te",
    "star*[x]",
    "new\nline",
    ".hidden",
    ".wh.a.txt",
    ".wh..wh..opq",
    "back\\slash",
    "note.log",
    "$HOME",
];
const DIRS: &[&str] = &["src", "lib", "d e", ".cfg", "deep", "a.txt", "b.rs"];

fn ignored(p: &str) -> bool {
    p.starts_with("build/") || p.split('/').any(|c| c.ends_with(".log"))
}
/// Left alone by the generator so that `ignored` and the shape of the project stay fixed.
fn fixed(p: &str) -> bool {
    p == "build" || p == ".gitignore" || p == ".git" || p.starts_with(".git/")
}
fn parent(p: &str) -> &str {
    p.rsplit_once('/').map_or("", |x| x.0)
}
fn join(d: &str, n: &str) -> String {
    if d.is_empty() {
        n.into()
    } else {
        format!("{d}/{n}")
    }
}
fn under(p: &str, dir: &str) -> bool {
    p.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

fn content(r: &mut Rng) -> Vec<u8> {
    match r.below(12) {
        0 => vec![],
        1 => b"no newline at the end".to_vec(),
        2 => (0..r.below(200)).map(|_| r.next() as u8).collect(),
        3 => b"dos\r\nlines\r\n".to_vec(),
        _ => (0..1 + r.below(12))
            .map(|i| format!("line {i} {}\n", r.below(6)))
            .collect::<String>()
            .into_bytes(),
    }
}
/// A small edit rather than a whole new file, so that line counts mean something.
fn tweak(r: &mut Rng, old: &[u8]) -> Vec<u8> {
    let mut lines: Vec<Vec<u8>> = old
        .split_inclusive(|b| *b == b'\n')
        .map(|l| l.to_vec())
        .collect();
    if lines.is_empty() {
        return content(r);
    }
    let i = r.below(lines.len());
    match r.below(3) {
        0 => drop(lines.remove(i)),
        1 => lines.insert(i, format!("inserted {}\n", r.below(99)).into_bytes()),
        _ => lines[i] = format!("changed {}\n", r.below(99)).into_bytes(),
    }
    lines.concat()
}
fn printf(d: &[u8]) -> String {
    format!(
        "printf '{}'",
        d.iter().map(|b| format!("\\{b:03o}")).collect::<String>()
    )
}
/// Always with ./ in front, so no name can pass for an option.
fn at(p: &str) -> String {
    q(&format!("./{p}"))
}

fn dirs(t: &Tree) -> Vec<String> {
    let mut v: Vec<String> = t
        .iter()
        .filter(|(p, n)| {
            matches!(n, Node::Dir { .. }) && !p.starts_with(".git") && p.matches('/').count() < 3
        })
        .map(|(p, _)| p.clone())
        .collect();
    v.push(String::new());
    v
}
fn pick(r: &mut Rng, t: &Tree, f: impl Fn(&str, &Node) -> bool) -> Option<String> {
    let v: Vec<&String> = t
        .iter()
        .filter(|(p, n)| !fixed(p) && f(p, n))
        .map(|(p, _)| p)
        .collect();
    if v.is_empty() {
        None
    } else {
        Some((*r.pick(&v)).clone())
    }
}
fn is_file(_: &str, n: &Node) -> bool {
    matches!(n, Node::File { .. })
}
fn writable(_: &str, n: &Node) -> bool {
    matches!(n, Node::File { mode, .. } if mode & 0o200 != 0)
}
fn fresh(r: &mut Rng, t: &Tree, names: &[&str]) -> Option<String> {
    let ds = dirs(t);
    (0..20)
        .map(|_| join(r.pick(&ds), r.pick(names)))
        .find(|p| !t.contains_key(p))
}
fn remove(t: &mut Tree, p: &str) {
    t.retain(|k, _| k != p && !under(k, p));
}
fn copy(t: &mut Tree, from: &str, to: &str) {
    let sub: Vec<_> = t
        .iter()
        .filter(|(k, _)| *k == from || under(k, from))
        .map(|(k, n)| (format!("{to}{}", &k[from.len()..]), n.clone()))
        .collect();
    t.extend(sub);
}

/// One random shell operation: changes the model and returns the matching command.
fn shell_op(r: &mut Rng, t: &mut Tree) -> Option<String> {
    let crowded = t.len() > 90;
    Some(match if crowded { 100 } else { r.below(100) } {
        0..14 => {
            let (p, d) = (fresh(r, t, FILES)?, content(r));
            let c = format!("{} > {}", printf(&d), at(&p));
            t.insert(
                p,
                Node::File {
                    data: d,
                    mode: 0o644,
                },
            );
            c
        }
        // Edits, in every way tools do it.
        14..36 => {
            let p = pick(r, t, writable)?;
            let Some(Node::File { data, .. }) = t.get_mut(&p) else {
                unreachable!()
            };
            let f = at(&p);
            match r.below(5) {
                0 => {
                    data.extend(b"appended\n");
                    format!("echo appended >> {f}")
                }
                1 => {
                    *data = tweak(r, data);
                    format!("{} > {f}", printf(data))
                }
                2 => {
                    *data = tweak(r, data);
                    format!(
                        "cp -p {f} ./.rwtmp; {} > ./.rwtmp; mv -fT ./.rwtmp {f}",
                        printf(data)
                    )
                }
                3 => {
                    data.clear();
                    format!(": > {f}")
                }
                // Same size and same time stamp, so only the content tells.
                _ if !data.is_empty() => {
                    let i = r.below(data.len());
                    data[i] = if data[i] == b'~' { b'!' } else { b'~' };
                    format!(
                        "t=$(stat -c %y {f}); {} > {f}; touch -d \"$t\" {f}",
                        printf(data)
                    )
                }
                _ => return None,
            }
        }
        // Nothing changes, though the overlay may copy the file up.
        36..42 => {
            let f = at(&pick(r, t, writable)?);
            match r.below(3) {
                0 => format!("touch {f}"),
                1 => format!("m=$(stat -c %a {f}); chmod 700 {f}; chmod $m {f}"),
                _ => format!("cp -p {f} ./.rwtmp; rm {f}; mv ./.rwtmp {f}"),
            }
        }
        42..50 => {
            let p = pick(r, t, |_, n| !matches!(n, Node::Dir { .. }))?;
            t.remove(&p);
            format!("rm -f {}", at(&p))
        }
        50..54 => {
            let p = pick(r, t, |_, n| matches!(n, Node::Dir { .. }))?;
            remove(t, &p);
            format!("rm -rf {}", at(&p))
        }
        54..64 => {
            let p = pick(r, t, |_, _| true)?;
            let to = fresh(
                r,
                t,
                if matches!(t[&p], Node::Dir { .. }) {
                    DIRS
                } else {
                    FILES
                },
            )?;
            if under(&to, &p) || (matches!(t[&p], Node::Dir { .. }) && to.ends_with(".log")) {
                return None;
            }
            copy(t, &p, &to);
            remove(t, &p);
            format!("mv -T {} {}", at(&p), at(&to))
        }
        // Rename over another file.
        64..68 => {
            let (a, b) = (pick(r, t, is_file)?, pick(r, t, is_file)?);
            if a == b {
                return None;
            }
            let n = t.remove(&a)?;
            t.insert(b.clone(), n);
            format!("mv -fT {} {}", at(&a), at(&b))
        }
        68..74 => {
            let p = pick(r, t, is_file)?;
            let m = *r.pick(&[0o644, 0o755, 0o600, 0o700, 0o444, 0o555]);
            let Some(Node::File { mode, .. }) = t.get_mut(&p) else {
                unreachable!()
            };
            *mode = m;
            format!("chmod {m:o} {}", at(&p))
        }
        74..76 => {
            let p = pick(r, t, |_, n| matches!(n, Node::Dir { .. }))?;
            let m = *r.pick(&[0o755, 0o700, 0o750]);
            t.insert(p.clone(), Node::Dir { mode: m });
            format!("chmod {m:o} {}", at(&p))
        }
        76..80 => {
            let p = fresh(r, t, DIRS)?;
            t.insert(p.clone(), Node::Dir { mode: 0o755 });
            format!("mkdir {}", at(&p))
        }
        // Links name a sibling, so moving them never makes them leave the project.
        80..86 => {
            let (p, to) = (fresh(r, t, FILES)?, r.pick(FILES).to_string());
            t.insert(p.clone(), Node::Link { target: to.clone() });
            format!("ln -s -T -- {} {}", q(&to), at(&p))
        }
        86..88 => {
            let p = pick(r, t, |_, n| !matches!(n, Node::Dir { .. }))?;
            let to = r.pick(FILES).to_string();
            t.insert(p.clone(), Node::Link { target: to.clone() });
            format!("rm -f {1}; ln -s -T -- {0} {1}", q(&to), at(&p))
        }
        88..91 => {
            let p = pick(r, t, |p, n| {
                !matches!(n, Node::Dir { .. }) && !p.ends_with(".log")
            })?;
            let d = content(r);
            t.insert(p.clone(), Node::Dir { mode: 0o755 });
            let f = join(&p, "a.txt");
            let c = format!(
                "rm -f {0}; mkdir {0}; {1} > {2}",
                at(&p),
                printf(&d),
                at(&f)
            );
            t.insert(
                f,
                Node::File {
                    data: d,
                    mode: 0o644,
                },
            );
            c
        }
        91..94 => {
            let p = pick(r, t, |_, n| matches!(n, Node::Dir { .. }))?;
            let d = content(r);
            remove(t, &p);
            let c = format!("rm -rf {0}; {1} > {0}", at(&p), printf(&d));
            t.insert(
                p,
                Node::File {
                    data: d,
                    mode: 0o644,
                },
            );
            c
        }
        // The new folder must hide everything the old one held.
        94..97 => {
            let p = pick(r, t, |_, n| matches!(n, Node::Dir { .. }))?;
            let d = content(r);
            remove(t, &p);
            let f = join(&p, "b.rs");
            let c = format!(
                "rm -rf {0}; mkdir {0}; {1} > {2}",
                at(&p),
                printf(&d),
                at(&f)
            );
            t.insert(p, Node::Dir { mode: 0o755 });
            t.insert(
                f,
                Node::File {
                    data: d,
                    mode: 0o644,
                },
            );
            c
        }
        97..100 => {
            let (p, to) = (
                pick(r, t, |_, n| matches!(n, Node::Dir { .. }))?,
                fresh(r, t, DIRS)?,
            );
            if under(&to, &p) {
                return None;
            }
            copy(t, &p, &to);
            format!("cp -a -T {} {}", at(&p), at(&to))
        }
        _ => {
            let p = pick(r, t, |_, n| matches!(n, Node::Dir { .. }))?;
            remove(t, &p);
            format!("rm -rf {}", at(&p))
        }
    })
}

/// A whole-file write through the API.
fn host_op(r: &mut Rng, t: &mut Tree, avoid: &BTreeSet<String>) -> Option<(String, Vec<u8>)> {
    let p = match r.below(10) {
        0..5 => pick(r, t, writable)?,
        5..8 => fresh(r, t, FILES)?,
        _ => {
            let d = fresh(r, t, DIRS)?;
            if avoid.contains(&d) {
                return None;
            }
            join(&join(&d, "made/up"), r.pick(FILES))
        }
    };
    let old = t.get(&p).cloned();
    let (d, mode) = match old {
        Some(Node::File { data, mode }) => (
            if r.chance(60) {
                tweak(r, &data)
            } else {
                content(r)
            },
            mode,
        ),
        _ => (content(r), 0o644),
    };
    let mut up = parent(&p).to_string();
    while !up.is_empty() {
        t.entry(up.clone()).or_insert(Node::Dir { mode: 0o755 });
        up = parent(&up).to_string();
    }
    t.insert(
        p.clone(),
        Node::File {
            data: d.clone(),
            mode,
        },
    );
    Some((p, d))
}

/// Links that only lead round in circles. Leaving them out of an apply is fine as long as it is said.
fn circles(t: &Tree, p: &str) -> bool {
    let mut at = p.to_string();
    for _ in 0..99 {
        match t.get(&at) {
            Some(Node::Link { target }) => at = join(parent(&at), target),
            _ => return false,
        }
    }
    true
}

/// Paths whose node differs, folders left out.
fn differing(a: &Tree, b: &Tree) -> BTreeMap<String, ChangeKind> {
    let get = |t: &Tree, p: &str| t.get(p).filter(|n| !matches!(n, Node::Dir { .. })).cloned();
    a.keys()
        .chain(b.keys())
        .filter_map(|p| {
            Some((
                p.clone(),
                match (get(a, p), get(b, p)) {
                    (None, Some(_)) => ChangeKind::Added,
                    (Some(_), None) => ChangeKind::Deleted,
                    (Some(x), Some(y)) if x != y => ChangeKind::Modified,
                    _ => return None,
                },
            ))
        })
        .collect()
}

/// None for anything but text. A lone carriage return has a test of its own.
fn lines(n: Option<&Node>) -> Option<i64> {
    match n {
        Some(Node::File { data, .. }) => {
            let s = std::str::from_utf8(data)
                .ok()
                .filter(|s| !s.contains('\0'))?;
            if s.replace("\r\n", "").contains('\r') {
                return None;
            }
            Some(s.split_inclusive('\n').count() as i64)
        }
        None | Some(Node::Dir { .. }) => Some(0),
        _ => None,
    }
}

/// What is on disk after an apply, folders only. They must be those of the step, together with those that still hold
/// something that was left out. Other permissions are fine as long as it is said.
fn check_folders(what: &str, want: &Tree, got: &Tree, plan: &ApplyPlan) -> Vec<String> {
    let mut bad = vec![];
    let kept = |d: &str| got.keys().any(|p| under(p, d) && ignored(p));
    let mine = |p: &str| p != "build" && !ignored(p) && !p.starts_with(".git");
    for (p, n) in got.iter().filter(|(p, _)| mine(p)) {
        let Node::Dir { mode } = n else { continue };
        match want.get(p) {
            Some(Node::Dir { mode: m }) if m == mode => {}
            Some(Node::Dir { mode: m }) => {
                let said = |(s, why): &(std::path::PathBuf, String)| {
                    s.to_str() == Some(p) && why.contains(&format!("{m:o} for the agent"))
                };
                if !plan.skipped.iter().any(said) {
                    bad.push(format!("{what}: {p:?} has {mode:o}, not {m:o}, unsaid"));
                }
            }
            _ if kept(p) => {}
            _ => bad.push(format!("{what}: folder {p:?} should be gone")),
        }
    }
    for (p, n) in want.iter().filter(|(p, _)| mine(p)) {
        if matches!(n, Node::Dir { .. }) && !matches!(got.get(p), Some(Node::Dir { .. })) {
            bad.push(format!("{what}: folder {p:?} is missing"));
        }
    }
    bad
}

fn check_changes(what: &str, old: &Tree, new: &Tree, got: &[Change]) -> Vec<String> {
    let mut bad = vec![];
    let mut want = differing(old, new);
    want.retain(|p, _| !ignored(p));
    let mut have = HashMap::new();
    for c in got {
        let p = c.path.to_string_lossy().into_owned();
        if have.insert(p.clone(), c.clone()).is_some() {
            bad.push(format!("{what}: {p:?} listed twice"));
        }
        if !want.contains_key(&p) {
            bad.push(format!(
                "{what}: {c:?} listed, but nothing changed: {:?} -> {:?}",
                old.get(&p),
                new.get(&p)
            ));
        }
    }
    for (p, kind) in &want {
        let Some(c) = have.get(p) else {
            bad.push(format!(
                "{what}: {p:?} {kind:?} not listed: {:?} -> {:?}",
                old.get(p),
                new.get(p)
            ));
            continue;
        };
        if c.kind != *kind {
            bad.push(format!("{what}: {p:?} is {:?}, want {kind:?}", c.kind));
        }
        let (o, n) = (old.get(p), new.get(p));
        if let (Some(a), Some(b)) = (lines(o), lines(n)) {
            let (add, rem) = (c.added as i64, c.removed as i64);
            let ok = match kind {
                ChangeKind::Added => (add, rem) == (b, 0),
                ChangeKind::Deleted => (add, rem) == (0, a),
                ChangeKind::Modified => {
                    let same = matches!((o, n), (Some(Node::File { data: x, .. }), Some(Node::File { data: y, .. })) if x == y);
                    add - rem == b - a && add <= b && rem <= a && same == (add + rem == 0)
                }
            };
            if !ok {
                bad.push(format!(
                    "{what}: {p:?} counted +{add} -{rem} for {o:?} -> {n:?}"
                ));
            }
        }
    }
    bad
}

/// The diff must turn the old text of every changed file into the new one, by the standard tool.
fn check_diff(
    what: &str,
    dir: &std::path::Path,
    diff: &str,
    old: &Tree,
    new: &Tree,
    listed: &[Change],
) -> Vec<String> {
    let mut parts: Vec<String> = vec![];
    for l in diff.split_inclusive('\n') {
        if l.starts_with("diff --git ") || parts.is_empty() {
            parts.push(String::new());
        }
        parts.last_mut().unwrap().push_str(l);
    }
    let dir = tempfile::tempdir_in(dir).unwrap();
    let patch = dir.path().join("patch");
    let git = |args: &[&str], cwd: &std::path::Path| {
        std::process::Command::new("git")
            .args(["apply", "-p1"])
            .args(args)
            .arg(&patch)
            .current_dir(cwd)
            .env("GIT_CEILING_DIRECTORIES", dir.path().parent().unwrap())
            .output()
            .unwrap()
    };
    let mut by_path = HashMap::new();
    let mut bad = vec![];
    for p in parts.iter().filter(|p| !p.is_empty()) {
        std::fs::write(&patch, p).unwrap();
        let out = git(&["--numstat", "-z"], dir.path());
        let s = String::from_utf8_lossy(&out.stdout).into_owned();
        // Links, modes and binaries. If it was text after all, it is missed below.
        if let Some(name) = s.trim_end_matches('\0').splitn(3, '\t').nth(2) {
            by_path.insert(name.to_string(), p);
        }
    }
    for c in listed {
        let path = c.path.to_string_lossy().into_owned();
        let (o, n) = (old.get(&path), new.get(&path));
        let text = |x: Option<&Node>| match x {
            Some(Node::File { data, .. }) => Some(data.clone()),
            _ => None,
        };
        let (a, b) = (text(o), text(n));
        if lines(o).is_none()
            || lines(n).is_none()
            || a.clone().unwrap_or_default() == b.clone().unwrap_or_default()
        {
            continue;
        }
        let Some(part) = by_path.get(&path) else {
            bad.push(format!("{what}: {path:?} is not in the diff:\n{diff}"));
            continue;
        };
        std::fs::write(&patch, part).unwrap();
        let work = tempfile::tempdir_in(dir.path()).unwrap();
        let f = work.path().join(&path);
        if let Some(a) = &a {
            put(&f, a);
        }
        let out = git(&[], work.path());
        if !out.status.success() || std::fs::read(&f).ok() != b {
            bad.push(format!(
                "{what}: the diff of {path:?} does not lead from {o:?} to {n:?}: {}\n{part}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    bad
}

struct Open {
    id: LayerId,
    chain: Vec<LayerId>,
    base: Tree,
    now: Tree,
    by_shell: BTreeSet<String>,
    by_host: BTreeSet<String>,
    log: Vec<String>,
}

/// With `stay`, applies are left in the real folder for a while. No step may look any different for it.
async fn run(seed: u64, layers: usize, stay: bool) {
    let mut r = Rng(seed);
    let mut lab = Lab::quick(&[
        (".gitignore", "*.log\n/build/\n"),
        (".git/HEAD", "ref: refs/heads/main\n"),
        ("a.txt", "line 0 0\nline 1 1\nline 2 2\n"),
        ("src/a.txt", "one\ntwo\nthree\n"),
        ("src/b.rs", "fn main() {}\n"),
        ("src/lib/b.rs", "pub fn f() {}\n"),
        ("lib/d e/sp ace.md", "# hi\n"),
        ("lib/-dash", "x\n"),
        ("root.log", "ignored\n"),
        ("build/out.o", "ignored too\n"),
    ]);
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        symlink("a.txt", lab.project.join("src/star*[x]")).unwrap();
        let x = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(lab.project.join("src/b.rs"), x).unwrap();
        std::fs::create_dir(lab.project.join("deep")).unwrap();
    }
    let original = disk(&lab.project);
    // What the real folder should hold, and the applies in it with what was there before each.
    let mut real = original.clone();
    let mut stack: Vec<(String, Tree)> = vec![];
    // Every committed state: its chain of layers and what it should hold.
    let mut done: Vec<(Vec<LayerId>, Tree)> = vec![(vec![], original.clone())];
    let (mut ops, mut applies, mut bad) = (0, 0, vec![]);
    let mut open: Vec<Open> = vec![];
    // To look past a known bug, `write_below_a_deleted_file`, without losing the rest of a run to it.
    let steer = std::env::var_os("RW_ACCEPT_AVOID").is_some();
    let mut avoid = BTreeSet::new();

    while done.len() < layers || !open.is_empty() {
        // Up to three layers are open at once, often forks of the same step.
        if done.len() < layers && (open.is_empty() || (open.len() < 3 && r.chance(30))) {
            let mut i = if r.chance(60) {
                done.len() - 1
            } else {
                r.below(done.len())
            };
            if i == 0 && !stack.is_empty() {
                // Whether an empty chain means the project now or at the start is open.
                i = done.len() - 1;
            }
            let (chain, base) = done[i].clone();
            let id = lab.begin(&chain).await;
            open.push(Open {
                id,
                chain,
                now: base.clone(),
                base,
                by_shell: BTreeSet::new(),
                by_host: BTreeSet::new(),
                log: vec![],
            });
        }
        let i = r.below(open.len());
        let o = &mut open[i];
        for _ in 0..1 + r.below(3) {
            let before = o.now.clone();
            if steer {
                avoid.extend(
                    before
                        .iter()
                        .filter(|(_, n)| !matches!(n, Node::Dir { .. }))
                        .map(|(p, _)| p.clone()),
                );
            }
            if r.chance(40) {
                let Some((p, d)) = host_op(&mut r, &mut o.now, &avoid) else {
                    continue;
                };
                o.log
                    .push(format!("write {p:?} {:?}", String::from_utf8_lossy(&d)));
                let w = lab.f().write(o.id, &p, &d).await;
                w.unwrap_or_else(|e| {
                    panic!(
                        "seed {seed} on {:?}: write {p:?}: {e:#}\n{}\n{}",
                        o.chain,
                        o.log.join("\n"),
                        bad.join("\n")
                    )
                });
                // Writing what is there already still makes it the edit tool's.
                o.by_host.insert(p);
                ops += 1;
            } else {
                let cmds: Vec<String> = (0..1 + r.below(7))
                    .filter_map(|_| shell_op(&mut r, &mut o.now))
                    .collect();
                ops += cmds.len();
                o.log.extend(cmds.iter().map(|c| format!("$ {c}")));
                let script = format!("set -e; umask 022\n{}", cmds.join("\n"));
                let res = lab.exec(o.id, &script).await.unwrap();
                assert_eq!(
                    res.code,
                    Some(0),
                    "seed {seed} on {:?}: {}\n{}\n{}",
                    o.chain,
                    res.output,
                    o.log.join("\n"),
                    bad.join("\n")
                );
                o.by_shell.extend(differing(&before, &o.now).into_keys());
            }
        }
        if let Some(p) = pick(&mut r, &o.now, is_file) {
            let Node::File { data, .. } = &o.now[&p] else {
                unreachable!()
            };
            let got = lab.f().read(o.id, &p).await.unwrap();
            assert!(
                got.as_ref() == Some(data),
                "seed {seed}: open read of {p:?}: {got:?}\n{}",
                o.log.join("\n")
            );
        }
        if r.chance(40) {
            continue;
        }
        let o = open.swap_remove(i);
        if r.chance(5) {
            lab.f().abandon(o.id).await.unwrap();
            continue;
        }
        let changes = lab.f().commit(o.id).await.expect("commit");
        let what = format!("seed {seed} layer {} on {:?}", o.id, o.chain);
        let mut now = check_changes(&what, &o.base, &o.now, &changes);
        for c in &changes {
            let p = c.path.to_string_lossy().into_owned();
            let (s, h) = (o.by_shell.contains(&p), o.by_host.contains(&p));
            if s != h && c.by_shell != s {
                now.push(format!(
                    "{what}: {p:?} by_shell is {}, want {s}",
                    c.by_shell
                ));
            }
        }
        if r.chance(25) {
            let d = lab.f().diff(o.id, false).await.unwrap();
            now.extend(check_diff(
                &what,
                &lab.outside,
                &d,
                &o.base,
                &o.now,
                &changes,
            ));
        }
        let mut chain = o.chain.clone();
        chain.push(o.id);
        now.extend(
            tree_diff(&o.now, &lab.view(&chain).await)
                .into_iter()
                .map(|d| format!("{what}: {d}")),
        );
        for (p, n) in &o.now {
            if let Node::File { data, .. } = n {
                let got = lab.f().read(o.id, p).await.unwrap();
                if got.as_ref() != Some(data) {
                    now.push(format!("{what}: read {p:?} gives {got:?}, want {n:?}"));
                }
            }
        }
        // A deleted path may still lead somewhere if a folder above it became a link.
        let via_link = |p: &str| {
            o.now
                .iter()
                .any(|(l, n)| matches!(n, Node::Link { .. }) && under(p, l))
        };
        for p in o
            .base
            .keys()
            .filter(|p| !o.now.contains_key(*p) && !via_link(p))
        {
            if let Ok(Some(d)) = lab.f().read(o.id, p).await {
                now.push(format!("{what}: deleted {p:?} still reads as {d:?}"));
            }
        }
        if !now.is_empty() {
            now.push(format!(
                "operations of that layer:\n    {}",
                o.log.join("\n    ")
            ));
            bad.extend(now);
        }
        assert_tree(
            &real,
            &disk(&lab.project),
            &format!("{what}: real project touched"),
        );
        done.push((chain, o.now));

        if r.chance(20) {
            let (chain, want) = if stack.is_empty() {
                r.pick(&done)
            } else {
                r.pick(&done[1..])
            };
            let d = tree_diff(want, &lab.view(chain).await);
            bad.extend(
                d.into_iter()
                    .map(|d| format!("seed {seed}: older state {chain:?} changed: {d}")),
            );
        }
        if open.is_empty() && r.chance(25) {
            lab.reopen();
        }
        if r.chance(35) {
            applies += 1;
            let (chain, mut want) = done[1 + r.below(done.len() - 1)].clone();
            let l = *chain.last().unwrap();
            let what = format!("seed {seed} apply {chain:?}");
            let plan = lab.f().plan_apply(l).await.expect("plan");
            if !plan.conflicts.is_empty() {
                bad.push(format!(
                    "{what}: conflicts without any edit by the user: {:?}",
                    plan.conflicts
                ));
                continue;
            }
            let all = want.clone();
            for (p, _) in &plan.skipped {
                let p = p.to_string_lossy().into_owned();
                if circles(&all, &p) {
                    match real.get(&p) {
                        Some(n) => want.insert(p, n.clone()),
                        None => want.remove(&p),
                    };
                } else if p != "build"
                    && !ignored(&p)
                    && !p.starts_with(".git/")
                    && p != ".git"
                    && !matches!(all.get(&p), Some(Node::Dir { .. }))
                {
                    bad.push(format!("{what}: {p:?} skipped: {:?}", plan.skipped));
                }
            }
            // Empty folders end in a slash.
            let (folders, files): (Vec<Change>, Vec<Change>) = plan
                .changes
                .iter()
                .cloned()
                .partition(|c| c.path.to_string_lossy().ends_with('/'));
            bad.extend(check_changes(&format!("{what} plan"), &real, &want, &files));
            for c in folders {
                let p = c.path.to_string_lossy().trim_end_matches('/').to_string();
                let is = |t: &Tree| matches!(t.get(&p), Some(Node::Dir { .. }));
                if (is(&real), is(&want))
                    != (c.kind == ChangeKind::Deleted, c.kind == ChangeKind::Added)
                {
                    bad.push(format!("{what}: {c:?} does not say what happens"));
                }
            }
            let id = match lab.f().apply(l).await {
                Ok(id) => id,
                Err(e) => {
                    bad.push(format!("{what}: failed: {e:#}"));
                    assert_tree(
                        &real,
                        &disk(&lab.project),
                        &format!("{what}: failed and left a mess"),
                    );
                    continue;
                }
            };
            let leaf = |p: &str, n: &Node| !matches!(n, Node::Dir { .. }) && !ignored(p);
            let mut want: Tree = want.into_iter().filter(|(p, n)| leaf(p, n)).collect();
            want.extend(
                real.iter()
                    .filter(|(p, _)| ignored(p))
                    .map(|(p, n)| (p.clone(), n.clone())),
            );
            let mut got = disk(&lab.project);
            bad.extend(check_folders(&what, &all, &got, &plan));
            got.retain(|_, n| !matches!(n, Node::Dir { .. }));
            bad.extend(
                tree_diff(&want, &got)
                    .into_iter()
                    .map(|d| format!("{what}: {d}")),
            );
            stack.push((id, std::mem::replace(&mut real, disk(&lab.project))));
            while !stack.is_empty() && !(stay && stack.len() < 5 && r.chance(70)) {
                let (id, before) = stack.pop().unwrap();
                match lab.f().unapply(&id).await {
                    Ok(()) => assert_tree(
                        &before,
                        &disk(&lab.project),
                        &format!("{what}: after unapply of {id}"),
                    ),
                    Err(e) => panic!("{what}: unapply: {e:#}\n{}", bad.join("\n")),
                }
                real = before;
            }
        }
        assert!(bad.len() < 40, "many mismatches\n{}", bad.join("\n"));
    }
    println!(
        "seed {seed}: {ops} operations, {} layers, {applies} applies",
        done.len() - 1
    );
    assert!(
        bad.is_empty(),
        "{} mismatches\n{}",
        bad.len(),
        bad.join("\n")
    );
}

fn env(k: &str) -> Option<u64> {
    std::env::var(k).ok()?.parse().ok()
}

macro_rules! seeds {
    ($($name:ident $seed:expr, $stay:expr;)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        async fn $name() {
            run(env("RW_ACCEPT_SEED").unwrap_or($seed), env("RW_ACCEPT_LAYERS").unwrap_or(120) as usize, $stay).await;
        }
    )*};
}
seeds! {
    random_tree_1 1, false;
    random_tree_2 0xdecaf, false;
    random_tree_3 20261225, false;
    random_tree_4 777, false;
    random_tree_with_applies_left_in_place 5, true;
}
