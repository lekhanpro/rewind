//! Made-up crews, written down event by event the way real ones send them. Times are in milliseconds from the start.
#![allow(dead_code)]

use rw_core::{Change, ChangeKind, Choice, Todo, TodoState, ToolCall, Usage};
use rw_crew::{AgentId, Ask, Choices, Event, JobId, Kind, State};
use serde_json::json;
use std::collections::HashMap;

pub type Timed = Vec<(u64, Event)>;

#[derive(Default)]
pub struct Story {
    pub events: Timed,
    /// What follows the answer to a question, from that moment on.
    pub after: HashMap<u64, Timed>,
    pub diffs: HashMap<AgentId, String>,
    /// A good moment to look at it.
    pub look: u64,
}

/// Writes the part of one agent, one thing after the other.
struct Part<'a> {
    out: &'a mut Timed,
    id: AgentId,
    now: u64,
    calls: u32,
    steps: u32,
}

impl<'a> Part<'a> {
    fn new(out: &'a mut Timed, id: AgentId, at: f64) -> Self {
        let now = (at * 1000.0) as u64;
        out.push((
            now,
            Event::State {
                agent: id,
                state: State::Thinking,
                note: String::new(),
            },
        ));
        Part {
            out,
            id,
            now,
            calls: 0,
            steps: id as u32 * 100,
        }
    }
    fn add(&mut self, e: Event) -> &mut Self {
        self.out.push((self.now, e));
        self
    }
    fn think(&mut self, secs: f64) -> &mut Self {
        self.now += (secs * 1000.0) as u64;
        self
    }
    fn say(&mut self, text: &str) -> &mut Self {
        for piece in text.split_inclusive(' ') {
            self.add(Event::Said {
                agent: self.id,
                text: piece.into(),
            });
            self.now += 45;
        }
        self
    }
    fn tool(
        &mut self,
        name: &str,
        key: &str,
        object: &str,
        secs: f64,
        ok: bool,
        output: &str,
    ) -> &mut Self {
        let (agent, call_id) = (self.id, format!("{}-{}", self.id, self.calls));
        self.calls += 1;
        let call = ToolCall {
            id: call_id.clone(),
            name: name.into(),
            args: json!({ key: object }),
        };
        self.add(Event::Tool { agent, call });
        let lines: Vec<&str> = output.lines().collect();
        for l in &lines {
            self.now += (secs * 1000.0) as u64 / (lines.len() as u64 + 1);
            self.add(Event::Output {
                agent,
                call_id: call_id.clone(),
                text: format!("{l}\n"),
            });
        }
        self.now += (secs * 1000.0) as u64 / (lines.len() as u64 + 1);
        self.add(Event::ToolDone {
            agent,
            call_id,
            ok,
            output: output.into(),
        })
    }
    fn read(&mut self, path: &str) -> &mut Self {
        self.tool("read", "path", path, 0.6, true, "")
    }
    fn grep(&mut self, what: &str) -> &mut Self {
        self.tool("grep", "pattern", what, 0.9, true, "")
    }
    fn run(&mut self, cmd: &str, secs: f64, ok: bool, output: &str) -> &mut Self {
        self.tool("bash", "command", cmd, secs, ok, output)
    }
    fn edit(&mut self, path: &str, added: u32, removed: u32) -> &mut Self {
        self.tool("edit", "path", path, 0.8, true, "")
            .step(&[(path, added, removed)])
    }
    fn step(&mut self, files: &[(&str, u32, u32)]) -> &mut Self {
        let changes = files
            .iter()
            .map(|f| Change {
                path: f.0.into(),
                kind: ChangeKind::Modified,
                added: f.1,
                removed: f.2,
                by_shell: false,
            })
            .collect();
        self.steps += 1;
        let step = Some(self.steps);
        let usage = Usage {
            input: 5200 + self.steps as u64 * 7 % 900,
            output: 410,
            cached: 4100,
        };
        self.add(Event::Step {
            agent: self.id,
            step,
            changes,
        });
        self.add(Event::Spent {
            agent: self.id,
            usage,
            dollars: Some(0.031),
        })
    }
    fn plan(&mut self, items: &[(&str, TodoState)]) -> &mut Self {
        let items = items
            .iter()
            .map(|i| Todo {
                text: i.0.into(),
                state: i.1,
            })
            .collect();
        self.add(Event::Plan {
            agent: self.id,
            items,
        })
    }
    fn end(&mut self, state: State, note: &str) -> &mut Self {
        self.add(Event::State {
            agent: self.id,
            state,
            note: note.into(),
        })
    }
}

