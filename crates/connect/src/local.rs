//! Model servers on this machine. Only the usual ports are asked, and where `OLLAMA_HOST` points; never the network.
//! The usual ports are from each program's own docs, read on 2026-12-25.

use crate::{
    chatgpt::body,
    oauth::{Problem, clean},
};
use anyhow::{Context, Result, bail, ensure};
use futures::{StreamExt, stream::FuturesUnordered};
use reqwest::{Client, Response, StatusCode, Url};
use rw_core::CancellationToken;
use rw_llm::{Config, Kind};
use serde_json::{Value, json};
use std::{collections::HashMap, net::IpAddr, time::Duration};
use tokio::{sync::mpsc, time::Instant};

/// All of the looking together takes no longer than this.
pub const PATIENCE: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Ollama,
    LmStudio,
    LlamaCpp,
    Vllm,
    Sglang,
    Jan,
    DockerModelRunner,
    /// Speaks OpenAI's format, but does not say what it is.
    Unknown,
}

impl Program {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
            Self::LlamaCpp => "llama.cpp",
            Self::Vllm => "vLLM",
            Self::Sglang => "SGLang",
            Self::Jan => "Jan",
            Self::DockerModelRunner => "Docker Model Runner",
            Self::Unknown => "Local server",
        }
    }
}

/// None means that the server does not say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalModel {
    pub id: String,
    pub name: Option<String>,
    /// Bytes on disk.
    pub size: Option<u64>,
    /// Such as "8.0B" and "Q4_K_M".
    pub parameters: Option<String>,
    pub quantization: Option<String>,
    /// Tokens that it has room for as it runs now.
    pub context: Option<u64>,
    /// The most that it was made for.
    pub most_context: Option<u64>,
    pub loaded: Option<bool>,
    pub tools: Option<bool>,
    pub pictures: Option<bool>,
    /// It is listed here but runs on the maker's servers, so it is neither local nor unlimited.
    pub cloud: bool,
}

impl LocalModel {
    /// What stands in the way of coding with it, in one line.
    pub fn warning(&self) -> Option<&'static str> {
        const ENOUGH: u64 = 32_000;
        let little = |n: Option<u64>| n.is_some_and(|n| n < ENOUGH);
        if self.tools == Some(false) {
            Some("cannot call tools, so it cannot read or change files")
        } else if little(self.most_context) {
            Some("has too little context for coding")
        } else if little(self.context) {
            Some("runs with too little context for coding; raise it in the settings of the server")
        } else if self.cloud {
            Some("runs on ollama.com, not on this machine")
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalServer {
    pub program: Program,
    /// For `rw_llm`, with the version, as in "http://127.0.0.1:11434/v1".
    pub base_url: String,
    /// It answers, but wants a key first.
    pub needs_key: bool,
    pub models: Vec<LocalModel>,
}

impl LocalServer {
    /// Whether it runs on this machine. `OLLAMA_HOST` and what the user types can lead anywhere.
    pub fn here(&self) -> bool {
        reach(&self.base_url) == Reach::Here
    }

    /// The machine it runs on, for people, with the port.
    pub fn host(&self) -> String {
        let url = Url::parse(&self.base_url).ok();
        let host = url.as_ref().and_then(|u| Some((u.host_str()?, u.port())));
        match host {
            Some((host, Some(port))) => clean(&format!("{host}:{port}")),
            Some((host, None)) => clean(host),
            None => clean(&self.base_url),
        }
    }

    /// Where the content goes with this model, in one or two sentences. To show wherever it can be chosen.
    pub fn privacy(&self, model: &LocalModel) -> String {
        if model.cloud {
            return "It is listed here but runs on the servers of Ollama, so what you send goes there.".into();
        }
        if self.here() {
            return "The model runs on this machine, and nothing leaves it.".into();
        }
        let host = self.host();
        match self.base_url.starts_with("https://") {
            true => format!("What you send goes to {host}, which is not this machine."),
            false => format!(
                "What you send goes to {host}, which is not this machine. The way there is not encrypted, so others on \
                 the network could read it."
            ),
        }
    }

    pub fn config(&self, model: &str, key: Option<String>) -> Config {
        Config {
            kind: Kind::OpenAi,
            base_url: self.base_url.clone(),
            model: model.into(),
            api_key: key,
            max_output: 0,
            headers: vec![],
        }
    }
}

/// How far away an address is, by the address alone. A name says nothing, except the one of this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    Here,
    /// In a network at home or at work.
    Near,
    Far,
}

fn reach(address: &str) -> Reach {
    let url = Url::parse(address).ok();
    let host = url.as_ref().and_then(Url::host_str).unwrap_or_default();
    if host == "localhost" {
        return Reach::Here;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let Ok(ip) = bare.parse::<IpAddr>() else {
        return Reach::Far;
    };
    let ip = ip.to_canonical();
    let near = match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    };
    // The address for listening everywhere leads here.
    if ip.is_loopback() || ip.is_unspecified() {
        Reach::Here
    } else if near {
        Reach::Near
    } else {
        Reach::Far
    }
}

/// Whether a key sent to this address could be read on the way: it is not encrypted, and leads out of this machine and
/// of a private network.
pub fn in_the_open(address: &str) -> bool {
    address
        .trim()
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        && reach(address.trim()) == Reach::Far
}

/// Those that cost nothing to use, which nobody can say of another machine, with the models that really run on them.
pub(crate) fn free(mut all: Vec<LocalServer>) -> Vec<LocalServer> {
    for server in &mut all {
        server.models.retain(|m| !m.cloud);
    }
    all.retain(|s| s.here() && !s.models.is_empty());
    all
}

/// A place to look at: the address without a path, the program that is usually there, and where it has its models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Spot {
    pub root: String,
    pub usual: Program,
    pub path: &'static str,
}

