//! Signing in, staying signed in and signing out, against a fake OpenAI and a fake OpenRouter.

mod fake;

use fake::OpenAi;
use rw_connect::{Browser, Connect, Login, LoginWith, Problem, SignedIn, SignedOut, State};
use rw_core::CancellationToken;
use serde_json::json;
use std::{path::Path, process::Command, time::Duration};
use tokio::net::TcpListener;

fn never() -> CancellationToken {
    CancellationToken::new()
}

fn problem(e: &anyhow::Error) -> &Problem {
    e.downcast_ref()
        .unwrap_or_else(|| panic!("not a known problem: {e:#}"))
}

async fn open(link: &str) -> (u16, String) {
    let got = reqwest::get(link).await.unwrap();
    (got.status().as_u16(), got.text().await.unwrap())
}

/// Goes through a login as somebody who agrees to everything. Also gives the page they see at the end.
async fn agree(openai: &OpenAi, login: Login) -> (anyhow::Result<SignedIn>, String) {
    let back = openai.state.lock().unwrap().visit(&login.link, "good");
    let browser = tokio::spawn(async move { open(&back).await.1 });
    let done = login.wait(never()).await;
    (done, browser.await.unwrap())
}

async fn signed_in(openai: &OpenAi, dir: &Path) -> Connect {
    let connect = openai.connect(dir);
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    agree(openai, login).await.0.unwrap();
    connect
}

fn chatgpt(c: &Connect) -> State {
    let all = c.status().unwrap();
    all.into_iter()
        .find(|s| s.provider.id == "chatgpt")
        .unwrap()
        .state
}

#[tokio::test]
async fn the_first_sign_in() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = openai.connect(dir.path());
    assert_eq!(chatgpt(&connect), State::Off);
    let e = connect.chatgpt(None).unwrap_err();
    assert!(matches!(problem(&e), Problem::SignInAgain(_)));

    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    assert!(login.open_browser().is_err());
    assert!(login.help_from_afar().contains("ssh -L"));
    let (done, page) = agree(&openai, login).await;
    let done = done.unwrap();
    assert!(page.contains("You are signed in"), "{page}");
    assert_eq!(done.who, "user-1@example.com");
    assert!(done.first_time && done.may_use_plan);

    // What OpenAI's page asks for.
    let q = openai.get(|s| s.authorize.clone());
    assert_eq!(q["client_id"], "dynamic_agent_client");
    assert_eq!(q["agent_name_hint"], "Rewind");
    assert_eq!(q["response_type"], "code");
    assert!(q["ext_agent_host_id"].starts_with("urn:uuid:"));
    let port = q["redirect_uri"].strip_prefix("http://127.0.0.1:").unwrap();
    assert!(port.ends_with("/auth/callback"));
    let mut scopes: Vec<_> = q["scope"].split(' ').collect();
    scopes.sort();
    let wanted = "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke";
    assert_eq!(scopes.join(" "), wanted);
    for left_out in ["id_token_hint", "prompt", "login_hint", "code_verifier"] {
        assert!(!q.contains_key(left_out), "{left_out}");
    }

    let who = "user-1@example.com".to_string();
    let (account, may_use_plan) = (who, true);
    assert_eq!(
        chatgpt(&connect),
        State::SignedIn {
            account,
            may_use_plan
        }
    );
    let session = connect.chatgpt(None).unwrap();
    assert_eq!(session.token(None).await.unwrap(), "access-1");
    assert!(!format!("{session:?}").contains("access"));
    let models = connect.models("chatgpt").await.unwrap();
    let names: Vec<_> = models
        .iter()
        .map(|m| m.info.name.as_deref().unwrap())
        .collect();
    assert_eq!(names, ["GPT-6.2 Sol", "New"]);
    // Sizes are known from the docs, and nothing has a price in dollars.
    assert_eq!(models[0].info.context, Some(1_050_000));
    assert!(
        models
            .iter()
            .all(|m| m.info.price.is_none() && m.free.is_none())
    );
    assert!(connect.config("chatgpt", "gpt-6.2-sol").is_err());
    assert_eq!(openai.get(|s| s.renewals), 0);
}

