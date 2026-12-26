//! What the user can type after a slash, apart from what the interface does itself.

use crate::text::thousands;
use crate::{Engine, Prompt, Typed, context, lock, ondemand, solo, tools};
use rw_core::*;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::task::JoinSet;

const LOOP: &str = "loop";
/// Name, arguments and explanation of what is built in.
const BUILT_IN: [(&str, &str, &str); 18] = [
    ("plan", "<what>", "Get a plan first, without any changes"),
    (
        "goal",
        "[text|check: <command>|off]",
        "Work until this is reached, or a command succeeds",
    ),
    (
        LOOP,
        "[<interval> <prompt>|off]",
        "Send a prompt again and again, such as: 10m check the build",
    ),
    (
        "init",
        "[hints]",
        "Write AGENTS.md, the notes an agent needs for this project",
    ),
    (
        "compact",
        "[what to keep]",
        "Replace the conversation so far with a summary, to free up context",
    ),
    (
        "check",
        "[command]",
        "Run a command on the files of this step without changing anything",
    ),
    (
        "bisect",
        "<command>",
        "Find the step that made this command fail",
    ),
    (
        crate::part::NAME,
        "[files]",
        "Copy only these files, or all but those you changed",
    ),
    (
        "jobs",
        "[open|stop <name>]",
        "Show the programs that keep running, such as a development server",
    ),
    ("context", "", "Show what fills the context of the model"),
    ("cost", "", "Show the tokens used in this session"),
    (
        "mcp",
        "[restart <server>]",
        "Show the MCP servers and how they are doing",
    ),
    (
        "diagnostics",
        "[on|off]",
        "Show who checks changed files for problems, or turn that off",
    ),
    (
        "memory",
        "[note]",
        "Show the notes every session here starts with, or add one",
    ),
    ("skills", "", "Show the skills and commands"),
    ("agents", "", "Show the agents the model can hand work to"),
    ("hooks", "", "Show the programs that run at certain moments"),
    ("permissions", "", "Show what is allowed without asking"),
];

impl Engine {
    pub fn actions(&self) -> Vec<Action> {
        let there = |name: &str| name != LOOP || self.opts.by_itself;
        let built_in = BUILT_IN
            .iter()
            .filter(|b| there(b.0))
            .map(|(name, args, about)| Action {
                name: name.to_string(),
                about: about.to_string(),
                args: args.to_string(),
                source: "built in".into(),
            });
        let own = self.own.iter().flat_map(|o| o.ext().actions());
        let mut all: Vec<_> = built_in.chain(own).collect();
        self.more_actions(&mut all);
        all
    }

    pub fn send_actions(&self) {
        if self.opts.interactive {
            let list = self.actions();
            self.emit(Event::Actions { list });
        }
    }