impl Spot {
    pub fn new(port: u16, usual: Program) -> Self {
        let path = match usual {
            // docs.docker.com/ai/model-runner/api-reference
            Program::DockerModelRunner => "/engines/v1",
            _ => "/v1",
        };
        Self {
            root: format!("http://127.0.0.1:{port}"),
            usual,
            path,
        }
    }
}

/// The usual places on this machine.
pub(crate) fn spots(ollama_host: Option<&str>) -> Vec<Spot> {
    let mut all = vec![
        // lmstudio.ai/docs/developer/rest/list
        Spot::new(1234, Program::LmStudio),
        // "a server that by default listens on 127.0.0.1:9931": tools/server/README.md of llama.cpp. It was 8080.
        Spot::new(9931, Program::LlamaCpp),
        Spot::new(8080, Program::LlamaCpp),
        // docs.vllm.ai/en/latest/getting_started/quickstart.html
        Spot::new(8000, Program::Vllm),
        // docs.sglang.io/basic_usage/send_request.html
        Spot::new(30000, Program::Sglang),
        // jan.ai/docs/desktop/api-server
        Spot::new(1337, Program::Jan),
        Spot::new(12434, Program::DockerModelRunner),
    ];
    let mut ollama = Spot::new(11434, Program::Ollama);
    if let Some(root) = ollama_host.and_then(ollama_root) {
        ollama.root = root;
    }
    all.retain(|s| s.root != ollama.root);
    all.insert(0, ollama);
    all
}

/// The address in `OLLAMA_HOST`, read as Ollama does: scheme and port may be missing, and an address for listening
/// everywhere means this machine. See docs.ollama.com/faq and envconfig/config.go in its source.
fn ollama_root(value: &str) -> Option<String> {
    let value = value.trim().trim_matches(['"', '\'']);
    if value.is_empty() {
        return None;
    }
    let (scheme, rest) = value.split_once("://").unwrap_or(("", value));
    let (scheme, usual) = match scheme {
        "" => ("http", 11434),
        "http" => ("http", 80),
        "https" => ("https", 443),
        _ => return None,
    };
    let rest = rest.split('/').next().unwrap_or_default();
    let rest = match rest.strip_prefix(':') {
        Some(port) => format!("127.0.0.1:{port}"),
        None => rest.to_string(),
    };
    let url = Url::parse(&format!("{scheme}://{rest}")).ok()?;
    let host = match url.host_str()? {
        "0.0.0.0" | "[::]" => "127.0.0.1",
        host => host,
    };
    // A parsed address has no port when it is the usual one of the scheme, so look at what was written.
    let written = rest
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    let port = match (url.port(), written) {
        (Some(port), _) => port,
        (None, true) => url.port_or_known_default()?,
        (None, false) => usual,
    };
    Some(format!("{scheme}://{host}:{port}"))
}