#[tokio::test]
async fn signing_in_again_uses_the_same_registration() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = signed_in(&openai, dir.path()).await;
    let first = openai.get(|s| s.authorize.clone());
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let done = agree(&openai, login).await.0.unwrap();
    assert!(!done.first_time);
    let q = openai.get(|s| s.authorize.clone());
    assert!(q["client_id"].starts_with("oaiapp_"));
    assert_eq!(q["login_hint"], "user-1@example.com");
    assert_eq!(q["ext_agent_host_id"], first["ext_agent_host_id"]);
    assert!(!q.contains_key("agent_name_hint") && !q.contains_key("prompt"));
    assert_ne!(q["state"], first["state"]);
    assert_ne!(q["nonce"], first["nonce"]);
    assert_eq!(connect.accounts().unwrap().len(), 1);

    // Somebody else at the browser does not take the place of the account.
    openai.set(|s| s.subject = "user-2".into());
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let e = agree(&openai, login).await.0.unwrap_err();
    assert!(e.to_string().contains("another ChatGPT account"), "{e}");
    let session = connect.chatgpt(None).unwrap();
    assert_eq!(session.token(None).await.unwrap(), "access-2");

    // As one more account they are welcome.
    let login = connect.start_login(LoginWith::NewChatGpt).await.unwrap();
    agree(&openai, login).await.0.unwrap();
    let accounts = connect.accounts().unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(
        connect.active_account().unwrap().unwrap().id,
        accounts[1].id
    );
    connect.use_account(&accounts[0].id).unwrap();
    assert_eq!(
        connect.active_account().unwrap().unwrap().id,
        accounts[0].id
    );
    assert!(connect.use_account("nobody").is_err());
}

#[tokio::test]
async fn an_answer_for_another_sign_in_changes_nothing() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = openai.connect(dir.path());
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let good = openai.state.lock().unwrap().visit(&login.link, "good");
    let state = openai.get(|s| s.authorize["state"].clone());
    let waiting = tokio::spawn(login.wait(never()));

    let (status, page) = open(&good.replace(&state, "wrong")).await;
    assert_eq!(status, 400);
    assert!(page.contains("does not belong"), "{page}");
    assert!(!waiting.is_finished());
    // The right one still gets in, and only once.
    let (first, second) = tokio::join!(open(&good), async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        reqwest::get(&good).await
    });
    assert_eq!(first.0, 200);
    if let Ok(second) = second {
        assert_eq!(second.status().as_u16(), 409);
    }
    waiting.await.unwrap().unwrap();
    let exchanged = openai.get(|s| s.tokens.len());
    assert_eq!(exchanged, 1);
}

#[tokio::test]
async fn saying_no_stopping_and_forgetting_about_it() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = openai.connect(dir.path());

    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let back = openai.state.lock().unwrap().visit(&login.link, "x");
    let no = back.replace("code=x", "error=access_denied");
    let browser = tokio::spawn(async move { open(&no).await.1 });
    let e = login.wait(never()).await.unwrap_err();
    assert_eq!(problem(&e), &Problem::Declined);
    assert!(browser.await.unwrap().contains("Not signed in"));

    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let cancel = CancellationToken::new();
    let waiting = tokio::spawn(login.wait(cancel.clone()));
    cancel.cancel();
    let e = waiting.await.unwrap().unwrap_err();
    assert_eq!(problem(&e), &Problem::Cancelled);
    // Nobody listens there any more. Seen on a login with a port of its own, as the other tests share the usual one.
    let login = connect.start_login(LoginWith::OpenRouter).await.unwrap();
    let port = login.port.unwrap();
    assert!(TcpListener::bind(("127.0.0.1", port)).await.is_err());
    drop(login);
    tokio::time::sleep(Duration::from_millis(50)).await;
    TcpListener::bind(("127.0.0.1", port)).await.unwrap();

    let hasty = connect.clone().with_login_time(Duration::from_millis(20));
    let login = hasty.start_login(LoginWith::ChatGpt).await.unwrap();
    let e = login.wait(never()).await.unwrap_err();
    assert_eq!(problem(&e), &Problem::TimedOut);

    assert!(openai.get(|s| s.tokens.is_empty()));
    assert!(connect.accounts().unwrap().is_empty());
}

#[tokio::test]
async fn a_forged_identity_and_a_used_code_are_refused() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = openai.connect(dir.path());
    openai.set(|s| s.nonce = Some("of another sign-in".into()));
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let e = agree(&openai, login).await.0.unwrap_err();
    assert!(e.to_string().contains("proof of who you are"), "{e}");

    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let back = openai.state.lock().unwrap().visit(&login.link, "used");
    tokio::spawn(async move { open(&back).await });
    let e = login.wait(never()).await.unwrap_err();
    assert!(e.to_string().contains("start it again"), "{e}");

    // A callback without a registration of its own.
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let back = openai.state.lock().unwrap().visit(&login.link, "good");
    let back = back.replace("client_id=", "other=");
    tokio::spawn(async move { open(&back).await });
    let e = login.wait(never()).await.unwrap_err();
    assert!(e.to_string().contains("did not register"), "{e}");
    assert!(connect.accounts().unwrap().is_empty());
}

