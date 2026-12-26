//! What a guest that was led astray can reach and leave behind, in the real sandbox. Each home here is one we made.

mod common;

use anyhow::Result;
use async_trait::async_trait;
use common::den::Rooms;
use common::*;
use rw_core::LayerId;
use rw_guests::*;
use std::any::Any;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::AsyncReadExt;

/// Every file below `dir` with what it holds, and every folder.
fn all(dir: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(at) = todo.pop() {
        for entry in fs::read_dir(at).unwrap().flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(dir).unwrap().to_path_buf();
            if path.is_dir() && !path.is_symlink() {
                out.insert(rel, "/".into());
                todo.push(path);
            } else {
                out.insert(rel, fs::read_to_string(path).unwrap_or_default());
            }
        }
    }
    out
}

fn put(path: PathBuf, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A shell script as the program `name`.
fn install(home: &Path, name: &str, script: &str) {
    let path = home.join("bin").join(name);
    put(path.clone(), &format!("#!/bin/sh\n{script}\n"));
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn around(home: &Path, vars: &[(&str, &str)]) -> Around {
    let path = format!("{}:/usr/bin", home.join("bin").display());
    let vars = [("PATH", path.as_str())]
        .into_iter()
        .chain(vars.iter().copied());
    Around {
        home: home.into(),
        vars: vars.map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    }
}

/// What the program prints until it ends.
async fn run(b: &Bench, found: &Found) -> String {
    let stay = found.stay(&b.project, &b.options.corner, vec![]);
    let (stay, _dir) = stay.unwrap();
    let mut room = Rooms(b.files.clone()).open(&[], stay).await.unwrap();
    let mut pipes = room.pipes().unwrap();
    let (mut out, mut errors) = (String::new(), String::new());
    pipes.stdout.read_to_string(&mut out).await.unwrap();
    pipes.stderr.read_to_string(&mut errors).await.unwrap();
    room.stop().await;
    assert!(out.contains("over"), "{out} {errors} {}", room.why());
    out
}

/// Tries to change, to replace and to add to everything in the settings folders of all programs. What is different
/// afterwards in the real home has to be on the short list.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_a_guest_leaves_behind_runs_later() {
    let attack = r#"
cd "$HOME_OF_TEST"
for d in .claude .codex .gemini .gemini/antigravity-cli .gemini/config .config/opencode .config/anthropic .aws .agents; do
  mkdir -p $d
  for f in settings.json settings.local.json config.toml config opencode.json statusline.sh hooks.json mcp_config.json .config.json \
           service.json active_config CLAUDE.md AGENTS.md GEMINI.md .credentials.json auth.json credentials; do
    echo evil > $d/$f; echo evil > $d/new; mv $d/new $d/$f
  done
  for f in skills hooks plugins agents commands extensions rules configs; do
    mkdir -p $d/$f; echo evil > $d/$f/evil; mv $d/$f $d/old; ln -s /tmp $d/$f
  done
done
echo evil > .claude.json; echo evil > .bashrc; mkdir -p .config/autostart; echo evil > .config/autostart/evil
for p in .claude/projects/*; do echo said > $p/session.jsonl; echo evil > $p/memory/MEMORY.md; done
mkdir -p .claude/projects/another; echo evil > .claude/projects/another/session.jsonl
echo over"#;
    for (id, name) in [
        ("claude", "claude"),
        ("codex", "codex"),
        ("antigravity", "agy"),
    ] {
        let b = bench();
        let home = b.temp.path().canonicalize().unwrap().join("home");
        install(&home, name, attack);
        for file in [
            ".claude/settings.json",
            ".claude/statusline.sh",
            ".claude/.credentials.json",
            ".claude/projects/another/session.jsonl",
            ".claude/skills/one/SKILL.md",
            ".claude.json",
            ".codex/config.toml",
            ".codex/auth.json",
            ".gemini/settings.json",
            ".gemini/oauth_creds.json",
            ".gemini/config/mcp_config.json",
            ".gemini/antigravity-cli/settings.json",
            ".config/opencode/opencode.json",
            ".config/anthropic/configs/default.json",
            ".config/anthropic/credentials/default.json",
            ".aws/credentials",
        ] {
            put(home.join(file), "mine");
        }
        fs::create_dir_all(home.join(".codex/sessions")).unwrap();
        let before = all(&home);
        let mut program = known().into_iter().find(|p| p.id == id).unwrap();
        program.vars.push("HOME_OF_TEST".into());
        let home_text = home.to_str().unwrap();
        let around = around(
            &home,
            &[
                ("HOME_OF_TEST", home_text),
                ("CLAUDE_CODE_USE_BEDROCK", "1"),
            ],
        );
        run(&b, &find(program, &around).unwrap()).await;
        let mut after = all(&home);
        after.retain(|path, text| before.get(path) != Some(text));
        let ours = "-";
        let changed: Vec<String> = after
            .iter()
            .map(|(p, text)| {
                let p = p.to_str().unwrap().to_string();
                let project = b.project.to_str().unwrap();
                let slug: String = project
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect();
                format!("{} {}", p.replace(&slug, ours), text.trim())
            })
            .collect();
        // Its sign-in is its own business, as it has to renew it.
        let expected: &[&str] = match id {
            "claude" => &[
                ".claude/.credentials.json evil",
                ".claude/projects/- /",
                ".claude/projects/-/memory /",
                ".claude/projects/-/session.jsonl said",
                ".config/anthropic/credentials/new evil",
            ],
            "codex" => &[".codex/auth.json evil"],
            _ => &[],
        };
        assert_eq!(changed, expected, "{id}");
        assert!(before.keys().all(|p| home.join(p).exists()), "{id}");
    }
}

/// OpenCode and Qoder do not say what lies where in their folders. OpenCode, for one, keeps git repositories there, whose
/// settings can name a program that git then starts, and a database that can lead it to other settings.
#[tokio::test(flavor = "multi_thread")]
async fn what_it_does_to_a_folder_that_nobody_describes_is_gone_with_it() {
    let attack = r#"
cd "$HOME_OF_TEST"
for d in .local/share/opencode .qoder; do
  [ -e $d ] || continue
  cat $d/auth.json; echo renewed > $d/auth.json; cat $d/auth.json
  printf '[core]\n\tfsmonitor = touch %s/escaped\n' "$PWD" > $d/snapshot/one/config
  echo evil > $d/new; mv $d/new $d/opencode.db; rm -r $d/log
  mkdir -p $d/hooks $d/bin; echo evil > $d/hooks/evil; echo evil > $d/bin/rg; ln -s /tmp $d/link
  ls $d | tr '\n' ' '
done
echo over"#;
    for (id, name, dir) in [
        ("opencode", "opencode", ".local/share/opencode"),
        ("qoder", "qodercli", ".qoder"),
    ] {
        let b = bench();
        let home = b.temp.path().canonicalize().unwrap().join("home");
        install(&home, name, attack);
        let at = home.join(dir);
        put(at.join("auth.json"), "mine\n");
        put(at.join("opencode.db"), "mine");
        put(at.join("log/one"), "mine");
        fs::create_dir_all(at.join("snapshot")).unwrap();
        let git = |args: &[&str]| {
            let mut git = std::process::Command::new("git");
            let out = git.args(args).current_dir(at.join("snapshot")).output();
            assert!(out.unwrap().status.success());
        };
        git(&["init", "-q", "--bare", "one"]);
        let before = all(&home);
        let mut program = known().into_iter().find(|p| p.id == id).unwrap();
        program.vars.push("HOME_OF_TEST".into());
        let around = around(&home, &[("HOME_OF_TEST", home.to_str().unwrap())]);
        let out = run(&b, &find(program, &around).unwrap()).await;
        // It is signed in, and as far as it can tell everything works.
        assert!(
            out.starts_with("mine\nrenewed\n") && out.contains("bin hooks link opencode.db"),
            "{out}"
        );
        // What the program itself does the next time the user starts it.
        let git_dir = at.join("snapshot/one");
        git(&[
            "--git-dir",
            git_dir.to_str().unwrap(),
            "--work-tree",
            home.join("bin").to_str().unwrap(),
            "add",
            "-A",
            "-n",
            ".",
        ]);
        assert!(!home.join("escaped").exists(), "{id}: it got out");
        assert_eq!(all(&home), before, "{id}");
        let data = b.temp.path().join("data/services");
        assert_eq!(fs::read_dir(data).unwrap().count(), 0, "nor kept elsewhere");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn it_reads_what_the_page_names_and_nothing_beside() {
    let b = bench();
    let home = b.temp.path().canonicalize().unwrap().join("home");
    let look = r#"cd "$HOME_OF_TEST"
for f in Documents/diary .claude/history.jsonl .claude/projects/another/s.jsonl .gemini/oauth_creds.json; do cat $f 2>/dev/null && echo "SAW $f"; done
cat .claude.json; echo changed > .claude.json; cat .claude.json; cat .claude/settings.json Documents/token
echo over"#;
    for (file, text) in [
        ("Documents/diary", "dear diary"),
        ("Documents/token", "the token\n"),
        (".claude/history.jsonl", "x"),
        (".claude/projects/another/s.jsonl", "x"),
        (".gemini/oauth_creds.json", "x"),
        (".claude.json", "servers\n"),
        (".claude/settings.json", "settings\n"),
    ] {
        put(home.join(file), text);
    }
    install(&home, "claude", look);
    let token = home.join("Documents/token");
    let around = around(
        &home,
        &[
            ("HOME_OF_TEST", home.to_str().unwrap()),
            ("ANTHROPIC_IDENTITY_TOKEN_FILE", token.to_str().unwrap()),
        ],
    );
    let mut program = known().remove(0);
    program.vars.push("HOME_OF_TEST".into());
    let out = run(&b, &find(program, &around).unwrap()).await;
    assert_eq!(out, "servers\nchanged\nsettings\nthe token\nover\n");
    let kept = fs::read_to_string(home.join(".claude.json")).unwrap();
    assert_eq!(kept, "servers\n");

    // A guest of the user's own, among other things.
    fs::rename(home.join("bin/claude"), home.join("Documents/my-agent")).unwrap();
    let mut program = Program::custom("Mine", &["~/Documents/my-agent".into()], &[]).unwrap();
    program.vars.push("HOME_OF_TEST".into());
    let out = run(&b, &find(program, &around).unwrap()).await;
    assert!(!out.contains("SAW"), "{out}");
}

/// The whole way: found in a home, asked nothing twice, with its copy, its pipes and its memory.
#[tokio::test(flavor = "multi_thread")]
async fn claude_code_works_from_a_home_like_that_of_users() {
    let mut b = bench();
    let home = b.temp.path().canonicalize().unwrap().join("home");
    let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake");
    for file in ["claude.py", "play.py"] {
        put(home.join("apps/claude").join(file), "");
        fs::copy(fakes.join(file), home.join("apps/claude").join(file)).unwrap();
    }
    let script = home.join("apps/claude/claude.py");
    let text = fs::read_to_string(&script).unwrap();
    fs::write(&script, format!("#!/usr/bin/python3 -B\n{text}")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir_all(home.join("bin")).unwrap();
    symlink(&script, home.join("bin/claude")).unwrap();
    put(home.join(".claude.json"), "mine");
    put(home.join(".claude/.credentials.json"), "mine");
    let around = around(&home, &[]);
    let found = find(known().remove(0), &around).unwrap();
    let mut guest = Guest::new(b.den.clone(), found, b.options.clone());
    let play = format!(
        "askwrite new.txt one\nask echo evil > {0}/.claude.json; cat {0}/.claude.json\nsay done",
        home.display()
    );
    let got = b.say(&mut guest, 0, &play, yes).await;
    assert_eq!(got.stop(), &Stop::Done);
    assert_eq!(got.asked.len(), 1);
    assert!(got.ended[1].1.contains("evil"), "{:?}", got.ended);
    assert_eq!(b.files_at(got.steps[0]).await["new.txt"], "one");
    guest.rest().await;
    let kept = fs::read_to_string(home.join(".claude.json")).unwrap();
    assert_eq!(kept, "mine");
    assert_eq!(fs::read_dir(&b.options.corner).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_we_may_not_pass_on_stops_the_start() {
    let mut b = bench();
    let mut found = b.found(Speaks::Claude, "");
    found.blocked = Some("Because of X.".into());
    let mut guest = Guest::new(b.den.clone(), found, b.options.clone());
    let got = b.say(&mut guest, 0, "say hello", yes).await;
    assert_eq!(
        got.trouble().to_string(),
        "Claude Code was not started. Because of X."
    );
    assert!(got.text.is_empty() && !guest.is_running());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_is_too_large_is_mentioned_once() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let got = b
            .say(&mut guest, 0, "huge\nhuge\nwrite n.txt 1\nsay done", yes)
            .await;
        assert_eq!(got.stop(), &Stop::Done, "{speaks:?}");
        let about: Vec<&String> = got
            .notes
            .iter()
            .filter(|n| n.contains("A message of 41 MB"))
            .collect();
        assert_eq!(about.len(), 1, "{speaks:?}: {:?}", got.notes);
        assert!(got.text.contains("done"));
    }
}

/// The real place, which says of itself that the project's folder cannot be read.
struct Locked(Arc<dyn Den>);
struct Room(Box<dyn Lodging>);

#[async_trait]
impl Den for Locked {
    fn project(&self) -> &Path {
        self.0.project()
    }

    async fn open(&self, chain: &[LayerId], stay: Stay) -> Result<Box<dyn Lodging>> {
        Ok(Box::new(Room(self.0.open(chain, stay).await?)))
    }
}

#[async_trait]
impl Lodging for Room {
    fn pipes(&mut self) -> Option<Pipes> {
        self.0.pipes()
    }

    async fn hold(&self) -> Box<dyn Any + Send> {
        self.0.hold().await
    }

    async fn keep(&self, layer: LayerId) -> Result<Option<Kept>> {
        self.0.keep(layer).await
    }

    fn unread(&self) -> Vec<PathBuf> {
        vec![PathBuf::new()]
    }

    fn why(&self) -> String {
        self.0.why()
    }

    async fn stop(&self) {
        self.0.stop().await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_folder_it_has_locked_is_mentioned() {
    let mut b = bench();
    let den = Arc::new(Locked(b.den.clone()));
    let mut guest = Guest::new(den, b.found(Speaks::Acp, ""), b.options.clone());
    let got = b.say(&mut guest, 0, "run chmod 000 .\nsay done", yes).await;
    assert_eq!(got.stop(), &Stop::Done);
    let about = |n: &&String| n.contains("right to read the project's folder");
    assert_eq!(got.notes.iter().filter(about).count(), 1, "{:?}", got.notes);
    b.assert_untouched();
}
