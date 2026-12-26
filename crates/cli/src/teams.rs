//! Guests and workflows: what the engine needs for them, `rewind guests` and `rewind workflow`.

use crate::args::{Common, GuestsCmd, WorkflowArgs};
use crate::config::{self, Settings, User};
use crate::models::NoModel;
use crate::place::{Session, Store};
use crate::rooms::Rooms;
use crate::{Job, mcp, place, run, whole};
use anyhow::{Context, Result, anyhow, bail, ensure};
use rw_core::{Command, Provider};
use rw_engine::{Guests, Places, Workflows};
use rw_guests::{Around, Consents, Found, Program, Trust};
use rw_layers::Layers;
use rw_llm::scripted::Pace;
use rw_tui::clean;
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

/// How the name of a guest begins where a model could stand.
pub const PREFIX: &str = "guest:";

// ---------------------------------------------------------------- for the engine

/// The programs of the user's own that speak the Agent Client Protocol.
fn own_programs(user: &User) -> Result<Vec<Program>> {
    let all = user.guests.iter();
    all.map(|(name, g)| {
        let program = Program::custom(name, &g.command, &g.own).and_then(|p| p.reading(&g.read));
        program.context("in your config, [guests]")
    })
    .collect()
}

fn consents() -> Result<PathBuf> {
    Ok(config::data_dir()?.join("guests.json"))
}

pub fn guests(user: &User, files: &Layers, session: &Session) -> Result<Guests> {
    let trust = match user.guest_trust.as_deref() {
        None | Some("files") => Trust::Files,
        Some("nothing") => Trust::Nothing,
        Some("everything") => Trust::Everything,
        Some(other) => {
            bail!(
                "guest_trust in your config is \"nothing\", \"files\" or \"everything\", not {other:?}"
            )
        }
    };
    Ok(Guests {
        den: Arc::new(Rooms {
            layers: files.clone(),
            limits: user.limits.layers()?,
        }),
        around: Around::here(),
        more: own_programs(user)?,
        consents: consents()?,
        corner: session.dir.join("guests"),
        patience: Default::default(),
        trust,
    })
}

pub fn library(places: &Places, project: &Path) -> Result<rw_flow::Library> {
    let config = config::user_file()?;
    let config = config.parent().context("no folder for settings")?;
    let mut library = rw_flow::Library::new(project, &config::home()?, config);
    for (name, dir) in places.packs.workflows() {
        library.add_plugin(&name, dir);
    }
    Ok(library)
}

pub fn workflows(places: &Places, project: &Path, session: &Session) -> Result<Workflows> {
    // What can go wrong does so here.
    library(places, project)?;
    let (places, project) = (places.clone(), project.to_path_buf());
    Ok(Workflows {
        library: Arc::new(move || library(&places, &project).unwrap_or_default()),
        folder: session.dir.join("workflows"),
    })
}

/// Takes the name of a guest out of the settings, where it stands in the place of a model.
pub fn take_guest(settings: &mut Settings) -> Option<String> {
    let name = settings.user.model.as_deref()?.strip_prefix(PREFIX)?;
    let name = name.to_string();
    settings.user.model = None;
    Some(name)
}

/// The model beside a guest, for summaries and whoever switches to it. Without one, a guest can still work.
pub fn beside_guest(settings: &Settings) -> Arc<dyn Provider> {
    let model = settings
        .llm()
        .and_then(|m| settings.server(m)?.provider(None, None));
    model.unwrap_or_else(|_| {
        let why = "There is no model set up besides the guest. `rewind setup` asks for a provider, a key and a model, or let the \
                   guest go on with /guests.";
        Arc::new(NoModel(why.into()))
    })
}

/// Whether a guest, by the name after `guest:`, could start here.
pub fn is_installed(user: &User, name: &str) -> bool {
    let id = name.split('/').next().unwrap_or(name);
    let more = own_programs(user).unwrap_or_default();
    let mut known = rw_guests::known().into_iter().chain(more);
    let program = known.find(|p| p.id == id);
    program.is_some_and(|p| rw_guests::find(p, &Around::here()).is_some())
}

// ---------------------------------------------------------------- rewind guests