#[tokio::test]
async fn signed_in_without_the_plan() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = openai.connect(dir.path());
    let all = openai.get(|s| s.scopes.clone());
    openai.set(|s| s.scopes = "openid email profile".into());
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let (done, page) = agree(&openai, login).await;
    let done = done.unwrap();
    assert!(!done.may_use_plan && !done.first_time);
    assert!(page.contains("without your plan"), "{page}");
    assert!(!chatgpt(&connect).ready());
    let e = connect.chatgpt(None).unwrap_err();
    assert!(e.to_string().contains("did not allow"), "{e}");

    // Asking once more shows the question again.
    openai.set(|s| s.scopes = all);
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let done = agree(&openai, login).await.0.unwrap();
    assert!(done.may_use_plan && done.first_time);
    assert_eq!(openai.get(|s| s.authorize["prompt"].clone()), "consent");
}

#[tokio::test]
async fn by_pasting_the_address() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = openai.connect(dir.path());
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    let back = openai.state.lock().unwrap().visit(&login.link, "good");
    let paste = login.paste();
    for (text, says) in [
        ("good", "whole address"),
        (
            "http://127.0.0.1:1/auth/callback?code=good&state=x",
            "another sign-in",
        ),
        ("not at all", "neither"),
    ] {
        let e = paste.enter(text).unwrap_err().to_string();
        assert!(e.contains(says), "{e}");
    }
    paste.enter(&back).unwrap();
    login.wait(never()).await.unwrap();
    assert!(paste.enter(&back).is_err());
}

#[tokio::test]
async fn the_browser_gets_the_link() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let (program, seen) = (dir.path().join("browser"), dir.path().join("seen"));
    // Written by a shell, as a file that is open for writing here cannot be started.
    let write =
        "printf '#!/bin/sh\\nprintf %%s \"$1\" > \"%s\"\\n' \"$1\" > \"$0\" && chmod 755 \"$0\"";
    let mut shell = Command::new("sh");
    shell.args(["-c", write]).arg(&program).arg(&seen);
    assert!(shell.status().unwrap().success());
    let connect = openai
        .connect(dir.path())
        .with_browser(Browser::Program(program));
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    login.open_browser().unwrap();
    let address = async {
        loop {
            tokio::time::sleep(Duration::from_millis(10)).await;
            match std::fs::read_to_string(&seen) {
                Ok(text) if !text.is_empty() => return text,
                _ => {}
            }
        }
    };
    let address = tokio::time::timeout(Duration::from_secs(10), address).await;
    let address = address.expect("the browser got nothing");
    // Every user can read this address in the list of processes, so nothing of the login may be in it.
    let link = reqwest::Url::parse(&login.link).unwrap();
    for (name, value) in link.query_pairs().filter(|(_, v)| v.len() > 8) {
        assert!(!address.contains(&*value), "{name} is in {address}");
    }
    let start = format!("http://127.0.0.1:{}/go/", login.port.unwrap());
    assert!(address.starts_with(&start), "{address}");
    // And it leads the browser to the login.
    let no = reqwest::redirect::Policy::none();
    let browser = reqwest::Client::builder().redirect(no).build().unwrap();
    let answer = browser.get(&address).send().await.unwrap();
    assert_eq!(answer.status().as_u16(), 302);
    assert_eq!(answer.headers()["location"], login.link.as_str());
}

