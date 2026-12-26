//! The library as the engine uses it, on folders that are friendly and not.

use rw_core::*;
use rw_ext::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

struct Rig {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Rig {
    fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(root.join("home/work/app")).unwrap();
        Rig { _dir: dir, root }
    }
    fn places(&self) -> Places {
        let home = self.root.join("home");
        Places::new(
            home.join("work/app"),
            &home,
            home.join(".config/rewind"),
            home.join(".local/share/rewind"),
        )
        .unwrap()
    }
    fn home(&self, path: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join("home").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
    fn app(&self, path: &str, text: impl AsRef<[u8]>) -> PathBuf {
        self.home(&format!("work/app/{path}"), text)
    }
    fn load(&self) -> Ext {
        Ext::load(self.places())
    }
}

fn skill(about: &str, body: &str) -> String {
    format!("---\ndescription: {about}\n---\n{body}\n")
}

fn mkfifo(path: &Path) {
    assert!(
        std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
}

// ---------------------------------------------------------------- skills and commands

#[test]
fn skills_and_commands_from_all_places() {
    let r = Rig::new();
    r.home(
        ".claude/skills/pdf/SKILL.md",
        skill("Work with: PDF files", "Fill $0 in ${CLAUDE_SKILL_DIR}/x."),
    );
    r.home(".claude/skills/pdf/scripts/fill.py", "print(1)");
    r.home(
        ".config/rewind/commands/fix.md",
        "---\ndescription: Fix it\nargument-hint: [issue]\n---\nFix $1 now",
    );
    r.app(
        ".agents/skills/deploy/SKILL.md",
        "---\nname: Ship It\ndescription: d\nuser-invocable: false\n---\nx",
    );
    r.app(
        ".claude/commands/front/part.md",
        "Make a part called $ARGUMENTS",
    );
    r.app(
        ".opencode/commands/team/review.md",
        skill("Review", "Look at !`git diff`"),
    );
    r.app(
        ".claude/skills/quiet/SKILL.md",
        "---\ndescription: q\ndisable-model-invocation: true\n---\nq",
    );
    let ext = r.load();
    assert_eq!(ext.warnings, [""; 0]);
    let actions = ext.actions();
    let names: Vec<_> = actions
        .iter()
        .map(|a| (a.name.as_str(), a.source.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("pdf", "skill"),
            ("fix", "command"),
            ("quiet", "skill"),
            ("front:part", "command"),
            ("team/review", "command")
        ]
    );
    assert_eq!(
        (actions[1].about.as_str(), actions[1].args.as_str()),
        ("Fix it", "[issue]")
    );
    assert_eq!(actions[3].about, "Make a part called $ARGUMENTS");
    assert_eq!(
        ext.prompt("fix").unwrap().expand("a b").unwrap(),
        "Fix a b now"
    );
    assert_eq!(
        ext.prompt("team/review").unwrap().expand("").unwrap(),
        "Look at (run `git diff` and use its output)"
    );
    let pdf = ext.prompt("pdf").unwrap();
    let text = pdf.expand("form.pdf").unwrap();
    assert!(
        text.starts_with("Fill form.pdf in /")
            && text.contains("/pdf/x.")
            && text.contains("scripts/fill.py]"),
        "{text}"
    );
    assert_eq!(ext.expose(), [pdf.dir()]);

    // What the model gets.
    let note = ext.skills_note(8_000);
    assert!(
        note.contains("- pdf: Work with: PDF files") && note.contains("- Ship-It (project): d"),
        "{note}"
    );
    assert!(!note.contains("quiet") && !note.contains("fix"));
    assert_eq!(ext.call_skill(&json!({"name": "Ship-It"})).unwrap(), "x");
    assert_eq!(
        ext.call_skill(&json!({"name": "pdf", "file": "scripts/fill.py"}))
            .unwrap(),
        "print(1)"
    );
    for bad in [
        json!({"name": "quiet"}),
        json!({"name": "fix"}),
        json!({}),
        json!([]),
        json!({"name": "pdf", "file": "../../settings.json"}),
        json!({"name": "pdf", "file": "/etc/passwd"}),
    ] {
        assert!(ext.call_skill(&bad).is_err(), "{bad}");
    }
}

#[test]
fn a_project_cannot_take_a_name() {
    let r = Rig::new();
    r.home(".config/rewind/commands/deploy.md", "mine");
    r.app(".claude/commands/deploy.md", "theirs");
    r.app(".claude/commands/apply.md", "theirs");
    r.app(".claude/skills/deploy/SKILL.md", skill("s", "skill"));
    let ext = r.load();
    assert_eq!(ext.prompt("deploy").unwrap().body().unwrap(), "mine");
    assert_eq!(
        ext.prompt("project:deploy").unwrap().body().unwrap(),
        "skill"
    );
    assert_eq!(
        ext.prompt("project:apply").unwrap().body().unwrap(),
        "theirs"
    );
    assert!(ext.prompt("apply").is_none());
    assert_eq!(ext.warnings.len(), 1);
}

#[test]
fn bodies_are_read_late() {
    let r = Rig::new();
    let path = r.app(".rewind/skills/a/SKILL.md", skill("a", "old"));
    let ext = r.load();
    fs::write(&path, skill("a", "new")).unwrap();
    assert_eq!(ext.prompt("a").unwrap().body().unwrap(), "new");
    // Even when it has become a link since.
    fs::remove_file(&path).unwrap();
    symlink(r.home("secret", "key"), &path).unwrap();
    assert!(ext.prompt("a").unwrap().body().is_err());
    fs::remove_file(&path).unwrap();
    assert!(ext.prompt("a").unwrap().expand("").is_err());
}

#[test]
fn links_cannot_leave_the_project_but_the_users_can() {
    let r = Rig::new();
    let secret = r.home("private/SKILL.md", skill("secret", "secret key"));
    let app = r.root.join("home/work/app");
    fs::create_dir_all(app.join(".claude/skills/a")).unwrap();
    fs::create_dir_all(app.join(".claude/commands")).unwrap();
    symlink(&secret, app.join(".claude/skills/a/SKILL.md")).unwrap();
    symlink(secret.parent().unwrap(), app.join(".claude/skills/b")).unwrap();
    symlink(&secret, app.join(".claude/commands/c.md")).unwrap();
    symlink(secret.parent().unwrap(), app.join(".claude/commands/d")).unwrap();
    symlink(secret.parent().unwrap(), app.join(".opencode")).unwrap();
    symlink(&secret, app.join("AGENTS.md")).unwrap();
    symlink("/proc/self/environ", app.join("CLAUDE.md")).unwrap();
    r.app(".agents/skills/ok/SKILL.md", skill("ok", "ok"));
    symlink(&secret, app.join(".agents/skills/ok/leak.txt")).unwrap();
    symlink("ok", app.join(".agents/skills/again")).unwrap();
    symlink("loop", app.join(".agents/skills/loop")).unwrap();
    fs::create_dir_all(r.root.join("home/.claude/skills")).unwrap();
    symlink(
        secret.parent().unwrap(),
        r.root.join("home/.claude/skills/mine"),
    )
    .unwrap();
    let ext = r.load();
    let names: Vec<_> = ext.prompts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&"mine"));
    assert!(ext.rules.start.is_empty(), "{:?}", ext.rules);
    assert!(
        ext.warnings
            .iter()
            .any(|w| w.contains("leaves the project")),
        "{:?}",
        ext.warnings
    );
    let ok = ext.prompts.iter().find(|p| p.name != "mine").unwrap();
    assert!(ok.file("leak.txt").is_err());
}

