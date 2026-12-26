//! Runs the server of `rw_llm::fake` until it is stopped.

use anyhow::{Context, bail};
use rw_core::Provider;
use rw_llm::{
    fake::{self, Fake, Options},
    scripted::{self, Pace},
};
use std::sync::Arc;

const HELP: &str = "A model server without a model, to try a coding agent without a key.

  cargo run -p rw-llm --example fake -- [options]

  --session FILE    replay this: the steps.jsonl of a Rewind session, or a JSON list of turns such as
                    [{\"thinking\": \"...\", \"text\": \"...\", \"calls\": [{\"name\": \"ls\", \"args\": {\"path\": \".\"}}]}]
                    Without it, the demo answers, which fixes the project that `rewind demo` makes.
  --pace N          type N times faster; 0 does not wait at all (1)
  --port N          listen here on 127.0.0.1 (8123)
  --fault N=WHAT    what goes wrong with request N; may be repeated:
                    3=429:20 rate limit for 20 s, 4=cut:100 breaks after 100 letters, 5=500 or another status,
                    6=stall goes silent, 7=slow:5 begins after 5 s
  --calls STYLE     print tool calls as text, like open models do: hermes, qwen, llama, deepseek
  --ollama N        behave like Ollama that gives its models a context of N tokens
  --key KEY         refuse requests without this key";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut options = Options {
        port: 8123,
        ..Options::default()
    };
    let (mut session, mut pace) = (None, 1.0f32);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{HELP}");
            return Ok(());
        }
        let value = args
            .next()
            .with_context(|| format!("{arg} needs a value; see --help"))?;
        match arg.as_str() {
            "--session" => session = Some(value),
            "--pace" => pace = value.parse().context("--pace needs a number")?,
            "--port" => options.port = value.parse().context("--port needs a port number")?,
            "--fault" => options.faults.push(value.parse()?),
            "--calls" => options.calls = value.parse()?,
            "--ollama" => {
                options.ollama_context = Some(value.parse().context("--ollama needs a number")?)
            }
            "--key" => options.key = Some(value),
            _ => bail!("unknown option {arg}; see --help"),
        }
    }
    let pace = if pace > 0.0 {
        Pace::Times(pace)
    } else {
        Pace::Instant
    };
    let model: Arc<dyn Provider> = match session {
        Some(path) => {
            let text =
                std::fs::read_to_string(&path).with_context(|| format!("cannot read {path}"))?;
            let turns = fake::read_session(&text).with_context(|| format!("cannot use {path}"))?;
            println!("Replaying {} replies from {path}", turns.len());
            Arc::new(fake::replay(turns).named("replay").pace(pace))
        }
        None => scripted::demo_at(pace),
    };
    let name = model.name();
    let server = Fake::start(model, options).await?;
    let url = server.url();
    println!("Listening on {url}\n");
    println!("Chat completions:  OPENAI_BASE_URL={url} rewind --model local/{name}");
    println!(
        "Anthropic:         ANTHROPIC_BASE_URL={url} ANTHROPIC_API_KEY=any rewind --model anthropic/claude-{name}"
    );
    println!(
        "Responses:         [provider] with kind = \"responses\" and base_url = \"{url}\" in the config file"
    );
    println!("\nStop with Ctrl+C. Requests:");
    let mut shown = 0;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => return Ok(()),
            _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
        }
        for seen in server.seen().iter().skip(shown) {
            shown += 1;
            let count = seen.body["messages"]
                .as_array()
                .or(seen.body["input"].as_array());
            println!(
                "{shown:>4}  {}  {} messages",
                seen.path,
                count.map_or(0, Vec::len)
            );
        }
    }
}