fn agent(agent: AgentId, job: JobId, phase: &str, title: &str, who: &str) -> Event {
    let phase = Some(phase.to_string()).filter(|p| !p.is_empty());
    Event::Agent {
        agent,
        job,
        phase,
        parent: None,
        title: title.into(),
        who: who.into(),
    }
}

const OPUS: &str = "claude-opus-5-6";
const SONNET: &str = "claude-sonnet-5-6";
const SOL: &str = "gpt-6.2-sol";

const TAX_DIFF: &str = "diff --git a/src/tax.rs b/src/tax.rs
--- a/src/tax.rs
+++ b/src/tax.rs
@@ -38,9 +38,12 @@ impl Order {
     /// Tax of the whole order.
-    pub fn tax(&self) -> f64 {
-        self.lines.iter().map(|l| l.price * l.count as f64 * 0.19).sum()
+    pub fn tax(&self) -> Cents {
+        // Rounded per line, as the law asks for, and only then added up.
+        self.lines.iter().map(|l| (l.price * l.count).percent(19)).sum()
     }
@@ -71,4 +74,7 @@ impl Line {
-    pub fn net(&self) -> f64 {
+    pub fn net(&self) -> Cents {
         self.price * self.count
     }
diff --git a/src/money.rs b/src/money.rs
--- a/src/money.rs
+++ b/src/money.rs
@@ -12,3 +12,9 @@ impl Cents {
     pub const ZERO: Cents = Cents(0);
+
+    /// Half to even, so that many small amounts do not drift.
+    pub fn percent(self, p: i64) -> Cents {
+        let n = self.0 * p;
+        Cents((n + 50 - (n / 100 % 2 == 0 && n % 100 == 50) as i64) / 100)
+    }
 }
";

/// A workflow with three phases and ten agents, two of them other programs.
pub fn crew() -> Story {
    let mut s = Story {
        look: 154_000,
        ..Default::default()
    };
    let e = &mut s.events;
    let job = 1;
    let phases = ["Look", "Change", "Check"].map(String::from).to_vec();
    let title = "Count money in whole cents, not in floats".into();
    e.push((
        0,
        Event::Job {
            job,
            kind: Kind::Workflow,
            title,
            phases,
        },
    ));
    e.push((
        0,
        Event::Log {
            job,
            text: "Two scouts first, then one agent for each module.".into(),
        },
    ));
    e.push((0, agent(1, job, "Look", "map every float", SONNET)));
    e.push((0, agent(2, job, "Look", "rounding rules", OPUS)));
    for (id, title, who) in [
        (3, "cart", SONNET),
        (4, "tax", OPUS),
        (5, "refunds", SOL),
        (6, "receipts", "Claude Code"),
        (7, "invoices", SONNET),
        (8, "reports", "Codex"),
    ] {
        e.push((34_000, agent(id, job, "Change", title, who)));
    }
    e.push((34_000, agent(9, job, "Check", "as a customer", OPUS)));
    e.push((34_000, agent(10, job, "Check", "as an auditor", OPUS)));

    let mut p = Part::new(e, 1, 0.2);
    p.think(2.0)
        .say("I'll look for every float that holds money.")
        .grep("f64")
        .grep("price|total|amount")
        .read("src/cart.rs");
    p.read("src/tax.rs")
        .read("src/refund.rs")
        .read("src/receipt.rs")
        .step(&[])
        .think(6.0);
    p.read("src/invoice.rs")
        .read("src/reports/monthly.rs")
        .step(&[])
        .think(8.0);
    p.say("Money is a float in 41 places, spread over 9 files. `src/money.rs` already has a `Cents` type that nobody uses.");
    p.step(&[]).end(State::Done, "41 places in 9 files");

    let mut p = Part::new(e, 2, 0.2);
    p.think(3.0)
        .read("docs/tax.md")
        .read("tests/rounding.rs")
        .step(&[])
        .think(9.0);
    p.say("Half to even everywhere. Tax is rounded per line, never on the sum.");
    p.step(&[])
        .end(State::Done, "Half to even, and tax per line");
    e.push((
        33_500,
        Event::Log {
            job,
            text: "41 places in 9 files. Six agents, one for each module.".into(),
        },
    ));

    let mut p = Part::new(e, 3, 34.0);
    p.think(4.0)
        .read("src/cart.rs")
        .read("src/money.rs")
        .step(&[])
        .think(11.0);
    p.say("The cart only adds and multiplies, so `Cents` fits as it is.")
        .edit("src/cart.rs", 9, 9)
        .think(8.0);
    p.edit("src/money.rs", 3, 0)
        .run(
            "cargo test cart",
            14.0,
            true,
            "running 9 tests\ntest result: ok. 9 passed",
        )
        .step(&[]);
    p.think(5.0)
        .say("The cart counts in cents. All nine tests pass.")
        .step(&[])
        .end(State::Done, "12 lines in 2 files, 9 tests pass");

    let mut p = Part::new(e, 4, 34.0);
    let list = |done: usize| {
        let all = [
            "Give Cents a percent that rounds half to even",
            "Use it for each line",
            "Tests for 0 and reverse charge",
        ];
        let state = move |i| {
            if i < done {
                TodoState::Done
            } else if i == done {
                TodoState::Active
            } else {
                TodoState::Open
            }
        };
        all.iter()
            .enumerate()
            .map(|(i, t)| (*t, state(i)))
            .collect::<Vec<_>>()
    };
    p.think(5.0)
        .read("src/tax.rs")
        .read("src/money.rs")
        .grep("0\\.19")
        .step(&[])
        .think(10.0)
        .plan(&list(0));
    p.say("Tax is worked out on floats and rounded once, on the sum. By the rules each line has to be rounded first.");
    p.edit("src/money.rs", 6, 0)
        .plan(&list(1))
        .think(16.0)
        .edit("src/tax.rs", 8, 5)
        .plan(&list(2))
        .think(12.0);
    p.say("Now the tests. A line of 0.5 cents has to go to the even side.")
        .edit("tests/tax.rs", 22, 1)
        .think(9.0);
    p.run(
        "cargo test tax",
        70.0,
        true,
        "   Compiling shop v0.4.0\nrunning 14 tests\ntest tax::zero_rate ... ok\ntest tax::per_line ... ok\ntest tax::half_to_even ... ok\ntest tax::reverse_charge ... ok",
    );
    p.step(&[])
        .say("Tax is rounded per line now, half to even. All 14 tests pass.")
        .step(&[])
        .end(State::Done, "Per line, half to even");

    let mut p = Part::new(e, 5, 36.0);
    p.think(6.0)
        .read("src/refund.rs")
        .grep("exchange_rate")
        .step(&[])
        .think(12.0);
    p.say("A refund in another currency uses the rate of the day it was bought.")
        .edit("src/refund.rs", 11, 7)
        .think(20.0);
    p.say("The rates in the tests are from 2019. I need the format the server sends today.");
    let detail = "curl -s https://api.frankfurter.dev/v1/latest?base=EUR".to_string();
    p.now = 112_000;
    p.add(Event::Question {
        id: 1,
        agent: 5,
        text: "asks to use the network for one command".into(),
        detail,
        ask: Ask::YesNo,
    });

    let mut p = Part::new(e, 6, 36.0);
    p.think(9.0)
        .read("src/receipt.rs")
        .read("templates/receipt.txt")
        .step(&[])
        .think(18.0);
    p.say("The columns of the receipt line up by accident: `{:>8.2}` on a float.")
        .edit("src/receipt.rs", 14, 10)
        .think(22.0);
    p.run(
        "cargo test receipt",
        16.0,
        false,
        "running 5 tests\ntest receipt::width ... FAILED\nleft:  \"   36.00\"\nright: \"  36.00\"",
    )
    .step(&[]);
    p.think(9.0)
        .say("One column too many. The sign has its own place now.")
        .edit("src/receipt.rs", 2, 2);
    p.think(4.0)
        .tool("edit", "path", "templates/receipt.txt", 60.0, true, "")
        .step(&[("templates/receipt.txt", 3, 3)]);
    p.say("The receipt looks as before.")
        .step(&[])
        .end(State::Done, "Same layout, cents inside");

    let mut p = Part::new(e, 7, 38.0);
    p.think(8.0)
        .read("src/invoice.rs")
        .read("tests/invoice.rs")
        .step(&[])
        .think(15.0)
        .edit("src/invoice.rs", 19, 15)
        .think(10.0);
    p.run("cargo test invoice", 18.0, false, "running 11 tests\ntest invoice::due ... FAILED\ntest invoice::reminder ... FAILED\ntest invoice::half_cent ... FAILED").step(&[]);
    p.think(14.0).say("Three tests expect 0.005 to round up, but the rule is half to even. I can't tell which of them is right, so I stopped here.");
    p.step(&[])
        .end(State::Failed, "3 tests want 0.005 to round up");

    let mut p = Part::new(e, 8, 98.0);
    p.think(7.0)
        .read("src/reports/monthly.rs")
        .read("src/reports/yearly.rs")
        .step(&[])
        .think(14.0);
    p.say("Both reports add up floats, then round. With cents the sum is exact.")
        .edit("src/reports/monthly.rs", 6, 6)
        .think(12.0);
    p.tool("read", "path", "src/reports/export.rs", 30.0, true, "")
        .edit("src/reports/yearly.rs", 6, 6)
        .think(6.0);
    p.run(
        "cargo test reports",
        12.0,
        true,
        "test result: ok. 6 passed",
    )
    .say("Both reports are exact now.")
    .step(&[]);
    p.end(State::Done, "Exact sums, 6 tests pass");
    e.push((
        98_000,
        Event::Agent {
            agent: 11,
            job,
            phase: Some("Change".into()),
            parent: Some(8),
            title: "find exports".into(),
            who: "Codex".into(),
        },
    ));
    let mut p = Part::new(e, 11, 108.0);
    p.think(5.0)
        .grep("to_csv")
        .read("src/reports/export.rs")
        .think(9.0)
        .say("Two exports write amounts: CSV and the PDF footer.");
    p.step(&[]).end(State::Done, "Two exports write amounts");

    let mut a = vec![];
    a.push((
        0,
        Event::Log {
            job,
            text: "refunds may go on.".into(),
        },
    ));
    let mut p = Part::new(&mut a, 5, 0.1);
    p.run(
        "curl -s https://api.frankfurter.dev/v1/latest?base=EUR",
        2.0,
        true,
        "{\"base\":\"EUR\",\"rates\":{}}",
    )
    .think(4.0);
    p.edit("tests/refund.rs", 9, 9)
        .run("cargo test refund", 6.0, true, "test result: ok. 7 passed")
        .step(&[]);
    p.say("Refunds use the rate of the day, in cents.")
        .end(State::Done, "7 tests pass");
    let at = p.now as f64 / 1000.0 + 1.0;
    for (id, text) in [
        (
            9,
            "I bought three things and gave one back. Every number adds up.",
        ),
        (10, "Sums of lines equal the totals in all 40 samples."),
    ] {
        let mut p = Part::new(&mut a, id, at);
        p.think(3.0)
            .run("cargo run -- demo", 5.0 + id as f64, true, "")
            .think(2.0)
            .say(text)
            .step(&[])
            .end(State::Passed, "Nothing wrong found");
    }
    a.push((
        (at * 1000.0) as u64 + 30_000,
        Event::JobState {
            job,
            state: State::Done,
            note: "Money is counted in cents everywhere but in invoices.".into(),
        },
    ));
    s.after.insert(1, a);
    s.diffs.insert(4, TAX_DIFF.into());
    s.sorted()
}

/// One helper of a conversation.
pub fn one() -> Story {
    let mut s = Story {
        look: 47_000,
        ..Default::default()
    };
    let e = &mut s.events;
    e.push((
        0,
        Event::Job {
            job: 1,
            kind: Kind::Helpers,
            title: "Why is the build slow?".into(),
            phases: vec![],
        },
    ));
    e.push((0, agent(1, 1, "", "time every crate", SONNET)));
    let mut p = Part::new(e, 1, 0.1);
    p.think(3.0).say("I'll build once with timings and look at the longest crates.").run(
        "cargo build --timings",
        38.0,
        true,
        "   Compiling syn v3.0.10\n   Compiling serde_derive v1.0.231\n   Compiling reqwest v0.13.1\n   Compiling shop v0.4.0",
    );
    p.step(&[])
        .think(5.0)
        .grep("features = ")
        .read("Cargo.toml")
        .think(5.0);
    p.say("`reqwest` pulls in a second copy of `syn` through an old macro crate. That is 11 of the 38 seconds.").step(&[]).end(State::Done, "");
    s.sorted()
}

/// Three attempts at one prompt.
pub fn race() -> Story {
    let mut s = Story {
        look: 96_000,
        ..Default::default()
    };
    let e = &mut s.events;
    e.push((
        0,
        Event::Job {
            job: 1,
            kind: Kind::Race,
            title: "Fix the failing tests".into(),
            phases: vec![],
        },
    ));
    for (id, who) in [(1, OPUS), (2, SOL), (3, "Claude Code")] {
        e.push((0, agent(id, 1, "", &format!("Lane {id}"), who)));
    }
    let mut p = Part::new(e, 1, 0.1);
    p.think(4.0)
        .run(
            "python3 -m unittest",
            3.0,
            false,
            "FAIL: test_ten_is_ten\nFAILED (failures=3)",
        )
        .read("cart.py")
        .step(&[])
        .think(12.0);
    p.edit("cart.py", 1, 1)
        .run("python3 -m unittest", 3.0, true, "OK")
        .step(&[])
        .think(3.0);
    p.say("The comparison was off by one: exactly 10 items now get their discount.\n\nOnly one character changed, `>` to `>=`.").step(&[]).end(State::Passed, "");
    let mut p = Part::new(e, 2, 0.1);
    p.think(6.0)
        .read("cart.py")
        .read("test_cart.py")
        .step(&[])
        .think(30.0)
        .edit("cart.py", 21, 14)
        .think(12.0);
    p.run("python3 -m unittest", 3.0, true, "OK")
        .step(&[])
        .think(8.0);
    p.say("The steps of the discount are named now, and `percent_off` compares with *at least*.\n\n- `Tier` replaces the bare pairs\n- the loop stops at the first match").step(&[]).end(State::Passed, "");
    let mut p = Part::new(e, 3, 0.1);
    p.think(9.0)
        .read("test_cart.py")
        .step(&[])
        .think(20.0)
        .edit("test_cart.py", 6, 6)
        .think(10.0);
    p.run(
        "python3 -m unittest",
        3.0,
        false,
        "FAIL: test_receipt\nFAILED (failures=1)",
    )
    .step(&[]);
    p.say("I made the tests expect what the code does.")
        .step(&[])
        .end(State::Failed, "1 test still fails");
    e.push((92_000, Event::Best { agent: 1 }));
    e.push((
        92_000,
        Event::JobState {
            job: 1,
            state: State::Done,
            note: "2 of 3 passed".into(),
        },
    ));
    let head = "diff --git a/cart.py b/cart.py\n--- a/cart.py\n+++ b/cart.py\n";
    s.diffs.insert(1, format!("{head}@@ -9,4 +9,4 @@\n     best = 0\n     for minimum, percent in TIERS:\n-        if quantity > minimum:\n+        if quantity >= minimum:\n             best = percent\n"));
    s.diffs.insert(2, format!("{head}@@ -1,7 +1,12 @@\n-# Buy at least `minimum` of one item to get `percent` off.\n-TIERS = [(5, 5), (10, 10), (25, 20)]\n+class Tier(NamedTuple):\n+    at_least: int\n+    percent: int\n+\n+\n+TIERS = [Tier(25, 20), Tier(10, 10), Tier(5, 5)]\n \n \n def percent_off(quantity):\n-    best = 0\n-    for minimum, percent in TIERS:\n-        if quantity > minimum:\n-            best = percent\n-    return best\n+    for tier in TIERS:\n+        if quantity >= tier.at_least:\n+            return tier.percent\n+    return 0\n"));
    s.sorted()
}

const PLACES: [&str; 12] = [
    "users", "orders", "billing", "search", "upload", "login", "teams", "hooks", "export", "audit",
    "tokens", "status",
];

/// `total` agents in three phases, twelve at a time.
pub fn many(total: u64) -> Story {
    let mut s = Story {
        look: 190_000,
        ..Default::default()
    };
    let e = &mut s.events;
    let job = 1;
    let phases = ["Find", "Move", "Review"].map(String::from).to_vec();
    e.push((
        0,
        Event::Job {
            job,
            kind: Kind::Workflow,
            title: "Move every route to the new error type".into(),
            phases,
        },
    ));
    let (find, review) = (total / 5, total / 7);
    let mut seed = 7u64;
    let mut roll = |n: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let mut free = [0.0f64; 12];
    let mut start = 0.0;
    for id in 1..=total {
        let place = PLACES[id as usize % 12];
        let (phase, title) = match id {
            i if i <= find => ("Find", format!("routes/{place}")),
            i if i <= total - review => (
                "Move",
                format!(
                    "{place}/{}.ts",
                    ["list", "get", "create", "update", "remove"][id as usize / 12 % 5]
                ),
            ),
            _ => ("Review", format!("review {place}")),
        };
        if id == find + 1 {
            start = free.iter().fold(0.0, |a: f64, b| a.max(*b));
            free = [start; 12];
        }
        let who = [SONNET, SOL, SONNET, "Codex", "Claude Code"][roll(5) as usize];
        e.push(((start * 1000.0) as u64, agent(id, job, phase, &title, who)));
        if phase == "Review" {
            continue;
        }
        let slot = (0..12)
            .min_by(|&a, &b| free[a].total_cmp(&free[b]))
            .unwrap_or(0);
        let mut p = Part::new(e, id, free[slot] + 0.1);
        let file = format!("src/routes/{title}");
        p.think(3.0 + roll(5) as f64)
            .read(&file)
            .read("src/errors.ts")
            .step(&[]);
        if phase == "Find" {
            p.think(4.0 + roll(12) as f64)
                .say("Five handlers throw strings.")
                .step(&[])
                .end(
                    State::Done,
                    &format!("{} handlers throw strings", 2 + roll(6)),
                );
        } else {
            p.think(8.0 + roll(20) as f64)
                .say("The handler throws a string. It gets a `NotFound` with the id.")
                .edit(&file, 6 + roll(20) as u32, 3 + roll(9) as u32);
            if id % 9 == 4 {
                p.edit("src/errors.ts", 4, 0);
            }
            p.think(5.0 + roll(9) as f64)
                .run(
                    &format!("npx tsc --noEmit {file}"),
                    9.0 + roll(20) as f64,
                    id % 23 != 5,
                    "",
                )
                .step(&[]);
            match id {
                i if i % 23 == 5 => p
                    .say("`ApiError` has no field for the retry time.")
                    .end(State::Failed, "ApiError has no field for the retry time"),
                i if i == find + 9 => {
                    let detail = "The old route answers 200 with an empty list. The new error type has no case for that.".into();
                    let ask = Ask::Choose(
                        ["Keep the empty list", "Answer 404"]
                            .map(String::from)
                            .into_iter()
                            .collect(),
                    );
                    p.add(Event::Question {
                        id: 1,
                        agent: id,
                        text: "What should an empty search return?".into(),
                        detail,
                        ask,
                    })
                }
                _ => p
                    .say("Done, and the types agree.")
                    .step(&[])
                    .end(State::Done, "Types agree"),
            };
        }
        free[slot] = p.now as f64 / 1000.0 + if id == find + 9 { 9e9 } else { 0.4 };
    }
    e.push((
        1000,
        Event::Log {
            job,
            text: "Looking at each folder of routes.".into(),
        },
    ));
    e.push((
        (start * 1000.0) as u64,
        Event::Log {
            job,
            text: format!("{} files to move, twelve at a time.", total - review - find),
        },
    ));
    s.sorted()
}

/// The first crew, asked something with more than one answer.
pub fn several() -> Story {
    let mut s = crew();
    for (_, e) in &mut s.events {
        if let Event::Question {
            id: 1,
            text,
            detail,
            ask,
            ..
        } = e
        {
            *text = "Which old refunds should the tests cover?".into();
            *detail = "The table has three kinds with rounded amounts.".into();
            let choice = |label: &str, about: &str| Choice {
                label: label.into(),
                about: about.into(),
            };
            *ask = Ask::Choose(Choices {
                list: vec![
                    choice("Partial refunds", "412 rows, most of them one cent off"),
                    choice(
                        "Refunds in another currency",
                        "38 rows, with the rate of that day",
                    ),
                    choice(
                        "Refunds before 2024",
                        "stored as text, so they need a parser as well",
                    ),
                ],
                several: true,
                typed: true,
            });
        }
    }
    s
}

/// The first crew, with a comment on finished work that was answered.
pub fn comment() -> Story {
    let mut s = crew();
    let look = s.look;
    s.events.retain(|(t, e)| {
        *t <= look && !matches!(e, Event::Question { .. }) || matches!(e, Event::Seen { .. })
    });
    for agent in 1..=8 {
        s.events.push((look, Event::SeenAgent { agent }));
    }
    let e = &mut s.events;
    let at = look as f64 / 1000.0;
    e.push((
        look,
        Event::Told {
            agent: 3,
            text: "Use the names from the invoice for the totals, please".into(),
        },
    ));
    let mut p = Part::new(e, 3, at + 0.1);
    p.think(4.0)
        .read("src/invoice.rs")
        .edit("src/cart.rs", 9, 9)
        .run("cargo test cart", 3.0, true, "ok")
        .say("The totals are called `net`, `tax` and `gross` now, as on the invoice.")
        .step(&[])
        .end(State::Done, "");
    s.look = p.now + 1000;
    s.sorted()
}

/// The first crew after the program was closed in the middle and opened again.
pub fn cut() -> Story {
    let mut s = crew();
    let look = s.look;
    s.events.retain(|(t, _)| *t < look);
    let id = "cents-4b".into();
    s.events.push((
        0,
        Event::Flow {
            job: 1,
            id,
            from: 1,
        },
    ));
    s.events.push((look, Event::CutOff));
    s.look = look + 1000;
    s.sorted()
}

impl Story {
    fn sorted(mut self) -> Self {
        self.events.sort_by_key(|e| e.0);
        // Other programs work on a plan of the user, and what that costs is not known.
        let mut guests = vec![];
        for (_, e) in &mut self.events {
            match e {
                Event::Agent { agent, who, .. } if ["Claude Code", "Codex"].contains(&&**who) => {
                    guests.push(*agent)
                }
                Event::Spent { agent, dollars, .. } if guests.contains(agent) => *dollars = None,
                _ => {}
            }
        }
        for a in self.after.values_mut() {
            a.sort_by_key(|e| e.0);
        }
        self
    }
    pub fn named(name: &str) -> Option<Story> {
        Some(match name {
            "one" => one(),
            "crew" => crew(),
            "race" => race(),
            "sixty" => many(60),
            "hundred" => many(100),
            "several" => several(),
            "comment" => comment(),
            "cut" => cut(),
            _ => return None,
        })
    }
}