    pub async fn act(
        self: &Arc<Self>,
        jobs: &mut JoinSet<()>,
        at: StepId,
        name: String,
        args: String,
    ) {
        let args = args.trim();
        let name = name.trim().trim_start_matches('/');
        match name {
            "goal" if self.about_goal(args) => {}
            LOOP if !self.opts.by_itself => {
                self.error(
                    None,
                    "Nothing can be repeated here, as nobody would see it.",
                );
            }
            LOOP => self.about_loop(at, args),
            "plan" | "init" | "goal" => {
                let text = format!("/{name} {args}").trim().to_string();
                self.begin(jobs, at, text.into(), None, VecDeque::new())
                    .await;
            }
            "compact" => self.solo(jobs, at, solo::Work::Compact(args.into())),
            "check" => {
                let usual = || {
                    lock(&self.auto_check)
                        .clone()
                        .or_else(|| self.detected_check())
                };
                let line = Some(args.to_string())
                    .filter(|a| !a.is_empty())
                    .or_else(usual);
                self.check_step(jobs, at, line.unwrap_or_default());
            }
            "bisect" => self.solo(jobs, at, solo::Work::Bisect(args.into())),
            // Not listed: the interface sends it after plugins were added or switched.
            "reload" => {
                let engine = self.clone();
                jobs.spawn(async move { drop(engine.reload().await) });
            }
            "context" => match self.about_context(at) {
                Ok(text) => self.notice("Context", text),
                Err(e) => self.error(None, format!("{e:#}")),
            },
            "cost" => self.notice("Tokens", self.about_cost()),
            "mcp" => {
                let tools = self.opts.extra_tools.as_ref();
                let none = || "No MCP servers are set up.".to_string();
                self.notice("MCP servers", tools.map_or_else(none, |t| t.report(args)));
            }
            "jobs" => {
                jobs.spawn(self.clone().act_on_programs(args.to_string()));
            }
            "diagnostics" => self.notice("Diagnostics", self.about_diagnose(args)),
            "permissions" => {
                let engine = self.clone();
                jobs.spawn(async move {
                    let text = engine.about_permissions().await;
                    engine.notice("Permissions", text);
                });
            }
            "memory" | "skills" | "agents" | "hooks" => {
                let title = format!("{}{}", name[..1].to_uppercase(), &name[1..]);
                match self.own_notice(name, args) {
                    Ok(text) => self.notice(title, text),
                    Err(e) => self.error(None, format!("{e:#}")),
                }
            }
            "workflow" | "workflows" => {
                self.about_workflow(jobs, at, args).await;
                self.look_for_workflows();
            }
            "guests" | "guest" => {
                jobs.spawn(self.clone().about_guests(args.to_string()));
            }
            _ if self.own_action(name, "").is_none() && self.is_workflow(name) => {
                self.about_workflow(jobs, at, &format!("{name} {args}"))
                    .await
            }
            _ => match self.own_action(name, args) {
                Some(Ok(_)) if self.wants_more(name) => {
                    let (name, args) = (name.to_string(), args.to_string());
                    let prompt = Prompt {
                        text: String::new(),
                        made_from: None,
                        typed: Some(Typed { name, args }),
                        title: None,
                    };
                    self.begin(jobs, at, prompt, None, VecDeque::new()).await;
                }
                Some(Ok(text)) => {
                    let prompt = Prompt {
                        text,
                        made_from: Some(Typed {
                            name: name.into(),
                            args: args.into(),
                        }),
                        typed: None,
                        title: None,
                    };
                    self.begin(jobs, at, prompt, None, VecDeque::new()).await;
                }
                Some(Err(e)) => self.error(None, format!("/{name} cannot be used: {e:#}")),
                None => self.error(None, format!("There is no action /{name}.")),
            },
        }
    }

