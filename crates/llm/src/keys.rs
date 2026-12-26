//! Where API keys are kept. A key goes by the name of its environment variable, such as "ANTHROPIC_API_KEY", and the
//! variable always wins. Otherwise it is in the key store of the desktop (GNOME Keyring, KWallet, KeePassXC and others
//! that offer the Secret Service), or, where there is none, in a file that only the user can read.
//!
//! The file, `$XDG_CONFIG_HOME/rewind/keys.json`, also notes which keys are in the key store. So nobody without one
//! there ever sees a prompt to unlock it. The key store is reached through `secret-tool`, a part of libsecret, which
//! gets keys through a pipe and never as an argument that others could see.
//!
//! Every change is made under one lock beside the file, so it does not matter who else changes a key at that moment.
//! The lock is only held in here; whoever has a lock of their own may take it first.

use crate::env;
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    fs::{File, TryLockError},
    hash::{BuildHasher, RandomState},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// Long enough to type the password that unlocks the key store.
const PATIENCE: Duration = Duration::from_secs(60);
/// Longer than another process holds the lock, even if it asks a locked key store twice.
const TURN: Duration = Duration::from_secs(130);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// An environment variable of this name.
    Environment,
    KeyStore,
    File(PathBuf),
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Environment => f.write_str("the environment"),
            Self::KeyStore => f.write_str("the system's key store"),
            Self::File(path) => write!(f, "{}", path.display()),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Found {
    pub key: String,
    pub place: Place,
}

impl fmt::Debug for Found {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Found {{ key: [hidden], place: {:?} }}", self.place)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
enum Entry {
    Key(String),
    KeyStore,
}

type Entries = BTreeMap<String, Entry>;

/// Reads what `Entries` looks like when written, and also the plain `{"NAME": "key"}` that people write by hand. An error
/// says where to look and never what is there, since that may be a key.
fn entries(text: &str) -> Result<Entries> {
    let all: BTreeMap<String, Value> = serde_json::from_str(text)
        .map_err(|e| anyhow!("line {}, column {}", e.line(), e.column()))?;
    let entry = |(n, (name, value)): (usize, (String, Value))| {
        let entry = match &value {
            Value::String(word) if word == "key_store" => Entry::KeyStore,
            Value::String(key) => Entry::Key(key.trim().into()),
            Value::Object(o) if o.len() == 1 && o.get("key").is_some_and(Value::is_string) => {
                Entry::Key(o["key"].as_str().unwrap_or_default().trim().into())
            }
            _ => bail!(
                "entry {} is not like \"ANTHROPIC_API_KEY\": \"the key\"",
                n + 1
            ),
        };
        Ok((name, entry))
    };
    all.into_iter().enumerate().map(entry).collect()
}

/// The stored keys of this user.
#[derive(Clone, Debug)]
pub struct Keys {
    file: PathBuf,
    /// The program that talks to the key store, if there is one to talk to.
    tool: Option<PathBuf>,
}

/// Keys from the key store, so that it is only asked once.
static SEEN: LazyLock<Mutex<HashMap<(PathBuf, String), String>>> = LazyLock::new(Mutex::default);

fn seen() -> MutexGuard<'static, HashMap<(PathBuf, String), String>> {
    SEEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// The name that the key of a provider goes by, as in `variable("anthropic")`.
pub fn variable(provider: &str) -> Option<&'static str> {
    env::key_of(provider)
}

impl Keys {
    pub fn open() -> Result<Self> {
        let full = |name: &str| {
            let path = std::env::var_os(name).map(PathBuf::from);
            path.filter(|p| p.is_absolute())
        };
        let config = full("XDG_CONFIG_HOME").or_else(|| Some(full("HOME")?.join(".config")));
        let config = config.context("cannot find your home folder; set HOME")?;
        let bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
            || full("XDG_RUNTIME_DIR").is_some_and(|d| d.join("bus").exists());
        let path = std::env::var_os("PATH").unwrap_or_default();
        let tool = std::env::split_paths(&path)
            .filter(|_| bus)
            .map(|dir| dir.join("secret-tool"))
            .find(|t| t.is_absolute() && t.is_file());
        Ok(Self::at(config.join("rewind/keys.json"), tool))
    }

    /// With another file and program, for tests.
    pub fn at(file: PathBuf, tool: Option<PathBuf>) -> Self {
        Self { file, tool }
    }