/// Asks all places at once and takes what has answered by `end`. Details that come too late are missing.
pub(crate) async fn find(http: &Client, spots: Vec<Spot>, end: Instant) -> Vec<LocalServer> {
    let (tell, mut told) = mpsc::channel::<(usize, LocalServer)>(64);
    let work = async {
        let mut all: FuturesUnordered<_> = spots
            .iter()
            .enumerate()
            .map(|(i, spot)| look(http, i, spot, tell.clone()))
            .collect();
        while all.next().await.is_some() {}
    };
    let mut found: HashMap<usize, LocalServer> = HashMap::new();
    tokio::pin!(work);
    let mut working = true;
    while working {
        tokio::select! {
            () = &mut work, if working => working = false,
            Some((i, server)) = told.recv() => drop(found.insert(i, server)),
            () = tokio::time::sleep_until(end) => break,
        }
    }
    while let Ok((i, server)) = told.try_recv() {
        found.insert(i, server);
    }
    let mut found: Vec<_> = found.into_iter().collect();
    found.sort_by_key(|(i, _)| *i);
    found.into_iter().map(|(_, server)| server).collect()
}

async fn get(http: &Client, url: String) -> Option<Response> {
    http.get(url).send().await.ok()
}

async fn json(response: Response) -> Option<Value> {
    if !response.status().is_success() {
        return None;
    }
    body(response).await.ok().filter(|v| !v.is_null())
}

/// Tells about a server as soon as it is known, and again with every detail.
async fn look(http: &Client, i: usize, spot: &Spot, tell: mpsc::Sender<(usize, LocalServer)>) {
    let root = &spot.root;
    // Each program is asked in its own way first, as that says more.
    let own = match spot.usual {
        Program::Ollama => Some("/api/tags"),
        Program::LmStudio => Some("/api/v1/models"),
        _ => None,
    };
    let base_url = format!("{root}{}", spot.path);
    let mut server = LocalServer {
        program: spot.usual,
        base_url,
        needs_key: false,
        models: vec![],
    };
    if let Some(path) = own {
        // Nobody listens there, so a second question has no answer either.
        let Some(response) = get(http, format!("{root}{path}")).await else {
            return;
        };
        if response.status() == StatusCode::UNAUTHORIZED {
            server.needs_key = true;
            let _ = tell.send((i, server)).await;
            return;
        }
        let list = json(response).await;
        let models = match (spot.usual, &list) {
            (Program::Ollama, Some(list)) => ollama_models(list),
            (_, Some(list)) => studio_models(list),
            _ => None,
        };
        if let Some(models) = models {
            server.models = models;
            let _ = tell.send((i, server.clone())).await;
            if spot.usual == Program::Ollama {
                ollama_details(http, i, root, server, tell).await;
            }
            return;
        }
    }
    let Some(response) = get(http, format!("{}/models", server.base_url)).await else {
        return;
    };
    if response.status() == StatusCode::UNAUTHORIZED {
        // Many other programs want a password. Without a list, nothing says that this one has models.
        let ours = body(response).await.is_ok_and(|v| !v["error"].is_null());
        if ours {
            server.needs_key = true;
            let _ = tell.send((i, server)).await;
        }
        return;
    }
    let Some(list) = json(response).await else {
        return;
    };
    let Some((program, models)) = open_models(&list, spot.usual) else {
        return;
    };
    (server.program, server.models) = (program, models);
    let _ = tell.send((i, server.clone())).await;
    if program == Program::LlamaCpp
        && let Some(response) = get(http, format!("{root}/props")).await
        && let Some(props) = json(response).await
    {
        for m in &mut server.models {
            let context = props.pointer("/default_generation_settings/n_ctx");
            m.context = context.and_then(Value::as_u64).filter(|n| *n > 0);
            // common/jinja/caps.h in its source.
            m.tools = props["chat_template_caps"]["supports_tools"].as_bool();
            m.pictures = props["modalities"]["vision"].as_bool().or(m.pictures);
        }
        let _ = tell.send((i, server)).await;
    }
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(clean).filter(|s| !s.is_empty())
}