    fn about_context(&self, at: StepId) -> anyhow::Result<String> {
        let session = lock(&self.session);
        anyhow::ensure!(session.tree.get(at).is_some(), "There is no step {at}.");
        let path = session.tree.path(at);
        let summary = path.iter().rev().find_map(|id| {
            let text = self.notes.get((ROOT, *id), true)?;
            Some((*id, context::estimate(text.len())))
        });
        let from = summary.map(|s| s.0);
        let (mut said, mut replies, mut results) = (0, 0, 0);
        for id in path.iter().filter(|id| from.is_none_or(|f| **id > f)) {
            for m in session.tree.get(*id).map_or(&[][..], |s| &s.messages) {
                *match m {
                    Message::User { .. } | Message::Files { .. } => &mut said,
                    Message::Assistant { .. } => &mut replies,
                    Message::Tool { .. } => &mut results,
                } += context::tokens(m);
            }
        }
        drop(session);
        // As in the last request, or before the first one what is known without reading any files.
        let fixed = *lock(&self.fixed);
        let (system, specs) = fixed.unwrap_or_else(|| {
            let opts = &self.opts;
            let system = context::system_prompt(
                &opts.project,
                None,
                &opts.extra_instructions,
                opts.interactive,
            );
            let mut specs = tools::specs_with(&opts.limits);
            let extra: Vec<_> = opts.extra_tools.iter().flat_map(|t| t.specs()).collect();
            let limit = lock(&self.model).context_tokens;
            match ondemand::stand_in(&extra, limit, opts.limits.mcp_percent) {
                Some(tool) => specs.push(tool),
                None => specs.extend(extra),
            }
            (context::estimate(system.len()), context::specs_size(&specs))
        });
        let rows = [
            ("instructions, with yours and those of the project", system),
            ("tools", specs),
            ("summary of older steps", summary.map_or(0, |s| s.1)),
            ("what you said", said),
            ("what the model said and called", replies),
            ("results of tools", results),
        ];
        let (limit, name) = {
            let now = lock(&self.model);
            (now.context_tokens, now.model.name())
        };
        let total: usize = rows.iter().map(|r| r.1).sum();
        let mut out = format!(
            "About {} of {} tokens, {}% (estimated).\n",
            thousands(total),
            thousands(limit),
            total * 100 / limit.max(1)
        );
        for (what, n) in rows.iter().filter(|r| r.1 > 0) {
            out.push_str(&format!("\n{:>8}  {what}", thousands(*n)));
        }
        let compaction = &self.opts.compaction;
        out.push_str(&if compaction.auto {
            let by = compaction.model.as_deref().unwrap_or(&name);
            format!(
                "\n\nAt about {} tokens old results are shortened, and then older steps are replaced with a summary by \
                 {by}. What you said stays word for word. /compact does it now.",
                thousands(limit / 100 * compaction.at_percent as usize)
            )
        } else {
            "\n\nNothing is shortened or summarised by itself, as you set it. /compact makes room.".into()
        });
        Ok(out)
    }

    fn about_cost(&self) -> String {
        let session = lock(&self.session);
        let mut all = *lock(&self.owed);
        all += self.asides.used();
        let mut replies = 0;
        for step in &session.tree.steps {
            all += step.usage;
            replies += (step.kind == StepKind::Model) as usize;
        }
        format!(
            "{replies} {} on all branches together\n\n{:>10}  tokens sent, {} of them from the cache\n{:>10}  \
             tokens received",
            if replies == 1 { "reply" } else { "replies" },
            thousands(all.input as usize),
            thousands(all.cached as usize),
            thousands(all.output as usize)
        )
    }

    async fn about_permissions(&self) -> String {
        let mut out = String::from(
            "Files: the agent works on a copy. Your folder changes only when you apply a step.\n",
        );
        out.push_str(if self.opts.auto_network {
            "Network: commands may use it without asking (allow_network)."
        } else if self.any_network.load(std::sync::atomic::Ordering::Relaxed) {
            "Network: commands may use it without asking until you quit, as you said."
        } else {
            "Network: you are asked for every command that wants it, or for each host that it names."
        });
        if !self.has_network() {
            for (hosts, how) in [
                (
                    self.opts.hosts.clone(),
                    "as your settings say (allow_hosts)",
                ),
                (
                    lock(&self.sites).iter().cloned().collect(),
                    "until you quit, as you said",
                ),
            ] {
                let names: Vec<_> = hosts.iter().map(Site::to_string).collect();
                if !names.is_empty() {
                    out.push_str(&format!(
                        "\nHosts that commands reach {how}: {}.",
                        names.join(", ")
                    ));
                }
            }
        }
        // Taken while a question is open, and waiting for the answer here would look like a hang.
        let Ok(approved) = self.approved.try_lock() else {
            return out + "\nA question is waiting for your answer.";
        };
        let mut names: Vec<_> = approved.iter().cloned().collect();
        names.sort();
        if !names.is_empty() {
            out.push_str(&format!("\nAllowed until you quit: {}", names.join(", ")));
        }
        out
    }
}
