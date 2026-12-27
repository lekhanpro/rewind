//! Secrets in files and output stay out of what the model gets, and the work still comes out right.

mod common;

use common::*;
use rw_core::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const DONE: RunState = RunState::Done { passed: None };
/// Not at all easy on quotes and patterns.
const PASSWORD: &str = "p$w'0r\"d\\+x9";
const LINE: &str = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";
const LINE2: &str = "x9QavQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";

/// Joined here, so that no scanner takes it for a real one.
fn token() -> String {
    ["ghp", "_x7Kq2mVb9RtLw4Zc8NfYp3HsJd6GaUe1QoTi"].concat()
}

fn env_file() -> String {
    format!(
        "# local\nDEBUG=1\nGITHUB_TOKEN={}\nDB_PASSWORD={PASSWORD}\n",
        token()
    )
}

fn key_file() -> String {
    format!("-----BEGIN PRIVATE KEY-----\n{LINE}\n{LINE2}\nAbC1=\n-----END PRIVATE KEY-----\n")
}

/// All the text of a request.
fn whole(r: &Request) -> String {
    let messages = serde_json::to_string(&r.messages).unwrap();
    let tools = serde_json::to_string(&r.tools).unwrap();
    format!("{}{messages}{tools}", r.system)
}

/// The placeholders of one kind in a text, in order.
fn places(text: &str, kind: &str) -> Vec<String> {
    let start = format!("HIDDEN_{kind}_");
    let all = text.match_indices(&start);
    all.map(|(at, _)| text[at..at + start.len() + 12].to_string())
        .collect()
}

/// What the tools said until now, over all the turns of this conversation.
fn heard(r: &Request) -> Vec<String> {
    let tools = r.messages.iter().filter_map(|m| match m {
        Message::Tool { output, .. } => Some(output.clone()),
        _ => None,
    });
    tools.collect()
}

fn assert_clean(r: &Request) {
    let text = whole(r);
    for secret in [&token(), "0r", LINE, LINE2, "AbC1="] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

fn session_text(o: &rw_engine::Options) -> String {
    std::fs::read_to_string(&o.session_file).unwrap()
}

fn notices(ui: &Ui) -> Vec<String> {
    let all = ui.log.iter().filter_map(|e| match e {
        Event::Notice { title, text } => Some(format!("{title}: {text}")),
        _ => None,
    });
    all.collect()
}

fn real(files: &FakeFiles, ui: &Ui, path: &str) -> Option<String> {
    let layer = ui.tree.steps.iter().filter_map(|s| s.layer).next_back();
    files.text(layer.unwrap(), path)
}

type Make = Box<dyn Fn(&[String]) -> Option<Vec<(&'static str, Value)>> + Send + Sync>;

/// Checks every request, and calls what `make` says after so many results.
fn careful(make: Make) -> Arc<FakeModel> {
    FakeModel::new(move |r| {
        assert_clean(r);
        match make(&heard(r)) {
            Some(calls) => Act::Call(calls),
            None => Act::Say("Done."),
        }
    })
}

#[tokio::test]
async fn files_come_out_right_though_the_model_never_saw_them() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[(".env", &env_file()), ("a.pem", &key_file())]);
    let model = careful(Box::new(|heard| {
        Some(match heard.len() {
            0 => vec![
                ("read", json!({"path": ".env"})),
                ("read", json!({"path": "a.pem"})),
            ],
            2 => {
                let (env, pem) = (&heard[0], &heard[1]);
                assert!(
                    env.contains("DEBUG=1\n") && env.contains("stand for secrets"),
                    "{env}"
                );
                assert!(
                    pem.contains("    1\t-----BEGIN PRIVATE KEY-----\n    2\tHIDDEN_"),
                    "{pem}"
                );
                let (token, password) =
                    (&places(env, "github_token")[0], &places(env, "password")[0]);
                let lines = places(pem, "private_key");
                assert_eq!(lines.len(), 3);
                vec![
                    // Its old text spans two of them, and one is moved.
                    (
                        "edit",
                        json!({"path": ".env",
                        "old": format!("GITHUB_TOKEN={token}\nDB_PASSWORD={password}\n"),
                        "new": format!("DB_PASSWORD={password}\nPORT=1\nGH={token}\n")}),
                    ),
                    // Only a part of the key.
                    (
                        "edit",
                        json!({"path": "a.pem", "old": format!("{}\n{}\n", lines[1], lines[2]),
                        "new": format!("{}\n", lines[1])}),
                    ),
                    // As text, as some servers send it.
                    (
                        "write",
                        Value::String(
                            json!({"path": "b.txt", "content": format!("<{token}{password}>")})
                                .to_string(),
                        ),
                    ),
                    bash_of(format!("put c.txt '{password}'")),
                    ("grep", json!({"pattern": format!("^x={password}$")})),
                ]
            }
            _ => return None,
        })
    }));
    let o = opts(dir.path());
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    let (state, _) = ui.turn(ROOT, "go").await;
    assert_eq!(state, DONE, "{}", ui.errors());
    let text = |path| real(&files, &ui, path).unwrap();
    assert_eq!(
        text(".env"),
        format!(
            "# local\nDEBUG=1\nDB_PASSWORD={PASSWORD}\nPORT=1\nGH={}\n",
            token()
        )
    );
    assert_eq!(
        text("a.pem"),
        format!("-----BEGIN PRIVATE KEY-----\n{LINE}\n{LINE2}\n-----END PRIVATE KEY-----\n")
    );
    assert_eq!(text("b.txt"), format!("<{}{PASSWORD}>", token()));
    // The fake shell takes no quotes away, so they are seen here.
    assert_eq!(
        text("c.txt"),
        format!("'{}'", PASSWORD.replace('\'', r"'\''"))
    );

    // The user is told once and briefly, and sees the real file.
    let told = notices(&ui);
    assert_eq!(told.len(), 1, "{told:?}");
    for part in [
        "Hidden from the model: a github token, a password, a private key.",
        "hide_secrets",
    ] {
        assert!(told[0].contains(part), "{told:?}");
    }
    assert!(outputs(&ui.tree.steps[2])[0].1.contains(&token()));
    // Each secret is in the session once for its file, as it was before, and not in the calls.
    let kept = session_text(&o);
    assert_eq!(kept.matches(&token()).count(), 1);
    assert_eq!(kept.matches(LINE2).count(), 1);
    ui.quit().await;
}

