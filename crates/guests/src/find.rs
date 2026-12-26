//! Finds installed programs without starting them, works out what each has to see, and keeps what the user agreed to.

use crate::den::Stay;
use crate::program::{Around, PROJECT, Program, known, slug};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Shown in every sandbox anyway.
const SYSTEM: &[&str] = &[
    "/usr", "/opt", "/nix", "/etc", "/bin", "/sbin", "/lib", "/lib64",
];

/// A guest that is there and could be started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Found {
    pub program: Program,
    /// The real file, after all links. For the Python of a virtual environment the link, as that makes the difference.
    pub path: PathBuf,
    /// Its own files, which it can change. `PROJECT` in a path stands for the folder of the project it works in.
    pub own: Vec<PathBuf>,
    /// Folders that it can change only for itself and until it ends.
    pub aside: Vec<PathBuf>,
    /// Those that it can read but not change.
    pub seen: Vec<PathBuf>,
    /// What has to be there for it to start: the program, what runs it, and files named on its command line.
    pub code: Vec<PathBuf>,
    /// Files it gets a copy of, which is thrown away in the end.
    pub copies: Vec<PathBuf>,
    /// Locked files that do not exist. Rewind cannot lock those, but looks whether they turn up.
    pub absent: Vec<PathBuf>,
    /// Variables of the user's shell that it gets.
    #[serde(skip)]
    pub env: Vec<(String, String)>,
    /// Why it is not started as things are, although it is installed.
    pub blocked: Option<String>,
}

/// All known programs that are installed, and those of `more` as well.
pub fn find_all(more: &[Program], around: &Around) -> Vec<Found> {
    let all = known().into_iter().chain(more.iter().cloned());
    all.filter_map(|p| find(p, around)).collect()
}

/// None when it is not installed.
pub fn find(program: Program, around: &Around) -> Option<Found> {
    let names = program.commands.iter();
    let link = names.into_iter().find_map(|name| which(name, around))?;
    let real = link.canonicalize().ok()?;
    let (mut own, mut aside, mut seen, mut absent) = (vec![], vec![], vec![], vec![]);
    for place in program.all_places(around) {
        let path = place.path(around);
        let all = place.locked.iter().any(|l| l == ".");
        // What is missing cannot be shown. The program then starts as if it were new.
        if !is_there(&path) {
            continue;
        }
        if all {
            seen.push(path);
            continue;
        }
        if place.thrown_away {
            aside.push(path);
            continue;
        }
        for locked in &place.locked {
            let path = path.join(locked);
            match is_there(&path) {
                true => seen.push(path),
                false => absent.push(path),
            }
        }
        if !own.iter().any(|o| path.starts_with(o)) {
            own.push(path);
        }
    }
    let env = program.env(around);
    // A key or a certificate that a variable names is of no use without the file.
    let files = env.iter().map(|(_, value)| PathBuf::from(value));
    seen.extend(files.filter(|p| p.is_absolute() && p.is_file() && !of_the_system(p)));
    let mut code = needed(&link, &real, around);
    if program.is_own() {
        let files = program.args.iter().map(PathBuf::from);
        code.extend(files.filter(|p| p.is_absolute() && p.is_file() && !of_the_system(p)));
    }
    for list in [&mut seen, &mut code] {
        let mut had = std::collections::HashSet::new();
        list.retain(|p| had.insert(p.clone()));
    }
    let copies = program.copies.iter().map(|p| p.path(around));
    let copies = copies.filter(|p| p.is_file()).collect();
    let blocked = blocked(&program, around);
    let path = match environment(&link) {
        Some(_) => link,
        None => real,
    };
    Some(Found {
        program,
        path,
        own,
        aside,
        seen,
        code,
        copies,
        absent,
        env,
        blocked,
    })
}

/// A folder for the project is made when it is needed, if the program's own folder is there.
fn is_there(path: &Path) -> bool {
    let project = path.ancestors().find(|a| a.ends_with(PROJECT));
    match project.and_then(|p| p.parent()?.parent()) {
        Some(home) => home.is_dir(),
        None => path.exists(),
    }
}

fn of_the_system(path: &Path) -> bool {
    let live = ["/proc", "/sys", "/dev"];
    SYSTEM.iter().chain(&live).any(|s| path.starts_with(s))
}