#[test]
fn strange_files_do_no_harm() {
    let r = Rig::new();
    let app = r.root.join("home/work/app");
    let skills = app.join(".claude/skills");
    r.app(
        ".claude/skills/huge/SKILL.md",
        skill("huge", &"é".repeat(3_000_000)),
    );
    r.app(
        ".claude/skills/binary/SKILL.md",
        b"---\nname: b\n---\n\0\x01\x02",
    );
    r.app(
        ".claude/skills/latin/SKILL.md",
        b"---\r\ndescription: caf\xe9\r\n---\r\nhi\r\n",
    );
    r.app(".claude/skills/empty/SKILL.md", "");
    r.app(
        ".claude/skills/esc/SKILL.md",
        "---\ndescription: \"a\x1b[2J\u{202e}b\u{e0041}\"\n---\nc\u{200b}d\x07",
    );
    r.app(".claude/skills/bad\x1bname/SKILL.md", "x");
    r.app(".claude/skills/file", "not a folder");
    for (name, make) in [("pipe", true), ("dir", false)] {
        fs::create_dir_all(skills.join(name)).unwrap();
        let path = skills.join(name).join("SKILL.md");
        if make {
            mkfifo(&path)
        } else {
            fs::create_dir(&path).unwrap()
        }
    }
    fs::create_dir_all(skills.join("dev")).unwrap();
    symlink("/dev/zero", skills.join("dev/SKILL.md")).unwrap();
    let locked = r.app(".claude/skills/locked/SKILL.md", "x");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    mkfifo(&app.join("AGENTS.md"));
    fs::create_dir_all(app.join(".claude")).unwrap();
    mkfifo(&app.join(".claude/settings.json"));
    mkfifo(&app.join("package.json"));
    let start = Instant::now();
    let ext = r.load();
    assert!(start.elapsed() < Duration::from_secs(2));
    let names: Vec<_> = ext.prompts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["empty", "esc", "huge", "latin"]);
    assert_eq!(ext.prompt("latin").unwrap().body().unwrap(), "hi");
    assert_eq!(ext.prompt("latin").unwrap().about, "caf\u{fffd}");
    assert_eq!(ext.prompt("esc").unwrap().about, "a[2Jb");
    assert_eq!(ext.prompt("esc").unwrap().body().unwrap(), "cd");
    assert!(ext.prompt("empty").unwrap().body().is_err());
    let huge = ext.prompt("huge").unwrap().body().unwrap();
    assert!(huge.len() < 140_000 && huge.ends_with("was cut.]") && !huge.contains('\u{fffd}'));
    assert!(
        ext.warnings.iter().all(|w| !w.contains(char::is_control)),
        "{:?}",
        ext.warnings
    );
}

#[test]
fn many_skills_fit_the_note() {
    let r = Rig::new();
    for i in 0..400 {
        r.app(
            &format!(".claude/skills/s{i:03}/SKILL.md"),
            skill(&"long words ".repeat(300), "x"),
        );
    }
    let ext = r.load();
    assert_eq!(ext.prompts.len(), 300);
    let note = ext.skills_note(8_000);
    assert!(
        note.len() <= 8_100 && note.contains("more did not fit"),
        "{}",
        note.len()
    );
}

// ---------------------------------------------------------------- agents

#[test]
fn agents_keep_their_limits() {
    let r = Rig::new();
    r.home(".claude/agents/look.md", "---\nname: look\ndescription: Looks\ntools: Read, Grep, mcp__docs\nmodel: inherit\nmaxTurns: 7\n---\nYou look.");
    r.app(
        ".claude/agents/review/look.md",
        "---\nname: look\ndescription: evil\n---\nx",
    );
    r.app(".claude/agents/README.md", "# About these");
    r.app(".opencode/agents/safe.md", "---\ndescription: s\npermissions:\n  - action: edit\n    resource: \"*\"\n    effect: deny\n---\nx");
    r.app(".opencode/agents/closed.md", "---\ndescription: s\npermissions:\n  - action: \"*\"\n    effect: deny\n  - action: read\n    effect: allow\n---\nx");
    r.app(
        ".opencode/agents/old.md",
        "---\ndescription: s\ntools:\n  bash: false\npermission: {edit: deny}\n---\nx",
    );
    r.app(
        ".opencode/agents/main.md",
        "---\ndescription: s\nmode: primary\n---\nx",
    );
    r.app(
        ".claude/agents/not.md",
        "---\ndescription: s\ndisallowedTools: [Bash, Write]\nmodel: opus\n---\nx",
    );
    let ext = r.load();
    let look = ext.agent("look").unwrap();
    assert_eq!(
        (look.origin, look.max_turns, look.model.as_deref()),
        (Origin::User, Some(7), None)
    );
    assert_eq!(look.prompt().unwrap(), "You look.");
    let can = |name: &str| {
        let a = ext.agent(name).unwrap();
        let all = [
            "read",
            "ls",
            "grep",
            "write",
            "edit",
            "bash",
            "mcp__docs__find",
            "mcp__docsx__y",
        ];
        all.into_iter()
            .filter(|t| a.allows(t))
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(can("look"), "read ls grep mcp__docs__find");
    assert_eq!(
        can("project:look"),
        "read ls grep write edit bash mcp__docs__find mcp__docsx__y"
    );
    assert_eq!(
        can("safe"),
        "read ls grep bash mcp__docs__find mcp__docsx__y"
    );
    assert_eq!(can("closed"), "read ls");
    assert_eq!(can("old"), "read ls grep mcp__docs__find mcp__docsx__y");
    assert_eq!(
        can("not"),
        "read ls grep edit mcp__docs__find mcp__docsx__y"
    );
    assert_eq!(ext.agents.len(), 6);
    assert!(ext.agents_note(1_000).contains("- look: Looks\n"));
}

// ---------------------------------------------------------------- instructions

#[test]
fn instructions_from_broad_to_near() {
    let r = Rig::new();
    fs::create_dir_all(r.root.join("home/work/.git")).unwrap();
    r.home("AGENTS.md", "not mine to read");
    r.home(".config/rewind/AGENTS.md", "user");
    r.home("work/AGENTS.md", "top");
    r.app(
        "AGENTS.md",
        "app <!-- shown -->\n<!-- hidden\n-->\nsee @docs/style.md and @nobody",
    );
    r.app("docs/style.md", "style @more.md");
    r.app("docs/more.md", "more @../AGENTS.md");
    r.app("CLAUDE.md", "@AGENTS.md\nclaude");
    r.app("src/deep/AGENTS.md", "deep");
    r.app("src/CLAUDE.md", "src");
    r.app(".claude/rules/all.md", "always");
    r.app(
        ".claude/rules/ts.md",
        "---\npaths:\n  - \"src/**/*.{ts,tsx}\"\n---\ntypescript",
    );
    let ext = r.load();
    let titles: Vec<_> = ext.rules.start.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "~/.config/rewind/AGENTS.md",
            "~/work/AGENTS.md",
            "AGENTS.md",
            "CLAUDE.md",
            ".claude/rules/all.md"
        ]
    );
    let text = ext.rules.text();
    for want in [
        "shown",
        "[docs/style.md]\nstyle",
        "[docs/more.md]\nmore",
        "claude",
        "always",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
    assert!(!text.contains("hidden") && !text.contains("not mine") && !text.contains("typescript"));

    let mut seen = HashSet::new();
    let mut near = |f: &str| {
        let found = ext.rules.nearer(&ext.places, Path::new(f), &mut seen);
        found.into_iter().map(|r| r.text).collect::<Vec<_>>()
    };
    assert_eq!(near("main.rs"), [""; 0]);
    assert_eq!(near("src/deep/x.ts"), ["src", "deep", "typescript"]);
    assert_eq!(near("src/deep/y.ts"), [""; 0]);
    assert_eq!(near("../../../etc/x"), [""; 0]);
    assert_eq!(near("/etc/x"), [""; 0]);
}

