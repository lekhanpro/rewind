//! The `rewind` command: reads settings, finds the session, and connects the parts.

mod accounts;
mod acp;
mod args;
mod arrive;
mod commits;
mod completions;
mod config;
mod connect;
mod diagnose;
mod doctor;
mod export;
mod hub;
mod interface;
mod keys;
mod last;
mod mcp;
mod models;
mod place;
mod plugin;
mod programs;
mod purse;
mod relay;
mod rooms;
mod run;
mod search;
mod servers;
mod setup;
mod shelf;
mod teams;
mod tidy;
mod update;

use anyhow::{Context, Result, anyhow, bail, ensure};
use args::{Cli, Cmd, Common, ExportArgs, McpCmd, RunArgs};
use config::Settings;
use models::Catalog;
use place::{Session, Store};
use run::SETUP;
use rw_core::{CancellationToken, Command, Event, Files, Provider, ROOT, StepId};
use rw_engine::{Diagnose, ExtraTools, Models, Places, Repair};
use rw_layers::Layers;
use rw_llm::scripted::{self, Pace};
use rw_tui::clean;
use std::{
    fs,
    io::{IsTerminal, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;

fn main() -> ExitCode {
    // Scripts of workflows run in this program started again. There this does not return.
    rw_flow::script_process();
    let given = args::parse(std::env::args_os().collect());
    let done = given.map_or_else(|e| setup(Err(anyhow!(e))), dispatch);
    match done {
        Ok(code) => code.into(),
        // The reader of our output went away, as in `rewind run ... | head`. Nothing to say to anyone.
        Err(e) if is_broken_pipe(&e) => run::FAILED.into(),
        Err(e) => {
            let (code, e) = match e.downcast::<Setup>() {
                Ok(Setup(e)) => (SETUP, e),
                Err(e) => (run::FAILED, e),
            };
            let _ = writeln!(std::io::stderr(), "rewind: {}", clean(&format!("{e:#}")));
            code.into()
        }
    }
}

fn is_broken_pipe(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
}

/// Something that went wrong before any work began, and that the user can put right.
#[derive(Debug)]
struct Setup(anyhow::Error);

impl std::fmt::Display for Setup {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}
impl std::error::Error for Setup {}

fn setup<T>(result: Result<T>) -> Result<T> {
    result.map_err(|e| anyhow::Error::new(Setup(e)))
}

fn dispatch(cli: Cli) -> Result<u8> {
    let mut cli = cli;
    // `rewind -c run "..."` can only mean one thing.
    if let Some(Cmd::Run(args)) = &mut cli.command {
        args.resume |= std::mem::take(&mut cli.resume);
        args.session = args.session.take().or(cli.session.take());
    }
    let common = &cli.common;
    if cli.command.is_some()
        && (cli.new || cli.resume || cli.session.is_some() || cli.prompt.is_some())
    {
        return setup(Err(anyhow!(
            "--continue and --session go with plain `rewind` and with `rewind run`, and not with this command"
        )));
    }
    match cli.command {
        None => {
            if let Some(meant) = cli.prompt.as_deref().and_then(args::meant_command) {
                return setup(Err(anyhow!(
                    "there is no command \"{}\". Did you mean `rewind {meant}`?",
                    cli.prompt.as_deref().unwrap_or_default().trim()
                )));
            }
            // An earlier session knows its model, and can be looked at without any.
            let earlier = cli.resume || cli.session.is_some();
            // Without a sandbox nothing works, and that is easier to explain in plain text.
            let text = || setup::is_first_time(common) && !setup::sandbox_works();
            if !earlier && text() && !setup(setup::run(true))? {
                return Ok(run::FAILED);
            }
            let (job, first) = setup(prepare_ui(&cli))?;
            interface::open(job, first, common)
        }
        Some(Cmd::Demo) => {
            let job = setup(prepare_demo(common))?;
            let place = job.project.clone();
            let shown = clean(&place.display().to_string());
            println!("The demo works on a copy in {shown}");
            println!("Begin with: Fix the failing tests\n");
            let code = interface::open(job, None, common)?;
            println!(
                "The demo project and its session are in {}.",
                clean(&place.with_file_name("").display().to_string())
            );
            println!("You can delete that folder whenever you like.");
            Ok(code)
        }
        Some(Cmd::Run(ref args)) => {
            let common = Common {
                headless: true,
                ..common.clone()
            };
            let (job, work) = setup(prepare_run(&common, args))?;
            headless(job, work)
        }
        Some(Cmd::Sessions(ref args)) => {
            let project = setup(place::project(common.project.as_deref()))?;
            if let Some(old) = &args.from {
                let store = Store::of(&project)?;
                if let Some(agent) = arrive::Agent::named(old) {
                    let (asked, id) = (common.project.as_deref(), args.import.as_deref());
                    arrive::arrive(&store, &project, asked, agent, id)?;
                    return Ok(run::OK);
                }
                if args.import.is_some() {
                    return setup(Err(anyhow!(
                        "--import goes with --from claude or --from codex"
                    )));
                }
                setup(store.take_from(&config::data_dir()?, old, &project))?;
            }
            if let Some(code) = tidy::tidy(&project, args)? {
                return Ok(code);
            }
            sessions(&project)?;
            Ok(run::OK)
        }
        Some(Cmd::Export(ref args)) => {
            let project = setup(place::project(common.project.as_deref()))?;
            setup(export(&project, args))?;
            Ok(run::OK)
        }
        Some(Cmd::Mcp { ref what }) => {
            let project = setup(place::project(common.project.as_deref()))?;
            let settings = setup(Settings::load(&project, common))?;
            let places = setup(mcp::places(&project))?;
            match what {
                None => mcp::show(&settings, &places, &runtime()?)?,
                Some(McpCmd::Allow { name }) => setup(mcp::answer(&settings, &places, name, true))?,
                Some(McpCmd::Deny { name }) => setup(mcp::answer(&settings, &places, name, false))?,
                Some(other) => setup(plugin::servers(other, &places, &runtime()?))?,
            }
            Ok(run::OK)
        }
        Some(Cmd::Guests { ref what }) => {
            setup(config::mine().and_then(|user| teams::show_guests(&user, what.as_ref())))
        }
        Some(Cmd::Workflow(ref args)) => {
            let common = Common {
                headless: true,
                ..common.clone()
            };
            match setup(teams::prepare_workflow(&common, args))? {
                Some((job, work)) => headless(job, work),
                None => Ok(run::OK),
            }
        }
        Some(Cmd::Plugin { ref what }) => {
            // Plugins are the user's, not a project's, so this works from anywhere.
            let project = match place::project(common.project.as_deref()) {
                Err(_) if common.project.is_none() => std::env::current_dir()?,
                other => setup(other)?,
            };
            let places = setup(mcp::places(&project))?;
            setup(plugin::plugin(what.as_ref(), &places, &runtime()?))?;
            Ok(run::OK)
        }
        Some(Cmd::Acp) => acp::acp(common),
        Some(Cmd::Restore { yes }) => {
            let project = setup(place::project(common.project.as_deref()))?;
            let good = restore(&Store::of(&project)?, &project, None, yes, true)?;
            Ok(if good { run::OK } else { run::FAILED })
        }
        Some(Cmd::Doctor) => {
            // People look here first when nothing works yet, from wherever they are.
            let (project, note) = match place::project(common.project.as_deref()) {
                Err(e) if common.project.is_none() => {
                    (std::env::current_dir()?, Some(format!("{e:#}")))
                }
                other => (setup(other)?, None),
            };
            let good = doctor::doctor(&project, note, Settings::load(&project, common));
            Ok(if good { run::OK } else { run::FAILED })
        }
        Some(Cmd::Setup) => {
            let good = setup(setup::run(false))?;
            Ok(if good { run::OK } else { run::FAILED })
        }
        Some(Cmd::Connect(ref args)) => {
            let good = setup(connect::connect(args))?;
            Ok(if good { run::OK } else { run::FAILED })
        }
        Some(Cmd::Keys { ref what }) => {
            setup(keys::keys(what.as_ref()))?;
            Ok(run::OK)
        }
        Some(Cmd::Update { check }) => {
            let good = setup(update::update(check))?;
            Ok(if good { run::OK } else { run::FAILED })
        }
        Some(Cmd::Completions { shell }) => {
            completions::print(shell)?;
            Ok(run::OK)
        }
        Some(Cmd::Man) => {
            completions::man()?;
            Ok(run::OK)
        }
        Some(Cmd::InitConfig) => {
            setup(init_config())?;
            Ok(run::OK)
        }
    }
}

/// Everything needed to start the engine.
struct Job {
    project: PathBuf,
    /// The same folder in the words of the user, who may have come through a link.
    spelled: PathBuf,
    settings: Settings,
    model: Arc<dyn Provider>,
    session: Session,
    /// None until `open_files`, which takes a moment.
    files: Option<Layers>,
    /// None for the demo, which must not depend on anybody's files.
    places: Option<Places>,
    /// Those the user has agreed to.
    servers: Vec<rw_mcp::ServerConfig>,
    /// Those of plugins, to which the user has agreed there.
    plugged: Vec<rw_mcp::ServerConfig>,
    /// The guest that works instead of the model.
    guest: Option<String>,
    /// Workflows can be started although nobody looks on.
    workflows: bool,
    /// Who works from the start.
    last: Option<last::Last>,
    /// What the user should know at the start.
    news: Vec<String>,
    /// The step that the interface was at in the end.
    tip: Option<StepId>,
}

struct Fix(Layers);

#[async_trait::async_trait]
impl Repair for Fix {
    async fn interrupted(&self) -> Result<Vec<(String, u32)>> {
        self.0.interrupted().await
    }
    async fn restore(&self, id: &str) -> Result<()> {
        self.0.restore(id).await
    }
}

impl Job {
    /// Opens the session `id`, or a new one. The order matters: a missing key or a bad file is reported before a session
    /// folder is made.
    fn new(
        store: &Store,
        project: PathBuf,
        common: &Common,
        pace: Pace,
        places: Option<Places>,
        id: Option<String>,
    ) -> Result<Self> {
        let mut settings = Settings::load(&project, common)?;
        let mut news = vec![];
        if let Some(id) = &id {
            store.steps(id)?;
            // What was asked for now counts more.
            let last = last::Last::read(&store.sessions.join(id));
            if let Some(last) = last.filter(|_| common.model.is_none()) {
                news.extend(last.go_on(&mut settings).err());
            }
            if common.model.is_some() {
                // The engine has a note of its own about /model, which must not win over the command line.
                let _ = fs::remove_file(store.sessions.join(id).join("steps.jsonl.model"));
            }
            if let Some(effort) = &common.effort {
                settings.user.effort = Some(effort.clone()).filter(|e| !e.trim().is_empty());
            }
        }
        if common.model.is_some() {
            news.extend(settings.ignored_address());
        }
        let last = last::Last::of(&settings);
        let guest = teams::take_guest(&mut settings);
        let effort = settings.user.effort.as_deref();
        relay::set(relay::parse(
            settings.user.fallback.as_deref().unwrap_or_default(),
        ));
        models::set_helper(settings.user.helper_model.as_deref());
        let real = || {
            let model = settings.server_for(None)?.provider(None, effort)?;
            anyhow::Ok(relay::wrap(&settings, None, model))
        };
        let model = if settings.is_demo(None) {
            scripted::demo_at(pace)
        } else if guest.is_some() {
            teams::beside_guest(&settings)
        } else {
            match real() {
                Ok(model) => model,
                // Going through what was done needs no model.
                Err(e) if !common.headless && (id.is_some() || std::io::stdout().is_terminal()) => {
                    let e = format!("{e:#}");
                    let why = match &settings.user.model {
                        Some(_) => e.lines().next().unwrap_or_default().trim_end_matches('.'),
                        None => "no model is set up",
                    };
                    let why = match &id {
                        Some(_) => format!(
                            "You can look at this session, but nobody can work in it yet: {why}. /model chooses a model."
                        ),
                        None => {
                            format!("Nobody can work here yet: {why}. /connect shows the ways.")
                        }
                    };
                    if id.is_some() {
                        news.push(why.clone());
                    }
                    Arc::new(models::NoModel(why))
                }
                Err(e) => return Err(e),
            }
        };
        settings.user.limits.layers()?;
        let session = match &id {
            Some(id) => store.open(id)?,
            None => store.create(&project)?,
        };
        if let Some(last) = &last
            && (id.is_none() || common.model.is_some())
            && places.is_some()
        {
            last.write(&session.dir);
        }
        Ok(Self {
            session,
            spelled: place::spelled(common.project.as_deref(), &project),
            project,
            settings,
            model,
            last,
            news,
            tip: None,
            files: None,
            places,
            servers: vec![],
            plugged: vec![],
            guest,
            workflows: false,
        })
    }

    /// For those who read lines, and not a screen.
    fn say_news(&mut self) {
        for text in self.news.drain(..) {
            eprintln!("rewind: {}", clean(&text));
        }
    }

    /// The MCP servers that may run, or None without any. Must be called inside a tokio runtime.
    fn start_servers(&self) -> Option<Arc<mcp::Servers>> {
        if self.servers.is_empty() && self.plugged.is_empty() {
            return None;
        }
        let data = self.places.as_ref().map(|p| p.data.clone());
        let allowed = &self.settings.user.allow_tools;
        let all = mcp::Servers::start(self.servers.clone(), allowed, data);
        all.of_plugins(self.plugged.clone());
        Some(all)
    }

    /// Sets up the sandbox and everything in it, once.
    fn open_files(&mut self) -> Result<Layers> {
        if let Some(files) = &self.files {
            return Ok(files.clone());
        }
        let user = &self.settings.user;
        let limits = user.limits.layers()?;
        let mut expose = user.expose.clone();
        if let Some(places) = &self.places {
            // So that commands can run what belongs to a skill.
            expose.extend(rw_ext::Ext::load(places.clone()).expose());
            let store = shelf::store(places);
            expose.retain(|p| store.as_ref().is_none_or(|s| !p.starts_with(s)));
            expose.extend(store);
        }
        let opts = rw_layers::Options { expose, limits };
        let files = Layers::open(&self.spelled, &self.session.files(), opts)
            .context("cannot set up the sandbox; `rewind doctor` tells what is missing")?;
        Ok(self.files.insert(files).clone())
    }

    fn engine(
        &mut self,
        servers: Option<Arc<mcp::Servers>>,
        interactive: bool,
        editor: Option<&rw_acp::Ask>,
    ) -> Result<(mpsc::Sender<Command>, mpsc::Receiver<Event>)> {
        let files = self.open_files()?;
        let mut opts = rw_engine::Options::new(&self.project, self.session.steps());
        let s = &self.settings;
        // The companion of the user directs, and the others lead.
        let own = s.user.companion.as_deref().and_then(rw_tui::Pet::find);
        let own = own.unwrap_or_default();
        let others = rw_tui::Pet::ALL.into_iter().filter(|p| *p != own);
        opts.company = others.map(|p| p.name().into()).collect();
        opts.auto_network = s.user.allow_network;
        opts.auto = s.user.mode == config::Mode::Auto;
        opts.hosts = s.user.hosts()?;
        opts.extra_instructions = s.instructions.clone();
        opts.max_turns = s.max_turns.unwrap_or(opts.max_turns);
        let catalog = Catalog(s.clone());
        opts.context_tokens = catalog.context_tokens(None).unwrap_or(opts.context_tokens);
        opts.extra_tools = servers.map(|s| Arc::new(servers::Tools(s)) as Arc<dyn ExtraTools>);
        opts.models = Some(Arc::new(catalog));
        opts.effort = s.user.effort.clone();
        opts.repair = Some(Arc::new(Fix(files.clone())));
        opts.programs = Some(Arc::new(programs::Kept {
            layers: files.clone(),
            browser: |address| rw_connect::open(&rw_connect::Browser::System, address),
        }));
        opts.places = self.places.clone();
        opts.interactive = interactive;
        // An editor only shows what belongs to a prompt.
        opts.by_itself = interactive && editor.is_none();
        opts.check_timeout_secs = s.user.check_timeout_secs.unwrap_or(opts.check_timeout_secs);
        opts.compaction = s.user.compaction.clone();
        opts.limits = s.user.tools.clone();
        opts.hide_secrets = s.user.hide_secrets.unwrap_or(true);
        // The demo has nothing to look up.
        if self.places.is_some() {
            opts.web_search = search::ready(&s.user.search);
        }
        // The demo is the same on every machine.
        if self.places.is_some() {
            let tools = Arc::new(diagnose::Tools::new(files.clone(), &s.user.diagnostics));
            if s.user.diagnostics.enabled {
                opts.diagnose = Some(tools.clone() as Arc<dyn Diagnose>);
                opts.diagnose_for = Duration::from_secs(s.user.diagnostics.wait_secs);
            }
            opts.code = Some(tools);
        }
        if let Some(places) = &self.places {
            opts.guests = Some(teams::guests(&s.user, &files, &self.session)?);
            opts.guest = self.guest.clone();
            if interactive || self.workflows {
                let flows = teams::workflows(places, &self.project, &self.session)?;
                opts.workflows = Some(flows);
            }
        }
        let mut files: Arc<dyn Files> = Arc::new(files);
        if let Some(ask) = editor {
            files = ask.editor.over(files);
            let all = [&opts.extra_instructions, &ask.instructions].map(|s| s.trim());
            opts.extra_instructions = all.join("\n\n").trim().into();
        }
        let engine = rw_engine::start(files, self.model.clone(), opts)?;
        if self.places.is_none() {
            return Ok(engine);
        }
        let session = self.session.dir.clone();
        Ok(last::note(
            self.settings.clone(),
            self.last.clone(),
            session,
            engine,
        ))
    }
}

fn need_terminal() -> Result<()> {
    ensure!(
        std::io::stdout().is_terminal() && std::io::stdin().is_terminal(),
        "this is not a terminal, so there is nothing to draw on. For scripts use: rewind run \"your prompt\""
    );
    Ok(())
}

fn prepare_ui(cli: &Cli) -> Result<(Job, Option<String>)> {
    need_terminal()?;
    let project = place::project(cli.common.project.as_deref())?;
    let places = mcp::places(&project)?;
    let store = Store::of(&project)?;
    let wanted = match &cli.session {
        Some(id) => Some(id.clone()),
        None if cli.resume => Some(newest(&store)?),
        None => None,
    };
    store.sweep();
    // The session about to open asks about its own in the interface.
    restore(&store, &project, wanted.as_deref(), false, false)?;
    let job = Job::new(
        &store,
        project,
        &cli.common,
        Pace::Natural,
        Some(places),
        wanted,
    )?;
    Ok((job, cli.prompt.clone().filter(|p| !p.trim().is_empty())))
}

/// The session that --continue means. When that one is open elsewhere, the one before it, if the user wants.
fn newest(store: &Store) -> Result<String> {
    let mut busy = None;
    for id in store.used()? {
        if store.is_open(&id) {
            busy.get_or_insert(id);
            continue;
        }
        let Some(busy) = busy else { return Ok(id) };
        let named = |id: &str| match store.look(id) {
            Ok(s) if !s.title.is_empty() => format!("{id}, \"{}\",", clean(&s.title)),
            _ => id.to_string(),
        };
        eprintln!(
            "The latest session {} is open in another Rewind.",
            named(&busy)
        );
        let question = format!(
            "Go on with the one before it, {}?",
            named(&id).trim_end_matches(',')
        );
        ensure!(
            mcp::confirm(&question)?,
            "nothing was opened. To go on with the one before it, use: --session {id}"
        );
        return Ok(id);
    }
    match busy {
        Some(id) => bail!(
            "session {id} is open in another Rewind. Close that one, or start a new session with: rewind"
        ),
        None => bail!("there is no earlier session to continue"),
    }
}

/// Refuses to work on a project in which an apply was cut off: the model would take the mix for the real state.
fn whole(project: &Path) -> Result<()> {
    let whole = restore(&Store::of(project)?, project, None, false, false)?;
    ensure!(whole, "put the files back first, with: rewind restore");
    Ok(())
}

fn prepare_demo(common: &Common) -> Result<Job> {
    ensure!(
        common.project.is_none() && common.model.is_none(),
        "the demo brings its own project and model, so --project and --model do not go with it"
    );
    need_terminal()?;
    let base = std::env::temp_dir().canonicalize()?;
    let base = (0..1000)
        .map(|n| base.join(format!("rewind-demo-{}-{n}", std::process::id())))
        // Fails if it exists, so nobody can have prepared the folder for us.
        .find(|dir| private_dir(dir).is_ok())
        .context("cannot make a folder for the demo; is the temporary folder writable?")?;
    let project = base.join("cart");
    scripted::demo_project(&project)?;
    let common = Common {
        demo: true,
        ..common.clone()
    };
    let store = Store::at(&base.join("data"), &project);
    Job::new(&store, project, &common, Pace::Natural, None, None)
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(dir)
}

fn prepare_run(common: &Common, args: &RunArgs) -> Result<(Job, run::Job)> {
    let mut prompt = match &args.goal {
        Some(goal) if goal.trim().is_empty() => bail!("the goal is empty"),
        Some(goal) => format!("/goal {goal}"),
        None => args.prompt.clone().unwrap_or_default(),
    };
    if prompt == "-" {
        prompt.clear();
        std::io::stdin()
            .read_to_string(&mut prompt)
            .context("cannot read the prompt from standard input")?;
    }
    ensure!(!prompt.trim().is_empty(), "the prompt is empty");
    let project = place::project(common.project.as_deref())?;
    let settings = Settings::load(&project, common)?;
    // The configured check is for races; a plain run stays a plain run.
    let check = args
        .check
        .clone()
        .or(settings.check.filter(|_| args.race.is_some()));
    if check.as_ref().is_some_and(|c| c.trim().is_empty()) {
        bail!("the check command is empty");
    }
    if args.apply && args.race.is_some_and(|n| n > 1) && check.is_none() {
        bail!("--apply after a race needs --check \"command\", to know which attempt to apply");
    }
    let shape = args.schema.as_deref().map(shape).transpose()?;
    if let Some(shape) = &shape {
        let goal = prompt.trim_start().starts_with("/goal");
        ensure!(!goal, "--schema does not go with /goal");
        prompt.push_str(&shape.ask());
    }
    whole(&project)?;
    let places = mcp::places(&project)?;
    let own = Some(places.clone());
    let store = Store::of(&project)?;
    store.sweep();
    let id = match &args.session {
        Some(id) => Some(id.clone()),
        None if args.resume => Some(newest(&store)?),
        None => None,
    };
    if let Some(dollars) = args.max_cost {
        let mut settings = Settings::load(&project, common)?;
        // The model that the session goes on with is the one that counts.
        let last = id.as_ref().filter(|_| common.model.is_none());
        let last = last.and_then(|id| last::Last::read(&store.sessions.join(id)));
        if let Some(last) = last {
            let _ = last.go_on(&mut settings);
        }
        runtime()?.block_on(purse::limit(&settings, dollars))?;
    }
    let at = match &id {
        Some(id) => {
            let tree = rw_engine::load_tree(&store.steps(id)?);
            let tree = tree.with_context(|| format!("cannot read session {id}"))?;
            tree.steps.last().map_or(ROOT, |s| s.id)
        }
        None => ROOT,
    };
    let mut job = Job::new(&store, project, common, Pace::Instant, own, id)?;
    job.say_news();
    job.settings
        .user
        .allow_tools
        .extend(args.allow_tool.clone());
    job.servers = mcp::agreed(&job.settings, &places, false)?;
    let active = shelf::activate(&places);
    for w in &active.warnings {
        eprintln!("rewind: {}", clean(w));
    }
    job.plugged = active.servers;
    // Whatever is missing is a matter of setup, so it is found here.
    job.open_files()?;
    let work = run::Job {
        prompt,
        session: job.session.id.clone(),
        json: args.json,
        race: args.race,
        check,
        apply: args.apply,
        at,
        start: None,
        shape,
    };
    Ok((job, work))
}

/// The schema for `--schema`, or what is wrong with it.
fn shape(file: &Path) -> Result<rw_flow::Shape> {
    let shown = file.display();
    let text = fs::read(file).with_context(|| format!("cannot read the schema {shown}"))?;
    let schema: serde_json::Value =
        serde_json::from_slice(&text).with_context(|| format!("{shown} is not JSON"))?;
    rw_flow::Shape::new(&schema).with_context(|| format!("{shown} cannot be used"))
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?)
}

fn headless(mut job: Job, work: run::Job) -> Result<u8> {
    let rt = runtime()?;
    let code = rt.block_on(async {
        let stop = CancellationToken::new();
        let on_signal = stop.clone();
        let mut signals = signals()?;
        tokio::spawn(async move {
            signals.recv().await;
            on_signal.cancel();
            // Whoever asks twice does not want to wait for anything to be put away.
            signals.recv().await;
            std::process::exit(run::INTERRUPTED.into());
        });
        let servers = job.start_servers();
        if let Some(s) = &servers {
            tokio::select! {
                _ = s.settled() => {}
                _ = stop.cancelled() => {}
            }
        }
        let code = match setup(job.engine(servers.clone(), false, None)) {
            Ok((cmds, events)) => {
                let out = Box::new(std::io::stdout());
                run::run(&work, cmds, events, stop, out, Box::new(std::io::stderr())).await
            }
            Err(e) => Err(e),
        };
        if let Some(s) = &servers {
            s.shutdown().await;
        }
        code
    });
    rt.shutdown_timeout(Duration::from_secs(2));
    code
}

/// Ticks on Ctrl-C, and when asked to end by a service manager or a closed terminal.
fn signals() -> Result<mpsc::Receiver<()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let (tx, rx) = mpsc::channel(4);
    for kind in [
        SignalKind::interrupt(),
        SignalKind::terminate(),
        SignalKind::hangup(),
    ] {
        let mut signal = signal(kind)?;
        let tx = tx.clone();
        tokio::spawn(async move {
            while signal.recv().await.is_some() {
                let _ = tx.send(()).await;
            }
        });
    }
    Ok(rx)
}