/// docs.ollama.com/api/tags
fn ollama_models(list: &Value) -> Option<Vec<LocalModel>> {
    let entry = |m: &Value| {
        Some(LocalModel {
            id: text(&m["model"]).or(text(&m["name"]))?,
            size: m["size"].as_u64().filter(|n| *n > 0),
            parameters: text(&m["details"]["parameter_size"]),
            quantization: text(&m["details"]["quantization_level"]),
            cloud: text(&m["remote_host"]).is_some(),
            ..LocalModel::default()
        })
    };
    Some(
        list["models"]
            .as_array()?
            .iter()
            .filter_map(entry)
            .collect(),
    )
}

/// What the list leaves out: docs.ollama.com/api/ps and docs.ollama.com/api-reference/show-model-details
async fn ollama_details(
    http: &Client,
    i: usize,
    root: &str,
    mut server: LocalServer,
    tell: mpsc::Sender<(usize, LocalServer)>,
) {
    if let Some(response) = get(http, format!("{root}/api/ps")).await
        && let Some(running) = json(response).await
    {
        let running = running["models"].as_array().cloned().unwrap_or_default();
        for m in &mut server.models {
            let found = running.iter().find(|r| r["model"] == m.id.as_str());
            m.loaded = Some(found.is_some());
            m.context = found.and_then(|r| r["context_length"].as_u64());
        }
        let _ = tell.send((i, server.clone())).await;
    }
    let ids: Vec<String> = server.models.iter().map(|m| m.id.clone()).collect();
    let show = |n: usize, id: String| async move {
        let ask = http.post(format!("{root}/api/show"));
        let sent = ask.json(&json!({"model": id})).send();
        Some((n, json(sent.await.ok()?).await?))
    };
    // Few at a time, as somebody may have hundreds.
    let mut all = futures::stream::iter(ids.into_iter().enumerate())
        .map(|(n, id)| show(n, id))
        .buffer_unordered(16);
    while let Some(answer) = all.next().await {
        let Some((n, show)) = answer else { continue };
        let can = |what: &str| {
            let list = show["capabilities"].as_array()?;
            Some(list.iter().any(|c| c == what))
        };
        let m = &mut server.models[n];
        m.tools = can("tools");
        m.pictures = can("vision");
        let details = show["model_info"].as_object().into_iter().flatten();
        m.most_context = details
            .filter(|(k, _)| k.ends_with(".context_length"))
            .find_map(|(_, v)| v.as_u64());
        // Those that only make embeddings cannot chat.
        if can("completion") == Some(false) {
            m.id.clear();
        }
        let mut now = server.clone();
        now.models.retain(|m| !m.id.is_empty());
        let _ = tell.send((i, now)).await;
    }
}

/// lmstudio.ai/docs/developer/rest/list
fn studio_models(list: &Value) -> Option<Vec<LocalModel>> {
    let entry = |m: &Value| {
        let running = m["loaded_instances"].as_array();
        let context = running.and_then(|r| r.first()?.pointer("/config/context_length")?.as_u64());
        Some(LocalModel {
            id: text(&m["key"])?,
            name: text(&m["display_name"]),
            size: m["size_bytes"].as_u64(),
            parameters: text(&m["params_string"]),
            quantization: text(&m["quantization"]["name"]),
            context,
            most_context: m["max_context_length"].as_u64(),
            loaded: running.map(|r| !r.is_empty()),
            tools: m["capabilities"]["trained_for_tool_use"].as_bool(),
            pictures: m["capabilities"]["vision"].as_bool(),
            cloud: false,
        })
    };
    let all = list["models"].as_array()?.iter();
    Some(
        all.filter(|m| m["type"] == "llm")
            .filter_map(entry)
            .collect(),
    )
}

/// The list in OpenAI's format, with what llama.cpp and vLLM add to it. None when it is something else, since any
/// program may use these ports.
fn open_models(list: &Value, usual: Program) -> Option<(Program, Vec<LocalModel>)> {
    let data = list["data"].as_array()?;
    if data.iter().any(|m| !m["id"].is_string()) || data.is_empty() && list["object"] != "list" {
        return None;
    }
    let made_by = |who: &str| data.iter().any(|m| m["owned_by"] == who);
    let program = match usual {
        _ if made_by("llamacpp") => Program::LlamaCpp,
        _ if made_by("vllm") => Program::Vllm,
        _ if made_by("sglang") => Program::Sglang,
        // Nobody else says so, and these ports are used by all kinds of programs.
        Program::LlamaCpp | Program::Vllm | Program::Sglang => Program::Unknown,
        usual => usual,
    };
    let entry = |m: &Value| {
        let writes = m
            .pointer("/architecture/output_modalities")
            .and_then(Value::as_array);
        if writes.is_some_and(|w| !w.iter().any(|w| w == "text")) {
            return None;
        }
        let reads = m
            .pointer("/architecture/input_modalities")
            .and_then(Value::as_array);
        Some(LocalModel {
            id: text(&m["id"])?,
            size: m["meta"]["size"].as_u64(),
            context: m["max_model_len"].as_u64(),
            most_context: m["meta"]["n_ctx_train"].as_u64(),
            pictures: reads.map(|r| r.iter().any(|r| r == "image")),
            ..LocalModel::default()
        })
    };
    Some((program, data.iter().filter_map(entry).collect()))
}