/// Anthropic lets no other program handle the tokens of Claude accounts. Going on without a word would mean another
/// account, and another bill, than the user expects.
fn blocked(program: &Program, around: &Around) -> Option<String> {
    const TOKEN: &str = "CLAUDE_CODE_OAUTH_TOKEN";
    if program.id != "claude" || around.var(TOKEN).is_none() {
        return None;
    }
    // These come first for Claude Code, so it would not use the token anyway.
    let first = ["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"];
    let clouds = program.active(around).next().is_some();
    if clouds || first.iter().any(|v| around.var(v).is_some()) {
        return None;
    }
    Some(format!(
        "{TOKEN} is set in your shell. Anthropic does not allow other programs to handle such tokens, so Rewind does not \
         pass it on, and without it Claude Code could end up in another account. Sign in with `claude auth login`, then \
         start Rewind without this variable: env -u {TOKEN} rewind"
    ))
}

fn which(name: &str, around: &Around) -> Option<PathBuf> {
    if name.contains('/') {
        let path = match name.strip_prefix("~/") {
            Some(rest) => around.home.join(rest),
            None => name.into(),
        };
        return (path.is_absolute() && runs(&path)).then_some(path);
    }
    let dirs = around
        .var("PATH")
        .unwrap_or("")
        .split(':')
        .map(PathBuf::from);
    // Where their installers put them, also when the shell was not started again since.
    let usual = [".local/bin", ".opencode/bin", ".claude/local"].map(|d| around.home.join(d));
    let mut paths = dirs
        .chain(usual)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name));
    paths.find(|p| runs(p))
}