    /// The key called `name`. An error means that there should be one, but it cannot be read.
    pub fn find(&self, name: &str) -> Result<Option<Found>> {
        let var = std::env::var(name).unwrap_or_default();
        if !var.trim().is_empty() {
            return Ok(Some(Found {
                key: var.trim().into(),
                place: Place::Environment,
            }));
        }
        let id = (self.file.clone(), name.to_string());
        Ok(match self.read()?.remove(name) {
            None => None,
            Some(Entry::Key(key)) => Some(Found {
                key,
                place: Place::File(self.file.clone()),
            }),
            Some(Entry::KeyStore) => {
                let known = seen().get(&id).cloned();
                let key = match known {
                    Some(key) => key,
                    None => {
                        let key = self.recall(name);
                        let key =
                            key.with_context(|| format!("cannot get {name} from the key store"))?;
                        seen().insert(id, key.clone());
                        key
                    }
                };
                Some(Found {
                    key,
                    place: Place::KeyStore,
                })
            }
        })
    }

    /// Keeps a key, instead of an earlier one of that name, and says where.
    pub fn store(&self, name: &str, key: &str) -> Result<Place> {
        let fits = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
        if name.is_empty() || !name.chars().all(fits) {
            bail!("\"{name}\" is not the name of a key; it should be like ANTHROPIC_API_KEY");
        }
        let key = key.trim();
        if key.is_empty() {
            bail!("the key is empty");
        }
        if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
            bail!("the key has spaces or line breaks in it, so it was probably not copied right");
        }
        let _turn = self.turn()?;
        let mut entries = self.read()?;
        let place = match self.remember(name, key) {
            Ok(()) => {
                entries.insert(name.into(), Entry::KeyStore);
                Place::KeyStore
            }
            // Not there, locked, or not willing.
            Err(_) => {
                entries.insert(name.into(), Entry::Key(key.into()));
                Place::File(self.file.clone())
            }
        };
        self.write(&entries)?;
        seen().remove(&(self.file.clone(), name.into()));
        Ok(place)
    }

    /// Forgets a key. False if there was none. One in the environment stays.
    pub fn remove(&self, name: &str) -> Result<bool> {
        // Where there is nothing, nothing is made.
        if !self.read()?.contains_key(name) {
            return Ok(false);
        }
        let _turn = self.turn()?;
        let mut entries = self.read()?;
        let Some(entry) = entries.remove(name) else {
            return Ok(false);
        };
        if matches!(entry, Entry::KeyStore) {
            self.run(&["clear", "service", "rewind", "name", name], "")
                .with_context(|| format!("cannot remove {name} from the key store"))?;
        }
        self.write(&entries)?;
        seen().remove(&(self.file.clone(), name.into()));
        Ok(true)
    }

    /// The names of all stored keys and where they are. Asks the key store nothing.
    pub fn list(&self) -> Result<Vec<(String, Place)>> {
        let place = |entry| match entry {
            Entry::Key(_) => Place::File(self.file.clone()),
            Entry::KeyStore => Place::KeyStore,
        };
        let entries = self.read()?.into_iter();
        Ok(entries.map(|(name, e)| (name, place(e))).collect())
    }

    fn remember(&self, name: &str, key: &str) -> Result<()> {
        let label = format!("--label=Rewind: {name}");
        self.run(&["store", &label, "service", "rewind", "name", name], key)?;
        // Some key stores take everything and keep nothing.
        match self.recall(name)? == key {
            true => Ok(()),
            false => bail!("the key store gave back something else"),
        }
    }

    fn recall(&self, name: &str) -> Result<String> {
        let key = self.run(&["lookup", "service", "rewind", "name", name], "")?;
        match key.trim() {
            "" => bail!("it is not there any more; store it again"),
            key => Ok(key.into()),
        }
    }

    fn run(&self, args: &[&str], input: &str) -> Result<String> {
        let tool = self.tool.as_ref();
        let tool = tool.context("there is no key store here, or secret-tool is not installed")?;
        let mut child = Command::new(tool)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("cannot start secret-tool")?;
        if let Some(mut pipe) = child.stdin.take() {
            // A program that has given up already does not read.
            let _ = pipe.write_all(input.as_bytes());
        }
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if start.elapsed() > PATIENCE {
                let _ = child.kill();
                let _ = child.wait();
                bail!("the key store does not answer; it may be locked");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let read = |pipe: Option<&mut dyn Read>| {
            let mut text = String::new();
            // Keys and messages are far too short to fill a pipe.
            let _ = pipe.map(|p| p.take(1 << 16).read_to_string(&mut text));
            text
        };
        let out = read(child.stdout.as_mut().map(|p| p as &mut dyn Read));
        let error = read(child.stderr.as_mut().map(|p| p as &mut dyn Read));
        match (status.success(), error.trim()) {
            (true, _) => Ok(out),
            // How it says that there is no such key.
            (false, "") => Ok(String::new()),
            (false, error) => Err(anyhow!("{}", error.lines().next().unwrap_or_default())),
        }
    }

    /// Waits until nobody else changes keys. Given back when dropped, and by the system when the process dies.
    fn turn(&self) -> Result<File> {
        let path = self.file.with_file_name(".keys.lock");
        let failed = || format!("cannot lock {}", path.display());
        make_dir(path.parent().unwrap_or(Path::new("/"))).with_context(failed)?;
        let mut options = File::options();
        options.write(true).create(true).truncate(false).mode(0o600);
        let file = options.open(&path).with_context(failed)?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) if start.elapsed() < TURN => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryLockError::WouldBlock) => {
                    bail!("another Rewind is still busy with the keys; try again in a moment")
                }
                Err(TryLockError::Error(e)) => return Err(e).with_context(failed),
            }
        }
    }

    fn read(&self) -> Result<Entries> {
        let show = self.file.display();
        let mut file = match File::open(&self.file) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Entries::new()),
            Err(e) => return Err(e).with_context(|| format!("cannot open {show}")),
        };
        let mode = file.metadata()?.permissions().mode();
        if mode & 0o077 != 0 {
            // Restored from a backup, for example.
            file.set_permissions(PermissionsExt::from_mode(0o600))
                .with_context(|| format!("others can read {show}, and this cannot be changed"))?;
        }
        let mut text = String::new();
        file.read_to_string(&mut text)
            .with_context(|| format!("cannot read {show}"))?;
        entries(&text).with_context(|| format!("{show} is damaged; repair or delete it"))
    }

    /// Replaces the file in one step, so a crash leaves the old one.
    fn write(&self, entries: &Entries) -> Result<()> {
        // It may be a link into a folder of dotfiles.
        let file = self
            .file
            .canonicalize()
            .unwrap_or_else(|_| self.file.clone());
        let failed = || format!("cannot write {}", file.display());
        let dir = file.parent().unwrap_or(Path::new("/"));
        make_dir(dir).with_context(failed)?;
        // Seeded by the system for each process, and another one each time.
        let name = RandomState::new().hash_one(std::process::id());
        let new = dir.join(format!(".keys-{name:016x}.tmp"));
        let write = || -> std::io::Result<()> {
            let mut out = File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            out.write_all(&serde_json::to_vec_pretty(entries)?)?;
            out.sync_all()?;
            std::fs::rename(&new, &file)
        };
        write()
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&new);
            })
            .with_context(failed)
    }
}