/// Looks at an address that the user typed, with or without the version at the end. Without a scheme it is encrypted
/// everywhere but on this machine and in a private network. A key goes out unencrypted only `in_the_clear`.
pub(crate) async fn ask(
    http: &Client,
    address: &str,
    key: Option<&str>,
    in_the_clear: bool,
) -> Result<LocalServer> {
    let address = address.trim().trim_end_matches('/');
    let guessed = !address.contains("://");
    let full = match guessed {
        false => address.to_string(),
        true => match reach(&format!("http://{address}")) {
            Reach::Here | Reach::Near => format!("http://{address}"),
            Reach::Far => format!("https://{address}"),
        },
    };
    let url = Url::parse(&full).ok();
    let web = url.filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
    let url = web.with_context(|| {
        format!(
            "\"{}\" is not an address; it should be like http://localhost:8000/v1",
            clean(address)
        )
    })?;
    // What was typed may hold a password, and an address with other letters may look like this one.
    let shown = format!(
        "{}://{}",
        url.scheme(),
        url.authority().rsplit('@').next().unwrap_or_default()
    );
    if key.is_some() && in_the_open(url.as_str()) && !in_the_clear {
        return Err(Problem::NotEncrypted(format!(
            "the way to {shown} is not encrypted, so others on it could read your key and all that you send. Nothing was \
             sent. Use https:// if the server has it"
        ))
        .into());
    }
    let hint = match guessed && url.scheme() == "https" {
        true => format!(
            ". Without http:// in front Rewind uses encryption here. If this server has none, type http://{address}"
        ),
        false => "; is the server running?".into(),
    };
    let mut wants_key = false;
    for base_url in [full.clone(), format!("{full}/v1")] {
        let mut request = http
            .get(format!("{base_url}/models"))
            .timeout(Duration::from_secs(5));
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(e) if e.is_timeout() => bail!("nothing answered at {shown} in time"),
            Err(_) => bail!("cannot connect to {shown}{hint}"),
        };
        wants_key |= response.status() == StatusCode::UNAUTHORIZED;
        let Some(list) = json(response).await else {
            continue;
        };
        if let Some((program, models)) = open_models(&list, Program::Unknown) {
            return Ok(LocalServer {
                program,
                base_url,
                needs_key: false,
                models,
            });
        }
    }
    match (wants_key, key) {
        (true, None) => bail!("the server at {shown} wants a key"),
        (true, Some(_)) => bail!("the server at {shown} does not accept this key"),
        _ => bail!("something answers at {shown}, but it has no list of models in OpenAI's format"),
    }
}

// ---------------------------------------------------------------- getting models

/// How far a download is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// What Ollama says it is doing.
    pub what: String,
    /// Bytes. The whole grows at the start, while Ollama finds out what it needs.
    pub done: u64,
    pub total: u64,
}