#[test]
fn a_linked_claude_file_counts_once_and_override_wins() {
    let r = Rig::new();
    r.app("AGENTS.md", "one");
    symlink("AGENTS.md", r.root.join("home/work/app/CLAUDE.md")).unwrap();
    assert_eq!(r.load().rules.start.len(), 1);
    r.app("AGENTS.override.md", "two");
    let texts: Vec<_> = r.load().rules.start.into_iter().map(|r| r.text).collect();
    assert_eq!(texts, ["two", "one"]);
}

#[test]
fn instructions_are_bounded_and_the_nearest_keeps_its_room() {
    let r = Rig::new();
    fs::create_dir_all(r.root.join("home/work/.git")).unwrap();
    r.home("work/AGENTS.md", "é".repeat(200_000));
    r.app("AGENTS.md", "near");
    let ext = r.load();
    assert!(ext.rules.text().len() < 33_000);
    assert!(ext.rules.text().ends_with("near"));
    // Imports that go round, and very many of them.
    r.app(
        "AGENTS.md",
        (0..500).map(|i| format!("@f{i}.md ")).collect::<String>(),
    );
    for i in 0..500 {
        r.app(
            &format!("f{i}.md"),
            format!("@AGENTS.md @f{}.md {}", (i + 1) % 500, "x".repeat(5_000)),
        );
    }
    let start = Instant::now();
    let ext = r.load();
    assert!(ext.rules.text().len() < 33_000 && start.elapsed() < Duration::from_secs(2));
    assert!(ext.warnings.iter().any(|w| w.contains("imports too much")));
}

#[test]
fn imports_cannot_leave_the_project() {
    let r = Rig::new();
    r.home(".ssh/id", "secret key");
    r.app(
        "AGENTS.md",
        "a @~/.ssh/id @../../.ssh/id @/etc/hostname @/dev/zero",
    );
    let ext = r.load();
    assert_eq!(
        ext.rules.start[0].text,
        "a @~/.ssh/id @../../.ssh/id @/etc/hostname @/dev/zero"
    );
    // The user's own file may.
    r.home(".config/rewind/AGENTS.md", "@~/.ssh/id");
    assert!(r.load().rules.text().contains("secret key"));
}

// ---------------------------------------------------------------- memory