fn make_dir(dir: &Path) -> std::io::Result<()> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true).mode(0o700).create(dir)
}

/// The key called `name` from the environment or a store, for `from_lookup`. None also when it cannot be read; `Keys::find`
/// tells why.
pub fn lookup(name: &str) -> Option<String> {
    Some(Keys::open().ok()?.find(name).ok()??.key)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home(tempfile::TempDir);

    /// Behaves like secret-tool, with files for a key store.
    const TOOL: &str = r#"#!/bin/sh
dir=$(dirname "$0")/store
mkdir -p "$dir"
echo "$*" >> "$dir/log"
[ -e "$dir/locked" ] && { echo "secret-tool: Cannot create an item in a locked collection" >&2; exit 1; }
what=$1; shift
for name; do :; done
case $what in
store) cat > "$dir/$name" ;;
lookup) cat "$dir/$name" 2>/dev/null || exit 1 ;;
clear) rm -f "$dir/$name" ;;
esac
"#;

    impl Home {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }
        fn keys(&self, tool: bool) -> Keys {
            let program = self.path("secret-tool");
            if tool && !program.exists() {
                // Written by another process, as a program that is open for writing here cannot be started.
                let write = "printf %s \"$1\" > \"$0\" && chmod 755 \"$0\"";
                let mut shell = Command::new("sh");
                let done = shell.args(["-c", write]).arg(&program).arg(TOOL).status();
                assert!(done.unwrap().success());
            }
            Keys::at(
                self.path("config/rewind/keys.json"),
                tool.then_some(program),
            )
        }
        fn file(&self) -> String {
            std::fs::read_to_string(self.path("config/rewind/keys.json")).unwrap()
        }
    }

    fn mode(path: PathBuf) -> u32 {
        path.metadata().unwrap().permissions().mode() & 0o777
    }

    const NAME: &str = "REWIND_TEST_API_KEY";

    #[test]
    fn a_file_where_there_is_no_key_store() {
        let home = Home::new();
        let keys = home.keys(false);
        assert_eq!(keys.find(NAME).unwrap(), None);
        assert!(!keys.remove(NAME).unwrap());
        let file = home.path("config/rewind/keys.json");
        assert_eq!(
            keys.store(NAME, " sk-1\n").unwrap(),
            Place::File(file.clone())
        );
        assert_eq!(
            (mode(file.clone()), mode(home.path("config/rewind"))),
            (0o600, 0o700)
        );
        let found = keys.find(NAME).unwrap().unwrap();
        assert_eq!(found.key, "sk-1");
        assert!(!format!("{found:?}").contains("sk-1"));
        // Opened up by a careless copy.
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o644)).unwrap();
        keys.store("OTHER_KEY", "sk-2").unwrap();
        keys.find(NAME).unwrap().unwrap();
        assert_eq!(mode(file.clone()), 0o600);
        assert_eq!(keys.list().unwrap().len(), 2);
        assert!(keys.remove(NAME).unwrap());
        assert_eq!(keys.find(NAME).unwrap(), None);
        assert_eq!(keys.find("OTHER_KEY").unwrap().unwrap().key, "sk-2");
        let left = std::fs::read_dir(home.path("config/rewind")).unwrap();
        let mut left: Vec<_> = left.map(|f| f.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, [".keys.lock", "keys.json"]);
    }

    #[test]
    fn the_key_store_when_there_is_one() {
        let home = Home::new();
        let keys = home.keys(true);
        assert_eq!(keys.store(NAME, "sk-secret").unwrap(), Place::KeyStore);
        assert!(!home.file().contains("sk-secret"));
        assert_eq!(keys.find(NAME).unwrap().unwrap().place, Place::KeyStore);
        keys.find(NAME).unwrap().unwrap();
        let log = std::fs::read_to_string(home.path("store/log")).unwrap();
        // Once to check, once to find it, and never in an argument.
        assert_eq!(log.matches("lookup").count(), 2);
        assert!(!log.contains("sk-secret"));
        // Other names do not even ask.
        assert_eq!(keys.find("OTHER_KEY").unwrap(), None);
        assert_eq!(
            std::fs::read_to_string(home.path("store/log")).unwrap(),
            log
        );

        keys.store(NAME, "sk-new").unwrap();
        assert_eq!(keys.find(NAME).unwrap().unwrap().key, "sk-new");
        assert!(keys.remove(NAME).unwrap());
        assert!(!home.path(&format!("store/{NAME}")).exists());
        assert_eq!(keys.find(NAME).unwrap(), None);
    }

    #[test]
    fn a_locked_key_store() {
        let home = Home::new();
        let keys = home.keys(true);
        keys.store(NAME, "sk-1").unwrap();
        keys.store("OTHER_KEY", "sk-2").unwrap();
        std::fs::write(home.path("store/locked"), "").unwrap();
        let error = format!("{:#}", keys.find(NAME).unwrap_err());
        assert!(
            error.contains(NAME) && error.contains("locked collection"),
            "{error}"
        );
        assert!(keys.remove(NAME).is_err());
        assert_eq!(keys.list().unwrap().len(), 2);
        // A new one is kept all the same, and replaces the old.
        assert!(matches!(keys.store(NAME, "sk-3").unwrap(), Place::File(_)));
        assert_eq!(keys.find(NAME).unwrap().unwrap().key, "sk-3");
        // Without the program.
        assert!(home.keys(false).find("OTHER_KEY").is_err());
    }

    #[test]
    fn refuses_what_cannot_be_right() {
        let home = Home::new();
        let keys = home.keys(false);
        for (name, key) in [
            ("", "k"),
            ("a b", "k"),
            ("../X", "k"),
            (NAME, " "),
            (NAME, "sk 1"),
            (NAME, "a\nb"),
        ] {
            assert!(keys.store(name, key).is_err(), "{name:?} {key:?}");
        }
        assert!(!home.path("config").exists());
        keys.store(NAME, "sk-1").unwrap();
        std::fs::write(
            home.path("config/rewind/keys.json"),
            "{\"X\": {\"key\": sk-broken",
        )
        .unwrap();
        for error in [
            keys.find(NAME).unwrap_err(),
            keys.store(NAME, "sk-2").unwrap_err(),
        ] {
            let error = format!("{error:#}");
            assert!(
                error.contains("is damaged") && !error.contains("sk-broken"),
                "{error}"
            );
        }
    }

    #[test]
    fn written_by_hand() {
        let home = Home::new();
        let keys = home.keys(false);
        keys.store("OTHER_KEY", "sk-2").unwrap();
        let file = home.path("config/rewind/keys.json");
        let write = |text: &str| std::fs::write(&file, text).unwrap();
        // The obvious way, and the way of Rewind.
        write(&format!(
            r#"{{"{NAME}": " sk-1 ", "OTHER_KEY": {{"key": "sk-2"}}, "THIRD_KEY": "key_store"}}"#
        ));
        assert_eq!(keys.find(NAME).unwrap().unwrap().key, "sk-1");
        assert_eq!(keys.list().unwrap()[2].1, Place::KeyStore);
        keys.store("OTHER_KEY", "sk-3").unwrap();
        assert_eq!(keys.find(NAME).unwrap().unwrap().key, "sk-1");
        // What cannot be understood is never repeated, wherever the key stands.
        for wrong in [
            r#"{"X": {"kye": "sk-secret"}}"#,
            r#"{"X": {"key": ["sk-secret"]}}"#,
            r#"{"X": {"key": "a", "sk-secret": 1}}"#,
            r#"{"sk-secret": 1}"#,
            r#"["sk-secret"]"#,
            r#""sk-secret""#,
            "sk-secret",
        ] {
            write(wrong);
            for error in [
                keys.find(NAME).unwrap_err(),
                keys.list().unwrap_err(),
                keys.store(NAME, "k").unwrap_err(),
                keys.remove(NAME).unwrap_err(),
            ] {
                let error = format!("{error:#}");
                assert!(error.contains("is damaged"), "{error}");
                assert!(!error.contains("secret"), "{error}");
            }
            assert_eq!(std::fs::read_to_string(&file).unwrap(), wrong);
        }
    }

    /// Runs in processes of its own, started by the next test.
    #[test]
    fn helper_that_keeps_keys() {
        let Ok(at) = std::env::var("REWIND_TEST_KEYS") else {
            return;
        };
        let (file, me) = at.split_once('|').unwrap();
        let keys = Keys::at(file.into(), None);
        std::thread::scope(|s| {
            for thread in 0..2 {
                let keys = &keys;
                s.spawn(move || {
                    for n in 0..10 {
                        let name = format!("KEY_{me}_{thread}_{n}");
                        keys.store(&name, &name).unwrap();
                        keys.store("GONE", "x").unwrap();
                        keys.remove("GONE").unwrap();
                    }
                });
            }
        });
    }

    #[test]
    fn nobody_loses_a_key_when_many_write_at_once() {
        let home = Home::new();
        let file = home.path("config/rewind/keys.json");
        let start = |me: usize| {
            let mut c = Command::new(std::env::current_exe().unwrap());
            c.args(["--exact", "keys::tests::helper_that_keeps_keys"]);
            c.env("REWIND_TEST_KEYS", format!("{}|{me}", file.display()));
            c.stdout(Stdio::null()).spawn().unwrap()
        };
        let all: Vec<_> = (0..4).map(start).collect();
        for mut one in all {
            assert!(one.wait().unwrap().success());
        }
        let kept = home.keys(false).list().unwrap();
        assert_eq!(kept.iter().filter(|(n, _)| n != "GONE").count(), 80);
        let left = std::fs::read_dir(home.path("config/rewind")).unwrap();
        assert_eq!(left.count(), 2);
    }

    #[test]
    fn follows_a_link_to_the_file() {
        let home = Home::new();
        let keys = home.keys(false);
        keys.store(NAME, "sk-1").unwrap();
        let (link, real) = (home.path("config/rewind/keys.json"), home.path("dotfile"));
        std::fs::rename(&link, &real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        keys.store(NAME, "sk-2").unwrap();
        assert!(link.is_symlink());
        assert!(std::fs::read_to_string(real).unwrap().contains("sk-2"));
    }

    #[test]
    fn the_environment_wins() {
        let home = Home::new();
        // HOME is set in every test run.
        let found = home.keys(false).find("HOME").unwrap().unwrap();
        assert_eq!(found.place, Place::Environment);
        assert_eq!(variable("gemini"), Some("GEMINI_API_KEY"));
        assert_eq!(variable("nobody"), None);
    }
}
