//! Runs the interface: questions before the first session, then one session after another until the user leaves.

use crate::{
    Job, age, config, config::Layout, config::Settings, config::Theme, mcp, models::Catalog,
    place::Store, runtime, setup, shelf::Shelf,
};
use anyhow::Result;
use rw_core::{Command, Event, Files, Usage};
use rw_ext::{Ext, Trust};
use rw_llm::scripted::Pace;
use rw_tui::{HomeLook, Host, Later, Leave, Mode, ModelChoice, SessionInfo, Ui, UiOptions};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;

/// How many earlier sessions the interface knows about.
const SESSIONS: usize = 40;
/// Reading a longer one just for its title would take too long.
const LONGEST: u64 = 200 << 20;

pub fn open(job: Job, mut first: Option<String>, common: &crate::args::Common) -> Result<u8> {
    let rt = runtime()?;
    let result = rt.block_on(async {
        let mut job = job;
        // The screen comes first; the engine and its sandbox follow behind it.
        let data = job.places.as_ref().map(|p| p.data.clone());
        let servers = mcp::Servers::start(vec![], &job.settings.user.allow_tools, data);
        let mut opts = options(&job, first.is_none() && !job.session.goes_on(), &servers);
        let mut ui = Ui::open(&opts)?;
        let (agreed, mut news) = agree(&mut ui, &job, &opts).await?;
        for server in agreed {
            servers.add(server, false);
        }
        let result = loop {
            let (cmds, asked) = mpsc::channel(64);
            let (to_ui, events) = mpsc::channel(256);
            let own = servers.clone();
            let engine = tokio::spawn(bring_up(
                job,
                own,
                asked,
                to_ui,
                first.take(),
                std::mem::take(&mut news),
            ));
            let left = ui.session(cmds, events, &opts).await;
            let id = match &left {
                Ok(Leave::Open(id)) => id.clone(),
                _ => {
                    // The terminal comes back first. Files may still be on their way into the project.
                    drop(ui);
                    match finish(engine).await {
                        Ok(old) => {
                            let said = farewell(&old, common).await;
                            forget_empty(old);
                            // The terminal may be gone.
                            let _ = writeln!(std::io::stdout(), "{}", said.unwrap_or_default());
                        }
                        // That is why the interface ended, and says more.
                        Err(e) => break Err(e),
                    }
                    break left;
                }
            };
            job = engine.await??;
            match another(&job, common, &id) {
                Ok(next) => forget_empty(std::mem::replace(&mut job, next)),
                // Then the one that was open goes on.
                Err(e) => news.push(format!("Session {id} cannot be opened: {e:#}")),
            }
            opts = options(&job, false, &servers);
        };
        servers.shutdown().await;
        result
    });
    rt.shutdown_timeout(Duration::from_secs(2));
    result.map(|_| crate::run::OK)
}