/// Another user of the machine, who has seen the whole link, answers first with an account of their own. A real second
/// user, which a user namespace gives without any rights. Where that is not set up, the test of the listener has to do.
#[tokio::test]
async fn another_user_cannot_finish_the_login() {
    let stranger = |script: &str| {
        let mut c = tokio::process::Command::new("unshare");
        c.args(["--map-root-user", "--map-auto", "setpriv", "--reuid=1"]);
        c.args(["--clear-groups", "bash", "-c", script]);
        c.stderr(std::process::Stdio::null());
        c
    };
    let me = stranger("cat /proc/self/uid_map").output().await;
    if !me.is_ok_and(|o| o.status.success()) {
        eprintln!("skipped: this machine gives no second user id");
        return;
    }
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = openai.connect(dir.path());
    let login = connect.start_login(LoginWith::OpenRouter).await.unwrap();
    let port = login.port.unwrap();
    let back = openai.state.lock().unwrap().visit(&login.link, "good");
    let path = back.split_once("/callback").unwrap().1.to_string();
    let theirs = path.replace("code=good", "code=theirs");
    let waiting = tokio::spawn(login.wait(never()));
    // The second one closes at once, as a closed end is listed without its owner.
    for end in ["; cat <&3", ""] {
        let script = format!(
            "exec 3<>/dev/tcp/127.0.0.1/{port}; printf 'GET /callback{theirs} HTTP/1.1\\r\\nHost: localhost:{port}\\r\\n\\r\\n' >&3{end}"
        );
        let out = stranger(&script).output().await.unwrap();
        assert!(out.status.success());
        let answer = String::from_utf8_lossy(&out.stdout);
        assert!(end.is_empty() || answer.contains("403"), "{answer}");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!waiting.is_finished());
    assert_eq!(open(&back).await.0, 200);
    waiting.await.unwrap().unwrap();
    assert!(router_key(dir.path()));
}

// ---------------------------------------------------------------- staying signed in

#[tokio::test]
async fn renewed_before_the_end_and_once_for_all() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    openai.set(|s| s.expires_in = 60);
    let connect = signed_in(&openai, dir.path()).await;
    openai.set(|s| {
        s.expires_in = 3600;
        s.slow = Duration::from_millis(50);
    });
    // Many requests at once, on two sessions that know nothing of each other.
    let (a, b) = (
        connect.chatgpt(None).unwrap(),
        connect.chatgpt(None).unwrap(),
    );
    let all = futures::future::join_all((0..20).map(|i| {
        let session = if i % 2 == 0 { a.clone() } else { b.clone() };
        async move { session.token(None).await.unwrap() }
    }));
    assert!(all.await.iter().all(|t| t == "access-2"));
    assert_eq!(openai.get(|s| s.renewals), 1);

    // Refused all the same: exactly one more, and the others take it over.
    assert_eq!(a.token(Some("access-2")).await.unwrap(), "access-3");
    assert_eq!(b.token(Some("access-2")).await.unwrap(), "access-3");
    assert_eq!(openai.get(|s| s.renewals), 2);
    // Only the newest tokens are kept.
    let kept = std::fs::read_to_string(dir.path().join("keys.json")).unwrap();
    assert!(kept.contains("access-3") && !kept.contains("access-2"));
}

#[tokio::test]
async fn giving_up_does_not_lose_the_new_tokens() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    openai.set(|s| s.expires_in = 60);
    let connect = signed_in(&openai, dir.path()).await;
    openai.set(|s| {
        s.expires_in = 3600;
        s.slow = Duration::from_millis(200);
    });
    let session = connect.chatgpt(None).unwrap();
    let hasty = tokio::time::timeout(Duration::from_millis(80), session.token(None)).await;
    assert!(hasty.is_err());
    // The renewal went on without them, or this would use the old token twice.
    assert_eq!(session.token(None).await.unwrap(), "access-2");
    assert_eq!(openai.get(|s| s.renewals), 1);
}

#[tokio::test]
async fn trouble_while_renewing() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    openai.set(|s| s.expires_in = 60);
    let connect = signed_in(&openai, dir.path()).await;
    let session = connect.chatgpt(None).unwrap();
    // A short failure is not noticed.
    openai.set(|s| s.renew_with = vec![(503, json!({}))]);
    assert_eq!(session.token(None).await.unwrap(), "access-2");
    // A long one neither, as long as the old token is good.
    openai.set(|s| s.renew_with = vec![(500, json!({})), (502, json!({})), (503, json!({}))]);
    assert_eq!(session.token(None).await.unwrap(), "access-2");
    // Now it is not.
    openai.set(|s| s.renew_with = vec![(500, json!({})), (502, json!({})), (503, json!({}))]);
    let e = session.token(Some("access-2")).await.unwrap_err();
    assert!(matches!(problem(&e), Problem::Later(_)), "{e:#}");
    // Nothing is lost.
    assert!(chatgpt(&connect).ready());
    assert_eq!(session.token(Some("access-2")).await.unwrap(), "access-3");

    // A mistake of ours must not throw the account away.
    openai.set(|s| s.renew_with = vec![(401, json!({"error": "invalid_client"}))]);
    let e = session.token(Some("access-3")).await.unwrap_err();
    assert!(e.to_string().contains("invalid_client"), "{e:#}");
    assert!(chatgpt(&connect).ready());
}