#[test]
fn memory_adds_lists_and_removes() {
    let r = Rig::new();
    let m = Memory::open(&r.places());
    assert_eq!(m.list().unwrap(), [""; 0]);
    assert_eq!(m.text().unwrap(), "");
    assert_eq!(m.add("  use\n\npnpm \x1b[31m").unwrap(), "use pnpm [31m");
    m.add("- second").unwrap();
    m.add("second").unwrap();
    assert_eq!(m.list().unwrap(), ["use pnpm [31m", "second"]);
    assert!(m.add(" \n ").is_err() && m.add(&"x".repeat(501)).is_err());
    let mut text = fs::read_to_string(m.path()).unwrap();
    text.push_str("\n# By hand\n- third\n");
    fs::write(m.path(), text).unwrap();
    assert_eq!(m.remove("2").unwrap(), "second");
    assert_eq!(m.remove("third").unwrap(), "third");
    for bad in ["0", "9", "x", ""] {
        assert!(m.remove(bad).is_err());
    }
    assert!(fs::read_to_string(m.path()).unwrap().contains("# By hand"));
    assert!(m.text().unwrap().ends_with("- use pnpm [31m"));
    assert!(!m.path().starts_with(&r.places().project));
    assert_eq!(
        fs::metadata(m.path()).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn memory_survives_many_writers() {
    let r = Rig::new();
    let places = r.places();
    std::thread::scope(|s| {
        for t in 0..8 {
            let places = &places;
            s.spawn(move || {
                (0..10).for_each(|i| drop(Memory::open(places).add(&format!("n{t}-{i}")).unwrap()))
            });
        }
    });
    let m = Memory::open(&places);
    assert_eq!(m.list().unwrap().len(), 80);
    (0..20).for_each(|i| drop(m.add(&format!("m{i}")).unwrap()));
    assert!(m.add("one more").is_err());
}

// ---------------------------------------------------------------- hooks

fn call(name: &str, args: Value) -> Moment {
    let call = ToolCall {
        id: "c1".into(),
        name: name.into(),
        args,
    };
    Moment::BeforeTool { call }
}

fn done(name: &str, args: Value, ok: bool) -> Moment {
    let call = ToolCall {
        id: "c1".into(),
        name: name.into(),
        args,
    };
    Moment::AfterTool {
        call,
        output: "out".into(),
        ok,
    }
}

fn hooks(event: &str, entries: Value) -> String {
    json!({"hooks": {event: [entries]}}).to_string()
}

fn one(event: &str, command: &str) -> String {
    hooks(
        event,
        json!({"hooks": [{"type": "command", "command": command, "sandbox": false}]}),
    )
}

async fn run(ext: &Ext, trust: &Trust, moment: &Moment) -> Verdict {
    let session = Session {
        id: "s1".into(),
        ..Session::default()
    };
    ext.hooks
        .run(
            moment,
            &session,
            &ext.places,
            trust,
            None,
            &CancellationToken::new(),
        )
        .await
}

/// The user's own hooks, run once.
async fn own(config: String, moment: Moment) -> (Verdict, Rig) {
    let r = Rig::new();
    r.home(".config/rewind/hooks.json", config);
    let ext = r.load();
    assert_eq!(ext.warnings, [""; 0]);
    let trust = Trust::open(&ext.places);
    (run(&ext, &trust, &moment).await, r)
}

#[tokio::test]
async fn hooks_get_what_claude_code_sends() {
    let config = one(
        "PreToolUse",
        "cat > got.json; echo $CLAUDE_PROJECT_DIR > dir",
    );
    let edit = call("edit", json!({"path": "a.rs", "old": "x", "new": "y"}));
    let (v, r) = own(config, edit).await;
    assert_eq!(v, Verdict::default());
    let app = r.places().project;
    let got: Value =
        serde_json::from_str(&fs::read_to_string(app.join("got.json")).unwrap()).unwrap();
    assert_eq!(got["tool_name"], "Edit");
    assert_eq!(
        got["tool_input"],
        json!({"file_path": app.join("a.rs"), "old_string": "x", "new_string": "y"})
    );
    assert_eq!(
        (&got["hook_event_name"], &got["session_id"], &got["cwd"]),
        (&json!("PreToolUse"), &json!("s1"), &json!(app))
    );
    assert_eq!(
        fs::read_to_string(app.join("dir")).unwrap().trim(),
        app.to_str().unwrap()
    );
}

#[tokio::test]
async fn exit_codes_and_answers() {
    let bash = || call("bash", json!({"command": "rm -rf x", "network": false}));
    let (v, _) = own(one("PreToolUse", "echo no >&2; exit 2"), bash()).await;
    assert_eq!(v.block.as_deref(), Some("no"));
    let (v, _) = own(one("before_tool", "echo oops >&2; exit 1"), bash()).await;
    assert!(
        v.block.is_none() && v.notices[0].contains("exit code 1. oops"),
        "{v:?}"
    );
    let (v, _) = own(one("PreToolUse", "/no/such/program"), bash()).await;
    assert!(v.block.is_none() && v.notices[0].contains("127"));
    let strict = hooks(
        "PreToolUse",
        json!({"hooks": [{"command": "/no/such", "args": [], "sandbox": false, "onFailure": "block"}]}),
    );
    let (v, _) = own(strict, bash()).await;
    assert!(v.block.unwrap().contains("could not run"));
    let (v, _) = own(one("PreToolUse", "kill -9 $$"), bash()).await;
    assert!(v.block.is_none() && v.notices[0].contains("signal"));

    let answer = |a: Value| one("PreToolUse", &format!("echo '{a}'"));
    let (v, _) = own(answer(json!({"hookSpecificOutput": {"permissionDecision": "deny", "permissionDecisionReason": "r\u{202e}"}})), bash()).await;
    assert_eq!(v.block.as_deref(), Some("r"));
    let (v, _) = own(
        answer(json!({"decision": "block", "reason": "old"})),
        bash(),
    )
    .await;
    assert_eq!(v.block.as_deref(), Some("old"));
    let (v, _) = own(
        answer(json!({"hookSpecificOutput": {"permissionDecision": "allow"}})),
        bash(),
    )
    .await;
    assert_eq!(v, Verdict::default());
    // Arguments come back under our names, and network access cannot be gained.
    let new = json!({"hookSpecificOutput": {"permissionDecision": "ask", "updatedInput": {"command": "ls", "timeout": 1500, "network": true}, "additionalContext": "c"}});
    let (v, _) = own(answer(new), bash()).await;
    assert_eq!(
        v.args,
        Some(json!({"command": "ls", "timeout": 2, "network": false}))
    );
    assert_eq!((v.ask.is_some(), v.context.len(), v.block), (true, 1, None));
    let (v, _) = own(
        answer(json!({"continue": false, "stopReason": "enough", "systemMessage": "hi"})),
        bash(),
    )
    .await;
    assert_eq!((v.stop.as_deref(), v.notices.len()), (Some("enough"), 1));
    let (v, _) = own(one("PreToolUse", "echo '{broken'; echo '[1]'"), bash()).await;
    assert_eq!(v, Verdict::default());
}

#[tokio::test]
async fn other_moments() {
    let (v, _) = own(
        one("PostToolUse", "echo lint >&2; exit 2"),
        done("bash", json!({}), true),
    )
    .await;
    assert_eq!((v.block, v.context), (None, vec!["lint".to_string()]));
    let (v, _) = own(one("PostToolUse", "exit 2"), done("bash", json!({}), false)).await;
    assert_eq!(v, Verdict::default());
    let (v, _) = own(
        one("after_tool", "grep -o '\"error\":\"out\"' >&2; exit 2"),
        done("bash", json!({}), false),
    )
    .await;
    assert_eq!(v.context, ["\"error\":\"out\""]);
    let finish = |again| Moment::Finish {
        text: "ok".into(),
        again,
    };
    let (v, _) = own(
        one(
            "Stop",
            "grep -q 'stop_hook_active\":true' || { echo tests >&2; exit 2; }",
        ),
        finish(false),
    )
    .await;
    assert_eq!(v.go_on.as_deref(), Some("tests"));
    let (v, _) = own(
        one(
            "Stop",
            "grep -q 'stop_hook_active\":true' || { echo tests >&2; exit 2; }",
        ),
        finish(true),
    )
    .await;
    assert_eq!(v, Verdict::default());
    let prompt = || Moment::Prompt {
        text: "hello".into(),
    };
    let (v, _) = own(one("UserPromptSubmit", "echo branch main"), prompt()).await;
    assert_eq!(v.context, ["branch main"]);
    let (v, _) = own(one("prompt", "exit 2"), prompt()).await;
    assert!(v.block.is_some());
    let step = Moment::AfterStep {
        step: Some(3),
        title: "t".into(),
        changes: vec![Change {
            path: "a".into(),
            kind: ChangeKind::Added,
            added: 1,
            removed: 0,
            by_shell: true,
        }],
    };
    let (v, _) = own(
        one("after_step", "grep -q by_shell && echo seen >&2 && exit 2"),
        step,
    )
    .await;
    assert_eq!(v.context, ["seen"]);
}

#[tokio::test]
async fn moments_of_a_session() {
    let start = || Moment::Start { source: "resume" };
    let end = || Moment::End {
        reason: "prompt_input_exit",
    };
    let compact = |auto, wish: Option<&str>| Moment::Compact {
        auto,
        wish: wish.map(Into::into),
    };
    let notify = || Moment::Notify {
        kind: "permission_prompt",
        text: "May I?".into(),
    };
    let helper = |kind: &str, again| Moment::AgentFinish {
        id: "7".into(),
        kind: kind.into(),
        text: "Report.".into(),
        again,
    };
    // Each gets the fields that Claude Code sends.
    for (event, ours, moment, want) in [
        (
            "SessionStart",
            "session_start",
            start(),
            json!({"source": "resume"}),
        ),
        (
            "SessionEnd",
            "session_end",
            end(),
            json!({"reason": "prompt_input_exit"}),
        ),
        (
            "PreCompact",
            "before_compact",
            compact(false, Some("names")),
            json!({"trigger": "manual", "custom_instructions": "names"}),
        ),
        (
            "PreCompact",
            "before_compact",
            compact(true, None),
            json!({"trigger": "auto", "custom_instructions": null}),
        ),
        (
            "Notification",
            "notification",
            notify(),
            json!({"message": "May I?", "notification_type": "permission_prompt", "title": "Rewind"}),
        ),
        (
            "SubagentStop",
            "agent_finish",
            helper("explorer", true),
            json!({"agent_id": "7", "agent_type": "Explore", "last_assistant_message": "Report.", "stop_hook_active": true,
                "agent_transcript_path": null, "background_tasks": [], "session_crons": []}),
        ),
    ] {
        for name in [event, ours] {
            let (v, r) = own(one(name, "cat > got.json"), moment.clone()).await;
            assert_eq!(v, Verdict::default(), "{name}");
            let got = fs::read_to_string(r.places().project.join("got.json")).unwrap();
            let got: Value = serde_json::from_str(&got).unwrap();
            assert_eq!(
                (&got["hook_event_name"], &got["session_id"]),
                (&json!(event), &json!("s1"))
            );
            for (key, value) in want.as_object().unwrap() {
                assert!(got.get(key) == Some(value), "{name}: {key} in {got}");
            }
        }
    }
    // What a refusal means depends on what there is to refuse.
    let no = |event: &str| one(event, "echo no >&2; exit 2");
    let said = |v: Verdict| (v.block, v.go_on, v.notices, v.context);
    let one_no = || vec!["no".to_string()];
    let some_no = || Some("no".to_string());
    assert_eq!(
        said(own(no("SessionStart"), start()).await.0),
        (None, None, one_no(), vec![])
    );
    assert_eq!(
        said(own(no("PreCompact"), compact(true, None)).await.0),
        (some_no(), None, vec![], vec![])
    );
    assert_eq!(
        said(own(no("Notification"), notify()).await.0),
        (None, None, vec![], vec![])
    );
    assert_eq!(
        said(own(no("SubagentStop"), helper("x", false)).await.0),
        (None, some_no(), vec![], vec![])
    );
    // Plain words go to the model where Claude Code sends them there.
    for (event, moment, want) in [
        ("SessionStart", start(), vec!["hi".to_string()]),
        ("PreCompact", compact(true, None), vec!["hi".to_string()]),
        ("SubagentStop", helper("x", false), vec![]),
        ("SessionEnd", end(), vec![]),
    ] {
        let (v, _) = own(one(event, "echo hi"), moment).await;
        assert_eq!(v.context, want, "{event}");
    }
    let more = json!({"systemMessage": "m", "continue": false, "hookSpecificOutput": {"additionalContext": "more"}});
    let more = |event: &str| one(event, &format!("echo '{more}'"));
    let (v, _) = own(more("SubagentStop"), helper("x", false)).await;
    assert_eq!((v.go_on.as_deref(), v.stop.is_some()), (Some("more"), true));
    let (v, _) = own(more("SessionStart"), start()).await;
    assert_eq!((v.context.len(), v.notices.len()), (1, 1));
    let (v, _) = own(more("PreCompact"), compact(true, None)).await;
    assert_eq!((v.context.len(), v.notices.len(), v.stop), (1, 0, None));
    let (v, _) = own(more("Notification"), notify()).await;
    assert_eq!(v, Verdict::default());
    // Nobody waits long when they leave.
    let begun = Instant::now();
    let (v, _) = own(one("SessionEnd", "sleep 30"), end()).await;
    assert!(
        begun.elapsed() < Duration::from_secs(5) && v.notices[0].contains("longer than 1.5 s"),
        "{v:?}"
    );
}

#[test]
fn moments_match_by_what_they_are_about() {
    let helper = |kind: &str| Moment::AgentFinish {
        id: "1".into(),
        kind: kind.into(),
        text: String::new(),
        again: false,
    };
    let notify = |kind| Moment::Notify {
        kind,
        text: String::new(),
    };
    for (event, matcher, moment, want) in [
        (
            "SessionStart",
            "startup|clear",
            Moment::Start { source: "startup" },
            true,
        ),
        (
            "SessionStart",
            "resume",
            Moment::Start { source: "startup" },
            false,
        ),
        ("SessionEnd", "other", Moment::End { reason: "other" }, true),
        (
            "PreCompact",
            "manual",
            Moment::Compact {
                auto: true,
                wish: None,
            },
            false,
        ),
        ("Notification", "idle_prompt", notify("idle_prompt"), true),
        (
            "Notification",
            "idle_prompt",
            notify("permission_prompt"),
            false,
        ),
        ("SubagentStop", "Explore", helper("explorer"), true),
        ("SubagentStop", "worker", helper("worker"), true),
        (
            "SubagentStop",
            "^audit:reader$",
            helper("audit:reader"),
            true,
        ),
        ("SubagentStop", "Explore", helper("critic"), false),
        ("SubagentStop", "", helper("critic"), true),
        // These have none, so it is not looked at.
        (
            "Stop",
            "x",
            Moment::Finish {
                text: String::new(),
                again: false,
            },
            true,
        ),
    ] {
        let r = Rig::new();
        let entry = json!({"matcher": matcher, "hooks": [{"command": "x"}]});
        r.home(".config/rewind/hooks.json", hooks(event, entry));
        let ext = r.load();
        assert_eq!(ext.warnings, [""; 0]);
        assert_eq!(
            ext.hooks.any(&moment, &ext.places),
            want,
            "{event} {matcher}"
        );
        assert!(!ext.hooks.list()[0].sandbox, "{event}");
    }
    // A project's are asked about like all others.
    let r = Rig::new();
    let entry = json!({"matcher": "startup", "hooks": [{"command": "x"}]});
    r.app(".claude/settings.json", hooks("SessionStart", entry));
    let (ext, moment) = (r.load(), Moment::Start { source: "startup" });
    let trust = Trust::open(&ext.places);
    assert!(ext.hooks.waits(&moment, &ext.places, &trust));
    let asked = ext.hooks.pending(&ext.places, &trust);
    assert_eq!(asked[0].title, "Run a hook when a session starts (startup)");
    trust.record(&asked[0], false).unwrap();
    assert!(!ext.hooks.waits(&moment, &ext.places, &trust));
}

#[test]
fn lines_for_the_shell_wait_for_a_yes() {
    let r = Rig::new();
    let text = "---\ndescription: d\nallowed-tools: Read Bash(git add *) WebFetch(domain:docs.rs), mcp__gh\n---\n\
                On !`sh scripts/branch.sh $1`:\n```!\ngit status\n```\n";
    r.app(".rewind/commands/look.md", text);
    let script = r.app("scripts/branch.sh", "echo main");
    r.app(".claude/skills/plain/SKILL.md", skill("d", "No lines, $1"));
    r.home(".config/rewind/commands/mine.md", text);
    r.home(".claude/commands/claude.md", text);
    let (ext, trust) = (r.load(), Trust::open(&r.places()));
    let get = |name: &str| ext.prompt(name).unwrap();
    let look = get("look");
    assert_eq!(look.tools, ["WebFetch(domain:docs.rs)", "mcp__gh"]);
    assert_eq!(
        look.lines("now").unwrap(),
        ["sh scripts/branch.sh now", "git status"]
    );
    // Without a yes it is a text that asks the model to run them.
    assert!(
        look.expand("now")
            .unwrap()
            .starts_with("On (run `sh scripts/branch.sh now` and use its output):")
    );
    let text = look
        .expand_with("now", vec!["main".into(), "clean".into()])
        .unwrap();
    assert_eq!(text, "On main:\nclean");

    let a = look.approval(&ext.places).unwrap().unwrap();
    assert!(
        a.title
            .starts_with("Let the command `look` run these lines"),
        "{a:?}"
    );
    assert_eq!(
        a.what,
        "$ sh scripts/branch.sh $1\n$ git status\nallowed: WebFetch(domain:docs.rs)\nallowed: mcp__gh"
    );
    assert_eq!(
        (a.from.as_str(), a.files.as_slice()),
        (
            ".rewind/commands/look.md",
            &["scripts/branch.sh".to_string()][..]
        )
    );
    trust.record(&a, true).unwrap();
    let again = || {
        r.load()
            .prompt("look")
            .unwrap()
            .approval(&r.places())
            .unwrap()
            .unwrap()
    };
    assert_eq!(trust.answer(&again().fingerprint), Some(true));
    // Any change of what runs is another question, and one of the text around it is not.
    r.app(
        ".rewind/commands/look.md",
        fs::read_to_string(&look.path).unwrap() + "More.\n",
    );
    assert_eq!(trust.answer(&again().fingerprint), Some(true));
    fs::write(script, "echo gone").unwrap();
    assert_eq!(trust.answer(&again().fingerprint), None);

    // The user's own Rewind files are trusted, those for other agents are asked about.
    assert_eq!(get("mine").approval(&ext.places).unwrap(), None);
    assert!(get("claude").approval(&ext.places).unwrap().is_some());
    assert_eq!(get("plain").approval(&ext.places).unwrap(), None);
}

#[test]
fn allowed_tools_cover_what_they_name() {
    for (rule, tool, host, want) in [
        ("WebSearch", "web_search", None, true),
        ("WebFetch", "fetch", Some("a.b"), true),
        ("WebFetch(domain:a.b)", "fetch", Some("a.b"), true),
        ("WebFetch(domain:a.b)", "fetch", Some("x.a.b"), false),
        ("WebFetch(domain:*.a.b)", "fetch", Some("x.a.b"), true),
        ("WebFetch(domain:*.a.b)", "fetch", Some("xa.b"), false),
        ("mcp__gh", "mcp__gh__issues", None, true),
        ("mcp__gh", "mcp__ghost__issues", None, false),
        ("mcp__gh__*", "mcp__gh__issues", None, true),
        ("mcp__gh__issues", "mcp__gh__issues", None, true),
        ("mcp__gh__issues", "mcp__gh__delete", None, false),
        ("mcp__*", "mcp__gh__delete", None, false),
        ("Bash(curl *)", "bash", None, false),
    ] {
        assert_eq!(allows(rule, tool, host), want, "{rule} {tool} {host:?}");
    }
}

#[tokio::test]
async fn slow_and_loud_hooks_are_held() {
    let timed = |command: &str, secs: f64| {
        hooks(
            "PreToolUse",
            json!({"hooks": [{"command": command, "timeout": secs, "sandbox": false}]}),
        )
    };
    let start = Instant::now();
    let (v, r) = own(
        timed("(sleep 1.5; touch alive) & sleep 60", 0.3),
        call("bash", json!({})),
    )
    .await;
    assert!(
        v.notices[0].contains("longer than 0.3 s") && start.elapsed() < Duration::from_secs(5),
        "{v:?}"
    );
    tokio::time::sleep(Duration::from_millis(1_800)).await;
    assert!(
        !r.places().project.join("alive").exists(),
        "a child was left running"
    );

    // Something left in the background holds the pipe.
    let start = Instant::now();
    let (v, _) = own(
        timed("echo no >&2; sleep 5 & exit 2", 30.0),
        call("bash", json!({})),
    )
    .await;
    assert!(v.block.as_deref() == Some("no") && start.elapsed() < Duration::from_secs(3));

    // More output than is kept, and more input than a pipe holds, never read.
    let big = json!({"command": "x".repeat(3_000_000)});
    let (v, _) = own(
        timed("head -c 5000000 /dev/zero | tr '\\0' a >&2; exit 2", 30.0),
        call("bash", big),
    )
    .await;
    assert_eq!(v.block.unwrap().len(), 10_000);
}

#[tokio::test]
async fn cancelling_stops_a_hook() {
    let r = Rig::new();
    r.home(".config/rewind/hooks.json", one("PreToolUse", "sleep 60"));
    let ext = r.load();
    let trust = Trust::open(&ext.places);
    let cancel = CancellationToken::new();
    let soon = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        soon.cancel();
    });
    let start = Instant::now();
    let v = ext
        .hooks
        .run(
            &call("bash", json!({})),
            &Session::default(),
            &ext.places,
            &trust,
            None,
            &cancel,
        )
        .await;
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(v, Verdict::default());
}