/// docs.ollama.com/api/pull. Stopping keeps what is there, and Ollama goes on from it the next time.
pub(crate) async fn pull(
    http: &Client,
    server: &LocalServer,
    model: &str,
    progress: mpsc::Sender<Progress>,
    cancel: CancellationToken,
) -> Result<()> {
    ensure!(
        server.program == Program::Ollama,
        "{} cannot download models when asked from outside; do it there",
        server.program.name()
    );
    let model = model.trim();
    let odd = model.is_empty() || !model.bytes().all(|b| b.is_ascii_graphic());
    ensure!(!odd, "\"{}\" is not the name of a model", clean(model));
    let root = server.base_url.trim_end_matches("/v1");
    let work = async {
        let ask = http.post(format!("{root}/api/pull"));
        let sent = ask.json(&json!({"model": model, "stream": true})).send();
        let gone = || {
            Problem::Later(
                "the connection to Ollama broke; start the download again, it goes on from there"
                    .into(),
            )
        };
        let mut response = sent.await.map_err(|_| gone())?;
        if !response.status().is_success() {
            let why = body(response).await?;
            bail!(refused(
                model,
                why["error"].as_str().unwrap_or("it gave no reason")
            ));
        }
        let mut parts: HashMap<String, (u64, u64)> = HashMap::new();
        let mut buffer: Vec<u8> = vec![];
        let mut good = false;
        while let Some(bytes) = response.chunk().await.map_err(|_| gone())? {
            buffer.extend_from_slice(&bytes);
            ensure!(buffer.len() < 1 << 20, "Ollama sent something else");
            while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=end).collect();
                good |= step(&line, model, &mut parts, &progress)?;
            }
        }
        good |= step(&buffer, model, &mut parts, &progress)?;
        ensure!(good, gone());
        Ok(())
    };
    tokio::select! {
        done = work => done,
        () = cancel.cancelled() => Err(Problem::Cancelled.into()),
    }
}

/// One line of the answer. True when it is the last one.
fn step(
    line: &[u8],
    model: &str,
    parts: &mut HashMap<String, (u64, u64)>,
    progress: &mpsc::Sender<Progress>,
) -> Result<bool> {
    let Ok(line) = serde_json::from_slice::<Value>(line) else {
        return Ok(false);
    };
    if let Some(error) = line["error"].as_str() {
        bail!(refused(model, error));
    }
    let what = text(&line["status"]).unwrap_or_default();
    if let (Some(digest), Some(total)) = (line["digest"].as_str(), line["total"].as_u64()) {
        let done = line["completed"].as_u64().unwrap_or(0).min(total);
        parts.insert(digest.into(), (done, total));
    }
    let good = what == "success";
    let sum = |f: fn(&(u64, u64)) -> u64| parts.values().map(f).sum();
    // Whoever is too slow to look misses a step, and the download does not wait.
    let _ = progress.try_send(Progress {
        what,
        done: sum(|p| p.0),
        total: sum(|p| p.1),
    });
    Ok(good)
}

