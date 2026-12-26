//! The whole way, with a server made for the purpose. See `fake/server.py` for what it understands.

use super::*;
use rw_core::{CodeAsk, CodeWant, Files};
use tempfile::TempDir;

const LONG: Duration = Duration::from_secs(20);

struct Bench {
    checks: Diagnostics,
    files: Layers,
    temp: TempDir,
}

fn fake(args: &str) -> Tool {
    let command = format!("python3 -I server.py {args}");
    let mut tool = Tool::server("fake", "Fake", &command, &["fk"]);
    if args.contains("whole") {
        tool.kind = Kind::Server(Traits {
            whole: true,
            ..Traits::default()
        });
    }
    tool
}

fn bench_with(tools: Vec<Tool>, change: impl FnOnce(&mut Options)) -> Bench {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("my prôject");
    fs::create_dir_all(project.join("sub")).unwrap();
    for (path, text) in [
        ("server.py", include_str!("fake/server.py")),
        ("a.fk", "DEF one\nBAD old\n"),
        ("sub/b.fk", "USE one\nWARN old\n"),
    ] {
        fs::write(project.join(path), text).unwrap();
    }
    let data = temp.path().join("data");
    let files = Layers::open(&project, &data, rw_layers::Options::default()).unwrap();
    let mut options = Options {
        tools,
        ..Options::default()
    };
    change(&mut options);
    Bench {
        checks: Diagnostics::new(files.clone(), options),
        files,
        temp,
    }
}

fn bench(args: &str) -> Bench {
    bench_with(vec![fake(args)], |_| {})
}

fn brief(report: &Report) -> Vec<String> {
    let line = |d: &Diagnostic| {
        let kind = if d.severity == Severity::Error {
            "E"
        } else {
            "W"
        };
        format!("{kind} {}:{} {}", d.path.display(), d.line, d.message)
    };
    report.items.iter().map(line).collect()
}