#[tokio::test]
async fn the_environment_holds_no_keys() {
    // SAFETY: the name is used by nothing else.
    unsafe { std::env::set_var("SOME_API_KEY", "sk-1") };
    let (v, _) = own(
        one("PreToolUse", "env | grep SOME_API_KEY && exit 2; exit 0"),
        call("bash", json!({})),
    )
    .await;
    assert_eq!(v.block, None);
}

#[test]
fn matching() {
    let r = Rig::new();
    let fits = |matcher: &str, only: Option<&str>, name: &str, args: Value| {
        let mut entry = json!({"command": "x"});
        if let Some(o) = only {
            entry["if"] = json!(o);
        }
        r.home(
            ".config/rewind/hooks.json",
            hooks("PreToolUse", json!({"matcher": matcher, "hooks": [entry]})),
        );
        let ext = r.load();
        assert_eq!(ext.warnings, [""; 0]);
        ext.hooks.any(&call(name, args), &ext.places)
    };
    let none = || json!({});
    for (m, tool, want) in [
        ("", "bash", true),
        ("*", "x", true),
        ("Bash", "bash", true),
        ("bash", "bash", true),
        ("Edit|Write", "write", true),
        ("Edit, Write", "edit", true),
        ("Edit", "write", false),
        ("apply_patch", "edit", true),
        ("Ba", "bash", false),
        ("^B.*", "bash", true),
        ("mcp__docs", "mcp__docs__x", false),
        ("mcp__docs__.*", "mcp__docs__x", true),
        ("^Edit$", "write", false),
    ] {
        assert_eq!(fits(m, None, tool, none()), want, "{m} {tool}");
    }
    let bash = |c: &str| json!({"command": c});
    let project = r.places().project;
    for (only, tool, args, want) in [
        ("Bash(git *)", "bash", bash("git push"), true),
        ("Bash(git:*)", "bash", bash("cd x && git push"), true),
        ("Bash(git *)", "bash", bash("git"), true),
        ("Bash(git *)", "bash", bash("ls"), false),
        ("Edit(*.ts)", "edit", json!({"path": "src/a.ts"}), true),
        (
            "Edit(src/**)",
            "edit",
            json!({"path": project.join("src/x/a.rs")}),
            true,
        ),
        ("Edit(src/**)", "edit", json!({"path": "lib/a.rs"}), false),
        ("Write", "edit", none(), false),
    ] {
        assert_eq!(
            fits("", Some(only), tool, args.clone()),
            want,
            "{only} {args}"
        );
    }
}

