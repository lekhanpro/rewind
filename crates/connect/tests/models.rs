//! Keys, lists of models, free ones, and servers on this machine, against made-up servers.

mod fake;

use fake::{Got, OpenAi, Say, say, serve};
use rw_connect::{Browser, Connect, LocalServer, Problem, Program, State};
use rw_core::CancellationToken;
use rw_llm::keys::{Keys, Place};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

fn connect(dir: &Path) -> Connect {
    let keys = Keys::at(dir.join("keys.json"), None);
    let connect = Connect::at(dir.into(), keys, Default::default()).unwrap();
    connect.with_browser(Browser::None)
}

fn state(c: &Connect, id: &str) -> State {
    let all = c.status().unwrap();
    all.into_iter().find(|s| s.provider.id == id).unwrap().state
}

#[tokio::test]
async fn keys_are_checked_kept_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    // Not one that a developer is likely to have in the environment.
    assert_eq!(state(&c, "moonshot"), State::Off);
    let e = c.config("moonshot", "kimi-k3").unwrap_err().to_string();
    assert!(
        e.contains("https://platform.kimi.ai/console/api-keys"),
        "{e}"
    );
    for (id, key, says) in [
        ("moonshot", "sk-or-v1-x", "OpenRouter"),
        ("moonshot", "two words", "not a key"),
        ("chatgpt", "x", "takes no key"),
        ("nobody", "x", "There are: chatgpt, anthropic"),
    ] {
        let e = c.add_key(id, key).unwrap_err().to_string();
        assert!(e.contains(says), "{id}: {e}");
    }
    assert!(!dir.path().join("keys.json").exists());
    let place = Place::File(dir.path().join("keys.json"));
    assert_eq!(c.add_key("moonshot", " sk-1\n").unwrap(), place);
    let also_kept = false;
    assert_eq!(state(&c, "moonshot"), State::Key { place, also_kept });
    let config = c.config("moonshot", "kimi-k3").unwrap();
    assert_eq!(config.base_url, "https://api.moonshot.ai/v1");
    assert_eq!(
        (config.model.as_str(), config.api_key.as_deref()),
        ("kimi-k3", Some("sk-1"))
    );
    assert!(c.remove_key("moonshot").unwrap() && !c.remove_key("moonshot").unwrap());
    assert_eq!(state(&c, "moonshot"), State::Off);
}

#[tokio::test]
async fn an_address_that_needs_more_than_a_key() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    if std::env::var_os("CLOUDFLARE_ACCOUNT_ID").is_some() {
        return;
    }
    c.add_key("cloudflare", "k").unwrap();
    assert_eq!(state(&c, "cloudflare"), State::Needs("Account ID"));
    let e = c.config("cloudflare", "m").unwrap_err().to_string();
    assert!(e.contains("Account ID"), "{e}");
    // It becomes a part of the address, where the key is sent.
    for bad in ["", "a/b", "x@evil.example", "..", "a b"] {
        assert!(c.add_need("cloudflare", bad).is_err(), "{bad}");
    }
    c.add_need("cloudflare", "0123abc").unwrap();
    let config = c.config("cloudflare", "@cf/x").unwrap();
    let url = "https://api.cloudflare.com/client/v4/accounts/0123abc/ai/v1";
    assert_eq!(
        (config.base_url.as_str(), config.model.as_str()),
        (url, "@cf/x")
    );
    assert!(state(&c, "cloudflare").ready());
}

#[tokio::test]
async fn free_models_that_only_work_elsewhere_are_not_offered() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    c.add_key("zen", "oc_sk_1").unwrap();
    let e = c.config("zen", "jev-1.13-free").unwrap_err();
    assert!(e.to_string().contains("OpenCode"), "{e}");
    c.config("zen", "glm-5.3").unwrap();
}

/// Answers in the way of Ollama.
fn ollama(got: Got) -> Say {
    match got.path.as_str() {
        "/api/tags" => say(
            200,
            json!({"models": [
            {"name": "coder:30b", "model": "coder:30b", "size": 18_000_000_000u64,
                "details": {"parameter_size": "30B", "quantization_level": "Q4_K_M"}},
            {"name": "embed", "model": "embed", "size": 5},
            {"name": "big:cloud", "model": "big:cloud", "size": 300, "remote_host": "https://ollama.com:443"}]}),
        ),
        "/api/ps" => say(
            200,
            json!({"models": [{"model": "coder:30b", "context_length": 4096}]}),
        ),
        "/api/show" => match got.json()["model"].as_str().unwrap() {
            "coder:30b" => say(
                200,
                json!({"capabilities": ["completion", "tools"], "model_info": {"q.context_length": 262_144}}),
            ),
            "embed" => say(
                200,
                json!({"capabilities": ["embedding"], "model_info": {}}),
            ),
            _ => say(
                200,
                json!({"capabilities": ["completion", "tools", "vision"], "model_info": {}}),
            ),
        },
        _ => say(404, json!({"error": "x"})),
    }
}