fn options(job: &Job, home: bool, servers: &Arc<mcp::Servers>) -> UiOptions {
    let user = &job.settings.user;
    let demo = job.places.is_none();
    let detected = || Some(Ext::load(job.places.clone()?).detected.check()?.to_string());
    let check = job.settings.check.clone().or_else(detected);
    let example = match &check {
        _ if demo => "Fix the failing tests".into(),
        Some(c) => format!("Run {c} and fix what fails"),
        None => "Explain how this project fits together".into(),
    };
    UiOptions {
        theme: mode(user.theme),
        look: HomeLook {
            theme: user.home.clone().unwrap_or("koi".into()),
            version: mode(user.home_version),
            gallery: user.home_layout == Layout::Gallery,
        },
        unconnected: home && !demo && job.model.name() == crate::models::NO_MODEL,
        welcome: home && user.home.is_none() && first_time(),
        reduced_motion: user.reduced_motion,
        work: match user.mode {
            config::Mode::Ask => rw_tui::Work::Ask,
            config::Mode::Edits => rw_tui::Work::Edits,
            config::Mode::Auto => rw_tui::Work::Auto,
            config::Mode::Plan => rw_tui::Work::Plan,
        },
        home,
        project: Some(job.project.clone()),
        model: job.model.name(),
        version: env!("CARGO_PKG_VERSION").into(),
        companion: !matches!(
            user.companion.as_deref().map(str::trim),
            Some("none" | "off" | "")
        ),
        pet: user
            .companion
            .as_deref()
            .and_then(rw_tui::Pet::find)
            .unwrap_or_default(),
        notify: match user.notify {
            config::Notify::Away => rw_tui::Notify::Away,
            config::Notify::Always => rw_tui::Notify::Always,
            config::Notify::Never => rw_tui::Notify::Never,
        },
        // Looked at when the settings were read.
        keys: rw_tui::Bindings::new(&user.keys).unwrap_or_default(),
        can_switch: !demo,
        example: Some(example),
        check: if demo {
            Some("python3 -m unittest".into())
        } else {
            check
        },
        crew: (!demo).then(|| job.session.dir.join("crew.jsonl")),
        host: Some(Arc::new(World {
            shelf: job.places.clone().map(|p| Shelf::new(p, servers.clone())),
            hub: (!demo)
                .then(|| crate::hub::Hub::new(job.settings.clone()).ok())
                .flatten(),
            settings: job.settings.clone(),
            sessions: job.session.dir.parent().map(Path::to_path_buf),
            current: job.session.id.clone(),
        })),
        ..Default::default()
    }
}

fn mode(t: Theme) -> Mode {
    match t {
        Theme::Auto => Mode::Auto,
        Theme::Dark => Mode::Dark,
        Theme::Light => Mode::Light,
    }
}

/// The first time that the home screen shows for this user. Only says so once.
fn first_time() -> bool {
    let Ok(dir) = config::data_dir() else {
        return false;
    };
    let mark = std::fs::create_dir_all(&dir).and_then(|_| {
        std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(dir.join("welcomed"))
    });
    mark.is_ok()
}

/// Everything that wants to run outside the sandbox is shown in full, once. Returns the MCP servers that may start and
/// what else the user should know.
async fn agree(
    ui: &mut Ui,
    job: &Job,
    opts: &UiOptions,
) -> Result<(Vec<rw_mcp::ServerConfig>, Vec<String>)> {
    let Some(places) = &job.places else {
        return Ok((vec![], vec![]));
    };
    let trust = Trust::open(places);
    let ext = Ext::load(places.clone());
    let hooks = ext.hooks.pending(&ext.places, &trust);
    let (servers, news) = job.settings.servers();
    let known = |s: &rw_mcp::ServerConfig| trust.answer(&s.trust().fingerprint);
    let new: Vec<_> = servers.iter().filter(|s| known(s).is_none()).collect();
    // The same command at several moments is one question.
    let mut groups: Vec<Vec<&rw_ext::Approval>> = vec![];
    for a in &hooks {
        let same = |b: &&rw_ext::Approval| {
            (&a.what, &a.from, &a.files, &a.warnings) == (&b.what, &b.from, &b.files, &b.warnings)
        };
        match groups.iter_mut().find(|g| same(&g[0])) {
            Some(g) => g.push(a),
            None => groups.push(vec![a]),
        }
    }
    let mut list: Vec<rw_tui::Approval> = groups
        .iter()
        .map(|g| (g[0], titles(g)))
        .map(|(a, title)| rw_tui::Approval {
            title,
            what: a.what.clone(),
            from: a.from.clone(),
            facts: a.files.iter().map(|f| format!("It uses {f}")).collect(),
            warnings: a.warnings.clone(),
        })
        .collect();
    list.extend(new.iter().map(|s| mcp::question(s)));
    if !list.is_empty() {
        let answers = ui.approve(list, opts).await?;
        let (for_hooks, for_servers) = answers.split_at(groups.len().min(answers.len()));
        for (g, yes) in groups.iter().zip(for_hooks) {
            for a in g {
                if let Some(yes) = yes {
                    trust.record(a, *yes)?;
                }
            }
        }
        for (s, yes) in new.iter().zip(for_servers) {
            if let Some(yes) = yes {
                mcp::record(&trust, s, *yes)?;
            }
        }
    }
    let agreed = servers
        .iter()
        .filter(|s| known(s) == Some(true))
        .cloned()
        .collect();
    Ok((agreed, news))
}