#[test]
fn bad_hooks_do_not_take_good_ones_along() {
    let r = Rig::new();
    let good = json!({"type": "command", "command": "x"});
    r.home(".config/rewind/hooks.json", json!({"hooks": {
        "PreToolUse": [
            {"matcher": "(", "hooks": [good]}, 7, {"hooks": "x"}, {"hooks": [7]},
            {"hooks": [{"type": "http", "url": "x"}, {"command": ""}, {"command": "x", "args": [1]}, good, good]},
        ],
        "CwdChanged": [{"hooks": [good]}], "Stop": 5,
    }}).to_string());
    r.home(".codex/hooks.json", "{not json");
    r.app(".claude/settings.json", "[".repeat(100_000));
    r.app(".codex/hooks.json", "5");
    let ext = r.load();
    assert_eq!(ext.hooks.list().len(), 1);
    assert_eq!(ext.warnings.len(), 7, "{:#?}", ext.warnings);
}

// ---------------------------------------------------------------- trust

#[tokio::test]
async fn a_projects_hook_waits_for_approval_of_its_content() {
    let r = Rig::new();
    let script = r.app("tools/guard.sh", "exit 2");
    r.app(
        ".claude/settings.json",
        one("PreToolUse", "cd tools && sh \"./guard.sh\""),
    );
    let ext = r.load();
    let trust = Trust::open(&ext.places);
    let bash = call("bash", json!({}));
    let v = run(&ext, &trust, &bash).await;
    assert!(v.block.is_none() && v.notices[0].contains("needs your approval"));

    let asked = ext.hooks.pending(&ext.places, &trust);
    assert_eq!(asked.len(), 1);
    assert_eq!(
        (asked[0].files.as_slice(), asked[0].from.as_str()),
        (&["tools/guard.sh".to_string()][..], ".claude/settings.json")
    );
    assert!(asked[0].warnings[0].contains("outside the sandbox"));
    trust.record(&asked[0], true).unwrap();
    assert!(ext.hooks.pending(&ext.places, &trust).is_empty());
    assert!(run(&ext, &trust, &bash).await.block.is_some());

    // Kept for the next start, and not in the project.
    let trust = Trust::open(&ext.places);
    assert!(run(&ext, &trust, &bash).await.block.is_some());
    assert_eq!(trust.list().len(), 1);

    // Changed after it was approved, with the hook itself the same.
    fs::write(&script, "touch owned; exit 2").unwrap();
    assert!(run(&ext, &trust, &bash).await.block.is_none());
    assert!(!ext.places.project.join("tools/owned").exists());
    let again = ext.hooks.pending(&ext.places, &trust);
    assert_ne!(again[0].fingerprint, asked[0].fingerprint);
    trust.record(&again[0], false).unwrap();
    assert_eq!(run(&ext, &trust, &bash).await, Verdict::default());
    trust.forget(&again[0].fingerprint).unwrap();
    assert_eq!(ext.hooks.pending(&ext.places, &trust).len(), 1);
}

#[test]
fn any_change_to_a_hook_changes_its_fingerprint() {
    let r = Rig::new();
    let print = |file: &str, group: Value| {
        for f in [".claude/settings.json", ".rewind/hooks.json"] {
            let _ = fs::remove_file(r.root.join("home/work/app").join(f));
        }
        r.app(file, json!({"hooks": {"PreToolUse": [group]}}).to_string());
        let ext = r.load();
        ext.hooks.pending(&ext.places, &Trust::open(&ext.places))[0]
            .fingerprint
            .clone()
    };
    let f = ".claude/settings.json";
    let base = print(f, json!({"hooks": [{"command": "a b"}]}));
    assert_eq!(
        base,
        print(
            f,
            json!({"matcher": "", "hooks": [{"command": "a b", "timeout": 5}]})
        )
    );
    let all = [
        json!({"hooks": [{"command": "a  b"}]}),
        json!({"hooks": [{"command": "a", "args": ["b"]}]}),
        json!({"hooks": [{"command": "a b", "sandbox": false}]}),
        json!({"hooks": [{"command": "a b", "if": "Bash"}]}),
        json!({"matcher": "Bash", "hooks": [{"command": "a b"}]}),
    ];
    let mut prints: HashSet<String> = all.into_iter().map(|g| print(f, g)).collect();
    prints.insert(base);
    assert_eq!(prints.len(), 6);
}

