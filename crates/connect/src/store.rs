//! Accounts that the user signed in to. What is not secret is in `accounts.json`, next to the keys: who, since when,
//! and under which name the tokens are kept. The tokens are where `rw_llm::keys` keeps keys, in the key store of the
//! desktop or else in a file that only the user can read.
//!
//! Every new pair of tokens gets a new name. So the old pair is there until the new one is safe, a crash in between
//! loses nothing, and no process can take tokens it read earlier for the current ones.

use anyhow::{Context, Result, anyhow, bail, ensure};
use rw_llm::keys::Keys;
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, TryLockError},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Longer than any renewal by another process takes, with its retries.
const PATIENCE: Duration = Duration::from_secs(120);
/// More than this does not fit through a pipe at once, which is how the key store gets it.
const MOST: usize = 48 << 10;

pub(crate) fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs()
}

/// One registration at OpenAI. The same person can have several, one for each workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// Our own name for it, which never changes.
    pub id: String,
    /// For people. Not proof of anything, and maybe the same for two accounts.
    pub email: Option<String>,
    pub(crate) issuer: String,
    /// Who it is, from the signed ID token.
    pub(crate) subject: String,
    /// The one that OpenAI gave to this registration.
    pub(crate) client_id: String,
    pub(crate) scopes: Vec<String>,
    /// Seconds since 1970.
    pub(crate) expires_at: u64,
    /// The server does not want a renewal before this.
    #[serde(default)]
    pub(crate) renew_from: u64,
    /// The name of the tokens. None after signing out.
    pub(crate) slot: Option<String>,
}

impl Account {
    /// False after signing out, and when OpenAI has ended the session.
    pub fn signed_in(&self) -> bool {
        self.slot.is_some()
    }

    /// Whether the user agreed that the ChatGPT plan may be used. Without it the account is of no use for models.
    pub fn may_use_plan(&self) -> bool {
        self.scopes.iter().any(|s| s == crate::chatgpt::PLAN)
    }