/// "Run a hook after a tool (Edit) and after a tool fails (Edit)".
fn titles(group: &[&rw_ext::Approval]) -> String {
    let mut out = group[0].title.clone();
    for a in &group[1..] {
        out += " and ";
        out += a.title.strip_prefix("Run a hook ").unwrap_or(&a.title);
    }
    out
}

/// Starts the engine and sits between it and the interface: sends the first prompt once the tree is known, and ends
/// when the engine is really done.
async fn bring_up(
    job: Job,
    servers: Arc<mcp::Servers>,
    mut asked: mpsc::Receiver<Command>,
    to_ui: mpsc::Sender<Event>,
    first: Option<String>,
    news: Vec<String>,
) -> Result<Job> {
    let (mut job, mut news) = (job, news);
    // Plugins first: the engine reads what they bring.
    let begin = tokio::task::spawn_blocking(move || {
        let active = job.places.as_ref().map(crate::shelf::activate);
        setup(job.open_files()).map(|_| (job, active.unwrap_or_default()))
    });
    let (mut job, active) = begin.await??;
    news.extend(active.warnings);
    servers.of_plugins(active.servers);
    let (cmds, mut events) = setup(job.engine(Some(servers), true, None))?;
    let mut begin = Some((cmds.clone(), first, news, std::mem::take(&mut job.news)));
    tokio::spawn(async move {
        while let Some(c) = asked.recv().await {
            if cmds.send(c).await.is_err() {
                break;
            }
        }
    });
    while let Some(event) = events.recv().await {
        let tip = match &event {
            Event::Ready { tree, .. } => tree.steps.last().map(|s| s.id),
            _ => None,
        };
        match &event {
            Event::StepAdded { step } => job.tip = Some(step.id),
            Event::RaceEnded {
                winner: Some(step), ..
            } => job.tip = Some(*step),
            _ => {}
        }
        let _ = to_ui.send(event).await;
        if let Some(at) = tip
            && let Some((cmds, prompt, news, notes)) = begin.take()
        {
            for text in notes {
                let title = "Before you start".into();
                let _ = to_ui.send(Event::Notice { title, text }).await;
            }
            for text in news {
                let _ = to_ui.send(Event::Error { run: None, text }).await;
            }
            if let Some(text) = prompt {
                let _ = cmds.send(Command::Prompt { at, text }).await;
            }
        }
    }
    Ok(job)
}

/// What is not in the project yet, and how to go on. None when there is nothing to say.
async fn farewell(job: &Job, common: &crate::args::Common) -> Option<String> {
    // The demo says where its folder is.
    job.places.as_ref()?;
    let tree = rw_engine::load_tree(&job.session.steps()).ok()?;
    let newest = tree.steps.last()?.id;
    if newest == rw_core::ROOT {
        return None;
    }
    let left = async {
        let layer = *tree.layers(job.tip.unwrap_or(newest)).last()?;
        let plan = job.files.as_ref()?.plan_apply(layer);
        let plan = tokio::time::timeout(Duration::from_secs(2), plan).await;
        Some(plan.ok()?.ok()?.changes.len())
    };
    let mut go_on = "rewind -c".to_string();
    if let Some(project) = &common.project {
        let quoted = project.display().to_string().replace('\'', "'\\''");
        go_on += &format!(" --project '{quoted}'");
    }
    Some(rw_tui::clean(&match left.await {
        None | Some(0) => format!("To go on with this session: {go_on}"),
        Some(1) => format!("1 changed file is not in your folder yet. To go on: {go_on}"),
        Some(n) => format!("{n} changed files are not in your folder yet. To go on: {go_on}"),
    }))
}