#[tokio::test]
async fn finds_what_runs_here() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    let studio = |got: Got| match got.path.as_str() {
        "/api/v1/models" => say(
            200,
            json!({"models": [
            {"type": "llm", "key": "google/gemma", "display_name": "Gemma", "size_bytes": 7, "params_string": "26B",
                "loaded_instances": [{"config": {"context_length": 8192}}], "max_context_length": 262_144,
                "capabilities": {"vision": true, "trained_for_tool_use": true}},
            {"type": "embedding", "key": "nomic"}]}),
        ),
        _ => say(404, json!(null)),
    };
    let llama = |got: Got| match got.path.as_str() {
        "/v1/models" => say(
            200,
            json!({"object": "list", "data": [{"id": "m.gguf", "owned_by": "llamacpp",
            "meta": {"n_ctx_train": 131_072, "size": 9}}]}),
        ),
        "/props" => say(
            200,
            json!({"default_generation_settings": {"n_ctx": 65_536}, "modalities": {"vision": false},
            "chat_template_caps": {"supports_tools": true}}),
        ),
        _ => say(404, json!(null)),
    };
    let vllm = |_: Got| {
        say(
            200,
            json!({"object": "list", "data": [{"id": "org/m", "owned_by": "vllm", "max_model_len": 40_960}]}),
        )
    };
    let web = |_: Got| say(200, json!("<html>somebody's own site</html>"));
    let locked = |_: Got| say(401, json!({"error": {"message": "no key"}}));
    let ports = [
        (serve(ollama).await, Program::Ollama),
        (serve(studio).await, Program::LmStudio),
        (serve(llama).await, Program::LlamaCpp),
        (serve(vllm).await, Program::LlamaCpp),
        (serve(web).await, Program::Vllm),
        (serve(locked).await, Program::Jan),
        // Nobody is there.
        (1, Program::Sglang),
    ];
    // On a busy machine not all have answered in time. How long it takes is the matter of the next test.
    let mut found = c.local_at(&ports).await;
    for _ in 0..20 {
        let detailed = |s: &LocalServer| s.models.iter().all(|m| m.tools.is_some());
        if found.len() == 5 && found[..3].iter().all(detailed) {
            break;
        }
        found = c.local_at(&ports).await;
    }
    let who: Vec<_> = found
        .iter()
        .map(|s| (s.program, s.models.len(), s.needs_key))
        .collect();
    assert_eq!(
        who,
        [
            (Program::Ollama, 2, false),
            (Program::LmStudio, 1, false),
            (Program::LlamaCpp, 1, false),
            (Program::Vllm, 1, false),
            (Program::Jan, 0, true)
        ]
    );
    let coder = &found[0].models[0];
    assert_eq!(
        (coder.size, coder.tools),
        (Some(18_000_000_000), Some(true))
    );
    assert_eq!(
        (coder.context, coder.most_context),
        (Some(4096), Some(262_144))
    );
    assert_eq!((coder.loaded, coder.cloud), (Some(true), false));
    assert!(coder.warning().unwrap().contains("too little context"));
    let cloud = &found[0].models[1];
    assert!(cloud.cloud && cloud.pictures == Some(true) && cloud.loaded == Some(false));
    assert_eq!(
        found[0].base_url,
        format!("http://127.0.0.1:{}/v1", ports[0].0)
    );
    assert!(found.iter().all(LocalServer::here));
    let gemma = &found[1].models[0];
    assert_eq!((gemma.context, gemma.tools), (Some(8192), Some(true)));
    let gguf = &found[2].models[0];
    assert_eq!(
        (gguf.context, gguf.most_context),
        (Some(65_536), Some(131_072))
    );
    assert_eq!((gguf.tools, gguf.pictures), (Some(true), Some(false)));
    assert_eq!(found[3].models[0].context, Some(40_960));
}

#[tokio::test]
async fn slow_servers_do_not_hold_up_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    let slow = |got: Got| Say {
        wait: Duration::from_secs(5),
        ..ollama(got)
    };
    // The list comes at once, the details never.
    let half = |got: Got| Say {
        wait: Duration::from_secs(if got.path == "/api/tags" { 0 } else { 5 }),
        ..ollama(got)
    };
    let ports = [
        (serve(slow).await, Program::Ollama),
        (serve(half).await, Program::Ollama),
    ];
    let start = Instant::now();
    let found = c.local_at(&ports).await;
    let took = start.elapsed();
    // 300 ms by the clock. A busy machine that runs all tests at once may come back to us later than that.
    assert!(
        took >= Duration::from_millis(290) && took < Duration::from_secs(1),
        "{took:?}"
    );
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].models.len(), found[0].models[0].tools), (3, None));
}