fn bash_of(command: String) -> (&'static str, Value) {
    ("bash", json!({"command": command}))
}

#[tokio::test]
async fn damaged_placeholders_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("{} GITHUB_TOKEN={}", "x".repeat(1950), token());
    let files = FakeFiles::new(&[(".env", &env_file()), ("long.txt", &long)]);
    let model = FakeModel::new(|r| {
        let heard = heard(r);
        match heard.len() {
            0 => Act::Call(vec![
                ("read", json!({"path": ".env"})),
                ("read", json!({"path": "long.txt"})),
            ]),
            2 => {
                let whole = places(&heard[0], "github_token").remove(0);
                let part = places(&heard[1], "token");
                let part = part.first().expect(&heard[1]).clone();
                let end = &whole[whole.len() - 12..];
                let write = |text: String| ("write", json!({"path": "x", "content": text}));
                Act::Call(vec![
                    write(whole[..whole.len() - 3].into()),
                    write(format!("{}000000000000", &whole[..whole.len() - 12])),
                    write("HIDDEN_github_token_...".into()),
                    write(part),
                    // Another word before the number is still the same one.
                    write(format!("HIDDEN_token_{end}")),
                    // This is no placeholder.
                    (
                        "write",
                        json!({"path": "y", "content": "HIDDEN_FIELDS and HIDDEN_password_field"}),
                    ),
                    (
                        "fetch",
                        json!({"url": format!("https://example.com/?k={whole}")}),
                    ),
                    ("mcp__x__y", json!({"deep": [{"k": whole}]})),
                    (
                        "task",
                        json!({"title": "t", "prompt": format!("use {whole}")}),
                    ),
                ])
            }
            _ => Act::Say("Done."),
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    // The helper it starts ends first.
    ui.until(|e| matches!(e, Event::RunChanged { run: 1, state, .. } if over(state)))
        .await;
    let step = ui
        .tree
        .steps
        .iter()
        .find(|s| s.run == 1 && outputs(s).len() > 2)
        .unwrap();
    let out = outputs(step);
    for (n, says) in [
        (0, "not a placeholder that was shown"),
        (1, "not a placeholder that was shown"),
        (2, "not a placeholder that was shown"),
        (3, "Only a part of the value"),
        (6, "`fetch` gets no hidden values"),
        (7, "`mcp__x__y` gets no hidden values"),
    ] {
        assert!(!out[n].0 && out[n].1.contains(says), "{n}: {}", out[n].1);
    }
    assert!(out[4].0 && out[5].0 && out[8].0, "{out:?}");
    assert_eq!(real(&files, &ui, "x"), Some(token()));
    assert!(!ui.log.iter().any(|e| matches!(e, Event::Ask { .. })));
}

#[tokio::test]
async fn what_a_command_echoes_is_hidden_again() {
    let dir = tempfile::tempdir().unwrap();
    let url = "postgres://app:hunter2@db.internal/app";
    let files = FakeFiles::new(&[("config.yml", &format!("db: {url}\n"))]);
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    let model = FakeModel::new(move |r| {
        assert!(!whole(r).contains("hunter2"), "{}", whole(r));
        log.lock().unwrap().push(r.messages.clone());
        let heard = heard(r);
        match heard.len() {
            0 => Act::Call(vec![("read", json!({"path": "config.yml"}))]),
            1 => {
                assert!(
                    heard[0].contains("postgres://app:HIDDEN_password_"),
                    "{}",
                    heard[0]
                );
                let place = places(&heard[0], "password").remove(0);
                Act::Call(vec![bash_of(format!("say login as app with {place}"))])
            }
            _ => Act::Say("Done."),
        }
    });
    let o = opts(dir.path());
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    assert_eq!(ui.turn(ROOT, "go").await.0, DONE);
    let step = &ui.tree.steps[3];
    assert!(
        outputs(step)[0]
            .1
            .contains("login as app with HIDDEN_password_"),
        "{step:?}"
    );
    assert_eq!(session_text(&o).matches("hunter2").count(), 1);
    // What was sent once stays the same, so the provider's cache holds.
    let seen = seen.lock().unwrap();
    for pair in seen.windows(2) {
        assert_eq!(pair[1][..pair[0].len()], pair[0][..]);
    }
}

#[tokio::test]
async fn it_goes_on_after_a_restart_and_when_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[(".env", &env_file())]);
    let first = careful(Box::new(|heard| match heard.len() {
        0 => Some(vec![("read", json!({"path": ".env"}))]),
        _ => None,
    }));
    let mut o = opts(dir.path());
    let mut ui = Ui::start(&files, &first, o.clone()).await;
    assert_eq!(ui.turn(ROOT, "go").await.0, DONE);
    let tip = ui.tree.steps.last().unwrap().id;
    ui.quit().await;
    let before = first.seen.lock().unwrap().last().unwrap().1.clone();

    let writes = |path: &'static str| {
        careful(Box::new(move |heard| match heard.len() {
            1 => {
                let place = places(&heard[0], "github_token").remove(0);
                Some(vec![write(path, &place)])
            }
            _ => None,
        }))
    };
    let again = writes("copy");
    let mut ui = Ui::start(&files, &again, o.clone()).await;
    assert_eq!(ui.turn(tip, "copy it").await.0, DONE, "{}", ui.errors());
    assert_eq!(real(&files, &ui, "copy"), Some(token()));
    // The same words as before, and no second notice about them.
    let now = again.seen.lock().unwrap()[0].1.clone();
    assert_eq!(now[..before.len()], before[..]);
    assert!(notices(&ui).is_empty(), "{:?}", notices(&ui));
    let tip = ui.tree.steps.last().unwrap().id;
    ui.quit().await;

    // Turned off, the model sees the value, and what it still knows as a placeholder goes on working.
    o.hide_secrets = false;
    let place = places(&serde_json::to_string(&now).unwrap(), "github_token").remove(0);
    let off = FakeModel::new(move |r| match heard(r).len() {
        2 => {
            assert!(whole(r).contains(&token()));
            Act::Call(vec![write("late", &place)])
        }
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &off, o.clone()).await;
    assert_eq!(ui.turn(tip, "once more").await.0, DONE);
    assert_eq!(real(&files, &ui, "late"), Some(token()));
    ui.quit().await;

    // In a session that never had it on, nothing is kept for it.
    let other = tempfile::tempdir().unwrap();
    o.session_file = opts(other.path()).session_file;
    let mut ui = Ui::start(&files, &FakeModel::new(|_| Act::Say("Hi.")), o.clone()).await;
    assert_eq!(ui.turn(ROOT, "go").await.0, DONE);
    let salt = o.session_file.with_file_name("session.jsonl.salt");
    assert!(!salt.exists());
    let first = opts(dir.path())
        .session_file
        .with_file_name("session.jsonl.salt");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        first.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[tokio::test]
async fn the_user_and_the_project_can_name_secrets_too() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("AGENTS.md", &format!("Use the token {} for it.", token()))]);
    let model = FakeModel::new(|r| {
        assert_clean(r);
        assert!(r.system.contains("Use the token HIDDEN_github_token_"));
        assert!(r.system.ends_with("the real value takes their place.]"));
        // The value is random enough to be known without its name.
        let (_, said) = last_user(r).split_once("deploy with ").unwrap();
        let place = places(said, "password").remove(0);
        match results(r).len() {
            0 => Act::Call(vec![write("p", &place)]),
            _ => Act::Say("Done."),
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, _) = ui
        .turn(ROOT, &format!("deploy with DB_PASSWORD={PASSWORD}"))
        .await;
    assert_eq!(state, DONE, "{}", ui.errors());
    assert_eq!(real(&files, &ui, "p"), Some(PASSWORD.into()));
}

#[tokio::test]
async fn summaries_get_no_secrets_either() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[(".env", &format!("{}{}", env_file(), "a=b\n".repeat(800)))]);
    let model = FakeModel::new(|r| {
        assert_clean(r);
        if r.system.starts_with("You write handover notes") {
            assert!(whole(r).contains("HIDDEN_github_token_"));
            return Act::Say("Note.");
        }
        match results(r).len() {
            0 => Act::Call(vec![("read", json!({"path": ".env"}))]),
            _ => Act::Say("Done."),
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (_, step) = ui.turn(ROOT, &format!("look at {}", token())).await;
    ui.send(Command::Compact { at: step.id }).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    let seen = model.seen.lock().unwrap();
    assert!(
        seen.iter()
            .any(|s| s.0.starts_with("You write handover notes"))
    );
}

#[tokio::test]
async fn side_questions_get_no_secrets_either() {
    let dir = tempfile::tempdir().unwrap();
    let model = FakeModel::new(|r| {
        assert_clean(r);
        Act::Say("Done.")
    });
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, opts(dir.path())).await;
    let (_, step) = ui.turn(ROOT, "hello").await;
    let text = format!("is {} a classic token?", token());
    let ask = Command::Aside {
        id: 1,
        at: step.id,
        text,
    };
    ui.send(ask).await;
    ui.until(|e| matches!(e, Event::AsideEnded { .. })).await;
    let told = notices(&ui);
    assert!(told[0].contains("a github token"), "{told:?}");
    let seen = model.seen.lock().unwrap();
    let asked = serde_json::to_string(&seen.last().unwrap().1).unwrap();
    assert!(asked.contains("My side question: is HIDDEN_github_token_"));
}

#[tokio::test]
async fn a_summary_from_before_is_hidden_too() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let mut o = opts(dir.path());
    o.hide_secrets = false;
    let first = FakeModel::new(|r| {
        match r.system.starts_with("You write handover notes") {
            true => Act::Say(format!("They use {}.", token()).leak()),
            false => Act::Say("Long. ".repeat(600).leak()),
        }
    });
    let mut ui = Ui::start(&files, &first, o.clone()).await;
    let (_, step) = ui.turn(ROOT, &format!("the token is {}", token())).await;
    ui.send(Command::Compact { at: step.id }).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    ui.quit().await;

    o.hide_secrets = true;
    let again = FakeModel::new(|r| {
        assert_clean(r);
        assert!(whole(r).contains("They use HIDDEN_github_token_"));
        Act::Say("Done.")
    });
    let mut ui = Ui::start(&files, &again, o).await;
    assert_eq!(ui.turn(step.id, "go on").await.0, DONE, "{}", ui.errors());
}