async fn finish(engine: tokio::task::JoinHandle<Result<Job>>) -> Result<Job> {
    tokio::pin!(engine);
    if let Ok(done) = tokio::time::timeout(Duration::from_secs(1), &mut engine).await {
        return done?;
    }
    eprintln!("Saving the open steps...");
    engine.await?
}

fn another(job: &Job, common: &crate::args::Common, id: &str) -> Result<Job> {
    let store = Store::of(&job.project)?;
    let mut common = common.clone();
    if crate::last::Last::read(&store.sessions.join(id)).is_some() {
        // --model was about the session of the start.
        (common.model, common.effort) = (None, None);
    }
    let (project, places) = (job.project.clone(), job.places.clone());
    Job::new(
        &store,
        project,
        &common,
        Pace::Natural,
        places,
        Some(id.into()),
    )
}

/// A session in which nothing was said leaves no trace.
pub fn forget_empty(job: Job) {
    if job.places.is_none() {
        // The demo tells where its folder is.
        return;
    }
    let steps = job.session.steps();
    let empty = std::fs::read(&steps).is_ok_and(|b| b.iter().filter(|&&c| c == b'\n').count() <= 1);
    let dir = job.session.dir.clone();
    // One whose file was cut back because it was damaged holds more than its steps say.
    if empty && !crate::place::holds_damaged(&dir) {
        // Still locked by us, so nobody else can have begun to use it.
        let _ = std::fs::remove_dir_all(dir);
    }
    drop(job);
}

struct World {
    /// Plugins and MCP servers. None in the demo as well.
    shelf: Option<Arc<Shelf>>,
    /// None in the demo, which must not depend on anybody's accounts.
    hub: Option<crate::hub::Hub>,
    settings: Settings,
    sessions: Option<PathBuf>,
    current: String,
}

impl World {
    fn info(&self, model: Option<&str>) -> Option<rw_llm::ModelInfo> {
        Catalog(self.settings.clone()).info(model)
    }
}

impl Host for World {
    fn models(&self) -> Later<Result<Vec<ModelChoice>, String>> {
        let settings = self.settings.clone();
        Box::pin(async move {
            let list = crate::models::list(&settings)
                .await
                .map_err(|e| format!("{e:#}"))?;
            Ok(list.iter().map(|(name, m)| choice(name, m)).collect())
        })
    }

    fn past(&self) -> Later<Vec<SessionInfo>> {
        let (dir, current) = (self.sessions.clone(), self.current.clone());
        Box::pin(async move {
            let read = move || {
                let Some(sessions) = dir else { return vec![] };
                let list = peek(&Store { sessions }, SESSIONS + 1);
                list.into_iter()
                    .filter(|s| s.id != current && s.steps > 0)
                    .collect()
            };
            tokio::task::spawn_blocking(read).await.unwrap_or_default()
        })
    }

    fn sizes(&self) -> Later<Vec<(String, String)>> {
        let dir = self.sessions.clone();
        Box::pin(async move {
            let weigh = move || {
                let Some(sessions) = dir else { return vec![] };
                let list = Store {
                    sessions: sessions.clone(),
                }
                .list();
                let ids = list.unwrap_or_default().into_iter().take(SESSIONS + 1);
                let one = |(id, _): (String, _)| {
                    let size = crate::place::size(&sessions.join(&id));
                    (id, crate::tidy::bytes(size))
                };
                ids.map(one).collect()
            };
            tokio::task::spawn_blocking(weigh).await.unwrap_or_default()
        })
    }

    fn rename(&self, name: &str) -> Result<String, String> {
        let sessions = self.sessions.clone().ok_or("There is no session")?;
        let store = Store { sessions };
        let named = store.rename(&self.current, name);
        named.map_err(|e| format!("{e:#}"))
    }