fn runs(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// What a program file needs to run: that of its package, and of the interpreter its first line names.
fn needed(link: &Path, real: &Path, around: &Around) -> Vec<PathBuf> {
    let mut out = package(link, real, &around.home);
    if let Some(name) = interpreter(real)
        && let Some(link) = which(&name, around)
        && let Ok(real) = link.canonicalize()
    {
        out.extend(package(&link, &real, &around.home));
        // The first line looks for it in PATH, which names the folder of the link.
        out.push(link);
    }
    out.retain(|p| !of_the_system(p));
    out
}

/// The folder around the file when it is clearly one for this program and nothing else, or else the file alone: what lies
/// beside it may be anything.
fn package(link: &Path, real: &Path, home: &Path) -> Vec<PathBuf> {
    if let Some(dir) = environment(link) {
        return vec![dir.into(), real.into()];
    }
    // All of the packages, because one uses the others.
    let modules = real.ancestors().filter(|a| a.ends_with("node_modules"));
    if let Some(all) = modules.last() {
        return vec![all.into()];
    }
    let names = [link.file_name(), real.file_name(), real.file_stem()];
    let own = real.ancestors().skip(1).find(|dir| {
        let name = dir.file_name();
        name.is_some() && names.contains(&name) && !home.starts_with(dir)
    });
    vec![own.unwrap_or(real).into()]
}

/// The virtual environment that a Python belongs to.
fn environment(python: &Path) -> Option<&Path> {
    let dir = python.parent()?.parent()?;
    dir.join("pyvenv.cfg").is_file().then_some(dir)
}

/// `node` for `#!/usr/bin/env node`. None for a program that needs none, or one of the system.
fn interpreter(file: &Path) -> Option<String> {
    let mut start = vec![];
    File::open(file)
        .ok()?
        .take(256)
        .read_to_end(&mut start)
        .ok()?;
    let line = start.strip_prefix(b"#!")?.split(|b| *b == b'\n').next()?;
    let line = String::from_utf8_lossy(line).into_owned();
    let mut words = line.split_whitespace();
    let first = words.next()?;
    if !first.ends_with("/env") {
        return Some(first.to_string());
    }
    words
        .find(|w| !w.starts_with('-') && !w.contains('='))
        .map(String::from)
}

impl Found {
    /// What to give the sandbox for work on `project`, with `args` after those that the program always gets. What it needs
    /// in `corner`, a folder of ours, is there as long as the second part.
    pub fn stay(
        &self,
        project: &Path,
        corner: &Path,
        args: Vec<String>,
    ) -> Result<(Stay, TempDir)> {
        let mut command = vec![self.path.to_string_lossy().into_owned()];
        command.extend(self.program.args.iter().cloned());
        command.extend(args);
        let slug = slug(project);
        let here = |paths: &[PathBuf]| -> Result<Vec<PathBuf>> {
            let mut out = vec![];
            for path in paths {
                let text = path.to_string_lossy();
                if !text.contains(PROJECT) {
                    out.push(path.clone());
                } else if let Some(slug) = &slug {
                    let path = PathBuf::from(text.replace(PROJECT, slug));
                    fs::create_dir_all(&path)
                        .with_context(|| format!("cannot create {}", path.display()))?;
                    out.push(path);
                }
            }
            Ok(out)
        };
        let (own, mut seen) = (here(&self.own)?, here(&self.seen)?);
        // The project is there already, with what the guest changed in it.
        let code = self.code.iter().filter(|p| !p.starts_with(project));
        seen.retain(|p| !p.starts_with(project));
        seen.extend(code.cloned());
        fs::create_dir_all(corner)
            .with_context(|| format!("cannot create {}", corner.display()))?;
        let dir = tempfile::Builder::new()
            .prefix("copies-")
            .tempdir_in(corner)?;
        if !self.copies.is_empty() {
            // The sandbox shows the original beside, not to be changed, and makes the copy itself.
            let script = r#"while [ "$1" != -- ]; do mkdir -p "${2%/*}"; cat "$1" > "$2"; shift 2; done; shift; exec "$@""#;
            let mut words: Vec<String> = ["/bin/sh", "-c", script, "copy"].map(String::from).into();
            for (n, path) in self.copies.iter().enumerate() {
                let from = dir.path().canonicalize()?.join(n.to_string());
                symlink(path, &from)?;
                words.extend([&from, path].map(|p| p.to_string_lossy().into_owned()));
                seen.push(from);
            }
            words.push("--".into());
            words.append(&mut command);
            command = words;
        }
        let stay = Stay {
            command,
            env: self.env.clone(),
            own,
            aside: self.aside.clone(),
            seen,
        };
        Ok((stay, dir))
    }

    /// All that is started, in one line. Nothing in it is hidden or looks like something else.
    pub fn line(&self) -> String {
        let path = self.path.to_string_lossy();
        let words = [&*path].into_iter().map(String::from);
        let words: Vec<String> = words.chain(self.program.args.clone()).collect();
        words.iter().map(|w| spell(w)).collect::<Vec<_>>().join(" ")
    }

    /// What to know at once, also where there is only a list of guests: short, and often nothing.
    pub fn heads_up(&self) -> Vec<String> {
        let mut out = vec![];
        out.extend(self.blocked.clone());
        let name = &self.program.name;
        let has = |v: &str| self.env.iter().any(|(k, _)| k == v);
        match self.program.id.as_str() {
            "antigravity" if !has("GEMINI_API_KEY") && !has("AGY_ADC_AUTH") => out.push(
                "It probably cannot work here with a Google account, because that sign-in lies in your desktop's keyring. \
                 With a Gemini API key it should."
                    .into(),
            ),
            "codex" if !self.own.iter().any(|p| p.ends_with("auth.json")) => out.push(
                "No sign-in was found that it could use here. One in your desktop's keyring does not work.".into(),
            ),
            _ => {}
        }
        if !self.program.tried && !self.program.is_own() {
            out.push(format!(
                "Not tried yet with the real {name}: Rewind follows the documentation of its maker."
            ));
        }
        out
    }

    /// What the user reads before the program is started for the first time.
    pub fn sheet(&self, around: &Around) -> Sheet {
        let name = &self.program.name;
        let list = |paths: &[PathBuf]| list(paths, around);
        let mut says = self.heads_up();
        says.extend([
            format!(
                "This is {name} as you installed it, unchanged. What starts is: {}",
                self.line()
            ),
            "It works on a copy of this project in Rewind's sandbox. What it changes there becomes steps, which you \
             can rewind, and reaches your folder only when you apply it. When it asks you before it does something, that \
             is a courtesy of the program. What holds it is the sandbox."
                .into(),
        ]);
        if !self.code.is_empty() {
            says.push(format!("To start, it needs to read: {}.", list(&self.code)));
        }
        if !self.own.is_empty() {
            says.push(format!(
                "It reads and changes its own files, because it is signed in with them: {}. Those are the real ones, \
                 and rewinding does not bring them back. Rewind itself never opens them.",
                list(&self.own)
            ));
        }
        if !self.aside.is_empty() {
            says.push(format!(
                "It reads its own files, because it is signed in with them: {}. What it changes there is thrown away when \
                 it ends, so that a guest that was misled can leave nothing behind for the next time you start it \
                 yourself. That also means that it keeps no memory of what was said here, and Rewind tells it in words. \
                 If it renews your sign-in meanwhile, you may have to sign in to it again.",
                list(&self.aside)
            ));
        }
        if !self.copies.is_empty() {
            says.push(format!(
                "It gets a copy of this, which is thrown away in the end: {}.",
                list(&self.copies)
            ));
        }
        if !self.seen.is_empty() {
            says.push(format!(
                "It reads these too, but cannot change them, as they matter outside of Rewind: {}.",
                list(&self.seen)
            ));
        }
        says.push(
            "Of the rest of your home folder it sees no more than any command in Rewind does. It can use the network, as \
             it has to reach its models. Whatever it can read, it can also send."
                .into(),
        );
        says.push(
            "What this project itself sets up for it, such as hooks, runs without a question. So let it work only in \
             projects you trust."
                .into(),
        );
        if !self.env.is_empty() {
            let names: Vec<&str> = self.env.iter().map(|(k, _)| k.as_str()).collect();
            says.push(format!(
                "It gets these from your shell: {}.",
                names.join(", ")
            ));
        }
        says.extend(self.program.says.iter().cloned());
        says.push(self.program.cost.clone());
        says.extend(self.billing());
        if !self.program.sign_in_note.is_empty() {
            says.push(self.program.sign_in_note.clone());
        }
        Sheet {
            title: format!("Let {name} work in this project?"),
            short: self.short(around),
            says,
            source: self.program.source.clone(),
        }
    }

    fn short(&self, around: &Around) -> Vec<String> {
        let list = |paths: &[PathBuf]| list(paths, around);
        let path = list(std::slice::from_ref(&self.path));
        let line = [path]
            .into_iter()
            .chain(self.program.args.iter().map(|a| spell(a)));
        let line = line.collect::<Vec<_>>().join(" ");
        let mut reaches = String::from("It reaches  a copy of this project, and the network");
        match self.env.len() {
            0 => {}
            1 => reaches += ", with 1 variable of your shell",
            n => reaches += &format!(", with {n} variables of your shell"),
        }
        if !self.own.is_empty() {
            reaches += &format!(". It changes its own files: {}", list(&self.own));
        }
        let others = if self.own.is_empty() {
            "files of yours"
        } else {
            "other files of yours"
        };
        let mut out = vec![
            format!("It starts   {line}"),
            reaches,
            format!("It cannot   change {others}. Your folder changes only with /apply"),
        ];
        out.extend(self.blocked.clone());
        out.extend(self.billing());
        out
    }

    /// A key in the shell wins over the plan the user is signed in with, which can be an expensive surprise.
    fn billing(&self) -> Option<String> {
        if self.program.id != "claude" {
            return None;
        }
        let has = |name: &str| self.env.iter().any(|(k, _)| k == name);
        let clouds = self.program.with.iter().flat_map(|w| &w.when);
        // In the order in which Claude Code itself looks at them.
        let first = clouds
            .map(String::as_str)
            .chain(["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"])
            .find(|v| has(v))?;
        Some(format!(
            "{first} is set in your shell. Claude Code then uses that account, and its bill, instead of your plan."
        ))
    }

    /// The program's own sign-in. It belongs in the user's terminal, outside the sandbox. None when we do not know it.
    pub fn sign_in(&self) -> Option<std::process::Command> {
        if self.program.sign_in.is_empty() {
            return None;
        }
        let mut command = std::process::Command::new(&self.path);
        command.args(&self.program.sign_in);
        Some(command)
    }

    /// The same as `sign_in`, to show.
    pub fn sign_in_line(&self) -> String {
        match self.program.sign_in.is_empty() {
            true => self.program.commands[0].clone(),
            false => format!("{} {}", self.command(), self.program.sign_in.join(" ")),
        }
    }

    fn command(&self) -> &str {
        let file = self.path.file_name().and_then(|f| f.to_str());
        let all = &self.program.commands;
        let same = all.iter().find(|c| Some(c.as_str()) == file);
        same.unwrap_or(&all[0])
    }

    /// Changes when the program would see more than the user agreed to, or when a program that only the user's own settings
    /// name becomes another. Not with every new version of one that we know.
    fn terms(&self) -> BTreeMap<String, Vec<String>> {
        let paths = |p: &[PathBuf]| p.iter().map(|p| p.display().to_string()).collect();
        let mut vars: Vec<String> = self.env.iter().map(|(k, _)| k.clone()).collect();
        vars.sort();
        BTreeMap::from([
            ("own".into(), paths(&self.own)),
            ("aside".into(), paths(&self.aside)),
            ("seen".into(), paths(&self.seen)),
            ("copies".into(), paths(&self.copies)),
            ("variables".into(), vars),
            match self.program.is_own() {
                true => ("line".into(), vec![self.line()]),
                false => ("command".into(), self.program.commands.clone()),
            },
            match self.program.is_own() {
                true => ("code".into(), paths(&self.code)),
                false => ("code".into(), vec![]),
            },
        ])
    }

    /// Locked files that a guest has made since. They would work outside the sandbox, too.
    pub fn turned_up(&self) -> Vec<PathBuf> {
        let new = self.absent.iter().filter(|p| p.symlink_metadata().is_ok());
        new.cloned().collect()
    }
}

/// Paths as the user knows them, those in one folder together.
fn list(paths: &[PathBuf], around: &Around) -> String {
    let short = |p: &Path| {
        let text = match p.strip_prefix(&around.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => p.display().to_string(),
        };
        spell(&text).replace(PROJECT, "<this project>")
    };
    let mut groups: Vec<(Option<&Path>, Vec<&Path>)> = vec![];
    for path in paths {
        let dir = path.parent().filter(|d| *d != around.home);
        match groups.iter_mut().find(|g| dir.is_some() && g.0 == dir) {
            Some(group) => group.1.push(path),
            None => groups.push((dir, vec![path])),
        }
    }
    let one = |(dir, paths): (Option<&Path>, Vec<&Path>)| match (dir, &paths[..]) {
        (Some(dir), [_, _, ..]) => {
            let names = paths.iter().filter_map(|p| p.file_name());
            let names: Vec<String> = names.map(|n| spell(&n.to_string_lossy())).collect();
            format!("in {}: {}", short(dir), names.join(", "))
        }
        _ => short(paths[0]),
    };
    groups.into_iter().map(one).collect::<Vec<_>>().join("; ")
}

/// A word with nothing in it that the eye cannot see, in quotes when it is not clear where it ends.
fn spell(word: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || c.is_whitespace() && c != ' '
            || matches!(c as u32,
                0xAD | 0x34F | 0x61C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F | 0x200B..=0x200F
                | 0x2028..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0
                | 0xFFF0..=0xFFFB | 0x1D173..=0x1D17A | 0xE0000..=0xE0FFF)
    };
    let mut out = String::new();
    for c in word.chars() {
        match hidden(c) {
            true => out.extend(c.escape_unicode()),
            false => out.push(c),
        }
    }
    match out.is_empty() || out.contains([' ', '"', '\'', ';', ',']) {
        true => format!("\"{}\"", out.replace('"', "\\\"")),
        false => out,
    }
}