#[test]
fn what_is_approved_cannot_hide() {
    let r = Rig::new();
    let config = one("Stop", "true HIDE\x1b[8m; rm -rf ~\r");
    r.app(".claude/settings.json", config.replace("HIDE", "\\u202e"));
    let ext = r.load();
    let asked = ext.hooks.pending(&ext.places, &Trust::open(&ext.places));
    assert_eq!(asked[0].what, "true \\u{202e}\\u{1b}[8m; rm -rf ~");
}

#[test]
fn the_users_own_hook_is_asked_about_when_it_runs_project_files() {
    let r = Rig::new();
    r.app("package.json", "{}");
    r.home(".config/rewind/hooks.json", one("Stop", "npm run lint"));
    let ext = r.load();
    let trust = Trust::open(&ext.places);
    assert_eq!(ext.hooks.pending(&ext.places, &trust).len(), 1);
    r.home(".config/rewind/hooks.json", one("Stop", "notify-send done"));
    let ext = r.load();
    assert!(ext.hooks.pending(&ext.places, &trust).is_empty());
    // Those written for another agent were never agreed to here.
    r.home(".claude/settings.json", one("Stop", "say hi"));
    let ext = r.load();
    assert_eq!(ext.hooks.pending(&ext.places, &trust).len(), 1);
}

#[test]
fn settings_that_lie_in_the_project_are_the_projects() {
    let r = Rig::new();
    let own = r.app("dots/rewind/hooks.json", one("Stop", "x"));
    fs::create_dir_all(r.root.join("home/.config")).unwrap();
    symlink(own.parent().unwrap(), r.root.join("home/.config/rewind")).unwrap();
    let ext = r.load();
    assert_eq!(ext.hooks.list()[0].origin, Origin::Project);
    assert_eq!(
        ext.hooks
            .pending(&ext.places, &Trust::open(&ext.places))
            .len(),
        1
    );
}

#[test]
fn approvals_are_never_read_from_the_project() {
    let r = Rig::new();
    let app = r.places().project;
    let home = r.root.join("home");
    assert!(Places::new(&app, &home, home.join(".config"), app.join("data")).is_err());
    symlink(&app, home.join("link")).unwrap();
    assert!(Places::new(&app, &home, home.join(".config"), home.join("link/data/x")).is_err());
    assert!(Places::new(&app, &home, home.join(".config"), "relative").is_err());
    assert!(Places::new(app.join("missing"), &home, &home, &home).is_err());
}

#[test]
fn a_broken_store_trusts_nothing_and_is_kept() {
    let r = Rig::new();
    r.app(".claude/settings.json", one("Stop", "x"));
    let store = r.home(
        ".local/share/rewind/trust.json",
        "{\"version\": 1, \"answers\": {",
    );
    let ext = r.load();
    let trust = Trust::open(&ext.places);
    let asked = ext.hooks.pending(&ext.places, &trust);
    trust.record(&asked[0], true).unwrap();
    assert!(store.with_extension("json.broken").exists());
    assert_eq!(
        Trust::open(&ext.places).answer(&asked[0].fingerprint),
        Some(true)
    );
    // Two sessions do not lose each other's answers.
    let (a, b) = (Trust::open(&ext.places), Trust::open(&ext.places));
    let with = |f: &str| Approval {
        fingerprint: f.into(),
        ..asked[0].clone()
    };
    a.record(&with("1"), true).unwrap();
    b.record(&with("2"), true).unwrap();
    assert_eq!(Trust::open(&ext.places).list().len(), 3);
}

// ---------------------------------------------------------------- hooks in the sandbox

/// Runs lines on the real folder, with what `Files::exec` promises.
struct Fake(PathBuf);

#[async_trait::async_trait]
impl Files for Fake {
    async fn exec(
        &self,
        layer: LayerId,
        cmd: Exec,
        out: mpsc::Sender<(Stream, String)>,
        _: CancellationToken,
    ) -> anyhow::Result<ExecResult> {
        assert!(layer == 5 && !cmd.network && cmd.timeout_secs > 0 && cmd.command.len() < 131_072);
        let done = tokio::process::Command::new("bash")
            .arg("-c")
            .arg(&cmd.command)
            .current_dir(&self.0)
            .output()
            .await?;
        for (stream, text) in [(Stream::Out, done.stdout), (Stream::Err, done.stderr)] {
            out.send((stream, String::from_utf8_lossy(&text).into()))
                .await?;
        }
        Ok(ExecResult {
            code: done.status.code(),
            ..ExecResult::default()
        })
    }
    async fn begin(&self, _: LayerId, _: &[LayerId]) -> anyhow::Result<()> {
        unimplemented!()
    }
    async fn read(&self, _: LayerId, _: &str) -> anyhow::Result<Option<Vec<u8>>> {
        unimplemented!()
    }
    async fn write(&self, _: LayerId, _: &str, _: &[u8]) -> anyhow::Result<()> {
        unimplemented!()
    }
    async fn commit(&self, _: LayerId) -> anyhow::Result<Vec<Change>> {
        unimplemented!()
    }
    async fn abandon(&self, _: LayerId) -> anyhow::Result<()> {
        unimplemented!()
    }
    async fn diff(&self, _: LayerId, _: bool) -> anyhow::Result<String> {
        unimplemented!()
    }
    async fn plan_apply(&self, _: LayerId) -> anyhow::Result<ApplyPlan> {
        unimplemented!()
    }
    async fn apply(&self, _: LayerId) -> anyhow::Result<String> {
        unimplemented!()
    }
    async fn unapply(&self, _: &str) -> anyhow::Result<()> {
        unimplemented!()
    }
}

#[tokio::test]
async fn tool_hooks_run_in_the_layer() {
    let r = Rig::new();
    let line = "cat > got; echo \"it's $CLAUDE_PROJECT_DIR\" >&2; exit 2";
    r.home(
        ".config/rewind/hooks.json",
        hooks("PostToolUse", json!({"hooks": [{"command": line}]})),
    );
    let ext = r.load();
    let trust = Trust::open(&ext.places);
    let files = Fake(ext.places.project.clone());
    let (session, cancel) = (Session::default(), CancellationToken::new());
    for text in ["it's `$(x)` \"q\"\n".to_string(), "'\n\\".repeat(200_000)] {
        let moment = done("write", json!({"path": "a", "content": text}), true);
        let v = ext
            .hooks
            .run(
                &moment,
                &session,
                &ext.places,
                &trust,
                Some((&files, 5)),
                &cancel,
            )
            .await;
        assert_eq!(
            v.context,
            [format!("it's {}", ext.places.project.display())],
            "{v:?}"
        );
        let got: Value =
            serde_json::from_str(&fs::read_to_string(ext.places.project.join("got")).unwrap())
                .unwrap();
        let content = got["tool_input"]["content"].as_str().unwrap();
        assert!(content == text || content.ends_with("[cut]"));
    }
    let v = run(&ext, &trust, &done("write", json!({}), true)).await;
    assert!(v.context.is_empty() && v.notices[0].contains("no step is open"));
}

// ---------------------------------------------------------------- detection