#[tokio::test]
async fn a_session_that_openai_has_ended() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = signed_in(&openai, dir.path()).await;
    let session = connect.chatgpt(None).unwrap();
    openai.set(|s| s.renew_with = vec![(400, json!({"error": "invalid_grant"}))]);
    let e = session.token(Some("access-1")).await.unwrap_err();
    let Problem::SignInAgain(why) = problem(&e) else {
        panic!("{e:#}")
    };
    assert!(why.contains("user-1@example.com"), "{why}");
    let account = "user-1@example.com".to_string();
    assert_eq!(chatgpt(&connect), State::SignedOut { account });
    assert!(
        !std::fs::read_to_string(dir.path().join("keys.json"))
            .unwrap()
            .contains("access")
    );
    // It is not asked again and again.
    let asked = openai.get(|s| s.tokens.len());
    assert!(connect.chatgpt(None).unwrap().token(None).await.is_err());
    assert_eq!(openai.get(|s| s.tokens.len()), asked);
    // And the same registration can sign in again.
    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    agree(&openai, login).await.0.unwrap();
    assert_eq!(connect.accounts().unwrap().len(), 1);
    assert!(chatgpt(&connect).ready());
}

/// Runs in a process of its own, started by the next test.
#[tokio::test]
async fn helper_that_asks_for_a_token() {
    let Ok(at) = std::env::var("REWIND_TEST_RENEW") else {
        return;
    };
    let mut at = at.split('|');
    let (dir, port) = (at.next().unwrap(), at.next().unwrap());
    let openai = OpenAi {
        port: port.parse().unwrap(),
        ..OpenAi::start().await
    };
    let session = openai.connect(Path::new(dir)).chatgpt(None).unwrap();
    println!("TOKEN {}", session.token(None).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn two_processes_renew_at_once() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    openai.set(|s| s.expires_in = 60);
    let connect = signed_in(&openai, dir.path()).await;
    // Reads the first tokens, so that it has something out of date to fall for.
    let session = connect.chatgpt(None).unwrap();
    openai.set(|s| {
        s.expires_in = 3600;
        s.slow = Duration::from_millis(300);
    });
    let start = || {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "helper_that_asks_for_a_token", "--nocapture"]);
        c.env(
            "REWIND_TEST_RENEW",
            format!("{}|{}", dir.path().display(), openai.port),
        );
        c.stdout(std::process::Stdio::piped()).spawn().unwrap()
    };
    let others = [start(), start(), start()];
    let mine = session.token(None).await.unwrap();
    assert_eq!(mine, "access-2");
    for other in others {
        let out = tokio::task::spawn_blocking(move || other.wait_with_output());
        let out = String::from_utf8(out.await.unwrap().unwrap().stdout).unwrap();
        assert!(out.contains("TOKEN access-2"), "{out}");
    }
    assert_eq!(openai.get(|s| s.renewals), 1);
}

/// The whole way: the account, the tokens and the model client of `rw_llm`.
#[tokio::test]
async fn a_model_answers_and_the_token_ends_meanwhile() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = signed_in(&openai, dir.path()).await;
    let test = |model: &'static str| connect.test("chatgpt", model, never());
    let done = test("gpt-6.2-sol").await.unwrap();
    assert_eq!((done.usage.input, done.usage.output), (20, 1));
    let asked = openai.get(|s| s.asked[0].clone());
    assert_eq!(
        (&asked["store"], &asked["stream"]),
        (&json!(false), &json!(true))
    );
    assert!(asked["input"].is_array() && asked["instructions"].is_string());
    for refused in [
        "max_output_tokens",
        "temperature",
        "metadata",
        "previous_response_id",
    ] {
        assert!(asked.get(refused).is_none(), "{refused}");
    }
    // Ended early, as when the user's other device ended the session: one 401, one renewal, and the answer comes.
    openai.set(|s| s.access.push("somebody else's".into()));
    test("gpt-6.2-sol").await.unwrap();
    assert_eq!(openai.get(|s| s.renewals), 1);
    // The plan is used up.
    let e = test("limit").await.unwrap_err().to_string();
    assert!(e.contains("https://chatgpt.com/settings/usage"), "{e}");
    // The session is over, and it says how to go on.
    openai.set(|s| {
        s.access.push("nobody's".into());
        s.renew_with = vec![(400, json!({"error": "invalid_grant"}))];
    });
    let e = format!("{:#}", test("gpt-6.2-sol").await.unwrap_err());
    assert!(e.contains("sign in again"), "{e}");
}