#[tokio::test]
async fn looks_at_an_address_that_was_typed() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    let own = |got: Got| match (got.path.as_str(), got.head.contains("Bearer right")) {
        ("/v1/models", true) => say(200, json!({"object": "list", "data": [{"id": "m"}]})),
        ("/v1/models", false) => say(401, json!({"error": "x"})),
        _ => say(404, json!(null)),
    };
    let port = serve(own).await;
    for address in [
        format!("localhost:{port}"),
        format!("http://127.0.0.1:{port}/v1/"),
    ] {
        let found = c.ask(&address, Some("right")).await.unwrap();
        assert!(found.base_url.ends_with("/v1") && !found.base_url.ends_with("/v1/v1"));
        assert_eq!(found.models[0].id, "m");
    }
    for (address, key, says) in [
        (format!("localhost:{port}"), None, "wants a key"),
        (
            format!("localhost:{port}"),
            Some("wrong"),
            "does not accept",
        ),
        ("localhost:1".into(), None, "cannot connect"),
        ("ftp://x".into(), None, "not an address"),
        ("".into(), None, "not an address"),
    ] {
        let e = c.ask(&address, key).await.unwrap_err().to_string();
        assert!(e.contains(says), "{address}: {e}");
    }
}

/// Takes one connection and gives the first bytes that come.
async fn overhear(l: tokio::net::TcpListener) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut bytes = vec![0; 4096];
    let (mut s, _) = l.accept().await.unwrap();
    let n = s.read(&mut bytes).await.unwrap();
    bytes.truncate(n);
    bytes
}

#[tokio::test]
async fn a_key_is_not_sent_for_all_to_read() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    // Encrypted when nothing was said. The name leads to this machine only so that nothing leaves it.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("llm.company.localhost:{}", l.local_addr().unwrap().port());
    let heard = tokio::spawn(overhear(l));
    let e = c.ask(&address, Some("sk-company")).await.unwrap_err();
    let e = e.to_string();
    assert!(e.contains(&format!("type http://{address}")), "{e}");
    // Not every system resolves such names.
    if let Ok(heard) = tokio::time::timeout(Duration::from_millis(500), heard).await {
        let heard = heard.unwrap();
        // The first byte of TLS.
        assert_eq!(heard[0], 0x16);
        assert!(!String::from_utf8_lossy(&heard).contains("sk-company"));
    }

    // Nothing at all without encryption. This address is for documentation and leads nowhere: RFC 5737.
    let e = c.ask("http://me:pw@192.0.2.1:9", Some("k")).await;
    let e = e.unwrap_err();
    assert!(
        matches!(e.downcast_ref(), Some(Problem::NotEncrypted(_))),
        "{e}"
    );
    assert!(
        e.to_string()
            .contains("http://192.0.2.1:9 is not encrypted"),
        "{e}"
    );
}

#[tokio::test]
async fn a_key_goes_out_unencrypted_when_the_user_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    let own = |_: Got| say(200, json!({"object": "list", "data": [{"id": "m"}]}));
    let address = format!("http://llm.company.localhost:{}", serve(own).await);
    let e = c.ask(&address, Some("k")).await.unwrap_err();
    assert!(
        matches!(e.downcast_ref(), Some(Problem::NotEncrypted(_))),
        "{e}"
    );
    match c.ask_in_the_clear(&address, Some("k")).await {
        Ok(found) => {
            assert!(!found.here());
            assert!(found.privacy(&found.models[0]).contains("not encrypted"));
        }
        // Not every system resolves such names.
        Err(e) => assert!(e.to_string().contains("cannot connect"), "{e}"),
    }
    // Without a key there is no secret to lose, and the answer says where the content would go.
    assert!(!matches!(
        c.ask(&address, None)
            .await
            .map_err(|e| e.downcast::<Problem>()),
        Err(Ok(Problem::NotEncrypted(_)))
    ));
}

fn lines(all: &[Value]) -> Say {
    Say {
        status: 200,
        body: all.iter().map(|v| format!("{v}\n")).collect(),
        wait: Duration::ZERO,
    }
}