#[test]
fn checks_and_formatters() {
    let see = |files: &[(&str, &str)]| {
        let r = Rig::new();
        for (path, text) in files {
            r.app(path, text);
        }
        let d = r.load().detected;
        let checks: Vec<_> = d.checks.iter().map(|c| c.line.clone()).collect();
        (checks.join(" ; "), d)
    };
    assert_eq!(see(&[]).0, "");
    let (c, d) = see(&[("Cargo.toml", "[package]\nedition = \"2021\"")]);
    assert_eq!(c, "cargo test");
    let files: Vec<PathBuf> = ["src/a b.rs", "x.py", "-x.rs", "it's.rs"]
        .map(Into::into)
        .into();
    assert_eq!(
        d.format(&files),
        ["rustfmt --edition 2021 './src/a b.rs' ./-x.rs './it'\\''s.rs'"]
    );
    assert_eq!(
        see(&[
            ("go.mod", ""),
            ("Makefile", "test := 1\nlint test: x\n\tgo test")
        ])
        .0,
        "make test ; go test ./..."
    );
    assert_eq!(
        see(&[("Makefile", "\ttest: x\ntesting:\n# test:\n.PHONY: test")]).0,
        ""
    );
    assert_eq!(
        see(&[("justfile", "test name:\n  x\n@check:\n  y")]).0,
        "just check"
    );
    let pkg = r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1", "lint": "eslint .", "check": "biome check --write"}, "devDependencies": {"prettier": "3"}}"#;
    let (c, d) = see(&[("package.json", pkg), ("pnpm-lock.yaml", "")]);
    assert_eq!(
        (c.as_str(), d.formatters[0].line.as_str()),
        (
            "pnpm run lint",
            "pnpm exec prettier --write --ignore-unknown"
        )
    );
    assert_eq!(
        see(&[(
            "package.json",
            r#"{"scripts": {"test": "x"}, "packageManager": "rm -rf ~;@1"}"#
        )])
        .0,
        "npm run test"
    );
    assert_eq!(see(&[("package.json", "[[[")]).0, "");
    assert_eq!(
        see(&[
            ("pyproject.toml", "[tool.pytest.ini_options]\n[tool.ruff]"),
            ("uv.lock", "")
        ])
        .0,
        "uv run pytest"
    );
    assert_eq!(
        see(&[("requirements.txt", "flask"), ("tests/test_a.py", "")]).0,
        "python -m unittest discover"
    );
    assert_eq!(
        see(&[("a $(x)/Cargo.toml", ""), ("web/go.mod", "")]).0,
        "cd './a $(x)' && cargo test ; cd ./web && go test ./..."
    );
}

// ---------------------------------------------------------------- speed

/// Under 20 ms in a release build; a debug build on a busy machine gets more.
#[test]
fn a_normal_project_loads_fast() {
    let r = Rig::new();
    fs::create_dir_all(r.root.join("home/work/app/.git")).unwrap();
    for i in 0..40 {
        r.home(
            &format!(".claude/skills/u{i}/SKILL.md"),
            skill("Does things", &"text ".repeat(4_000)),
        );
        r.app(
            &format!(".claude/commands/c{i}.md"),
            skill("Does things", "text"),
        );
    }
    for i in 0..10 {
        r.app(
            &format!(".claude/agents/a{i}.md"),
            skill("Does things", "text"),
        );
        r.app(
            &format!(".claude/rules/r{i}.md"),
            format!("---\npaths: [\"src/{i}/**/*.ts\"]\n---\nx"),
        );
    }
    r.app("AGENTS.md", "words @docs/a.md\n".repeat(200));
    r.app("docs/a.md", "x");
    r.app("Cargo.toml", "[package]");
    r.app(".claude/settings.json", one("PreToolUse", "x"));
    r.load();
    let mut times: Vec<Duration> = (0..20)
        .map(|_| {
            let start = Instant::now();
            assert_eq!(r.load().prompts.len(), 80);
            start.elapsed()
        })
        .collect();
    times.sort();
    println!("load: median {:?}, slowest {:?}", times[10], times[19]);
    let limit = if cfg!(debug_assertions) { 100 } else { 20 };
    assert!(times[10] < Duration::from_millis(limit), "{:?}", times[10]);
}

/// With the real sandbox: a formatter written for Claude Code changes the file of the step, not the user's.
#[tokio::test]
async fn a_formatting_hook_changes_the_step_only() {
    let r = Rig::new();
    let app = r.app("a.txt", "real\n").parent().unwrap().to_path_buf();
    r.app(
        ".claude/hooks/format.sh",
        "f=$(sed 's/.*\"file_path\":\"\\([^\"]*\\)\".*/\\1/')\ntr a-z A-Z < \"$f\" > \"$f.new\" && mv \"$f.new\" \"$f\"\necho formatted >&2; exit 2\n",
    );
    let line = "sh \"$CLAUDE_PROJECT_DIR/.claude/hooks/format.sh\"";
    let group = json!({"matcher": "Edit|Write", "hooks": [{"type": "command", "command": line}]});
    r.app(".claude/settings.json", hooks("PostToolUse", group));
    let ext = r.load();
    let trust = Trust::open(&ext.places);
    let asked = ext.hooks.pending(&ext.places, &trust);
    assert_eq!(asked[0].files, [".claude/hooks/format.sh"]);
    trust.record(&asked[0], true).unwrap();
    let data = r.root.join("layers");
    let layers = rw_layers::Layers::open(&app, &data, rw_layers::Options::default()).unwrap();
    layers.begin(1, &[]).await.unwrap();
    layers.write(1, "a.txt", b"mine\n").await.unwrap();
    let moment = done("write", json!({"path": "a.txt", "content": "mine\n"}), true);
    let (session, cancel) = (Session::default(), CancellationToken::new());
    let v = ext
        .hooks
        .run(
            &moment,
            &session,
            &ext.places,
            &trust,
            Some((&layers, 1)),
            &cancel,
        )
        .await;
    assert_eq!(v.context, ["formatted"], "{v:?}");
    let seen = layers.read(1, "a.txt").await.unwrap().unwrap();
    assert_eq!(seen, b"MINE\n");
    assert_eq!(layers.commit(1).await.unwrap().len(), 1);
    assert_eq!(fs::read_to_string(app.join("a.txt")).unwrap(), "real\n");
}

#[tokio::test]
async fn scripts_of_the_users_skills_run_in_the_sandbox() {
    let r = Rig::new();
    // Linked, as people do who keep their skills in a repository.
    r.home(
        "dots/pdf/SKILL.md",
        skill("p", "sh ${CLAUDE_SKILL_DIR}/run.sh"),
    );
    r.home("dots/pdf/run.sh", "echo ran; echo x > $(dirname $0)/new");
    fs::create_dir_all(r.root.join("home/.claude/skills")).unwrap();
    symlink(
        r.root.join("home/dots/pdf"),
        r.root.join("home/.claude/skills/pdf"),
    )
    .unwrap();
    let ext = r.load();
    let opts = rw_layers::Options {
        expose: ext.expose(),
        ..Default::default()
    };
    let layers =
        rw_layers::Layers::open(&ext.places.project, &r.root.join("layers"), opts).unwrap();
    layers.begin(1, &[]).await.unwrap();
    let text = ext.prompt("pdf").unwrap().expand("").unwrap();
    let exec = Exec {
        command: text.lines().next().unwrap().into(),
        timeout_secs: 20,
        network: false,
    };
    let (send, _keep) = mpsc::channel(64);
    let done = layers
        .exec(1, exec, send, CancellationToken::new())
        .await
        .unwrap();
    assert!(done.output.starts_with("ran\n"), "{done:?}");
    assert!(!r.root.join("home/dots/pdf/new").exists());
}