    /// The email address, or something to tell accounts apart by.
    pub fn label(&self) -> String {
        match &self.email {
            Some(email) => email.clone(),
            None => format!("account {}", self.id),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Accounts {
    /// Tells this machine from the user's others. Says nothing about either.
    #[serde(default)]
    pub host_id: Option<String>,
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub accounts: Vec<Account>,
}

impl Accounts {
    pub fn get(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    /// The one in use, or None if nobody is signed in with it.
    pub fn active(&self) -> Option<&Account> {
        self.get(self.active.as_deref()?)
    }

    pub fn put(&mut self, account: Account) {
        match self.accounts.iter_mut().find(|a| a.id == account.id) {
            Some(old) => *old = account,
            None => self.accounts.push(account),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Store {
    dir: PathBuf,
    pub keys: Keys,
}

/// Held by the one process that may change accounts. Freed when dropped, and by the system when the process dies.
pub(crate) struct Lock(#[allow(dead_code)] File);

impl Store {
    pub fn open() -> Result<Self> {
        let full = |name: &str| {
            let path = std::env::var_os(name).map(PathBuf::from);
            path.filter(|p| p.is_absolute())
        };
        // The same folder as `Keys::open`.
        let config = full("XDG_CONFIG_HOME").or_else(|| Some(full("HOME")?.join(".config")));
        let config = config.context("cannot find your home folder; set HOME")?;
        Ok(Self::at(config.join("rewind"), Keys::open()?))
    }

    pub fn at(dir: PathBuf, keys: Keys) -> Self {
        Self { dir, keys }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("accounts.json")
    }

    pub fn read(&self) -> Result<Accounts> {
        let file = self.file();
        let show = file.display();
        match std::fs::read(&file) {
            // The parser quotes what it does not understand, so only the place is told.
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                let (line, column) = (e.line(), e.column());
                anyhow!(
                    "{show} is damaged at line {line}, column {column}; delete it and sign in again"
                )
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Accounts::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {show}")),
        }
    }

    /// Replaces the file in one step.
    pub fn write(&self, _: &Lock, accounts: &Accounts) -> Result<()> {
        let file = self.file();
        let new = self
            .dir
            .join(format!(".accounts-{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&new);
        let write = || -> std::io::Result<()> {
            let mut out = File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            out.write_all(&serde_json::to_vec_pretty(accounts)?)?;
            out.sync_all()?;
            std::fs::rename(&new, &file)
        };
        write()
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&new);
            })
            .with_context(|| format!("cannot write {}", file.display()))
    }

    /// Waits until no other process, and no other task of this one, changes accounts.
    pub fn lock(&self) -> Result<Lock> {
        self.lock_within(PATIENCE)
    }

    fn lock_within(&self, patience: Duration) -> Result<Lock> {
        make_dir(&self.dir)?;
        let path = self.dir.join("accounts.lock");
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("cannot open {}", path.display()))?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Lock(file)),
                Err(TryLockError::WouldBlock) if start.elapsed() < patience => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(TryLockError::WouldBlock) => {
                    bail!("another Rewind is still busy with your accounts; try again in a moment")
                }
                Err(TryLockError::Error(e)) => {
                    return Err(e).with_context(|| format!("cannot lock {}", path.display()));
                }
            }
        }
    }

    pub fn tokens(&self, slot: &str) -> Result<Tokens> {
        let found = self.keys.find(slot)?;
        let found = found.context("the sign-in is not where it was kept; sign in again")?;
        // The parser's error would name a place in a secret, which helps nobody.
        serde_json::from_str(&found.key)
            .ok()
            .context("the kept sign-in is damaged; sign in again")
    }

    /// Keeps new tokens for an account and then forgets the ones it had.
    pub fn renew(
        &self,
        lock: &Lock,
        accounts: &mut Accounts,
        mut account: Account,
        tokens: &Tokens,
    ) -> Result<()> {
        for token in [Some(&tokens.access), tokens.refresh.as_ref()] {
            let odd =
                token.is_some_and(|t| t.is_empty() || !t.bytes().all(|b| b.is_ascii_graphic()));
            ensure!(!odd, "the server sent a token that cannot be right");
        }
        let text = serde_json::to_string(tokens)?;
        ensure!(
            text.len() <= MOST,
            "the server sent a token that is too long"
        );
        let slot = format!("CHATGPT_SIGN_IN_{}", crate::oauth::random_hex(8)?);
        let old = accounts.get(&account.id).and_then(|a| a.slot.clone());
        self.keys.store(&slot, &text)?;
        account.slot = Some(slot.clone());
        accounts.put(account);
        if let Err(e) = self.write(lock, accounts) {
            let _ = self.keys.remove(&slot);
            return Err(e);
        }
        if let Some(old) = old {
            // Useless by now, so it is no failure if a locked key store holds on to it.
            let _ = self.keys.remove(&old);
        }
        Ok(())
    }

    /// Forgets the tokens of an account, but not the account.
    pub fn forget(&self, lock: &Lock, accounts: &mut Accounts, id: &str) -> Result<()> {
        let account = accounts.accounts.iter_mut().find(|a| a.id == id);
        let slot = account.and_then(|a| a.slot.take());
        self.write(lock, accounts)?;
        if let Some(slot) = slot {
            self.keys.remove(&slot)?;
        }
        Ok(())
    }
}

fn make_dir(dir: &Path) -> Result<()> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("cannot make {}", dir.display()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub fn store(dir: &Path) -> Store {
        Store::at(dir.into(), Keys::at(dir.join("keys.json"), None))
    }

    pub fn account(id: &str) -> Account {
        Account {
            id: id.into(),
            email: Some("me@example.com".into()),
            issuer: "i".into(),
            subject: "s".into(),
            client_id: "c".into(),
            scopes: vec![crate::chatgpt::PLAN.into()],
            expires_at: 0,
            renew_from: 0,
            slot: None,
        }
    }

    fn tokens(n: &str) -> Tokens {
        Tokens {
            access: format!("access-{n}"),
            refresh: Some(format!("refresh-{n}")),
        }
    }

    #[test]
    fn new_tokens_replace_old_ones_and_can_be_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let mut all = store.read().unwrap();
        assert!(all.accounts.is_empty());
        let lock = store.lock().unwrap();
        store
            .renew(&lock, &mut all, account("a"), &tokens("1"))
            .unwrap();
        let first = all.accounts[0].slot.clone().unwrap();
        let again = all.accounts[0].clone();
        store.renew(&lock, &mut all, again, &tokens("2")).unwrap();
        let all = store.read().unwrap();
        let slot = all.accounts[0].slot.clone().unwrap();
        assert_ne!(first, slot);
        assert!(store.tokens(&first).is_err());
        assert!(store.tokens(&slot).unwrap() == tokens("2"));
        assert_eq!(store.keys.list().unwrap().len(), 1);

        let file = dir.path().join("accounts.json");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        // No secret in the part that is not secret.
        assert!(!std::fs::read_to_string(&file).unwrap().contains("access-"));

        let mut all = all;
        store.forget(&lock, &mut all, "a").unwrap();
        let all = store.read().unwrap();
        assert!(!all.accounts[0].signed_in());
        assert!(store.keys.list().unwrap().is_empty());
        assert!(store.tokens(&slot).is_err());
    }

    #[test]
    fn odd_tokens_are_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let lock = store.lock().unwrap();
        for bad in ["", "a b", "a\u{1b}[0m", &"x".repeat(MOST)] {
            let tokens = Tokens {
                access: bad.into(),
                refresh: None,
            };
            let mut all = Accounts::default();
            assert!(store.renew(&lock, &mut all, account("a"), &tokens).is_err());
        }
        assert!(store.keys.list().unwrap().is_empty());
    }

    #[test]
    fn one_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let lock = store.lock().unwrap();
        let error = store.lock_within(Duration::from_millis(30)).err().unwrap();
        assert!(error.to_string().contains("another Rewind"), "{error}");
        drop(lock);
        store.lock_within(Duration::ZERO).unwrap();
    }

    #[test]
    fn a_damaged_file_says_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        for text in ["{oops", "{\"accounts\": \"oops\"}", "\"oops\""] {
            std::fs::write(dir.path().join("accounts.json"), text).unwrap();
            let error = format!("{:#}", store(dir.path()).read().unwrap_err());
            assert!(error.contains("line 1") && error.contains("sign in again"));
            assert!(!error.contains("oops"), "{error}");
        }
    }
}