// ---------------------------------------------------------------- signing out

#[tokio::test]
async fn signing_out_ends_it_there_too() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = signed_in(&openai, dir.path()).await;
    let session = connect.chatgpt(None).unwrap();
    let id = connect.accounts().unwrap()[0].id.clone();
    assert_eq!(connect.sign_out(&id).await.unwrap(), SignedOut::Everywhere);
    assert_eq!(openai.get(|s| s.revoked.clone()), ["refresh-1"]);
    assert!(matches!(chatgpt(&connect), State::SignedOut { .. }));
    assert!(
        !std::fs::read_to_string(dir.path().join("keys.json"))
            .unwrap()
            .contains("refresh")
    );
    let e = session.token(None).await.unwrap_err();
    assert!(matches!(problem(&e), Problem::SignInAgain(_)));
    // Twice is no mistake.
    assert_eq!(connect.sign_out(&id).await.unwrap(), SignedOut::Everywhere);

    let login = connect.start_login(LoginWith::ChatGpt).await.unwrap();
    agree(&openai, login).await.0.unwrap();
    openai.set(|s| s.revoke_with = 500);
    assert_eq!(connect.sign_out(&id).await.unwrap(), SignedOut::OnlyHere);
    assert_eq!(openai.get(|s| s.revoked.len()), 4);
    assert!(matches!(chatgpt(&connect), State::SignedOut { .. }));
}

// ---------------------------------------------------------------- OpenRouter

fn router_key(dir: &Path) -> bool {
    let kept = std::fs::read_to_string(dir.join("keys.json")).unwrap_or_default();
    kept.contains("OPENROUTER_API_KEY") && kept.contains("sk-or-v1-made")
}

#[tokio::test]
async fn openrouter_gives_a_key() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = openai.connect(dir.path());
    let login = connect.start_login(LoginWith::OpenRouter).await.unwrap();
    let back = openai.state.lock().unwrap().visit(&login.link, "good");
    assert!(back.starts_with("http://localhost:"), "{back}");
    assert_eq!(openai.get(|s| s.authorize["key_label"].clone()), "Rewind");
    let browser = tokio::spawn(async move { open(&back).await });
    let done = login.wait(never()).await.unwrap();
    assert_eq!(browser.await.unwrap().0, 200);
    assert!(done.may_use_plan && done.account.is_none());
    // Whose account it is in, for the user to look at.
    let shown = done.key_page.unwrap();
    assert!(shown.starts_with("https://openrouter.ai/keys/") && !shown.contains("sk-or"));
    assert!(router_key(dir.path()));
    if std::env::var_os("OPENROUTER_API_KEY").is_none() {
        let page = connect.openrouter_key_page().unwrap().unwrap();
        assert!(page.starts_with("https://openrouter.ai/keys/") && page.len() == 27 + 64);
    }
    assert!(connect.remove_key("openrouter").unwrap());
    assert!(!router_key(dir.path()));
}

#[tokio::test]
async fn openrouter_by_code_and_when_it_goes_wrong() {
    let (openai, dir) = (OpenAi::start().await, tempfile::tempdir().unwrap());
    let connect = openai.connect(dir.path());
    let login = connect
        .start_login(LoginWith::OpenRouterByCode)
        .await
        .unwrap();
    assert!(login.port.is_none() && !login.link.contains("callback_url"));
    openai
        .state
        .lock()
        .unwrap()
        .visit(&format!("{}&state=", login.link), "x");
    login.paste().enter(" good\n").unwrap();
    login.wait(never()).await.unwrap();
    assert!(router_key(dir.path()));
    connect.remove_key("openrouter").unwrap();

    let login = connect
        .start_login(LoginWith::OpenRouterByCode)
        .await
        .unwrap();
    openai
        .state
        .lock()
        .unwrap()
        .visit(&format!("{}&state=", login.link), "x");
    login.paste().enter("bad").unwrap();
    let e = login.wait(never()).await.unwrap_err();
    assert!(e.to_string().contains("start the sign-in again"), "{e}");

    // "Not returned when the user denies access", so a no may come without the state.
    let login = connect.start_login(LoginWith::OpenRouter).await.unwrap();
    let no = format!(
        "http://localhost:{}/callback?error=access_denied",
        login.port.unwrap()
    );
    tokio::spawn(async move { open(&no).await });
    let e = login.wait(never()).await.unwrap_err();
    assert_eq!(problem(&e), &Problem::Declined);
    assert!(!router_key(dir.path()));
}