fn sessions(project: &Path) -> Result<()> {
    let store = Store::of(project)?;
    let list = store.list()?;
    let mut out = std::io::stdout().lock();
    let project_name = project.file_name();
    if list.is_empty() {
        let project = clean(&project.display().to_string());
        writeln!(out, "No sessions for {project} yet.")?;
        let data = config::data_dir()?;
        let of_same_name = |p: &Path| p.file_name() == project_name;
        let mut gone = place::gone(&data);
        gone.sort_by_key(|(_, path)| !of_same_name(path));
        for (_, old) in gone.iter().take(3) {
            let old = clean(&old.display().to_string());
            writeln!(
                out,
                "\nThere are sessions of {old}, which is gone. If it was this project, take them over with:\n  rewind sessions --from {old}"
            )?;
        }
        return Ok(());
    }
    for (id, at) in list {
        let age = age(at.elapsed().unwrap_or_default());
        let (steps, title, also) = match store.look(&id) {
            Ok(s) if s.title.is_empty() => (s.steps, "(empty)".into(), vec![]),
            Ok(s) => (s.steps, s.title, s.also),
            Err(e) => (0, format!("(cannot be read: {e:#})"), vec![]),
        };
        let line = |text: &str| clean(text).replace('\n', " ");
        let (title, open) = (
            line(&title),
            if store.is_open(&id) { "  (open)" } else { "" },
        );
        let word = if steps == 1 { "step " } else { "steps" };
        let size = tidy::bytes(place::size(&store.sessions.join(&id)));
        writeln!(
            out,
            "{id:<17}  {age:>9}  {size:>7}  {steps:>4} {word}  {title}{open}"
        )?;
        for other in also {
            writeln!(out, "{:<51}  also: {}", "", line(&other))?;
        }
    }
    writeln!(out, "\nOpen one with: rewind --session <id>")?;
    Ok(())
}

