//! The tiny shell understood by the fake files: statements split by `;`. A command with anything else in it does
//! nothing and exits with 127.

use crate::FileMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    /// `echo TEXT > PATH`
    Write(String, String),
    /// `echo TEXT >> PATH`
    Append(String, String),
    /// `echo TEXT`
    Echo(String),
    Rm(String),
    Cat(String),
    /// `test -f PATH`
    Test(String),
    /// `grep -q TEXT PATH`
    Has(String, String),
    Exit(i32),
    /// Milliseconds, not seconds.
    Sleep(u64),
    /// Until cancelled.
    Hang,
    /// Forever, even when cancelled.
    Stuck,
    /// Print this many lines.
    Flood(u64),
    /// Print whether the network is on.
    Net,
    /// The sandbox itself breaks.
    Broken,
    /// Report a timeout.
    TimeOut,
}

pub fn parse(command: &str) -> Option<Vec<Stmt>> {
    command
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(stmt)
        .collect()
}

fn stmt(s: &str) -> Option<Stmt> {
    let own = str::to_string;
    let (word, rest) = s.split_once(' ').unwrap_or((s, ""));
    let rest = rest.trim();
    Some(match word {
        "echo" => match (rest.split_once(" >> "), rest.split_once(" > ")) {
            (Some((t, p)), _) => Stmt::Append(own(p), own(t)),
            (_, Some((t, p))) => Stmt::Write(own(p), own(t)),
            _ => Stmt::Echo(own(rest)),
        },
        "rm" => Stmt::Rm(own(rest)),
        "cat" => Stmt::Cat(own(rest)),
        "test" => Stmt::Test(own(rest.strip_prefix("-f ")?)),
        "grep" => {
            let (text, path) = rest.strip_prefix("-q ")?.split_once(' ')?;
            Stmt::Has(own(text), own(path))
        }
        "true" => Stmt::Echo(String::new()),
        "exit" => Stmt::Exit(rest.parse().ok()?),
        "sleep" => Stmt::Sleep(rest.parse().ok()?),
        "hang" => Stmt::Hang,
        "stuck" => Stmt::Stuck,
        "flood" => Stmt::Flood(rest.parse().ok()?),
        "net" => Stmt::Net,
        "broken" => Stmt::Broken,
        "timeout" => Stmt::TimeOut,
        _ => return None,
    })
}

impl Stmt {
    /// The file this changes and its new content. None when it changes nothing.
    pub fn effect(&self, files: &FileMap) -> Option<(String, Option<Vec<u8>>)> {
        match self {
            Stmt::Write(p, t) => Some((p.clone(), Some(format!("{t}\n").into_bytes()))),
            Stmt::Append(p, t) => {
                let mut old = files.get(p).cloned().unwrap_or_default();
                old.extend(format!("{t}\n").bytes());
                Some((p.clone(), Some(old)))
            }
            Stmt::Rm(p) => files.contains_key(p).then(|| (p.clone(), None)),
            _ => None,
        }
    }
    /// Nothing after this runs.
    pub fn ends(&self) -> bool {
        matches!(
            self,
            Stmt::Exit(_) | Stmt::Hang | Stmt::Stuck | Stmt::Broken | Stmt::TimeOut
        )
    }
}

pub fn set(files: &mut FileMap, (path, data): (String, Option<Vec<u8>>)) {
    match data {
        Some(d) => files.insert(path, d),
        None => files.remove(&path),
    };
}

/// Every state the files can be in while `command` runs, first to last.
pub fn states(files: &FileMap, command: &str) -> Vec<FileMap> {
    let mut out = vec![files.clone()];
    for s in parse(command).unwrap_or_default() {
        let mut now = out[out.len() - 1].clone();
        if let Some(e) = s.effect(&now) {
            set(&mut now, e);
            out.push(now);
        }
        if s.ends() {
            break;
        }
    }
    out
}