    fn delete(&self, id: &str) -> Later<Result<String, String>> {
        let (dir, current, id) = (self.sessions.clone(), self.current.clone(), id.to_string());
        Box::pin(async move {
            let sessions = dir.ok_or("There are no sessions")?;
            if id == current {
                return Err("The open session cannot be deleted".into());
            }
            let gone = tokio::task::spawn_blocking(move || Store { sessions }.delete(&id));
            match gone.await {
                Ok(Ok(room)) => Ok(crate::tidy::bytes(room)),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(e) => Err(e.to_string()),
            }
        })
    }

    fn cost(&self, model: Option<&str>, usage: &Usage) -> Option<f64> {
        Some(self.info(model)?.price?.cost(usage))
    }

    fn efforts(&self, model: Option<&str>) -> Vec<String> {
        self.info(model).map_or(vec![], |i| i.efforts)
    }

    fn beside(&self, model: Option<&str>) -> Option<String> {
        crate::accounts::on_plan(&self.settings, model).map(|_| rw_connect::IN_USE.into())
    }

    fn can_connect(&self) -> bool {
        self.hub.is_some()
    }

    fn connect(&self, ask: rw_tui::connect::Ask, tell: rw_tui::connect::Tell) {
        if let Some(hub) = &self.hub {
            hub.answer(ask, tell);
        }
    }

    fn has_shelf(&self) -> bool {
        self.shelf.is_some()
    }

    fn shelf(&self, ask: rw_tui::shelf::Ask, tell: rw_tui::shelf::Tell) {
        if let Some(shelf) = &self.shelf {
            shelf.clone().serve(ask, tell);
        }
    }

    fn fallback(&self) -> Vec<String> {
        crate::relay::list()
    }

    fn set_fallback(&self, list: Vec<String>) -> Result<(), String> {
        for name in &list {
            crate::relay::own_company(&self.settings, name)
                .and_then(|()| self.settings.server_for(Some(name)))
                .map_err(|e| format!("{name} cannot be used: {e:#}"))?;
        }
        config::keep(&[("fallback", &list.join(", "))]).map_err(|e| format!("{e:#}"))?;
        crate::relay::set(list);
        Ok(())
    }

    fn helper(&self) -> Option<String> {
        crate::models::helper()
    }

    fn set_helper(&self, name: Option<&str>) -> Result<(), String> {
        if let Some(name) = name {
            if name.starts_with(crate::teams::PREFIX) {
                return Err("A guest cannot be the model for all helpers".into());
            }
            crate::relay::own_company(&self.settings, name)
                .and_then(|()| self.settings.server_for(Some(name)))
                .map_err(|e| format!("{name} cannot be used: {e:#}"))?;
        }
        config::keep(&[("helper_model", name.unwrap_or_default())])
            .map_err(|e| format!("{e:#}"))?;
        crate::models::set_helper(name);
        Ok(())
    }

    fn keep_pet(&self, id: &str) -> Result<(), String> {
        config::keep(&[("companion", id)]).map_err(|e| format!("{e:#}"))
    }

    fn keep(&self, look: &HomeLook) -> Result<(), String> {
        let version = match look.version {
            Mode::Auto => "auto",
            Mode::Dark => "dark",
            Mode::Light => "light",
        };
        let layout = if look.gallery { "gallery" } else { "centre" };
        config::keep(&[
            ("home", &look.theme),
            ("home_version", version),
            ("home_layout", layout),
        ])
        .map_err(|e| format!("{e:#}"))
    }
}

/// Lists of models also hold some that only make pictures, sound or numbers.
pub fn chats(id: &str) -> bool {
    const OTHER: [&str; 13] = [
        "embed",
        "whisper",
        "tts",
        "dall-e",
        "image",
        "moderation",
        "realtime",
        "audio",
        "transcribe",
        "sora",
        "veo",
        "imagen",
        "guard",
    ];
    let id = id.to_lowercase();
    !OTHER.iter().any(|o| id.contains(o))
}