/// Looks for applies that were cut off, in all sessions but `except`, and puts their files back if the user agrees.
/// False when some are left.
fn restore(
    store: &Store,
    project: &Path,
    except: Option<&str>,
    yes: bool,
    always_say: bool,
) -> Result<bool> {
    let (mut found, mut left) = (0, 0);
    let rt = runtime()?;
    for id in store.with_applies()? {
        if Some(id.as_str()) == except || store.all_applies_ended(&id) || store.is_open(&id) {
            continue;
        }
        let session = store.open(&id)?;
        let files = Layers::open(project, &session.files(), rw_layers::Options::default())?;
        for (apply, count) in rt.block_on(files.interrupted())? {
            found += 1;
            eprintln!(
                "An apply in session {id} was cut off halfway. It is about {count} file{} in {}, which may be a mix of old \
                 and new now.",
                if count == 1 { "" } else { "s" },
                clean(&project.display().to_string())
            );
            if yes || mcp::confirm("Put the old files back?")? {
                rt.block_on(files.restore(&apply))?;
                eprintln!("The files are as they were before it.");
            } else {
                left += 1;
            }
        }
    }
    if found == 0 && always_say {
        println!("There is no unfinished apply.");
    }
    if left > 0 && always_say {
        eprintln!("Nothing was changed. To put the files back: rewind restore --yes");
    }
    Ok(left == 0)
}

