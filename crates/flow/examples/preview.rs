//! Shows what a workflow would do, without asking anybody: `cargo run -p rw-flow --example preview -- file.js [input]`.
//! With `--pretend` as the last word it also runs, with agents that answer nothing useful, to measure what the runtime
//! itself takes.

use rw_core::CancellationToken;
use rw_flow::fake::{Fake, Play};
use rw_flow::{Flow, Library, Limits, Script, Start, typed};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() -> anyhow::Result<()> {
    rw_flow::script_process();
    tokio::runtime::Runtime::new()?.block_on(show())
}

async fn show() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let pretend = args.last().is_some_and(|a| a == "--pretend");
    args.truncate(args.len() - usize::from(pretend));
    let file = args.first().expect("a file");
    let script = Script::parse(file, &std::fs::read_to_string(file)?)?;
    let input = args.get(1).and_then(|a| typed(a));
    let folder = std::env::temp_dir().join(format!("rw-flow-preview-{}", std::process::id()));
    let project = std::env::current_dir()?;
    let flow = Flow {
        agents: Arc::new(Fake::new(|_, _| Play::says("ok"))),
        library: Arc::new(Library::new(&project, &project, &project)),
        folder: folder.clone(),
        limits: Limits {
            share: Duration::ZERO,
            ..Limits::default()
        },
    };
    let began = Instant::now();
    let p = flow.preview(&script, input.clone(), None).await?;
    let took = began.elapsed();
    println!(
        "{} - {}\n{}, looked at in {took:?}",
        p.name,
        p.about,
        p.agents_text()
    );
    println!("{}\n{}", p.cost(), p.promise());
    for s in &p.stages {
        println!(
            "  {:<24} {:>8}  {}",
            s.title,
            s.agents.to_string(),
            s.detail
        );
    }
    if let Some(e) = &p.unsure {
        println!("  not sure, because of the made-up answers: {e}");
    }
    if pretend {
        let start = Start {
            args: input,
            ..Start::default()
        };
        let began = Instant::now();
        let mut running = flow.start(&script, start, CancellationToken::new())?;
        let out = running.outcome().await?;
        let took = began.elapsed();
        println!("ran in {took:?}\n{}", out.report());
        std::fs::remove_dir_all(folder)?;
    }
    Ok(())
}