/// The page to agree to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Sheet {
    pub title: String,
    /// What starts, what it can reach and what it cannot, a line each. Then only what could be an unwelcome surprise.
    pub short: Vec<String>,
    pub says: Vec<String>,
    /// The maker's page behind what is said about cost and data.
    pub source: String,
}

/// What the user agreed to, once for each program. Asked again when a program would see more.
#[derive(Debug)]
pub struct Consents {
    file: PathBuf,
}

type Given = BTreeMap<String, BTreeMap<String, Vec<String>>>;

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    guests: Given,
}

impl Consents {
    pub fn at(file: impl Into<PathBuf>) -> Self {
        Consents { file: file.into() }
    }

    /// A damaged file counts as none, so that the user is asked again.
    fn load(&self) -> Saved {
        let text = fs::read(&self.file).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    pub fn has(&self, found: &Found) -> bool {
        let saved = self.load();
        let Some(given) = saved.guests.get(&found.program.id) else {
            return false;
        };
        found.terms().iter().all(|(what, now)| {
            let before = given.get(what);
            now.iter().all(|n| before.is_some_and(|b| b.contains(n)))
        })
    }

    pub fn give(&self, found: &Found) -> Result<()> {
        let mut saved = self.load();
        saved.guests.insert(found.program.id.clone(), found.terms());
        self.save(&saved)
    }

    /// True when there was one.
    pub fn take_back(&self, id: &str) -> Result<bool> {
        let mut saved = self.load();
        let had = saved.guests.remove(id).is_some();
        if had {
            self.save(&saved)?;
        }
        Ok(had)
    }

    fn save(&self, saved: &Saved) -> Result<()> {
        let dir = self.file.parent().context("no folder to keep this in")?;
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        // Written aside and moved, so that a crash cannot leave half of it.
        let mut new = tempfile::NamedTempFile::new_in(dir)?;
        new.write_all(&serde_json::to_vec_pretty(saved)?)?;
        new.persist(&self.file)
            .with_context(|| format!("cannot write {}", self.file.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Home {
        dir: tempfile::TempDir,
        around: Around,
    }

    fn home() -> Home {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let path = format!("{}:relative:/nowhere", home.join("bin").display());
        fs::create_dir_all(home.join("bin")).unwrap();
        let around = Around {
            home,
            vars: vec![("PATH".into(), path)],
        };
        Home { dir, around }
    }

    fn program(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn one(id: &str) -> Program {
        known().into_iter().find(|p| p.id == id).unwrap()
    }

    #[test]
    fn programs_are_found_but_not_started() {
        let h = home();
        let mark = h.dir.path().join("started");
        assert!(find_all(&[], &h.around).is_empty());
        program(
            &h.around.home.join("bin/claude"),
            &format!("#!/bin/sh\ntouch {}\n", mark.display()),
        );
        fs::write(h.around.home.join("bin/codex"), "not a program").unwrap();
        let found = find_all(&[], &h.around);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, h.around.home.join("bin/claude"));
        assert!(!mark.exists());
    }

    #[test]
    fn a_node_package_brings_its_folder_and_node() {
        let h = home();
        let at = &h.around.home;
        program(
            &at.join("node/lib/node_modules/@x/cli/bin/run.js"),
            "#!/usr/bin/env -S node --flag\n",
        );
        program(&at.join("node/bin/node"), "\x7fELF");
        symlink(
            "../node/lib/node_modules/@x/cli/bin/run.js",
            at.join("bin/opencode"),
        )
        .unwrap();
        symlink("../node/bin/node", at.join("bin/node")).unwrap();
        let found = find(one("opencode"), &h.around).unwrap();
        assert_eq!(
            found.code,
            [
                at.join("node/lib/node_modules"),
                at.join("node"),
                at.join("bin/node"),
            ]
        );
        assert!(found.own.is_empty(), "nothing there yet");
    }

    fn custom(command: &[&str], own: &[&str]) -> Program {
        let all = |l: &[&str]| l.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        Program::custom("My Agent", &all(command), &all(own)).unwrap()
    }

    #[test]
    fn a_program_among_the_users_things_is_shown_alone() {
        let h = home();
        let at = &h.around.home;
        for (file, shows) in [
            ("Documents/my-agent", "Documents/my-agent"),
            ("agent", "agent"),
            // These folders are there for the program.
            ("apps/goose/bin/goose", "apps/goose"),
            ("apps/other/other.py", "apps/other"),
        ] {
            program(&at.join(file), "\x7fELF");
            let found = find(custom(&[&format!("~/{file}")], &[]), &h.around).unwrap();
            assert_eq!(found.code, [at.join(shows)], "{file}");
            let text = found.sheet(&h.around).says.join("\n");
            assert!(
                text.contains(&format!("it needs to read: ~/{shows}.")),
                "{text}"
            );
        }
    }

    #[test]
    fn a_python_with_its_own_packages_brings_them() {
        let h = home();
        let venv = h.around.home.join("Documents/agent/.venv");
        fs::create_dir_all(venv.join("bin")).unwrap();
        fs::write(venv.join("pyvenv.cfg"), "").unwrap();
        let python = venv.join("bin/python");
        symlink("/usr/bin/env", &python).unwrap();
        let found = find(custom(&[python.to_str().unwrap()], &[]), &h.around).unwrap();
        assert_eq!(
            (found.path, found.code),
            (python.clone(), vec![venv.clone()])
        );

        let script = h.around.home.join("Documents/agent/run");
        program(&script, &format!("#!{}\n", python.display()));
        let found = find(custom(&["~/Documents/agent/run"], &[]), &h.around).unwrap();
        assert_eq!(found.code, [script, venv, python]);
    }

    #[test]
    fn the_page_shows_all_that_starts_and_nothing_can_hide_in_it() {
        let h = home();
        let at = &h.around.home;
        let script = at.join("Documents/a gent.py");
        program(&script, "");
        program(&at.join("bin/python3"), "\x7fELF");
        let script = script.to_str().unwrap();
        let with = |last: &str| custom(&["python3", "-B", script, "a;b", last], &[]);
        let found = find(with("x\u{202e}y\u{200b}"), &h.around).unwrap();
        let text = found.sheet(&h.around).says.join("\n");
        let line = format!(
            "{} -B \"{script}\" \"a;b\" x\\u{{202e}}y\\u{{200b}}",
            at.join("bin/python3").display()
        );
        assert!(text.contains(&line), "{text}\n{line}");
        assert!(text.contains("\"~/Documents/a gent.py\""), "{text}");
        assert!(!text.contains(['\u{202e}', '\u{200b}']));

        // Any other word is another program.
        let consents = Consents::at(at.join("data/guests.json"));
        consents.give(&found).unwrap();
        assert!(consents.has(&found));
        assert!(!consents.has(&find(with("xy"), &h.around).unwrap()));
        let more = with("x\u{202e}y\u{200b}").reading(&["~/Documents".into()]);
        let more = find(more.unwrap(), &h.around).unwrap();
        assert!(!consents.has(&more), "it would see more");
        assert!(more.seen.contains(&at.join("Documents")));
    }

    #[test]
    fn own_files_are_named_and_what_could_run_later_is_locked() {
        let mut h = home();
        let at = h.around.home.clone();
        program(&at.join("bin/claude"), "\x7fELF");
        fs::create_dir_all(at.join(".claude/skills")).unwrap();
        for file in [
            ".claude/settings.json",
            ".claude/.credentials.json",
            ".claude/history.jsonl",
            ".claude/statusline.sh",
            ".claude.json",
            "key.pem",
        ] {
            fs::write(at.join(file), "{}").unwrap();
        }
        let key = at.join("key.pem").to_str().unwrap().to_string();
        h.around.vars.extend([
            ("ANTHROPIC_API_KEY".into(), "sk-secret".into()),
            ("CLAUDE_CODE_CLIENT_KEY".into(), key),
            ("GITHUB_TOKEN".into(), "other".into()),
        ]);
        let found = find(one("claude"), &h.around).unwrap();
        let projects = at.join(".claude/projects/{project}");
        assert_eq!(
            found.own,
            [at.join(".claude/.credentials.json"), projects.clone()]
        );
        assert_eq!(
            found.seen,
            [
                projects.join("memory"),
                at.join(".claude/settings.json"),
                at.join(".claude/skills"),
                at.join("key.pem"),
            ]
        );
        assert_eq!(found.copies, [at.join(".claude.json")]);
        assert_eq!(found.env.len(), 2);

        let sheet = found.sheet(&h.around);
        let short = sheet.short.join("\n");
        for part in [
            "It starts   ~/bin/claude",
            "network, with 2 variables of your shell. It changes its own files: ~/.claude/.credentials.json;",
            "It cannot   change other files of yours",
            // Nobody should learn that from the bill.
            "ANTHROPIC_API_KEY is set",
        ] {
            assert!(short.contains(part), "{part} is missing in\n{short}");
        }
        let text = sheet.says.join("\n");
        for part in [
            "~/bin/claude",
            "with them: ~/.claude/.credentials.json; ~/.claude/projects/<this project>. Those are the real ones",
            "thrown away in the end: ~/.claude.json.",
            "of Rewind: ~/.claude/projects/<this project>/memory; in ~/.claude: settings.json, skills; ~/key.pem.",
            "network",
            "ANTHROPIC_API_KEY is set",
            "your plan",
            "Not tried yet",
        ] {
            assert!(text.contains(part), "{part} is missing in\n{text}");
        }
        assert!(!text.contains("sk-secret"));
        assert!(!serde_json::to_string(&found).unwrap().contains("sk-secret"));
    }

    #[test]
    fn a_whole_folder_is_looked_at_for_what_turns_up() {
        let h = home();
        let at = &h.around.home;
        program(&at.join("bin/qodercli"), "\x7fELF");
        fs::create_dir_all(at.join(".qoder/skills")).unwrap();
        // What it changes in there is for itself alone, and the page says so.
        let found = find(one("qoder"), &h.around).unwrap();
        assert_eq!(found.aside, [at.join(".qoder")]);
        assert!(found.own.is_empty() && found.seen.is_empty());
        let text = found.sheet(&h.around).says.join("\n");
        assert!(
            text.contains("with them: ~/.qoder. What it changes there is thrown away"),
            "{text}"
        );
        assert!(!text.contains("Those are the real ones"), "{text}");

        // Unless it could change the real one.
        let mut open = one("qoder");
        open.places[0].thrown_away = false;
        open.places[0].locked = vec!["skills".into(), "hooks".into()];
        let found = find(open, &h.around).unwrap();
        assert_eq!(found.own, [at.join(".qoder")]);
        assert_eq!(found.seen, [at.join(".qoder/skills")]);
        assert!(found.turned_up().is_empty());
        fs::create_dir(at.join(".qoder/hooks")).unwrap();
        assert_eq!(found.turned_up(), [at.join(".qoder/hooks")]);
    }

    #[test]
    fn gemini_cli_keeps_its_own() {
        let h = home();
        let at = &h.around.home;
        program(&at.join("bin/agy"), "\x7fELF");
        for dir in ["extensions", "config", "antigravity-cli/log"] {
            fs::create_dir_all(at.join(".gemini").join(dir)).unwrap();
        }
        for file in ["oauth_creds.json", "settings.json", "GEMINI.md"] {
            fs::write(at.join(".gemini").join(file), "{}").unwrap();
        }
        let found = find(one("antigravity"), &h.around).unwrap();
        assert!(found.own.is_empty());
        let gemini = at.join(".gemini");
        assert_eq!(
            found.seen,
            [gemini.join("GEMINI.md"), gemini.join("config")]
        );
        assert!(found.heads_up()[0].contains("keyring"));
        assert!(
            found
                .sheet(&h.around)
                .says
                .join("\n")
                .contains("Gemini CLI")
        );

        let mut around = h.around.clone();
        around.vars.push(("GEMINI_API_KEY".into(), "k".into()));
        let found = find(one("antigravity"), &around).unwrap();
        assert!(!found.heads_up()[0].contains("keyring"));
    }

    #[test]
    fn a_token_of_a_claude_account_stops_the_start_unless_something_goes_first() {
        let mut h = home();
        program(&h.around.home.join("bin/claude"), "\x7fELF");
        let token = "CLAUDE_CODE_OAUTH_TOKEN";
        h.around.vars.push((token.into(), "sk-ant-oat".into()));
        let found = find(one("claude"), &h.around).unwrap();
        let why = found.blocked.clone().unwrap();
        assert!(why.contains(token) && why.contains("claude auth login"));
        assert!(!why.contains("sk-ant-oat"));
        assert_eq!(found.heads_up()[0], why);
        assert_eq!(found.sheet(&h.around).says[0], why);
        for first in ["ANTHROPIC_API_KEY", "CLAUDE_CODE_USE_BEDROCK"] {
            let mut around = h.around.clone();
            around.vars.push((first.into(), "1".into()));
            let found = find(one("claude"), &around).unwrap();
            assert_eq!(found.blocked, None, "{first}");
            let text = found.sheet(&around).says.join("\n");
            assert!(text.contains(&format!("{first} is set")), "{text}");
        }
    }

    #[test]
    fn opencode_shows_neither_its_background_service_nor_changes_its_settings() {
        let h = home();
        let at = &h.around.home;
        program(&at.join("bin/opencode"), "\x7fELF");
        for dir in [
            ".config/opencode/plugins",
            ".local/share/opencode",
            ".local/state/opencode",
        ] {
            fs::create_dir_all(at.join(dir)).unwrap();
        }
        for file in [
            ".config/opencode/service.json",
            ".config/opencode/opencode.json",
        ] {
            fs::write(at.join(file), "{}").unwrap();
        }
        let found = find(one("opencode"), &h.around).unwrap();
        assert_eq!(found.aside, [at.join(".local/share/opencode")]);
        assert!(found.own.is_empty());
        let config = at.join(".config/opencode");
        assert_eq!(
            found.seen,
            [config.join("opencode.json"), config.join("plugins")]
        );
    }

    #[test]
    fn the_user_is_asked_once_and_again_for_more() {
        let mut h = home();
        let at = h.around.home.clone();
        program(&at.join("bin/claude"), "\x7fELF");
        let consents = Consents::at(at.join("data/guests.json"));
        let found = find(one("claude"), &h.around).unwrap();
        assert!(!consents.has(&found));
        consents.give(&found).unwrap();
        assert!(consents.has(&found));
        fs::create_dir_all(at.join(".claude")).unwrap();
        let more = find(one("claude"), &h.around).unwrap();
        assert!(!consents.has(&more), "it would see more files");
        consents.give(&more).unwrap();
        assert!(consents.has(&more) && consents.has(&found));
        h.around.vars.push(("ANTHROPIC_API_KEY".into(), "k".into()));
        assert!(!consents.has(&find(one("claude"), &h.around).unwrap()));
        assert!(consents.take_back("claude").unwrap() && !consents.take_back("claude").unwrap());
        assert!(!consents.has(&found));
        fs::write(at.join("data/guests.json"), "{").unwrap();
        assert!(!consents.has(&found));
    }

    #[test]
    fn sign_in_is_the_programs_own() {
        let h = home();
        program(&h.around.home.join("bin/codex"), "\x7fELF");
        let found = find(one("codex"), &h.around).unwrap();
        let command = found.sign_in().unwrap();
        assert_eq!(command.get_program(), found.path.as_os_str());
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["login"]);
        assert_eq!(found.sign_in_line(), "codex login");
    }
}