fn export(project: &Path, args: &ExportArgs) -> Result<()> {
    let store = Store::of(project)?;
    let latest = || {
        store
            .latest()?
            .context("there are no sessions to export yet")
    };
    let id = args.session.clone().map_or_else(latest, Ok)?;
    let steps = store.steps(&id)?;
    let tree = rw_engine::load_tree(&steps).with_context(|| format!("cannot read session {id}"))?;
    let newest = tree.steps.last().map(|s| s.id);
    let step: StepId = args.step.or(newest).context("the session is empty")?;
    ensure!(tree.get(step).is_some(), "session {id} has no step {step}");
    let text = export::markdown(&tree, step, &id, &project.display().to_string());
    let path = match &args.output {
        Some(path) if path == Path::new("-") => {
            std::io::stdout().write_all(text.as_bytes())?;
            return Ok(());
        }
        Some(path) => path.clone(),
        None => format!("rewind-{id}.md").into(),
    };
    let shown = clean(&path.display().to_string());
    // A session can hold private things, and an older export may have been edited.
    let mut options = fs::File::options();
    let file = options.write(true).create_new(true).mode(0o600).open(&path);
    let mut file = file.with_context(|| format!("cannot write {shown}"))?;
    file.write_all(text.as_bytes())?;
    println!("Wrote {shown}");
    Ok(())
}

fn age(d: Duration) -> String {
    let m = d.as_secs() / 60;
    match m {
        0 => "just now".into(),
        1..60 => format!("{m} min"),
        60..1440 => format!("{} h", m / 60),
        _ => format!("{} days", m / 1440),
    }
}

fn init_config() -> Result<()> {
    let path = config::user_file()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let file = fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path);
    match file {
        Ok(mut f) => f.write_all(config::TEMPLATE.as_bytes())?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            bail!("{} exists already and was left as it is", path.display())
        }
        Err(e) => return Err(e).with_context(|| format!("cannot write {}", path.display())),
    }
    println!(
        "Wrote {}. Everything in it is switched off until you edit it.",
        clean(&path.display().to_string())
    );
    Ok(())
}