async fn get_model(answer: Say) -> (anyhow::Result<()>, Vec<rw_connect::Progress>) {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    let answer = Mutex::new(Some(answer));
    let port = serve(move |got| {
        assert_eq!(
            (got.method.as_str(), got.path.as_str()),
            ("POST", "/api/pull")
        );
        assert_eq!(got.json()["model"], "coder");
        answer.lock().unwrap().take().unwrap()
    })
    .await;
    let server = LocalServer {
        program: Program::Ollama,
        base_url: format!("http://127.0.0.1:{port}/v1"),
        needs_key: false,
        models: vec![],
    };
    let (tell, mut told) = mpsc::channel(100);
    let done = c
        .pull(&server, " coder ", tell, CancellationToken::new())
        .await;
    let mut all = vec![];
    while let Some(p) = told.recv().await {
        all.push(p);
    }
    (done, all)
}

#[tokio::test]
async fn gets_a_model_with_progress() {
    let (done, steps) = get_model(lines(&[
        json!({"status": "pulling manifest"}),
        json!({"status": "pulling a", "digest": "a", "total": 100, "completed": 40}),
        json!({"status": "pulling b", "digest": "b", "total": 10}),
        json!({"status": "pulling a", "digest": "a", "total": 100, "completed": 100}),
        json!({"status": "success"}),
    ]))
    .await;
    done.unwrap();
    let far: Vec<_> = steps.iter().map(|p| (p.done, p.total)).collect();
    assert_eq!(far, [(0, 0), (40, 100), (40, 110), (100, 110), (100, 110)]);
    assert_eq!(steps[0].what, "pulling manifest");

    let (done, _) = get_model(lines(&[
        json!({"error": "pull model manifest: file does not exist"}),
    ]))
    .await;
    let e = done.unwrap_err().to_string();
    assert!(e.contains("knows no model called coder"), "{e}");
    let (done, _) = get_model(lines(&[
        json!({"status": "pulling a", "digest": "a", "total": 9}),
    ]))
    .await;
    let e = done.unwrap_err();
    assert!(matches!(e.downcast_ref(), Some(Problem::Later(_))), "{e}");
}

#[tokio::test]
async fn getting_a_model_can_be_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    let port = serve(|_| Say {
        wait: Duration::from_secs(60),
        ..say(200, json!({}))
    })
    .await;
    let mut server = LocalServer {
        program: Program::Ollama,
        base_url: format!("http://127.0.0.1:{port}/v1"),
        needs_key: false,
        models: vec![],
    };
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        stop.cancel();
    });
    let (tell, _told) = mpsc::channel(1);
    let e = c
        .pull(&server, "m", tell.clone(), cancel)
        .await
        .unwrap_err();
    assert_eq!(e.downcast_ref(), Some(&Problem::Cancelled));
    server.program = Program::Vllm;
    let e = c.pull(&server, "m", tell, CancellationToken::new()).await;
    assert!(e.unwrap_err().to_string().contains("vLLM"));
}

#[tokio::test]
async fn one_tiny_request() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path());
    let asked = Arc::new(Mutex::new(vec![]));
    let seen = asked.clone();
    let port = serve(move |got| {
        seen.lock().unwrap().push(got.json());
        match got.json()["model"].as_str() {
            Some("good") => Say {
                status: 200,
                body: "event: x\ndata: {\"choices\":[{\"delta\":{\"content\":\"ready\"},\"finish_reason\":\"stop\"}],\
                       \"usage\":{\"prompt_tokens\":20,\"completion_tokens\":1}}\n\ndata: [DONE]\n\n"
                    .into(),
                wait: Duration::ZERO,
            },
            _ => say(
                429,
                json!({"error": {"message": "x", "code": "subscription_sharing_usage_limit_exceeded"}}),
            ),
        }
    })
    .await;
    let server = LocalServer {
        program: Program::Unknown,
        base_url: format!("http://127.0.0.1:{port}/v1"),
        needs_key: false,
        models: vec![],
    };
    let never = CancellationToken::new;
    let done = c
        .test_config(server.config("good", None), never())
        .await
        .unwrap();
    assert_eq!(
        (done.model.as_str(), done.usage.input, done.usage.output),
        ("good", 20, 1)
    );
    assert_eq!(asked.lock().unwrap().len(), 1);
    // An error comes in plain words and at once, without trying again.
    let start = Instant::now();
    let e = c
        .test_config(server.config("bad", None), never())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("used up for now"), "{e:#}");
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(asked.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn nothing_runs_before_it_is_asked() {
    let openai = OpenAi::start().await;
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    let c = openai.connect(&empty);
    c.status().unwrap();
    assert_eq!(c.catalogue().len(), c.status().unwrap().len());
    // Looking makes no files either.
    assert!(!empty.exists());
}