pub fn show_guests(user: &User, what: Option<&GuestsCmd>) -> Result<u8> {
    let around = Around::here();
    let more = own_programs(user)?;
    let consents = Consents::at(consents()?);
    let find = |id: &str| -> Result<Found> {
        let known = rw_guests::known().into_iter().chain(more.iter().cloned());
        let all: Vec<Program> = known.collect();
        let names: Vec<_> = all.iter().map(|p| p.id.clone()).collect();
        let program = all.into_iter().find(|p| p.id == id);
        let program = program.with_context(|| {
            format!(
                "there is no guest \"{id}\". There are: {}",
                names.join(", ")
            )
        })?;
        let name = program.name.clone();
        rw_guests::find(program, &around).with_context(|| format!("{name} is not installed"))
    };
    match what {
        None => {
            let mut out = std::io::stdout().lock();
            let all = rw_guests::find_all(&more, &around);
            if all.is_empty() {
                let names: Vec<_> = rw_guests::known().into_iter().map(|p| p.name).collect();
                writeln!(out, "None of these is installed: {}.", names.join(", "))?;
                return Ok(run::OK);
            }
            for f in &all {
                let state = if consents.has(f) {
                    "may start"
                } else {
                    "asks before the first start"
                };
                writeln!(out, "{:<12} {}, {state}", f.program.id, f.program.name)?;
                writeln!(out, "{:<12} {}", "", clean(&f.path.display().to_string()))?;
                for line in f.heads_up() {
                    writeln!(out, "{:<12} {}", "", clean(&line))?;
                }
                writeln!(out, "{:<12} {}", "", f.program.cost)?;
            }
            writeln!(
                out,
                "\nLet one work with: rewind --model {PREFIX}{}\nWhat it changes becomes steps that you can rewind.",
                all[0].program.id
            )?;
        }
        Some(GuestsCmd::Allow { name, yes }) => {
            let found = find(name)?;
            let sheet = found.sheet(&around);
            println!("{}\n", sheet.title);
            for line in &sheet.says {
                println!("  {}", clean(line));
            }
            if !sheet.source.is_empty() {
                println!("  Source: {}", sheet.source);
            }
            println!();
            if !yes && !mcp::confirm("Agree?")? {
                println!("Nothing was changed.");
                return Ok(run::FAILED);
            }
            consents.give(&found)?;
            println!("{} may start in your projects now.", found.program.name);
        }
        Some(GuestsCmd::Forget { name }) => match consents.take_back(name)? {
            true => println!("You will be asked again before {} starts.", clean(name)),
            false => println!("You had not agreed to {}.", clean(name)),
        },
        Some(GuestsCmd::SignIn { name }) => {
            let found = find(name)?;
            let mut command = found.sign_in().with_context(|| {
                format!(
                    "start {} once by itself and sign in there",
                    found.sign_in_line()
                )
            })?;
            // Its own sign-in, in the user's terminal and outside the sandbox. Rewind sees nothing of it.
            let status = command
                .status()
                .with_context(|| format!("cannot start {}", found.path.display()))?;
            return Ok(if status.success() {
                run::OK
            } else {
                run::FAILED
            });
        }
    }
    Ok(run::OK)
}

// ---------------------------------------------------------------- rewind workflow

/// The plan and how to answer when it is shown.
pub struct Start {
    pub command: Command,
    /// Agree without asking.
    pub yes: bool,
}

/// None when it was only a list to show.
pub fn prepare_workflow(common: &Common, args: &WorkflowArgs) -> Result<Option<(Job, run::Job)>> {
    let project = place::project(common.project.as_deref())?;
    let places = mcp::places(&project)?;
    if args.name.is_none() && args.resume.is_none() {
        list_workflows(&places, &project)?;
        return Ok(None);
    }
    ensure!(
        args.name.is_none() || args.resume.is_none(),
        "--resume goes on with an earlier workflow, so it needs no name"
    );
    if let Some(name) = &args.name {
        library(&places, &project)?
            .find(name)
            .map_err(|e| anyhow!("{e:#}"))?;
    }
    whole(&project)?;
    let store = Store::of(&project)?;
    let session = match (&args.resume, &args.session) {
        (Some(id), None) => Some(with_workflow(&store, id)?),
        (_, session) => session.clone(),
    };
    let mut job = Job::new(
        &store,
        project,
        common,
        Pace::Instant,
        Some(places),
        session,
    )?;
    job.say_news();
    job.workflows = true;
    job.open_files()?;
    let steps = job.session.steps();
    let tree = steps
        .exists()
        .then(|| rw_engine::load_tree(&steps))
        .transpose()?;
    let at = tree.map_or(0, |t| t.steps.len().saturating_sub(1) as u32);
    let command = match (&args.name, &args.resume) {
        (_, Some(id)) => Command::ResumeWorkflow { at, id: id.clone() },
        (Some(name), _) => Command::StartWorkflow {
            at,
            name: name.clone(),
            args: args.input.as_deref().and_then(rw_flow::typed),
            budget: args.budget,
        },
        _ => bail!("internal error: nothing to start"),
    };
    let work = run::Job {
        prompt: String::new(),
        session: job.session.id.clone(),
        json: args.json,
        race: None,
        check: None,
        apply: args.apply,
        at,
        start: Some(Start {
            command,
            yes: args.yes,
        }),
        shape: None,
    };
    Ok(Some((job, work)))
}

/// The session in which this workflow ran.
fn with_workflow(store: &Store, id: &str) -> Result<String> {
    ensure!(
        !id.is_empty() && !id.contains(['/', '.']),
        "\"{id}\" is not the id of a workflow"
    );
    let has = |s: &String| store.sessions.join(s).join("workflows").join(id).is_dir();
    let mut all = store.list()?.into_iter().map(|s| s.0);
    all.find(has)
        .with_context(|| format!("no session of this project has a workflow {id}"))
}

fn list_workflows(places: &Places, project: &Path) -> Result<()> {
    let (found, wrong) = library(places, project)?.list();
    let mut out = std::io::stdout().lock();
    for f in found {
        writeln!(
            out,
            "{:<20} {}",
            clean(&f.name),
            clean(&f.script.meta.description)
        )?;
    }
    for w in wrong {
        writeln!(out, "left out: {}", clean(&w))?;
    }
    writeln!(
        out,
        "\nStart one with: rewind workflow <name> [\"input\"]\nYour own go into ~/.config/rewind/workflows or .rewind/workflows."
    )?;
    Ok(())
}
