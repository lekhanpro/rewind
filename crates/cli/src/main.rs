//! The `rewind` command: reads settings, finds the session, and connects the parts.

mod args;
mod config;
mod doctor;
mod place;
mod run;

use anyhow::{Context, Result, anyhow, bail, ensure};
use args::{Cli, Cmd, Common, RunArgs};
use clap::Parser;
use config::{Settings, Theme};
use place::{Session, Store};
use run::SETUP;
use rw_core::{CancellationToken, Command, Event, Provider, StepKind};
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
    let cli = Cli::parse();
    match dispatch(cli) {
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
    let common = &cli.common;
    if cli.command.is_some() && (cli.new || cli.session.is_some() || cli.prompt.is_some()) {
        return setup(Err(anyhow!(
            "--new, --session and a first prompt only go with plain `rewind`"
        )));
    }
    match cli.command {
        None => {
            if let Some(meant) = cli.prompt.as_deref().and_then(args::meant_command) {
                return setup(Err(anyhow!("did you mean `rewind {meant}`?")));
            }
            let (job, first) = setup(prepare_ui(&cli))?;
            interface(job, first)
        }
        Some(Cmd::Demo) => {
            let job = setup(prepare_demo(common))?;
            let place = job.project.clone();
            println!("The demo works on a copy in {}\n", place.display());
            let code = interface(job, None)?;
            println!(
                "The demo project and its session are in {}.",
                place.with_file_name("").display()
            );
            println!("You can delete that folder whenever you like.");
            Ok(code)
        }
        Some(Cmd::Run(ref args)) => {
            let (job, work) = setup(prepare_run(common, args))?;
            headless(job, work)
        }
        Some(Cmd::Sessions) => {
            let project = setup(place::project(common.project.as_deref()))?;
            sessions(&project)?;
            Ok(run::OK)
        }
        Some(Cmd::Doctor) => {
            let project = setup(place::project(common.project.as_deref()))?;
            let good = doctor::doctor(&project, Settings::load(&project, common));
            Ok(if good { run::OK } else { run::FAILED })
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
    settings: Settings,
    model: Arc<dyn Provider>,
    session: Session,
    files: Layers,
}

impl Job {
    /// The order matters: a missing key or a bad file is reported before a session folder is made.
    fn new(
        project: PathBuf,
        common: &Common,
        pace: Pace,
        session: impl FnOnce(&Path) -> Result<Session>,
    ) -> Result<Self> {
        let settings = Settings::load(&project, common)?;
        let model = match settings.user.model.as_deref() {
            Some("demo") => scripted::demo_at(pace),
            _ => rw_llm::connect(settings.llm()?)?,
        };
        let session = session(&project)?;
        let opts = rw_layers::Options {
            expose: settings.user.expose.clone(),
            ..Default::default()
        };
        let files = Layers::open(&project, &session.files(), opts)
            .context("cannot set up the sandbox; `rewind doctor` tells what is missing")?;
        Ok(Self {
            project,
            settings,
            model,
            session,
            files,
        })
    }

    fn engine(&self) -> Result<(mpsc::Sender<Command>, mpsc::Receiver<Event>)> {
        let mut opts = rw_engine::Options::new(&self.project, self.session.steps());
        let s = &self.settings;
        opts.auto_network = s.user.allow_network;
        opts.extra_instructions = s.instructions.clone();
        opts.max_turns = s.max_turns.unwrap_or(opts.max_turns);
        opts.context_tokens = s.user.context_tokens.unwrap_or(opts.context_tokens);
        opts.check_timeout_secs = s.user.check_timeout_secs.unwrap_or(opts.check_timeout_secs);
        rw_engine::start(Arc::new(self.files.clone()), self.model.clone(), opts)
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
    let job = Job::new(project, &cli.common, Pace::Natural, |project| {
        let store = Store::of(project)?;
        let latest = if cli.new { None } else { store.latest()? };
        match cli.session.clone().or(latest) {
            Some(id) => store.open(&id),
            None => store.create(project),
        }
    })?;
    Ok((job, cli.prompt.clone().filter(|p| !p.trim().is_empty())))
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
        model: Some("demo".into()),
        ..common.clone()
    };
    Job::new(project, &common, Pace::Natural, |p| {
        Store::at(&base.join("data"), p).create(p)
    })
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(dir)
}

fn prepare_run(common: &Common, args: &RunArgs) -> Result<(Job, run::Job)> {
    let mut prompt = args.prompt.clone();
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
    let job = Job::new(project, common, Pace::Instant, |p| Store::of(p)?.create(p))?;
    let work = run::Job {
        prompt,
        session: job.session.id.clone(),
        json: args.json,
        race: args.race,
        check,
        apply: args.apply,
    };
    Ok((job, work))
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?)
}

fn headless(job: Job, work: run::Job) -> Result<u8> {
    let rt = runtime()?;
    let code = rt.block_on(async {
        let (cmds, events) = setup(job.engine())?;
        let stop = CancellationToken::new();
        let on_signal = stop.clone();
        tokio::spawn(async move {
            stopped().await;
            on_signal.cancel();
        });
        run::run(
            &work,
            cmds,
            events,
            stop,
            &mut std::io::stdout(),
            &mut std::io::stderr(),
        )
        .await
    });
    rt.shutdown_timeout(Duration::from_secs(2));
    code
}

/// Resolves on Ctrl-C, or when asked to end by a service manager or a closed terminal.
async fn stopped() {
    use tokio::signal::unix::{SignalKind, signal};
    let wait = async |kind| match signal(kind) {
        Ok(mut s) => {
            s.recv().await;
        }
        Err(_) => std::future::pending().await,
    };
    tokio::select! {
        _ = wait(SignalKind::interrupt()) => {}
        _ = wait(SignalKind::terminate()) => {}
        _ = wait(SignalKind::hangup()) => {}
    }
}

fn interface(job: Job, first: Option<String>) -> Result<u8> {
    let rt = runtime()?;
    let user = &job.settings.user;
    let opts = rw_tui::UiOptions {
        theme: match user.theme {
            Theme::Auto => rw_tui::Mode::Auto,
            Theme::Dark => rw_tui::Mode::Dark,
            Theme::Light => rw_tui::Mode::Light,
        },
        reduced_motion: user.reduced_motion,
        ..Default::default()
    };
    let result = rt.block_on(async {
        let (cmds, mut events) = setup(job.engine())?;
        let (to_ui, ui_events) = mpsc::channel(256);
        let prompts = cmds.clone();
        // Sits in between for two reasons: to send the first prompt once the tree is known, and to notice when the
        // engine is really done. Files may still be on their way into the project when the interface closes.
        let engine_done = tokio::spawn(async move {
            let mut first = first.map(|text| (prompts, text));
            while let Some(event) = events.recv().await {
                let tip = match &event {
                    Event::Ready { tree, .. } => tree.steps.last().map(|s| s.id),
                    _ => None,
                };
                let _ = to_ui.send(event).await;
                if let Some(at) = tip
                    && let Some((prompts, text)) = first.take()
                {
                    let _ = prompts.send(Command::Prompt { at, text }).await;
                }
            }
        });
        let result = rw_tui::run(cmds, ui_events, opts).await;
        tokio::pin!(engine_done);
        if tokio::time::timeout(Duration::from_secs(1), &mut engine_done)
            .await
            .is_err()
        {
            eprintln!("Saving the open steps...");
            let _ = engine_done.await;
        }
        result
    });
    rt.shutdown_timeout(Duration::from_secs(2));
    result.map(|()| run::OK)
}

fn sessions(project: &Path) -> Result<()> {
    let store = Store::of(project)?;
    let list = store.list()?;
    let mut out = std::io::stdout().lock();
    if list.is_empty() {
        writeln!(out, "No sessions for {} yet.", project.display())?;
        return Ok(());
    }
    for (id, at) in list {
        let age = age(at.elapsed().unwrap_or_default());
        let (steps, title) =
            match rw_engine::load_tree(&store.sessions.join(&id).join("steps.jsonl")) {
                Ok(tree) => {
                    let first = tree.steps.iter().find(|s| s.kind == StepKind::User);
                    let title =
                        first.map_or("(empty)".into(), |s| clean(&s.title).replace('\n', " "));
                    (tree.steps.len().saturating_sub(1), title)
                }
                Err(e) => (0, format!("(cannot be read: {})", clean(&format!("{e:#}")))),
            };
        let open = if store.is_open(&id) { "  (open)" } else { "" };
        writeln!(out, "{id:<17}  {age:>9}  {steps:>4} steps  {title}{open}")?;
    }
    writeln!(out, "\nOpen one with: rewind --session <id>")?;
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
        path.display()
    );
    Ok(())
}
