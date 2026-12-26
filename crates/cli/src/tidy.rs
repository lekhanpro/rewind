//! `rewind sessions --rename`, `--delete` and `--clean`.

use crate::{
    age,
    args::SessionsArgs,
    mcp, place,
    place::Store,
    run::{FAILED, OK},
    setup,
};
use anyhow::Result;
use rw_tui::clean;
use std::{io::Write, path::Path, time::Duration};

/// The size on the disk, for people.
pub fn bytes(n: u64) -> String {
    match n {
        0..1_000 => format!("{n} B"),
        1_000..1_000_000 => format!("{} kB", n / 1_000),
        1_000_000..1_000_000_000 => format!("{} MB", n / 1_000_000),
        _ => format!("{:.1} GB", n as f64 / 1e9),
    }
}

/// What a list calls it.
fn named(store: &Store, id: &str) -> String {
    match store.look(id) {
        Ok(s) if s.title.is_empty() => "(empty)".into(),
        Ok(s) => clean(&s.title).replace('\n', " "),
        Err(_) => "(cannot be read)".into(),
    }
}

/// Does what was asked for and gives the exit code. None when it was only to list them.
pub fn tidy(project: &Path, args: &SessionsArgs) -> Result<Option<u8>> {
    let store = Store::of(project)?;
    if let Some([id, name]) = args.rename.as_deref() {
        let now = setup(store.rename(id, name))?;
        println!("Session {id} is called \"{}\" now.", clean(&now));
    } else if let Some(id) = &args.delete {
        let title = named(&store, id);
        let room = setup(store.delete(id))?;
        println!("Deleted {id}, \"{title}\", {}.", bytes(room));
    } else if let Some(days) = args.clean {
        return clean_up(&store, days).map(Some);
    } else {
        return Ok(None);
    }
    Ok(Some(OK))
}

fn clean_up(store: &Store, days: u32) -> Result<u8> {
    let after = Duration::from_secs(u64::from(days) * 24 * 3600);
    let mut out = std::io::stdout().lock();
    let (mut old, mut total) = (vec![], 0);
    for (id, at) in store.list()? {
        let since = at.elapsed().unwrap_or_default();
        if since < after {
            continue;
        }
        let title = named(store, &id);
        if let Some(why) = store.stays(&id) {
            writeln!(out, "{id:<17}  stays: {why}")?;
            continue;
        }
        let size = place::size(&store.sessions.join(&id));
        let (age, room) = (age(since), bytes(size));
        writeln!(out, "{id:<17}  {age:>9}  {room:>7}  {title}")?;
        total += size;
        old.push(id);
    }
    if old.is_empty() {
        writeln!(
            out,
            "No session has been left alone for {days} days or more."
        )?;
        return Ok(OK);
    }
    let what = match old.len() {
        1 => "this session".to_string(),
        n => format!("these {n} sessions"),
    };
    writeln!(
        out,
        "\nWhat was applied stays in your folder. Everything else in them is lost."
    )?;
    drop(out);
    if !mcp::confirm(&format!("Delete {what}, {}?", bytes(total)))? {
        println!("Nothing was deleted.");
        return Ok(FAILED);
    }
    let (mut room, mut good) = (0, true);
    for id in &old {
        // One may have been opened meanwhile.
        match store.delete(id) {
            Ok(size) => room += size,
            Err(e) => {
                good = false;
                eprintln!("rewind: {}", clean(&format!("{e:#}")));
            }
        }
    }
    println!("{} are free again.", bytes(room));
    Ok(if good { OK } else { FAILED })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        for (n, text) in [
            (0, "0 B"),
            (4096, "4 kB"),
            (12_600_000, "12 MB"),
            (1_250_000_000, "1.2 GB"),
        ] {
            assert_eq!(bytes(n), text);
        }
    }
}