fn refused(model: &str, why: &str) -> String {
    if why.contains("file does not exist") {
        return format!(
            "Ollama knows no model called {model}. Look it up at https://ollama.com/search"
        );
    }
    format!("Ollama could not get {model}: {}", clean(why))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ollama_host_as_ollama_does() {
        for (value, root) in [
            ("127.0.0.1", "http://127.0.0.1:11434"),
            ("0.0.0.0:11500", "http://127.0.0.1:11500"),
            ("0.0.0.0", "http://127.0.0.1:11434"),
            (":11500", "http://127.0.0.1:11500"),
            ("[::]:11500", "http://127.0.0.1:11500"),
            ("[::1]", "http://[::1]:11434"),
            ("http://box", "http://box:80"),
            ("box:80", "http://box:80"),
            ("https://box.example/ollama", "https://box.example:443"),
            ("\"box:1\"", "http://box:1"),
        ] {
            assert_eq!(ollama_root(value).as_deref(), Some(root), "{value}");
        }
        for bad in ["", " ", "ftp://x", "a b"] {
            assert_eq!(ollama_root(bad), None, "{bad}");
        }
        assert_eq!(spots(None)[0].root, "http://127.0.0.1:11434");
        // Ollama on the port of another program is asked once, as Ollama.
        let all = spots(Some("127.0.0.1:8080"));
        let there: Vec<_> = all.iter().filter(|s| s.root.ends_with(":8080")).collect();
        assert_eq!((there.len(), there[0].usual), (1, Program::Ollama));
    }

    #[test]
    fn only_this_machine_is_this_machine() {
        for (address, is) in [
            ("http://localhost:1/v1", Reach::Here),
            ("http://LOCALHOST", Reach::Here),
            ("http://127.0.0.1:1", Reach::Here),
            ("http://127.8.0.1", Reach::Here),
            ("http://2130706433", Reach::Here),
            ("http://[::1]:1", Reach::Here),
            ("http://[::ffff:127.0.0.1]", Reach::Here),
            ("http://0.0.0.0:1", Reach::Here),
            ("http://192.168.1.5:1", Reach::Near),
            ("http://10.0.0.1", Reach::Near),
            ("http://172.31.0.1", Reach::Near),
            ("http://[fd00::1]", Reach::Near),
            ("http://[fe80::1]", Reach::Near),
            ("http://172.32.0.1", Reach::Far),
            ("http://8.8.8.8", Reach::Far),
            ("http://[2001:db8::1]", Reach::Far),
            ("http://box:1", Reach::Far),
            ("http://localhost.example.com", Reach::Far),
            ("http://127.0.0.1.example.com", Reach::Far),
            ("http://localhost@example.com", Reach::Far),
            ("http://a.localhost", Reach::Far),
            ("nonsense", Reach::Far),
        ] {
            assert_eq!(reach(address), is, "{address}");
        }
        for address in ["http://box.example", " HTTP://8.8.8.8/v1"] {
            assert!(in_the_open(address), "{address}");
        }
        for address in [
            "https://box.example",
            "http://10.0.0.1",
            "http://localhost:1",
        ] {
            assert!(!in_the_open(address), "{address}");
        }
    }

    #[test]
    fn a_server_elsewhere_is_not_called_local_or_free() {
        let model = LocalModel {
            id: "m".into(),
            ..LocalModel::default()
        };
        let cloud = LocalModel {
            cloud: true,
            ..model.clone()
        };
        // As `look` makes it from OLLAMA_HOST.
        let at = |host: &str| LocalServer {
            program: Program::Ollama,
            base_url: format!("{}/v1", ollama_root(host).unwrap()),
            needs_key: false,
            models: vec![model.clone(), cloud.clone()],
        };
        let (here, near, far) = (at("0.0.0.0"), at("192.168.1.5"), at("https://box.example"));
        assert!(here.here() && !near.here() && !far.here());
        assert!(here.privacy(&model).contains("nothing leaves"));
        assert!(here.privacy(&cloud).contains("servers of Ollama"));
        let text = near.privacy(&model);
        assert!(
            text.contains("192.168.1.5:11434") && text.contains("not encrypted"),
            "{text}"
        );
        let text = far.privacy(&model);
        assert!(
            text.contains("to box.example,") && !text.contains("encrypted"),
            "{text}"
        );
        let free = free(vec![here.clone(), near, far]);
        assert_eq!(free.len(), 1);
        assert_eq!((free[0].host(), free[0].models.len()), (here.host(), 1));
    }

    #[test]
    fn other_programs_on_these_ports_are_not_models() {
        for other in [
            json!({"data": []}),
            json!({"data": [{"title": "a post"}]}),
            json!({"items": []}),
            json!([1, 2]),
        ] {
            assert!(open_models(&other, Program::Vllm).is_none(), "{other}");
        }
        let plain = json!({"object": "list", "data": [{"id": "m"}]});
        assert_eq!(
            open_models(&plain, Program::Vllm).unwrap().0,
            Program::Unknown
        );
        let vllm = json!({"data": [{"id": "m", "owned_by": "vllm", "max_model_len": 9}]});
        let (program, models) = open_models(&vllm, Program::LlamaCpp).unwrap();
        assert_eq!((program, models[0].context), (Program::Vllm, Some(9)));
        let decides =
            json!({"data": [{"id": "m", "architecture": {"output_modalities": ["decisions"]}}]});
        assert!(open_models(&decides, Program::Vllm).unwrap().1.is_empty());
    }

    #[test]
    fn warnings_name_the_worst_first() {
        let m = |tools, context, most, cloud| LocalModel {
            tools: Some(tools),
            context: Some(context),
            most_context: Some(most),
            cloud,
            ..LocalModel::default()
        };
        assert!(
            m(false, 4096, 4096, false)
                .warning()
                .unwrap()
                .contains("tools")
        );
        assert!(
            m(true, 4096, 131_072, false)
                .warning()
                .unwrap()
                .contains("settings")
        );
        assert!(
            m(true, 4096, 4096, false)
                .warning()
                .unwrap()
                .contains("has too little")
        );
        assert!(
            m(true, 131_072, 131_072, true)
                .warning()
                .unwrap()
                .contains("ollama.com")
        );
        assert_eq!(m(true, 131_072, 131_072, false).warning(), None);
        assert_eq!(LocalModel::default().warning(), None);
    }
}
