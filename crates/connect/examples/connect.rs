//! Shows what `rw_connect` knows and finds. Reads which keys and accounts there are, but none of the secrets.
//!
//!     cargo run -p rw-connect --example connect              catalogue, status and local models
//!     cargo run -p rw-connect --example connect catalogue
//!     cargo run -p rw-connect --example connect status
//!     cargo run -p rw-connect --example connect local
//!     cargo run -p rw-connect --example connect ask localhost:5000

use rw_connect::{Connect, LocalServer, State, Way, catalogue};
use std::time::Instant;

fn show_catalogue(c: &Connect) {
    for p in c.catalogue() {
        let ways = p.ways.iter().map(|w| match w {
            Way::Login => "sign in",
            Way::Key => "key",
            Way::Local => "local",
            Way::OwnAddress => "address",
        });
        let ways: Vec<_> = ways.collect();
        println!("\n{:<12}{} ({})", p.id, p.name, ways.join(" or "));
        println!("  cost   {}", p.cost.text);
        if let Some(free) = p.free {
            println!("  free   {}", free.offer.text);
            println!("         {}", free.limits.text);
        }
        if p.has(Way::Login) || p.has(Way::Key) {
            println!(
                "  data   {}",
                p.data.map_or(catalogue::DATA_UNKNOWN, |d| d.text)
            );
        }
        if let Some(note) = p.note {
            println!("  note   {}", note.text);
        }
        if let Some(key) = p.key {
            println!("  key    {}  {}", key.var, key.page);
        }
        println!("  docs   {}", p.docs);
    }
    println!("\n{}", catalogue::PRICES_CHANGE);
}

fn show_status(c: &Connect) -> anyhow::Result<()> {
    for s in c.status()? {
        let text = match s.state {
            State::Off => "-".into(),
            State::Key { place, .. } => format!("key in {place}"),
            State::Needs(what) => format!("has a key, but also needs your {what}"),
            State::SignedIn {
                may_use_plan: false,
                account,
            } => {
                format!("signed in as {account}, without the plan")
            }
            State::SignedIn { account, .. } => format!("signed in as {account}"),
            State::SignedOut { account } => format!("signed out, was {account}"),
            State::Ask => continue,
        };
        println!("{:<24}{text}", s.provider.name);
    }
    Ok(())
}

fn show_local(servers: &[LocalServer]) {
    if servers.is_empty() {
        println!("No model server answers on this machine.");
    }
    for s in servers {
        println!("{} at {}", s.program.name(), s.base_url);
        if !s.here() {
            println!("  {}", s.privacy(&Default::default()));
        }
        if s.needs_key {
            println!("  wants a key");
        }
        for m in &s.models {
            let size = m.size.map(|b| format!("{:.1} GB", b as f64 / 1e9));
            let tokens = |n: Option<u64>| n.map_or("?".into(), |n| format!("{}k", n / 1024));
            println!(
                "  {:<40}{:>9}  context {:>5} of {:<6}{}",
                m.id,
                size.unwrap_or_default(),
                tokens(m.context),
                tokens(m.most_context),
                m.warning().unwrap_or_default()
            );
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let start = Instant::now();
    let c = Connect::open()?;
    let opened = start.elapsed();
    let mut args = std::env::args().skip(1);
    let what = args.next();
    let wants = |name: &str| what.as_deref().is_none_or(|w| w == name);
    if what.as_deref() == Some("ask") {
        let address = args.next().unwrap_or_default();
        show_local(&[c.ask(&address, None).await?]);
        return Ok(());
    }
    if wants("catalogue") {
        show_catalogue(&c);
    }
    if wants("status") {
        let start = Instant::now();
        println!("\n");
        show_status(&c)?;
        println!("(opened in {opened:.1?}, read in {:.1?})", start.elapsed());
    }
    if wants("local") {
        println!();
        let start = Instant::now();
        show_local(&c.local().await);
        println!("(looked for {:.0?})", start.elapsed());
    }
    Ok(())
}