pub fn choice(provider: &str, m: &rw_llm::ModelInfo) -> ModelChoice {
    let mut about = vec![];
    if let Some(p) = &m.price {
        about.push(format!(
            "${} in, ${} out",
            dollars(p.rates.input),
            dollars(p.rates.output)
        ));
    }
    if let Some(c) = m.context {
        about.push(match c {
            1_000_000.. => format!("{}m context", (c as f64 / 1e5).round() / 10.0),
            _ => format!("{}k context", c / 1000),
        });
    }
    let id = if provider.is_empty() {
        m.id.clone()
    } else {
        format!("{provider}/{}", m.id)
    };
    ModelChoice {
        id,
        about: about.join("  "),
    }
}

/// Per million tokens, without noise from the arithmetic.
fn dollars(d: f64) -> String {
    let d = (d * 1000.0).round() / 1000.0;
    if d >= 0.1 && (d * 100.0).fract().abs() < 1e-6 && d.fract() != 0.0 {
        format!("{d:.2}")
    } else {
        format!("{d}")
    }
}

/// The newest sessions, as the interface lists them.
fn peek(store: &Store, most: usize) -> Vec<SessionInfo> {
    let list = store.list().unwrap_or_default();
    let one = |(id, at): (String, std::time::SystemTime)| {
        let size = std::fs::metadata(store.sessions.join(&id).join("steps.jsonl")).ok()?;
        if size.len() > LONGEST {
            return None;
        }
        let seen = store.look(&id).ok()?;
        // Each conversation can be found by its name.
        let all: Vec<_> = std::iter::once(seen.title).chain(seen.also).collect();
        Some(SessionInfo {
            id,
            title: all.join("; "),
            when: ago(at.elapsed().unwrap_or_default()),
            steps: seen.steps,
            prompts: seen.prompts,
        })
    };
    list.into_iter().take(most).filter_map(one).collect()
}

fn ago(d: Duration) -> String {
    match age(d) {
        now if now == "just now" => now,
        other => format!("{other} ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rw_core::StepKind;

    #[test]
    fn words_for_models() {
        assert_eq!(
            ["0.075", "4", "0.25", "0.10", "12.50"],
            [0.075, 4.0, 0.25, 0.1, 12.5]
                .map(dollars)
                .each_ref()
                .map(|s| &s[..])
        );
        assert!(chats("claude-opus-5-6") && !chats("text-embedding-3-large"));
    }

    #[test]
    fn sessions_are_read_quickly_and_only_as_far_as_needed() {
        let dir = tempfile::tempdir().unwrap();
        let one = dir.path().join("20260101-000000");
        std::fs::create_dir(&one).unwrap();
        let step = |id, kind, text: &str| {
            let messages = vec![rw_core::Message::User { text: text.into() }];
            serde_json::to_string(&rw_core::Step {
                id,
                parent: None,
                run: 1,
                kind,
                title: text.chars().take(8).collect(),
                messages,
                layer: None,
                changes: vec![],
                usage: Usage::default(),
                at: 0,
                took_ms: 0,
                typed: None,
            })
            .unwrap()
        };
        let text = [
            step(0, StepKind::Root, ""),
            step(1, StepKind::User, "fix the parser"),
            step(2, StepKind::Model, "x"),
            step(3, StepKind::User, "again"),
        ]
        .join("\n");
        std::fs::write(one.join("steps.jsonl"), text + "\n").unwrap();
        let store = Store {
            sessions: dir.path().into(),
        };
        let list = peek(&store, 5);
        assert_eq!(
            (list[0].title.as_str(), list[0].steps),
            ("Fix the parser", 3)
        );
        assert_eq!(list[0].prompts, ["fix the parser", "again"]);
        assert_eq!(list[0].when, "just now");
    }
}
