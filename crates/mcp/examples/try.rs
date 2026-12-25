//! Try a server by hand: `cargo run -p rw-mcp --example try -- <url | command args...>`, with an optional
//! `CALL='tool {"json": "arguments"}'` in the environment.

use rw_mcp::{Hub, ServerConfig};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let first = args.next().unwrap_or_default();
    let is_url = first.starts_with("http");
    let config = ServerConfig {
        name: "try".into(),
        url: is_url.then(|| first.clone()),
        command: (!is_url).then_some(first),
        args: args.collect(),
        ..Default::default()
    };
    println!("{:#?}", config.trust());
    let hub = Hub::connect(vec![config]).await;
    hub.settled().await;
    println!("{:#?}", hub.status());
    for t in hub.tools() {
        println!("{}  {}", t.name, t.schema);
    }
    if let Ok(call) = std::env::var("CALL") {
        let (name, args) = call.split_once(' ').unwrap_or((&call, "{}"));
        let args = serde_json::from_str(args)?;
        println!("{:?}", hub.call(name, &args, Default::default()).await);
    }
    hub.shutdown().await;
    Ok(())
}