impl Bench {
    /// An open layer with these files. No text means deleted.
    async fn change(&self, layer: LayerId, parents: &[LayerId], files: &[(&str, &str)]) {
        self.files.begin(layer, parents).await.unwrap();
        self.write(layer, files).await;
    }
    async fn write(&self, layer: LayerId, files: &[(&str, &str)]) {
        for (path, text) in files {
            self.files
                .write(layer, path, text.as_bytes())
                .await
                .unwrap();
        }
    }
    async fn after(&self, layer: LayerId, changed: &[&str]) -> Vec<String> {
        let report = self.report(layer, changed, LONG).await;
        assert!(report.complete, "{report:?} {:?}", self.checks.status());
        assert_eq!(report.note, "");
        let known = changed
            .iter()
            .any(|c| c.ends_with(".fk") || c.ends_with(".ot"));
        assert!(!known || report.checked.len() == 1, "{report:?}");
        brief(&report)
    }
    async fn report(&self, layer: LayerId, changed: &[&str], budget: Duration) -> Report {
        let changed: Vec<_> = changed.iter().map(PathBuf::from).collect();
        let start = std::time::Instant::now();
        let report = self.checks.after(layer, &changed, budget).await;
        let took = start.elapsed();
        assert!(took <= budget + Duration::from_millis(100), "{took:?}");
        report
    }
    async fn services(&self, count: usize) {
        let dir = self.temp.path().join("data/services");
        for _ in 0..100 {
            if fs::read_dir(&dir).unwrap().count() == count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("not {count} services");
    }
}

/// The same story for every way a server may behave.
async fn story(args: &str) {
    let b = bench(args);
    let whole = args.contains("whole");
    // What was there before is not news, also when it moves.
    b.change(1, &[], &[("a.fk", "\n\nBAD new\nBAD old\nDEF one\n")])
        .await;
    assert_eq!(
        b.after(1, &["a.fk"]).await,
        ["E a.fk:3 new [BAD]"],
        "{args}"
    );
    // It is said once.
    assert_eq!(b.after(1, &["a.fk"]).await, [""; 0]);
    b.write(1, &[("a.fk", "BAD new\nBAD newer\nBAD old\nDEF one\n")])
        .await;
    assert_eq!(b.after(1, &["a.fk"]).await, ["E a.fk:2 newer [BAD]"]);
    b.files.commit(1).await.unwrap();

    // A change in one file breaks another one that it knows.
    b.change(2, &[1], &[("sub/b.fk", "WARN old\nUSE one\nWARN ü\n")])
        .await;
    assert_eq!(b.after(2, &["sub/b.fk"]).await, ["W sub/b.fk:3 ü [WARN]"]);
    b.write(2, &[("a.fk", "BAD old\n")]).await;
    assert_eq!(b.after(2, &["a.fk"]).await, ["E sub/b.fk:2 one [USE]"]);
    b.files.commit(2).await.unwrap();

    // Another way from the first step: what was said on the other one is new here.
    b.change(3, &[1], &[("sub/b.fk", "WARN old\nUSE one\nWARN ü\n")])
        .await;
    assert_eq!(b.after(3, &["sub/b.fk"]).await, ["W sub/b.fk:3 ü [WARN]"]);
    // And what was solved and comes back is new, too.
    b.write(3, &[("a.fk", "DEF one\n")]).await;
    assert_eq!(b.after(3, &["a.fk"]).await, [""; 0]);
    b.write(
        3,
        &[("a.fk", "DEF one\nBAD new\n"), ("new.fk", "BAD file\n")],
    )
    .await;
    let both = ["E a.fk:2 new [BAD]", "E new.fk:1 file [BAD]"];
    assert_eq!(b.after(3, &["a.fk", "new.fk"]).await, both);
    b.files.commit(3).await.unwrap();

    // Deleted by a command. Nobody opened `c`, so only some servers know about it.
    b.change(4, &[3], &[("c.fk", "USE one\n")]).await;
    b.files.commit(4).await.unwrap();
    b.files.begin(5, &[3, 4]).await.unwrap();
    let rm = rw_core::Exec {
        command: "rm a.fk".into(),
        ..rw_core::Exec::default()
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(9);
    b.files
        .exec(5, rm, tx, rw_core::CancellationToken::new())
        .await
        .unwrap();
    let mut broken = vec!["E sub/b.fk:2 one [USE]"];
    if whole {
        broken.insert(0, "E c.fk:1 one [USE]");
    }
    assert_eq!(b.after(5, &["a.fk"]).await, broken);

    // Once more after an apply, which ends the server.
    b.files.commit(5).await.unwrap();
    b.files.apply(2).await.unwrap();
    b.services(0).await;
    b.change(6, &[3, 4, 5], &[("sub/b.fk", "USE two\n")]).await;
    assert_eq!(b.after(6, &["sub/b.fk"]).await, ["E sub/b.fk:1 two [USE]"]);
    assert_eq!(b.checks.status()[0].state, State::Ready);

    b.checks.shutdown().await;
    assert!(b.checks.status().is_empty());
    let after = b.report(6, &["sub/b.fk"], LONG).await;
    assert_eq!(after.items, []);
}

#[tokio::test]
async fn a_server_that_publishes() {
    story("").await;
}
#[tokio::test]
async fn a_server_that_is_asked() {
    story("pull").await;
}
#[tokio::test]
async fn a_server_that_wants_to_be_asked_again() {
    story("pull retry").await;
}
#[tokio::test]
async fn a_server_that_looks_at_everything() {
    story("whole").await;
}
#[tokio::test]
async fn a_server_that_says_nothing_when_all_is_well() {
    story("mute noversion shout").await;
}
#[tokio::test]
async fn a_server_that_works_for_a_while() {
    story("work whole").await;
}

#[tokio::test]
async fn late_answers_come_with_the_next_call() {
    for args in ["slow", "slow pull"] {
        let b = bench(args);
        b.change(1, &[], &[("a.fk", "BAD old\nBAD new\nDEF one\n")])
            .await;
        let short = Duration::from_millis(400);
        let r = b.report(1, &["a.fk"], short).await;
        assert!(
            !r.complete && r.items.is_empty() && !r.note.is_empty(),
            "{r:?}"
        );
        b.files.commit(1).await.unwrap();
        // The files before the change are what counts, though there is another step now.
        b.change(
            2,
            &[1],
            &[("a.fk", "BAD old\nBAD new\nBAD newer\nDEF one\n")],
        )
        .await;
        let r = b.report(2, &["a.fk"], short).await;
        assert!(!r.complete && r.items.is_empty(), "{r:?}");
        let all = ["E a.fk:2 new [BAD]", "E a.fk:3 newer [BAD]"];
        assert_eq!(b.after(2, &["a.fk"]).await, all, "{args}");
        // Without a change it is asked for what came late.
        b.write(2, &[("a.fk", "BAD last\n")]).await;
        assert!(!b.report(2, &["a.fk"], short).await.complete);
        assert_eq!(b.after(2, &[]).await, ["E a.fk:1 last [BAD]"]);
        b.checks.shutdown().await;
    }
}

#[tokio::test]
async fn what_an_error_hides_is_not_new_afterwards() {
    let b = bench("");
    b.change(1, &[], &[("a.fk", "SYNTAX\nBAD old\nDEF one\n")])
        .await;
    assert_eq!(b.after(1, &["a.fk"]).await, ["E a.fk:1 syntax"]);
    b.write(1, &[("a.fk", "BAD old\nDEF one\n")]).await;
    assert_eq!(b.after(1, &["a.fk"]).await, [""; 0]);
    b.checks.shutdown().await;
}

#[tokio::test]
async fn lanes_of_a_race_share_one_server() {
    let b = bench("");
    let mut texts = vec![];
    for lane in 1..=4 {
        texts.push(format!("BAD lane {lane}\nBAD old\nDEF one\n"));
        b.change(lane, &[], &[("a.fk", &texts[lane as usize - 1])])
            .await;
    }
    let one = |lane: u32| {
        let b = &b;
        async move { (lane, b.after(lane, &["a.fk"]).await) }
    };
    let (w, x, y, z) = tokio::join!(one(1), one(2), one(3), one(4));
    for (lane, got) in [w, x, y, z] {
        assert_eq!(got, [format!("E a.fk:1 lane {lane} [BAD]")]);
    }
    b.services(1).await;
    b.checks.shutdown().await;
}

#[tokio::test]
async fn servers_that_do_not_work_are_replaced() {
    let mut second = fake("");
    second.name = "second".into();
    let mut missing = fake("");
    missing.command = "/nowhere/at/all".into();
    missing.name = "missing".into();
    let b = bench_with(vec![missing, fake("refuse"), second], |_| {});
    b.change(1, &[], &[("a.fk", "DEF one\nBAD old\nBAD new\n")])
        .await;
    assert_eq!(b.after(1, &["a.fk"]).await, ["E a.fk:3 new [BAD]"]);
    let status = b.checks.status();
    assert_eq!(status.len(), 3, "{status:?}");
    assert_eq!(status[0].state, State::Failed);
    assert!(
        status[0].note.contains("not found in the sandbox"),
        "{status:?}"
    );
    assert!(
        status[1].note.contains("Unknown binary 'fake'"),
        "{status:?}"
    );
    assert_eq!(
        (status[2].name.as_str(), state(&b, 2)),
        ("second", State::Ready)
    );

    // One that dies on a file is tried again, but not for ever.
    b.write(1, &[("a.fk", "DIE\n")]).await;
    for _ in 0..5 {
        let r = b.report(1, &["a.fk"], LONG).await;
        assert!(!r.complete && r.items.is_empty(), "{r:?}");
    }
    let last = b.checks.status().pop().unwrap();
    assert_eq!(last.state, State::Failed);
    let all = format!("{:?}", b.checks.status());
    assert!(
        all.contains("it keeps ending") && all.contains("this is the end"),
        "{all}"
    );
    b.services(0).await;
    b.checks.shutdown().await;
}

fn state(b: &Bench, n: usize) -> State {
    b.checks.status()[n].state
}

#[tokio::test]
async fn nothing_waits_for_a_server_that_hangs() {
    let b = bench("hang");
    b.change(1, &[], &[("a.fk", "BAD new\n")]).await;
    let r = b.report(1, &["a.fk"], Duration::from_millis(300)).await;
    assert!(!r.complete && r.note.contains("starting"), "{r:?}");
    assert_eq!(state(&b, 0), State::Starting);
    let start = std::time::Instant::now();
    b.checks.shutdown().await;
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn files_without_a_tool_are_fine() {
    let b = bench("");
    b.change(
        1,
        &[],
        &[
            ("notes.md", "x"),
            ("a.rs", "fn"),
            ("weird\nname.fk", "BAD x"),
        ],
    )
    .await;
    // Rust without a Cargo.toml: no tool can say anything about it.
    assert_eq!(
        b.after(1, &["notes.md", "a.rs", "gone/for good.txt"]).await,
        [""; 0]
    );
    assert!(b.checks.status().is_empty());
    b.write(1, &[("big.fk", &"BAD x\n".repeat(400_000))]).await;
    fs::write(b.temp.path().join("my prôject/bin.fk"), [0xff, 0xfe]).unwrap();
    b.after(1, &["big.fk", "bin.fk"]).await;
    b.checks.shutdown().await;
}

#[tokio::test]
async fn servers_make_room_and_go_when_idle() {
    let mut other = fake("");
    other.language = "Other".into();
    other.files = vec![("ot".into(), "other".into())];
    let b = bench_with(vec![fake(""), other], |o| {
        o.at_most = 1;
        o.idle = Duration::from_secs(2);
    });
    b.change(1, &[], &[("a.fk", "BAD new\n"), ("x.ot", "BAD x\n")])
        .await;
    assert_eq!(b.after(1, &["a.fk"]).await.len(), 1);
    assert_eq!(b.after(1, &["x.ot"]).await, ["E x.ot:1 x [BAD]"]);
    assert_eq!(state(&b, 0), State::Stopped);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(state(&b, 1), State::Stopped);
    b.services(0).await;
    // It has not forgotten what it said.
    assert_eq!(b.after(1, &["a.fk"]).await, [""; 0]);
    b.checks.shutdown().await;
}

#[tokio::test]
async fn getting_ready_makes_it_quick() {
    let b = bench("slow");
    b.checks.prepare(None, &["a.fk".into(), "sub/b.fk".into()]);
    tokio::time::sleep(Duration::from_secs(4)).await;
    b.change(1, &[], &[("a.fk", "BAD old\nBAD new\n")]).await;
    // Only one answer of a second is left to wait for.
    let r = b.report(1, &["a.fk"], Duration::from_millis(1900)).await;
    assert_eq!(
        brief(&r),
        ["E a.fk:2 new [BAD]", "E sub/b.fk:1 one [USE]"],
        "{r:?}"
    );
    b.checks.shutdown().await;
}

#[tokio::test]
async fn too_many_changes_wait_for_the_end_of_the_step() {
    let b = bench("");
    b.change(1, &[], &[("a.fk", "BAD old\nBAD new\nDEF one\n")])
        .await;
    let many: Vec<_> = (0..500).map(|n| format!("many/{n}.txt")).collect();
    for name in &many {
        b.write(1, &[(name, "x")]).await;
    }
    let r = b.report(1, &["a.fk"], LONG).await;
    assert!(!r.complete && r.note.contains("too much changed"), "{r:?}");
    b.files.commit(1).await.unwrap();
    assert_eq!(b.after(1, &["a.fk"]).await, ["E a.fk:2 new [BAD]"]);
    b.checks.shutdown().await;
}

#[tokio::test]
async fn it_says_when_nobody_has_looked() {
    let mut tool = fake("");
    tool.command = "no-such-program --stdio".into();
    let b = bench_with(vec![tool], |_| {});
    b.change(1, &[], &[("a.fk", "BAD new\n")]).await;
    let r = b.report(1, &["a.fk"], LONG).await;
    assert!(r.items.is_empty() && r.checked.is_empty(), "{r:?}");
    let status = b.checks.status().pop().unwrap();
    assert_eq!(
        (status.language.as_str(), status.state),
        ("Fake", State::Missing)
    );
    assert!(status.note.ends_with(": fake"), "{status:?}");
}

#[tokio::test]
async fn it_can_be_turned_off() {
    for off in ["FAKE", "fake"] {
        let b = bench_with(vec![fake("")], |o| o.off = vec![off.into()]);
        b.change(1, &[], &[("a.fk", "BAD new\n")]).await;
        let r = b.report(1, &["a.fk"], LONG).await;
        assert!(
            r.checked.is_empty() && b.checks.status().is_empty(),
            "{r:?}"
        );
    }
}

#[test]
fn a_report_reads_well() {
    let d = Diagnostic {
        path: "src/a.rs".into(),
        line: 3,
        column: 7,
        severity: Severity::Error,
        message: "mismatched types\nexpected `u8` [E0308]".into(),
        source: "rustc".into(),
    };
    let report = Report {
        items: vec![d; 22],
        ..Report::default()
    };
    let text = report.text();
    let first = "src/a.rs:3:7: error: mismatched types\n    expected `u8` [E0308]\n";
    assert!(
        text.starts_with(first) && text.ends_with("... and 2 more\n"),
        "{text}"
    );
    assert_eq!(Report::default().text(), "");
}

fn ask(want: CodeWant, symbol: &str, path: &str, line: u32) -> CodeAsk {
    CodeAsk {
        want,
        symbol: Some(symbol.into()).filter(|s: &String| !s.is_empty()),
        path: (!path.is_empty()).then(|| path.into()),
        line: Some(line).filter(|l| *l > 0),
        tokens: None,
    }
}

#[tokio::test]
async fn questions_are_answered_on_the_files_of_the_layer() {
    use CodeWant::*;
    for args in ["", "pull retry", "whole nosearch"] {
        let b = bench(args);
        b.change(
            1,
            &[],
            &[("sub/b.fk", "USE one\nWARN old\nUSE one\nDEF two\n")],
        )
        .await;
        assert_eq!(b.checks.spoken(1).await.unwrap(), ["Fake"]);
        let say = async |layer, want, symbol: &str, path: &str, line| match b
            .checks
            .ask(layer, ask(want, symbol, path, line))
            .await
        {
            Ok(text) => text,
            Err(e) => format!("no: {e:#}"),
        };
        let uses = "2 uses in one file\nsub/b.fk:1: USE one\nsub/b.fk:3: USE one\n";
        assert_eq!(
            say(1, Definition, "one", "sub/b.fk", 1).await,
            "a.fk:1: DEF one\n",
            "{args}"
        );
        assert_eq!(say(1, Uses, "one", "a.fk", 0).await, uses);
        // One line off, as models are.
        assert_eq!(say(1, Uses, "one", "sub/b.fk", 2).await, uses);
        assert_eq!(say(1, Hover, "one", "a.fk", 1).await, "the thing one");
        assert_eq!(
            say(1, Symbols, "", "sub/b.fk", 0).await,
            "sub/b.fk:4: DEF two\n"
        );
        if args.contains("nosearch") {
            let no = say(1, Definition, "one", "", 0).await;
            assert_eq!(no, "no: Fake gave no answer: it cannot do that.");
            assert_eq!(b.checks.status()[0].state, State::Ready);
        } else {
            assert_eq!(
                say(1, Definition, "x::one", "", 0).await,
                "a.fk:1: DEF one\n"
            );
            assert_eq!(say(1, Uses, "one", "", 0).await, uses);
            assert_eq!(
                say(1, Symbols, "o", "", 0).await,
                "a.fk:1: DEF one\nsub/b.fk:4: DEF two\n"
            );
        }
        // The open layer changes, and nothing has to be told.
        b.write(
            1,
            &[
                ("a.fk", "BAD old\nDEF one\n"),
                ("c.fk", "DEF one\nUSE far\n"),
            ],
        )
        .await;
        let both = "a.fk:2: DEF one\nc.fk:1: DEF one\n";
        assert_eq!(say(1, Definition, "one", "sub/b.fk", 1).await, both);
        if !args.contains("nosearch") {
            let which = say(1, Hover, "one", "", 0).await;
            assert_eq!(
                which,
                format!(
                    "There are 2 things called `one`. Ask again with `path` and `line` of the one you mean:\n{both}"
                )
            );
        }
        assert_eq!(
            say(1, Definition, "far", "c.fk", 2).await,
            "/usr/lib/x.fk:5 (outside of the project)\n"
        );
        b.files.commit(1).await.unwrap();
        // Another way from the start: the project as it is.
        b.change(2, &[], &[]).await;
        assert_eq!(
            say(2, Uses, "one", "a.fk", 0).await,
            "sub/b.fk:1: USE one\n"
        );
        for (want, symbol, path, line, why) in [
            (Uses, "", "", 0, "Give `symbol`"),
            (Hover, "gone", "a.fk", 0, "`gone` is not in a.fk"),
            (
                Hover,
                "one",
                "a.fk",
                9,
                "`one` is not at a.fk:9, which is: not there",
            ),
            (Hover, "one", "zz.fk", 0, "There is no text file zz.fk"),
            (
                Hover,
                "urllib",
                "server.py",
                0,
                "No language server for server.py is installed",
            ),
            (
                Definition,
                "",
                "a.fk",
                1,
                "No definition is known for what stands at a.fk:1.",
            ),
        ] {
            let no = say(2, want, symbol, path, line).await;
            assert!(no.starts_with("no: ") && no.contains(why), "{no}");
        }
        // What the questions had open is not taken for a file that the model works on.
        b.change(3, &[], &[("sub/b.fk", "BAD new\n")]).await;
        assert_eq!(
            b.after(3, &["sub/b.fk"]).await,
            ["E sub/b.fk:1 new [BAD]"],
            "{args}"
        );
        b.checks.shutdown().await;
    }
}

#[tokio::test]
async fn the_map_needs_no_server() {
    let b = bench_with(vec![], |o| o.off = vec!["*".into()]);
    b.change(
        1,
        &[],
        &[
            ("lib.py", "def helper():\n    pass\n"),
            ("app.py", "import lib\nlib.helper()\n"),
        ],
    )
    .await;
    assert_eq!(b.checks.spoken(1).await.unwrap(), [""; 0]);
    let map = b.checks.ask(1, CodeAsk::default()).await.unwrap();
    assert!(map.starts_with("lib.py\n    1  def helper():\n"), "{map}");
    // From the same layer after a change.
    b.write(1, &[("lib.py", "\ndef other():\n    pass\n")])
        .await;
    let one = b
        .checks
        .ask(1, ask(CodeWant::Map, "", "lib.py", 0))
        .await
        .unwrap();
    assert_eq!(one, "lib.py\n    2  def other():\n");
    let no = b
        .checks
        .ask(1, ask(CodeWant::Uses, "other", "lib.py", 0))
        .await;
    assert!(no.unwrap_err().to_string().contains("Use `grep`, or `map`"));
    assert!(b.checks.status().is_empty());

    let nothing = tempfile::tempdir().unwrap();
    fs::create_dir(nothing.path().join("p")).unwrap();
    fs::write(nothing.path().join("p/notes.md"), "x").unwrap();
    let files = Layers::open(
        &nothing.path().join("p"),
        &nothing.path().join("d"),
        rw_layers::Options::default(),
    )
    .unwrap();
    files.begin(1, &[]).await.unwrap();
    assert_eq!(
        Diagnostics::new(files, Options::default()).spoken(1).await,
        None
    );
}

#[tokio::test]
async fn a_server_that_does_not_work_is_not_offered_again() {
    let b = bench("refuse");
    b.change(1, &[], &[]).await;
    assert_eq!(b.checks.spoken(1).await.unwrap(), ["Fake"]);
    let no = b.checks.ask(1, ask(CodeWant::Uses, "one", "a.fk", 0)).await;
    let no = no.unwrap_err().to_string();
    assert!(
        no.starts_with("No language server for Fake works here") && no.contains("Unknown binary"),
        "{no}"
    );
    assert_eq!(b.checks.spoken(1).await.unwrap(), [""; 0]);
}

/// Real tools, as far as this machine has them. To try others without installing them, put them in a folder, that in
/// the PATH, and name it in REWIND_TEST_TOOLS. With `--nocapture` it tells how long everything took.
mod real {
    use super::*;

    struct Case {
        /// Only this tool of its language is used.
        tool: &'static str,
        before: &'static [(&'static str, &'static str)],
        /// Breaks the first file of `before`.
        broken: &'static str,
        /// Path, line and a part of the message.
        expect: (&'static str, u32, &'static str),
        /// Seconds.
        first_start: u64,
    }

    async fn try_out(case: Case) {
        let tool = table::tools()
            .into_iter()
            .find(|t| t.name == case.tool)
            .unwrap();
        let path = env::var_os("PATH").unwrap_or_default();
        if !env::split_paths(&path).any(|p| p.join(tool.program()).exists()) {
            eprintln!("{}: not installed, skipped", case.tool);
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        for (path, text) in case.before {
            let path = project.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let expose = env::var_os("REWIND_TEST_TOOLS")
            .into_iter()
            .map(PathBuf::from);
        let options = rw_layers::Options {
            expose: expose.collect(),
            ..rw_layers::Options::default()
        };
        let files = Layers::open(&project, &temp.path().join("data"), options).unwrap();
        let others = table::tools().into_iter();
        let others = others.filter(|t| t.language == tool.language && t.name != tool.name);
        let options = Options {
            off: others.map(|t| t.name).collect(),
            ..Options::default()
        };
        let checks = Diagnostics::new(files.clone(), options);
        let (main, good) = case.before[0];
        let changed = [PathBuf::from(main)];
        let mut layer = 0;
        let mut step = async |text: &str, budget: u64| {
            layer += 1;
            let parents: Vec<_> = (1..layer).collect();
            files.begin(layer, &parents).await.unwrap();
            files.write(layer, main, text.as_bytes()).await.unwrap();
            let start = std::time::Instant::now();
            let report = checks
                .after(layer, &changed, Duration::from_secs(budget))
                .await;
            let took = start.elapsed();
            files.commit(layer).await.unwrap();
            eprintln!(
                "{}: {took:.2?} {}\n{}",
                case.tool,
                report.note,
                report.text()
            );
            (report, took)
        };
        let (cold, _) = step(&format!("{good}\n"), case.first_start).await;
        if checks.status().iter().any(|s| s.state == State::Failed) {
            eprintln!("{}: does not work here: {:?}", case.tool, checks.status());
            return;
        }
        assert!(cold.complete, "{cold:?} {:?}", checks.status());
        assert_eq!(cold.items, [], "nothing is wrong yet");
        let (path, line, part) = case.expect;
        for round in 0..2 {
            let (bad, took) = step(case.broken, 20).await;
            assert!(bad.complete, "{bad:?}");
            let hit = |d: &Diagnostic| {
                d.path == Path::new(path) && d.line == line && d.message.contains(part)
            };
            assert!(bad.items.iter().any(hit), "{bad:?}");
            assert!(took < Duration::from_secs(8), "round {round}: {took:?}");
            let (fixed, _) = step(good, 20).await;
            assert!(fixed.complete && fixed.items.is_empty(), "{fixed:?}");
        }
        checks.shutdown().await;
    }

    const CARGO: &str =
        "[package]\nname = \"t\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n";
    const RUST: Case = Case {
        tool: "",
        before: &[
            ("src/one.rs", "pub fn one() -> u8 {\n    1\n}\n"),
            (
                "src/main.rs",
                "mod one;\nfn main() {\n    let unused = 1;\n    let n: u8 = one::one();\n    println!(\"{n}\");\n}\n",
            ),
            ("Cargo.toml", CARGO),
        ],
        broken: "pub fn one() -> u16 {\n    1\n}\n",
        expect: ("src/main.rs", 4, "mismatched types"),
        first_start: 60,
    };

    #[tokio::test]
    async fn rust_analyzer() {
        try_out(Case {
            tool: "rust-analyzer",
            ..RUST
        })
        .await;
    }
    #[tokio::test]
    async fn cargo_check() {
        try_out(Case {
            tool: "cargo check",
            ..RUST
        })
        .await;
    }

    const PYTHON: Case = Case {
        tool: "",
        before: &[
            ("a.py", "import json\n\nx: int = 1\nprint(json.dumps(x))\n"),
            ("b.py", "from a import x\nprint(x, nope)\n"),
        ],
        broken: "import json\n\nx: int = \"one\"\nprint(json.dump(y))\n",
        expect: ("a.py", 4, "y"),
        first_start: 30,
    };

    #[tokio::test]
    async fn basedpyright() {
        try_out(Case {
            tool: "basedpyright",
            ..PYTHON
        })
        .await;
    }
    #[tokio::test]
    async fn ruff() {
        try_out(Case {
            tool: "ruff",
            ..PYTHON
        })
        .await;
    }
    #[tokio::test]
    async fn python_syntax() {
        let broken = "import json\n\nx: int = (1\nprint(json.dumps(x)\n";
        let expect = ("a.py", 4, "never closed");
        try_out(Case {
            tool: "python3, syntax only",
            broken,
            expect,
            ..PYTHON
        })
        .await;
    }

    const GO: Case = Case {
        tool: "",
        before: &[
            (
                "one.go",
                "package main\n\nfunc one() int {\n\treturn 1\n}\n",
            ),
            (
                "main.go",
                "package main\n\nfunc main() {\n\tprintln(one())\n}\n",
            ),
            ("go.mod", "module t\n\ngo 1.21\n"),
        ],
        broken: "package main\n\nfunc two() int {\n\treturn 1\n}\n",
        expect: ("main.go", 4, "undefined: one"),
        first_start: 90,
    };

    #[tokio::test]
    async fn gopls() {
        try_out(Case {
            tool: "gopls",
            ..GO
        })
        .await;
    }
    #[tokio::test]
    async fn go_vet() {
        try_out(Case {
            tool: "go vet",
            ..GO
        })
        .await;
    }

    #[tokio::test]
    async fn clangd_answers() {
        let path = env::var_os("PATH").unwrap_or_default();
        if !env::split_paths(&path).any(|p| p.join("clangd").exists()) {
            return eprintln!("clangd: not installed, skipped");
        }
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(
            project.join("b.h"),
            "/// Doubles it.\ninline int twice(int x) { return 2 * x; }\n",
        )
        .unwrap();
        fs::write(
            project.join("a.cpp"),
            "#include \"b.h\"\nint main() {\n  return /* é */ twice(4);\n}\n",
        )
        .unwrap();
        let files = Layers::open(
            &project,
            &temp.path().join("data"),
            rw_layers::Options::default(),
        )
        .unwrap();
        files.begin(1, &[]).await.unwrap();
        let checks = Diagnostics::new(files, Options::default());
        let say = async |want, symbol, path, line| {
            checks.ask(1, ask(want, symbol, path, line)).await.unwrap()
        };
        let there = say(CodeWant::Definition, "twice", "a.cpp", 3).await;
        assert_eq!(there, "b.h:2: inline int twice(int x) { return 2 * x; }\n");
        let what = say(CodeWant::Hover, "twice", "a.cpp", 3).await;
        assert!(
            what.contains("twice") && what.contains("Doubles it"),
            "{what}"
        );
        assert_eq!(
            say(CodeWant::Symbols, "", "a.cpp", 0).await,
            "a.cpp:2: int main()\n"
        );
        checks.shutdown().await;
    }

    #[tokio::test]
    async fn clangd() {
        try_out(Case {
            tool: "clangd",
            before: &[
                ("a.cpp", "#include <vector>\n#include \"b.h\"\nint main() {\n  std::vector<int> v;\n  return b(v.size());\n}\n"),
                ("b.h", "inline int b(int x) { return x; }\n"),
            ],
            broken: "#include <vector>\n#include \"b.h\"\nint main() {\n  std::vector<int> v;\n  return c(v.sise());\n}\n",
            expect: ("a.cpp", 5, "sise"),
            first_start: 30,
        })
        .await;
    }

    const WEB: Case = Case {
        tool: "",
        before: &[
            ("one.ts", "export const one: number = 1;\n"),
            (
                "main.ts",
                "import { one } from \"./one\";\nconsole.log(one);\n",
            ),
            (
                "tsconfig.json",
                "{\"compilerOptions\": {\"strict\": true}}\n",
            ),
        ],
        broken: "export const one: number = \"1\";\n",
        expect: ("one.ts", 1, "not assignable"),
        first_start: 30,
    };

    #[tokio::test]
    async fn typescript_language_server() {
        try_out(Case {
            tool: "typescript-language-server",
            ..WEB
        })
        .await;
    }
    #[tokio::test]
    async fn tsc() {
        try_out(Case { tool: "tsc", ..WEB }).await;
    }

    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let (name, to) = (entry.file_name(), to.join(entry.file_name()));
            if entry.file_type().unwrap().is_dir() {
                if name != "target" && name != ".git" {
                    copy(&entry.path(), &to);
                }
            } else {
                fs::copy(entry.path(), to).unwrap();
            }
        }
    }

    /// Takes minutes, as every dependency is compiled. TMPDIR should be on a disk with room.
    #[tokio::test]
    #[ignore]
    async fn this_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            &project,
        );
        let options = rw_layers::Options {
            expose: env::var_os("REWIND_TEST_TOOLS")
                .into_iter()
                .map(PathBuf::from)
                .collect(),
            ..rw_layers::Options::default()
        };
        let files = Layers::open(&project, &temp.path().join("data"), options).unwrap();
        let off = env::var("REWIND_TEST_OFF").into_iter().collect();
        let checks = Diagnostics::new(
            files.clone(),
            Options {
                off,
                ..Options::default()
            },
        );
        let main = "crates/core/src/lib.rs";
        let good = fs::read_to_string(project.join(main)).unwrap();
        let bad = good.replace("pub fn now_ms", "pub fn now_msx");
        let changed = [PathBuf::from(main)];
        for (n, text) in [&good, &bad, &good, &bad, &good].into_iter().enumerate() {
            let layer = n as u32 + 1;
            files
                .begin(layer, &(1..layer).collect::<Vec<_>>())
                .await
                .unwrap();
            files
                .write(layer, main, format!("{text}\n").as_bytes())
                .await
                .unwrap();
            let start = std::time::Instant::now();
            let mut calls = 0;
            let report = loop {
                calls += 1;
                let budget = Duration::from_secs(3);
                let one = std::time::Instant::now();
                let report = checks.after(layer, &changed, budget).await;
                assert!(
                    one.elapsed() < budget + Duration::from_millis(200),
                    "{:?}",
                    one.elapsed()
                );
                if report.complete || !report.items.is_empty() {
                    break report;
                }
                assert!(start.elapsed() < Duration::from_secs(900), "{report:?}");
            };
            let took = start.elapsed();
            eprintln!(
                "{n}: {took:.2?} in {calls} calls, {} {:?}",
                report.items.len(),
                checks.status()
            );
            eprintln!("{}", report.text());
            files.commit(layer).await.unwrap();
        }
        checks.shutdown().await;
    }
}
