//! `rewind setup`: from nothing to a first session. Checks the sandbox, then finds a provider, a key and a model.
//!
//! Plain lines and questions, no screen of its own: it has to work over a slow connection, in any terminal and with a
//! screen reader. Nothing is sent anywhere before the user has agreed to it.

use crate::{
    accounts,
    args::Common,
    completions::NAME,
    config::{self, Provider, Settings, Wire},
    connect,
    interface::{chats, choice},
    keys,
};
use anyhow::{Context, Result, anyhow, ensure};
use rw_core::{CancellationToken, Message, Request};
use rw_llm::{ModelInfo, keys::Keys};
use rw_tui::{ModelChoice, clean};
use std::{
    ffi::OsString,
    io::{BufRead, IsTerminal, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::runtime::Runtime;
use toml_edit::{DocumentMut, Item};

// ---------------------------------------------------------------- the sandbox

/// What decides how to put a sandbox right.
#[derive(Clone, Debug, Default)]
pub struct System {
    /// `ID` and `ID_LIKE` of the distribution, the nearest first, such as linuxmint, ubuntu, debian.
    ids: Vec<String>,
    /// Such as "24.04".
    version: String,
    /// Of the Ubuntu it is made from, such as noble.
    ubuntu: String,
    kernel: (u32, u32),
    wsl: Option<u8>,
    container: bool,
    /// The bwrap that is found first.
    bwrap: Option<PathBuf>,
    setuid: bool,
    /// AppArmor stops programs without a profile from making user namespaces.
    apparmor: bool,
    /// There is a profile for this very bwrap already.
    profile: bool,
    /// Switched off by a setting: its name and a value that works.
    off: Option<(&'static str, &'static str)>,
}

impl System {
    pub fn here() -> Self {
        Self::at(
            Path::new("/"),
            std::env::var_os("PATH"),
            std::env::var_os("container").is_some(),
        )
    }

    fn at(root: &Path, path: Option<OsString>, container: bool) -> Self {
        let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap_or_default();
        let release = Some(read("etc/os-release")).filter(|s| !s.is_empty());
        let release = release.unwrap_or_else(|| read("usr/lib/os-release"));
        let field = |name: &str| {
            let value = |l: &str| {
                Some(
                    l.strip_prefix(name)?
                        .strip_prefix('=')?
                        .trim_matches(['"', '\''])
                        .to_string(),
                )
            };
            release.lines().find_map(value).unwrap_or_default()
        };
        let ids = format!("{} {}", field("ID"), field("ID_LIKE")).to_lowercase();
        let kernel = read("proc/sys/kernel/osrelease");
        let mut numbers = kernel
            .split(|c: char| !c.is_ascii_digit())
            .map(|n| n.parse().unwrap_or(0));
        let set = |p: &str, v: &str| read(&format!("proc/sys/{p}")).trim() == v;

        let bwrap = path
            .as_deref()
            .map(std::env::split_paths)
            .into_iter()
            .flatten();
        let bwrap = bwrap.map(|d| d.join("bwrap")).find(|f| is_program(f));
        let profiles = std::fs::read_dir(root.join("etc/apparmor.d"))
            .into_iter()
            .flatten()
            .flatten();
        let named = |f: &Path| {
            bwrap.as_ref().is_some_and(|b| {
                let text = std::fs::read_to_string(f).unwrap_or_default();
                let says = |l: &str| {
                    l.trim_start().starts_with("profile ") && l.contains(&*b.to_string_lossy())
                };
                text.lines().any(says)
            })
        };
        Self {
            ids: ids.split_whitespace().map(str::to_string).collect(),
            version: field("VERSION_ID"),
            ubuntu: field("UBUNTU_CODENAME"),
            kernel: (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)),
            wsl: kernel
                .to_lowercase()
                .contains("microsoft")
                .then(|| if kernel.starts_with("4.4") { 1 } else { 2 }),
            container: container
                || root.join(".dockerenv").exists()
                || root.join("run/.containerenv").exists(),
            setuid: bwrap
                .as_ref()
                .and_then(|b| b.metadata().ok())
                .is_some_and(|m| m.permissions().mode() & 0o4000 != 0),
            apparmor: set("kernel/apparmor_restrict_unprivileged_userns", "1"),
            profile: profiles
                .map(|e| e.path())
                .filter(|f| f.is_file())
                .any(|f| named(&f)),
            off: if set("kernel/unprivileged_userns_clone", "0") {
                Some(("kernel.unprivileged_userns_clone", "1"))
            } else if set("user/max_user_namespaces", "0") {
                Some(("user.max_user_namespaces", "15000"))
            } else {
                None
            },
            bwrap,
        }
    }

    fn is(&self, id: &str) -> bool {
        self.ids.iter().any(|i| i == id)
    }

    /// Whether the package of the distribution is new enough: 0.11 brought the overlays. Looked up in December 2026.
    fn packaged(&self) -> bool {
        let major: u32 = self
            .version
            .split('.')
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(u32::MAX);
        let old_ubuntu = ["focal", "jammy", "noble"].contains(&self.ubuntu.as_str());
        match self.ids.first().map(String::as_str) {
            Some("ubuntu") => major >= 25,
            _ if old_ubuntu => false,
            Some("debian") => major >= 12,
            Some("fedora") => major >= 43,
            // All of them up to 10.
            _ if self.is("rhel") && !self.is("fedora") => false,
            Some("rhel" | "centos" | "rocky" | "almalinux" | "ol") => false,
            _ => true,
        }
    }

    fn install(&self) -> Option<&'static str> {
        const BY: &[(&str, &str)] = &[
            (
                "nixos",
                "nix profile install nixpkgs#bubblewrap     (or add pkgs.bubblewrap to environment.systemPackages)",
            ),
            ("ubuntu", "sudo apt update && sudo apt install bubblewrap"),
            ("debian", "sudo apt update && sudo apt install bubblewrap"),
            ("fedora", "sudo dnf install bubblewrap"),
            ("rhel", "sudo dnf install bubblewrap"),
            ("arch", "sudo pacman -S --needed bubblewrap"),
            ("suse", "sudo zypper install bubblewrap"),
            ("opensuse", "sudo zypper install bubblewrap"),
            ("alpine", "doas apk add bubblewrap"),
            ("void", "sudo xbps-install -S bubblewrap"),
            ("gentoo", "sudo emerge --ask sys-apps/bubblewrap"),
        ];
        let by = |id: &String| BY.iter().find(|(d, _)| d == id).map(|(_, c)| *c);
        self.ids.iter().find_map(by)
    }

    /// Commands that build a bubblewrap that is new enough and put it into /usr/local.
    fn build(&self) -> String {
        let tools = if self.is("debian") || self.is("ubuntu") {
            "sudo apt install build-essential meson pkg-config libcap-dev curl xz-utils\n"
        } else if self.is("rhel") || self.is("fedora") {
            "sudo dnf install gcc meson pkgconf libcap-devel curl xz    # meson may need the CRB repository\n"
        } else {
            ""
        };
        format!(
            "{tools}curl -fLO https://github.com/containers/bubblewrap/releases/download/v{BWRAP}/bubblewrap-{BWRAP}.tar.xz\n\
             echo '{BWRAP_SUM}  bubblewrap-{BWRAP}.tar.xz' | sha256sum -c &&\n  \
             tar xf bubblewrap-{BWRAP}.tar.xz && cd bubblewrap-{BWRAP} &&\n  \
             meson setup build && meson compile -C build && sudo meson install -C build"
        )
    }

    /// What is wrong and exactly what to do, for a check of `rw_layers::doctor` that failed. The commands stand on
    /// lines of their own, ready to be copied.
    pub fn advice(&self, check: &str, error: &str) -> String {
        if self.wsl == Some(1) {
            return "This is WSL 1, which has no Linux kernel. In PowerShell, move it to WSL 2:\n\
                    \n  wsl --list --verbose\n  wsl --set-version <name of the distribution> 2"
                .into();
        }
        match check {
            "bubblewrap" => self.about_bwrap(error),
            "user namespaces" => self.about_namespaces(error),
            _ => self.about_overlay(error),
        }
    }

    fn about_bwrap(&self, error: &str) -> String {
        let old = self.bwrap.is_some();
        if self.setuid {
            return self.about_setuid();
        }
        if old && !error.contains("overlay") {
            return format!("bubblewrap is there but does not run: {error}");
        }
        let what = if old {
            "The bubblewrap that is installed is too old. Version 0.11 or newer is needed."
        } else {
            "bubblewrap is missing. It builds the sandbox that commands run in."
        };
        if !self.packaged() {
            let profile = if self.apparmor {
                format!(
                    "\n\nThis system also wants a rule for it:\n\n{}",
                    indent(&profile("/usr/local/bin/bwrap"))
                )
            } else {
                String::new()
            };
            let first = if old {
                "The package of"
            } else {
                "The one that comes with"
            };
            return format!(
                "{what} {first} this distribution is older than that, so it has to be built, which takes a \
                 minute:\n\n{}{profile}",
                indent(&self.build())
            );
        }
        match self.install() {
            Some(command) => format!("{what}\n\n{}", indent(command)),
            None => format!("{what} Install the package \"bubblewrap\"."),
        }
    }

    fn about_setuid(&self) -> String {
        let path = self
            .bwrap
            .as_deref()
            .unwrap_or(Path::new("/usr/bin/bwrap"))
            .display();
        format!(
            "{path} is installed setuid root, and in that mode it has no overlays. Where user namespaces are allowed it \
             does not need that:\n\n  sudo chmod u-s {path}"
        )
    }

    fn about_namespaces(&self, error: &str) -> String {
        if self.setuid {
            return self.about_setuid();
        }
        if self.container {
            return format!(
                "This is a container, and it may not make sandboxes of its own ({}). Start it with:\n\n  \
                 docker run --security-opt seccomp=unconfined --security-opt apparmor=unconfined \\\n    \
                 --security-opt systempaths=unconfined -v {NAME}-data:/root/.local/share/{NAME} ...\n\n\
                 With Podman: --security-opt seccomp=unconfined --security-opt unmask=ALL. This loosens the container, \
                 so use it only for this.",
                short(error)
            );
        }
        if let Some((name, value)) = self.off {
            return format!(
                "User namespaces are switched off on this system, and the sandbox is made of them. To switch them on:\n\n  \
                 echo '{name} = {value}' | sudo tee /etc/sysctl.d/60-user-namespaces.conf\n  sudo sysctl --system"
            );
        }
        if self.apparmor {
            let path = self.bwrap.as_deref().unwrap_or(Path::new("/usr/bin/bwrap"));
            if !self.profile {
                return format!(
                    "AppArmor lets only programs with a rule make sandboxes, and bubblewrap has none. To add \
                     it:\n\n{}",
                    indent(&profile(&path.to_string_lossy()))
                );
            }
            return format!(
                "AppArmor stops bubblewrap ({}), although there is a rule for it. Load the rules again:\n\n  sudo systemctl \
                 reload apparmor\n\nIf that does not help, this lifts the restriction for all programs until the next \
                 restart:\n\n  sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0",
                short(error)
            );
        }
        format!(
            "bubblewrap cannot make a sandbox: {}\nSomething on this system forbids user namespaces, such as SELinux, a \
             hardened kernel or the container this runs in.",
            short(error)
        )
    }

    fn about_overlay(&self, error: &str) -> String {
        let data = crate::config::data_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        if self.kernel < (5, 11) && self.kernel.0 > 0 {
            let (a, b) = self.kernel;
            return format!("This is Linux {a}.{b}. Layers of files need Linux 5.11 or newer.");
        }
        if self.container {
            return format!(
                "The files of a container are layers themselves, and layers cannot be stacked on those. Put {data} on a \
                 volume:\n\n  docker run -v {NAME}-data:{data} ..."
            );
        }
        format!(
            "Layers of files do not work in {data}: {}\nThey need a local disk with ext4, btrfs, xfs or the like, not a \
             network drive or a Windows folder. To keep the sessions elsewhere:\n\n  export XDG_DATA_HOME=/a/local/folder",
            short(error)
        )
    }
}

/// The version to build where the package is too old, and the checksum from its release page.
const BWRAP: &str = "0.13.1";
const BWRAP_SUM: &str = "0e85c8702248b8dd64144f594147553650cdd0e4c951690345faace79c217c4d";

/// Allows user namespaces to one program. Ubuntu itself ships such rules for browsers and the like.
fn profile(path: &str) -> String {
    let name = path.trim_start_matches('/').replace('/', ".");
    format!(
        "sudo tee /etc/apparmor.d/{name} >/dev/null <<'END'\nabi <abi/4.0>,\ninclude <tunables/global>\n\
         profile {name} {path} flags=(unconfined) {{\n  userns,\n}}\nEND\nsudo apparmor_parser -r /etc/apparmor.d/{name}"
    )
}

fn is_program(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The end of a heredoc must stay at the start of its line, or pasting the block would not work.
fn indent(block: &str) -> String {
    if block.contains("<<") {
        block.into()
    } else {
        format!("  {}", block.replace('\n', "\n  "))
    }
}

/// The first line of an error, without the general advice that `rw_layers` adds.
fn short(error: &str) -> String {
    let line = error.lines().next().unwrap_or_default();
    line.split(". The system blocks")
        .next()
        .unwrap_or(line)
        .split(". Layers need")
        .next()
        .unwrap_or(line)
        .to_string()
}

// ---------------------------------------------------------------- questions

/// The person at the terminal.
pub(crate) struct Talk;

/// They pressed Ctrl-D or Ctrl-C at a question.
#[derive(Debug)]
struct Left;

impl std::fmt::Display for Left {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "stopped. `{NAME} setup` starts again whenever you like")
    }
}
impl std::error::Error for Left {}

impl Talk {
    pub(crate) fn say(&self, text: &str) {
        println!("{}", wrap(&clean(text)));
    }

    pub(crate) fn ask(&self, question: &str) -> Result<String> {
        print!("{question} ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line)? == 0 {
            println!();
            return Err(Left.into());
        }
        Ok(line.trim().to_string())
    }

    pub(crate) fn yes(&self, question: &str, usual: bool) -> Result<bool> {
        loop {
            let answer = self.ask(&format!(
                "{question} {}",
                if usual { "[Y/n]" } else { "[y/N]" }
            ))?;
            match answer.to_lowercase().as_str() {
                "" => return Ok(usual),
                "y" | "yes" => return Ok(true),
                "n" | "no" => return Ok(false),
                _ => self.say("Please answer y or n."),
            }
        }
    }
}

/// Reads one line that does not show while it is typed or pasted.
pub fn hidden(question: &str) -> Result<String> {
    use rustix::termios::{
        LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr, tcsetattr,
    };
    let terminal = std::io::stdin();
    let before = tcgetattr(&terminal).context("this needs a terminal")?;
    struct Restore(Termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = tcsetattr(std::io::stdin(), OptionalActions::Now, &self.0);
        }
    }
    let mut quiet = before.clone();
    // Ctrl-C comes as a character too, or it would end us with the terminal still silent.
    quiet.local_modes -= LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG;
    quiet.special_codes[SpecialCodeIndex::VMIN] = 1;
    quiet.special_codes[SpecialCodeIndex::VTIME] = 0;
    print!("{question} ");
    std::io::stdout().flush()?;
    tcsetattr(&terminal, OptionalActions::Now, &quiet)?;
    let _restore = Restore(before);
    let line = read_hidden(terminal.lock());
    println!();
    line?.ok_or_else(|| Left.into())
}

/// None if they want to leave.
fn read_hidden(input: impl BufRead) -> Result<Option<String>> {
    let mut line: Vec<u8> = vec![];
    for byte in input.bytes() {
        match byte? {
            b'\n' | b'\r' => return Ok(Some(String::from_utf8_lossy(&line).trim().to_string())),
            3 => return Ok(None),
            4 if line.is_empty() => return Ok(None),
            // Backspace takes a whole character, Ctrl-U everything.
            8 | 127 => while line.pop().is_some_and(|b| b & 0xc0 == 0x80) {},
            21 => line.clear(),
            b => line.push(b),
        }
    }
    Ok(None)
}

/// Breaks prose at 80 columns. Indented lines are commands and stay whole.
pub fn wrap(text: &str) -> String {
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        if line.starts_with(' ') || line.chars().count() <= 81 {
            out += line;
            continue;
        }
        let mut width = 0;
        for word in line.split_inclusive(' ') {
            let n = word.trim_end().chars().count();
            if width > 0 && width + n > 80 {
                out.truncate(out.trim_end_matches(' ').len());
                out.push('\n');
                width = 0;
            }
            out += word;
            width += word.chars().count();
        }
    }
    out
}

// ---------------------------------------------------------------- the conversation

/// Whether plain `rewind` should begin with the setup: somebody is there, and nothing says which model to use.
pub fn is_first_time(common: &Common) -> bool {
    let there = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    // A config with a mistake in it is a matter of its own.
    let Ok(user) = config::mine() else {
        return false;
    };
    if !there || common.model.is_some() || user.provider.is_some() {
        return false;
    }
    match user.model.as_deref() {
        None => llm(&user, None).is_err(),
        // Signed out in the meantime. Signing in again is all that is missing.
        Some(m) => {
            m.starts_with("chatgpt/")
                && connect::accounts()
                    .iter()
                    .all(|a| a.0 != "chatgpt" || a.2 != "connected")
        }
    }
}

fn llm(user: &config::User, model: Option<&str>) -> Result<rw_llm::Config> {
    Settings::merge(user.clone(), config::Project::default(), &Common::default())?.llm_named(model)
}

/// False if something is still missing at the end.
pub fn run(first_time: bool) -> Result<bool> {
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "setup asks questions, so it needs a terminal. In a script, set a variable such as ANTHROPIC_API_KEY, give the \
         model with --model, and check with `{NAME} doctor`"
    );
    let user = config::mine()?;
    let talk = Talk;
    if first_time {
        talk.say("Welcome. There is no model to work with yet, so let us do that first.");
    }
    talk.say("Enter takes the answer in brackets. Ctrl-C leaves at any time.\n");

    let sandbox = sandbox(&talk);
    talk.say("");
    let Some(Chosen { model, works }) = model(&talk, &user)? else {
        return Ok(false);
    };
    if !works {
        talk.say(&format!(
            "\n{model} is saved, but it does not answer yet, so it is not ready. `{NAME} setup` changes it."
        ));
        if sandbox {
            return Ok(false);
        }
    }
    if !sandbox {
        talk.say(&format!(
            "\n{model} is set up. What is left is the sandbox, see above. After that: {NAME}"
        ));
        return Ok(false);
    }
    talk.say(&format!("\nReady, with {model}."));
    if !first_time {
        talk.say(&format!("Go to a project and start with: {NAME}\nOr look around in a sample project first: {NAME} demo"));
    }
    Ok(true)
}

pub fn sandbox_works() -> bool {
    rw_layers::doctor().iter().all(|c| c.1.is_ok())
}

fn sandbox(talk: &Talk) -> bool {
    let checks = rw_layers::doctor();
    let Some((name, Err(error))) = checks.iter().find(|(_, r)| r.is_err()) else {
        talk.say("The sandbox works.");
        return true;
    };
    talk.say(&format!(
        "The sandbox does not work yet. {}",
        System::here().advice(name, error)
    ));
    talk.say(&format!(
        "\n`{NAME} doctor` checks it again. The rest can be set up now."
    ));
    false
}

/// The model that was written down.
struct Chosen {
    model: String,
    /// False when it was asked and did not answer.
    works: bool,
}

/// What can be chosen in the first question.
#[derive(Clone, Copy)]
enum Choice {
    /// Sign in with the browser.
    Account(&'static str),
    Hosted(&'static keys::Provider<'static>),
    /// All other providers with a key.
    More,
    Ollama,
    /// Any address, or the one in the config.
    Other,
}

fn model(talk: &Talk, user: &config::User) -> Result<Option<Chosen>> {
    let good = |model| Chosen { model, works: true };
    let rt = crate::runtime()?;
    let ollama = llm(&config::User::default(), Some("ollama/x")).ok();
    let local = ollama.and_then(|c| {
        let list =
            rt.block_on(async { tokio::time::timeout(LOCAL, rw_llm::list_models(&c)).await });
        list.ok()?.ok()
    });
    let set_up = user.provider.is_some()
        || user.model.is_some()
        || keys::PROVIDERS.iter().any(|p| keys::source(p).is_some())
        || std::env::var_os("OPENAI_BASE_URL").is_some();
    if !set_up && let Some(model) = connect::near(talk, &rt)? {
        return Ok(Some(good(model)));
    }
    loop {
        let choice = provider(talk, user, local.as_deref().map(<[_]>::len))?;
        let done = match choice {
            Choice::Account(id) => connect::with_account(talk, id, &rt)?.map(good),
            Choice::More => {
                let shown = keys::usual().map(|p| p.name);
                let shown: Vec<_> = shown.filter(|p| *p != "openrouter").collect();
                connect::with_key(talk, &rt, &shown)?.map(good)
            }
            Choice::Hosted(p) => hosted(talk, user, p, &rt)?,
            Choice::Ollama => on_ollama(talk, user, local.as_deref(), &rt)?,
            Choice::Other => other(talk, user, &rt)?,
        };
        if done.is_some() {
            return Ok(done);
        }
        talk.say("");
    }
}

/// How long a server on this machine may take to say what it has.
const LOCAL: Duration = Duration::from_millis(1500);

fn provider(talk: &Talk, user: &config::User, local: Option<usize>) -> Result<Choice> {
    let mut lines = vec![];
    // With a key for it there is nothing to sign in to.
    let by_key = |id: &str| {
        let p = keys::PROVIDERS.iter().find(|p| p.name == id);
        p.filter(|p| keys::source(p).is_some())
    };
    for (id, title, note) in connect::accounts() {
        if by_key(id).is_none() {
            lines.push((Choice::Account(id), title, Some(note)));
        }
    }
    for p in keys::usual().filter(|p| p.name != "openrouter" || by_key(p.name).is_some()) {
        lines.push((
            Choice::Hosted(p),
            p.title,
            keys::source(p).map(|s| format!("key found in {s}")),
        ));
    }
    lines.push((
        Choice::More,
        "More providers",
        Some("Mistral, xAI, Z.ai, Cerebras and others, with a key".into()),
    ));
    let models = local.map(|n| format!("running here, {n} model{}", if n == 1 { "" } else { "s" }));
    lines.push((
        Choice::Ollama,
        "Ollama",
        Some(models.unwrap_or("on your own machine, not running".into())),
    ));
    let own = user
        .provider
        .as_ref()
        .map(|p| format!("{}, from your config", config::without_login(&p.base_url)));
    lines.push((
        Choice::Other,
        "Another server",
        Some(own.unwrap_or("vLLM, LM Studio, a gateway".into())),
    ));

    let usual = if user.provider.is_some() {
        Some(lines.len())
    } else {
        let ready = |c: &Choice| match c {
            Choice::Hosted(p) => keys::source(p).is_some(),
            Choice::Ollama => local.is_some_and(|n| n > 0),
            Choice::Account(_) | Choice::More | Choice::Other => false,
        };
        let connected = |l: &(Choice, &str, Option<String>)| l.2.as_deref() == Some("connected");
        let there = lines.iter().position(|l| ready(&l.0) || connected(l));
        // The first line is the shortest way for somebody who has nothing.
        Some(there.unwrap_or(0) + 1)
    };
    talk.say("Where should the model come from?");
    for (i, (_, title, note)) in lines.iter().enumerate() {
        talk.say(
            format!(
                "  {}  {title:<16}{}",
                i + 1,
                note.as_deref().unwrap_or_default()
            )
            .trim_end(),
        );
    }
    let question = match usual {
        Some(n) => format!("Number [{n}]:"),
        None => "Number:".into(),
    };
    loop {
        let answer = talk.ask(&question)?;
        let number = if answer.is_empty() {
            usual
        } else {
            answer.parse().ok()
        };
        let named = || {
            lines
                .iter()
                .position(|l| l.1.to_lowercase().contains(&answer.to_lowercase()))
                .map(|i| i + 1)
        };
        let number = number.or_else(|| if answer.is_empty() { None } else { named() });
        match number.and_then(|n: usize| lines.get(n.wrapping_sub(1))) {
            Some(line) => return Ok(line.0),
            None => talk.say(&format!("Please type a number from 1 to {}.", lines.len())),
        }
    }
}

fn hosted(
    talk: &Talk,
    user: &config::User,
    p: &'static keys::Provider<'static>,
    rt: &Runtime,
) -> Result<Option<Chosen>> {
    if let Some(own) = &user.provider {
        let url = config::without_login(&own.base_url);
        talk.say(&format!(
            "\nYour config sends everything to {url}, whatever the model is called."
        ));
        if !talk.yes(&format!("Take that out, to use {}?", p.title), false)? {
            return Ok(None);
        }
    }
    let mut typed = None;
    let kept = match Keys::open()?.find(p.var) {
        Ok(found) => found.map(|f| f.key),
        Err(e) => {
            talk.say(&format!("\n{e:#}"));
            None
        }
    };
    if kept.is_none() {
        talk.say(&format!("\nYou make a key at {}", p.page));
        typed = Some(match enter_key(talk, p)? {
            Some(key) => key,
            None => return Ok(None),
        });
    }
    loop {
        let var = |name: &str| {
            if name == p.var {
                typed.clone().or_else(|| kept.clone())
            } else {
                std::env::var(name).ok()
            }
        };
        let config = rw_llm::from_lookup(Some(&format!("{}/x", p.name)), var)?;
        // The one that is used when nobody chooses, if the provider has one.
        let usual = rw_llm::from_lookup(None, |n| (n == p.var).then(|| "x".into()))
            .ok()
            .map(|c| c.model);
        let host = host_of(&config.base_url);
        talk.say("");
        let list = if talk.yes(
            &format!("Ask {host} for its models? That also checks the key, and is free."),
            true,
        )? {
            match rt.block_on(rw_llm::list_models(&config)) {
                Ok(list) => list,
                Err(e) => {
                    talk.say(&format!("That did not work: {e:#}"));
                    // A key from a variable is not ours to change.
                    let again = if typed.is_some() {
                        "Type the key again?"
                    } else {
                        "Use another key?"
                    };
                    if talk.yes(again, true)? {
                        match enter_key(talk, p)? {
                            Some(key) => typed = Some(key),
                            None => return Ok(None),
                        }
                        continue;
                    }
                    vec![]
                }
            }
        } else {
            vec![]
        };
        if let Some(key) = &typed {
            let place = Keys::open()?.store(p.var, key)?;
            talk.say(&format!(
                "The key is kept in {}.",
                tilde(&place.to_string())
            ));
        }
        let choices = list
            .iter()
            .filter(|m| chats(&m.id))
            .map(|m| choice("", m))
            .collect();
        let Some(model) = choose(talk, choices, usual.as_deref())? else {
            return Ok(None);
        };
        let config = rw_llm::Config {
            model: model.clone(),
            ..config
        };
        let tried = try_out(talk, config, rt, false, "Choose something else")?;
        if tried == Tried::Back {
            return Ok(None);
        }
        let model = finish(talk, format!("{}/{model}", p.name), Server::Usual)?;
        let works = tried == Tried::Good;
        return Ok(Some(Chosen { model, works }));
    }
}

/// None if they changed their mind.
fn enter_key(talk: &Talk, p: &'static keys::Provider<'static>) -> Result<Option<String>> {
    loop {
        let key = hidden("Paste it here. It does not show. Enter alone goes back:")?;
        if key.is_empty() {
            return Ok(None);
        }
        match keys::problem(p, &key) {
            Some(what) => talk.say(&what),
            None => return Ok(Some(key)),
        }
    }
}

fn on_ollama(
    talk: &Talk,
    user: &config::User,
    local: Option<&[ModelInfo]>,
    rt: &Runtime,
) -> Result<Option<Chosen>> {
    let Some(list) = local else {
        talk.say(
            "\nOllama does not answer on this machine. Install it from https://ollama.com, start it with `ollama serve`, \
             and choose this again.",
        );
        return Ok(None);
    };
    if list.is_empty() {
        talk.say("\nOllama is running but has no models yet. Get one with `ollama pull`, and choose this again.");
        return Ok(None);
    }
    if user.provider.is_some()
        && !talk.yes("\nYour config names another server. Take that out?", false)?
    {
        return Ok(None);
    }
    loop {
        talk.say("");
        let choices = list
            .iter()
            .filter(|m| chats(&m.id))
            .map(|m| choice("", m))
            .collect();
        let Some(model) = choose(talk, choices, None)? else {
            return Ok(None);
        };
        let name = format!("ollama/{model}");
        let config = llm(&config::User::default(), Some(&name))?;
        // Too little context, or no tools. Better known now than in the middle of the first task.
        let (_, warnings) = rt.block_on(rw_llm::Server::new(config.clone())?.inspect(None));
        warnings.iter().for_each(|w| talk.say(&format!("\n{w}")));
        if warnings.is_empty() || talk.yes("Use it all the same?", false)? {
            let tried = try_out(talk, config, rt, true, "Choose another model")?;
            if tried == Tried::Back {
                continue;
            }
            let model = finish(talk, name, Server::Usual)?;
            let works = tried == Tried::Good;
            return Ok(Some(Chosen { model, works }));
        }
    }
}

/// What an address says when it is asked for its models.
enum Heard {
    /// With the address that has them, which can be the one below /v1.
    Models(String, Vec<ModelInfo>),
    WantsKey(String),
    Nothing(String),
    /// Something is there, but no list.
    Odd(String),
}

fn listen(config: &rw_llm::Config, rt: &Runtime) -> Heard {
    let mut all = vec![config.base_url.clone()];
    if config.kind != rw_llm::Kind::Anthropic && !config.base_url.ends_with("/v1") {
        all.push(format!("{}/v1", config.base_url));
    }
    let mut odd = None;
    for url in all {
        let config = rw_llm::Config {
            base_url: url.clone(),
            ..config.clone()
        };
        let e = match rt.block_on(rw_llm::list_models(&config)) {
            Ok(list) => return Heard::Models(url, list),
            Err(e) => format!("{e:#}"),
        };
        let why = e.strip_prefix(rw_llm::NO_LIST).unwrap_or(&e);
        let why = why.trim_start_matches(": ").to_string();
        let is = |starts: &[&str]| starts.iter().any(|s| why.starts_with(s));
        if is(&["401", "403"]) {
            return Heard::WantsKey(url);
        }
        if is(&["connection failed", "no answer"]) {
            return Heard::Nothing(why);
        }
        odd.get_or_insert(why);
    }
    Heard::Odd(odd.unwrap_or_default())
}

/// None if they want to go back.
fn address(talk: &Talk, usual: Option<&str>) -> Result<Option<String>> {
    let question = match usual {
        Some(url) => format!("Its address up to /v1 [{}]:", config::without_login(url)),
        None => "Its address up to /v1, such as http://localhost:8000/v1:".into(),
    };
    loop {
        let url = talk.ask(&question)?;
        if url.is_empty() {
            return Ok(usual.map(Into::into));
        }
        if url.starts_with("http://") || url.starts_with("https://") {
            let url = url.trim_end_matches('/');
            let url = url.trim_end_matches("/chat/completions");
            return Ok(Some(url.into()));
        }
        talk.say("An address starts with http:// or https://");
    }
}

/// Before a key goes where others can read it. True when it may.
fn in_the_clear(talk: &Talk, url: &str, asked: &mut bool) -> Result<bool> {
    if *asked || !rw_connect::in_the_open(url) {
        return Ok(true);
    }
    talk.say(&format!(
        "The way to {} is not encrypted, so others on it could read your key and all that you send. Use https:// if the \
         server has it.",
        config::without_login(url)
    ));
    *asked = talk.yes("Send the key all the same?", false)?;
    Ok(*asked)
}

/// The connection to a server with this key and any model.
fn reach(server: &Provider, key: Option<&str>) -> Result<rw_llm::Config> {
    let mut server = server.clone();
    server.api_key_env = key.map(|_| keys::OWN.var.into());
    let user = config::User {
        provider: Some(server),
        ..config::User::default()
    };
    let settings = Settings::merge(user, config::Project::default(), &Common::default())?;
    settings.llm_from(Some("x"), |_| key.map(Into::into))
}

fn other(talk: &Talk, user: &config::User, rt: &Runtime) -> Result<Option<Chosen>> {
    let old = user.provider.as_ref();
    talk.say(match old {
        Some(_) => "",
        None => "\nIt has to speak the chat completions format of OpenAI, as most do.",
    });
    let mut usual = old.map(|p| p.base_url.clone());
    'address: loop {
        let mut agreed = false;
        let Some(url) = address(talk, usual.as_deref())? else {
            return Ok(None);
        };
        // Without a suggestion, enter alone goes back.
        usual = None;
        // Its key and headers are not for anybody else.
        let same = old.filter(|p| host_of(&p.base_url) == host_of(&url));
        let mut server = same.cloned().unwrap_or_else(|| accounts::plain(&url));
        server.base_url = url;
        let mut key = match &server.api_key_env {
            Some(name) => Keys::open()?.find(name)?.map(|k| k.key),
            None => None,
        };
        let had_key = key.is_some();
        if had_key && !in_the_clear(talk, &server.base_url, &mut agreed)? {
            continue;
        }

        let shown = config::without_login(&server.base_url);
        let mut wants_key = false;
        let (mut list, at) = match listen(&reach(&server, key.as_deref())?, rt) {
            Heard::Models(at, list) => (list, at),
            Heard::WantsKey(at) => {
                wants_key = true;
                (vec![], at)
            }
            other => {
                talk.say(&match other {
                    Heard::Nothing(why) => {
                        format!("Nothing answers at {shown}: {why}. Is the server running?")
                    }
                    Heard::Odd(why) => format!(
                        "Something answers at {shown}, but it does not tell which models it has: {why}"
                    ),
                    _ => String::new(),
                });
                if !talk.yes("Use this address all the same?", false)? {
                    talk.say("Then another address. Enter alone goes back.");
                    continue;
                }
                (vec![], server.base_url.clone())
            }
        };
        if at != server.base_url {
            talk.say(&format!(
                "There is no list of models at {shown}, but there is one at {}.",
                config::without_login(&at)
            ));
            if !talk.yes("Use that address?", true)? {
                continue;
            }
            server.base_url = at;
        }

        let mut typed = None;
        loop {
            if wants_key {
                talk.say(match (&typed, had_key) {
                    (None, false) => "It answers, and wants a key.",
                    _ => "It does not accept this key.",
                });
            }
            let question = match (wants_key, had_key) {
                (true, _) => "Its key, which does not show. Enter alone goes back:",
                (false, true) => "Its key, which does not show. Enter alone keeps the one it has:",
                (false, false) => "Its key, which does not show. Enter alone if it needs none:",
            };
            let new = hidden(question)?;
            if new.is_empty() {
                break;
            }
            if !in_the_clear(talk, &server.base_url, &mut agreed)? {
                talk.say("The key was not sent. Then another address. Enter alone goes back.");
                continue 'address;
            }
            typed = Some(new.clone());
            key = Some(new);
            match listen(&reach(&server, key.as_deref())?, rt) {
                Heard::WantsKey(_) => wants_key = true,
                Heard::Models(_, found) => {
                    (wants_key, list) = (false, found);
                    break;
                }
                Heard::Nothing(_) | Heard::Odd(_) => {
                    wants_key = false;
                    break;
                }
            }
        }
        if wants_key {
            usual = Some(server.base_url);
            continue;
        }

        let choices = list
            .iter()
            .filter(|m| chats(&m.id))
            .map(|m| choice("", m))
            .collect();
        let before = same.and(user.model.as_deref());
        let Some(model) = choose(talk, choices, before)? else {
            usual = Some(server.base_url);
            continue;
        };
        let config = rw_llm::Config {
            model: model.clone(),
            ..reach(&server, key.as_deref())?
        };
        let tried = try_out(talk, config, rt, true, "Change the address or the key")?;
        if tried == Tried::Back {
            usual = Some(server.base_url);
            continue;
        }
        if let Some(key) = &typed {
            let place = Keys::open()?.store(keys::OWN.var, key)?;
            talk.say(&format!(
                "The key is kept in {}.",
                tilde(&place.to_string())
            ));
            server.api_key_env = Some(keys::OWN.var.into());
        }
        let server = match same {
            Some(_) => Server::Changed(server),
            None => Server::At(server),
        };
        let model = finish(talk, model, server)?;
        let works = tried == Tried::Good;
        return Ok(Some(Chosen { model, works }));
    }
}

/// None if they changed their mind.
pub(crate) fn choose(
    talk: &Talk,
    mut all: Vec<ModelChoice>,
    usual: Option<&str>,
) -> Result<Option<String>> {
    if all.is_empty() {
        let question = match usual {
            Some(m) => format!("Name of the model [{m}]:"),
            None => "Name of the model, as the provider writes it:".into(),
        };
        let name = talk.ask(&question)?;
        return Ok(if name.is_empty() {
            usual.map(str::to_string)
        } else {
            Some(name)
        });
    }
    // Those that are known come first, as lists also hold everything that is old.
    all.sort_by_key(|m| (Some(m.id.as_str()) != usual, m.about.is_empty()));
    let mut shown: Vec<&ModelChoice> = all.iter().collect();
    loop {
        let width = shown
            .iter()
            .take(PAGE)
            .map(|m| m.id.chars().count())
            .max()
            .unwrap_or(0);
        for (i, m) in shown.iter().take(PAGE).enumerate() {
            talk.say(format!("  {:>2}  {:width$}  {}", i + 1, m.id, m.about).trim_end());
        }
        if shown.len() > PAGE {
            talk.say(&format!("      and {} more", shown.len() - PAGE));
        }
        let answer = talk.ask("Number, or a part of a name to search for [1]:")?;
        if answer.is_empty() {
            return Ok(Some(shown[0].id.clone()));
        }
        if let Some(m) = answer
            .parse::<usize>()
            .ok()
            .and_then(|n| shown.get(..PAGE.min(shown.len()))?.get(n.wrapping_sub(1)))
        {
            return Ok(Some(m.id.clone()));
        }
        if let Some(m) = all.iter().find(|m| m.id == answer) {
            return Ok(Some(m.id.clone()));
        }
        let part = answer.to_lowercase();
        let found: Vec<_> = all
            .iter()
            .filter(|m| m.id.to_lowercase().contains(&part))
            .collect();
        if found.is_empty() {
            talk.say(&format!("No model has \"{answer}\" in its name."));
        } else {
            shown = found;
        }
    }
}

const PAGE: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tried {
    /// It answered, or they did not want to know.
    Good,
    /// It did not answer, and they want it all the same.
    Bad,
    Back,
}

/// The smallest request there is, if the user wants it. `back` is what they can do when it fails.
fn try_out(
    talk: &Talk,
    config: rw_llm::Config,
    rt: &Runtime,
    own: bool,
    back: &str,
) -> Result<Tried> {
    let price = if own {
        "Loading it can take a minute."
    } else {
        "It costs less than a cent."
    };
    if !talk.yes(
        &format!("Send it one short message, to see that it answers? {price}"),
        true,
    )? {
        return Ok(Tried::Good);
    }
    loop {
        match rt.block_on(one_word(config.clone())) {
            Ok(took) => {
                talk.say(&format!(
                    "It answered after {:.1} seconds.",
                    took.as_secs_f64()
                ));
                return Ok(Tried::Good);
            }
            Err(e) => talk.say(&format!("It did not answer: {e:#}\n")),
        }
        talk.say(&format!(
            "  1  Try again\n  2  {back}\n  3  Keep it, although it does not work yet"
        ));
        loop {
            match talk.ask("Number [1]:")?.as_str() {
                "" | "1" => break,
                "2" => return Ok(Tried::Back),
                "3" => return Ok(Tried::Bad),
                _ => talk.say("Please type a number from 1 to 3."),
            }
        }
    }
}

async fn one_word(mut config: rw_llm::Config) -> Result<Duration> {
    config.max_output = 16;
    let effort = rw_llm::model_info(&config).efforts.into_iter().next();
    let model = rw_llm::Server::new(config)?.provider(None, effort.as_deref())?;
    let request = Request {
        system: String::new(),
        messages: vec![Message::User {
            text: "Say ok.".into(),
        }],
        tools: vec![],
        lane: 0,
    };
    let (out, mut deltas) = tokio::sync::mpsc::channel(64);
    let cancel = CancellationToken::new();
    let start = std::time::Instant::now();
    let patience = async {
        let first = tokio::time::sleep(Duration::from_secs(120));
        tokio::pin!(first);
        loop {
            tokio::select! {
                _ = &mut first => return anyhow!("no answer for two minutes"),
                delta = deltas.recv() => match delta {
                    Some(rw_core::Delta::Wait { reason, .. }) => return anyhow!(reason),
                    Some(_) => {}
                    // Then the reply is there as well.
                    None => std::future::pending::<()>().await,
                }
            }
        }
    };
    tokio::select! {
        reply = model.reply(request, out, cancel.clone()) => reply.map(|_| start.elapsed()),
        why = patience => Err(why),
    }
}

/// What the config should say about the server.
enum Server {
    /// The provider's own, found by the name of the model.
    Usual,
    /// Another one than before.
    At(Provider),
    /// The one that is there, perhaps with another address or key.
    Changed(Provider),
}

fn finish(talk: &Talk, model: String, server: Server) -> Result<String> {
    let file = config::user_file()?;
    let old = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => config::TEMPLATE.into(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", file.display())),
    };
    let new = edited(&old, &model, &server)?;
    if new != old || !file.exists() {
        replace(&file, &new)?;
    }
    talk.say(&format!(
        "Written to {}.",
        tilde(&file.display().to_string())
    ));
    Ok(model)
}

/// The config with another model, and everything else as it was, comments included.
fn edited(text: &str, model: &str, server: &Server) -> Result<String> {
    let text = match server {
        Server::Usual => provider_off(text)?,
        Server::At(p) => provider_on(&provider_off(text)?, p)?,
        Server::Changed(p) => {
            let mut doc = config::document(text)?;
            let old = doc["provider"]
                .as_table_like_mut()
                .context("[provider] is not a table")?;
            let mut set = |key: &str, value: Option<&str>| match (old.get_mut(key), value) {
                (_, None) => drop(old.remove(key)),
                // What stands around it stays, such as a comment behind it.
                (Some(Item::Value(v)), Some(new)) => {
                    let around = v.decor().clone();
                    *v = new.into();
                    *v.decor_mut() = around;
                }
                (_, Some(new)) => drop(old.insert(key, toml_edit::value(new))),
            };
            set("base_url", Some(&p.base_url));
            set("api_key_env", p.api_key_env.as_deref());
            doc.to_string()
        }
    };
    with(&text, "model", model)
}

fn means(text: &str) -> Result<toml::Table> {
    Ok(toml::from_str(text)?)
}

/// Turns the lines of [provider] into comments, so that they can be switched on again.
fn provider_off(text: &str) -> Result<String> {
    let mut wanted = means(text)?;
    if wanted.remove("provider").is_none() {
        return Ok(text.into());
    }
    let mut inside = false;
    let lines = text.split_inclusive('\n').map(|l| {
        let line = l.trim();
        if line.starts_with('[') {
            inside = line.starts_with("[provider]") || line.starts_with("[provider.");
        }
        match inside && !line.is_empty() && !line.starts_with('#') {
            true => format!("#{l}"),
            false => l.into(),
        }
    });
    let new: String = lines.collect();
    if means(&new).is_ok_and(|t| t == wanted) {
        return Ok(new);
    }
    // Written in another way, such as provider = { ... }.
    let mut doc = config::document(text)?;
    doc.remove("provider");
    Ok(doc.to_string())
}

/// Switches [provider] on where its example is, at the end of the template. Anywhere further up, it would take all
/// settings that somebody switches on below it to itself.
fn provider_on(text: &str, p: &Provider) -> Result<String> {
    let line = |key: &str, value: &str| format!("{key} = {}", toml_edit::Value::from(value));
    let mut settings = vec![("base_url", line("base_url", &p.base_url))];
    if let Some(key) = &p.api_key_env {
        settings.push(("api_key_env", line("api_key_env", key)));
    }
    ensure!(
        p.kind == Wire::OpenAi && p.headers.is_empty() && p.max_output == 0,
        "internal error: a new server has only an address and a key"
    );
    let block: Vec<_> = settings.iter().map(|s| s.1.as_str()).collect();
    let block = format!("[provider]\n{}\n", block.join("\n"));
    let mut wanted = means(text)?;
    wanted.extend(means(&block)?);

    let mut lines: Vec<String> = text.lines().map(Into::into).collect();
    if let Some(at) = lines.iter().position(|l| l.trim_end() == "#[provider]") {
        lines[at] = "[provider]".into();
        let rest = lines[at + 1..].iter();
        let ends = |l: &&String| l.trim().is_empty() || l.starts_with('[') || l.starts_with("#[");
        let mut end = at + 1 + rest.take_while(|l| !ends(l)).count();
        for (key, new) in settings {
            let example = format!("#{key} = ");
            let there = lines[at..end].iter().position(|l| l.starts_with(&example));
            match there {
                Some(n) => lines[at + n] = new,
                None => {
                    lines.insert(end, new);
                    end += 1;
                }
            }
        }
        let new = lines.join("\n") + "\n";
        if means(&new).is_ok_and(|t| t == wanted) {
            return Ok(new);
        }
    }
    let new = format!("{}\n\n{block}", text.trim_end());
    let new = new.trim_start_matches('\n').to_string();
    ensure!(
        means(&new)? == wanted,
        "[provider] cannot be added to your config; please write it there yourself"
    );
    Ok(new)
}

/// The text of a config with one more setting, or another value for it.
pub(crate) fn with(text: &str, key: &str, value: &str) -> Result<String> {
    let mut doc = config::document(text)?;
    if let Some(old) = doc.get_mut(key).and_then(Item::as_value_mut) {
        let around = old.decor().clone();
        *old = value.into();
        *old.decor_mut() = around;
        return Ok(doc.to_string());
    }
    // In place of the example, where the explanation is.
    let mut done = false;
    let example = format!("#{key} = ");
    let lines = text.lines().map(|l| {
        if !done && l.starts_with(&example) {
            done = true;
            format!("{key} = {}\n", toml_edit::Value::from(value))
        } else {
            format!("{l}\n")
        }
    });
    let in_place: String = lines.collect();
    let reads = |t: &str| {
        t.parse::<DocumentMut>()
            .is_ok_and(|d| d.get(key).and_then(Item::as_str) == Some(value))
    };
    if done && reads(&in_place) {
        return Ok(in_place);
    }
    doc[key] = toml_edit::value(value);
    Ok(doc.to_string())
}

/// In one step, so that there is never half a file. A link, as in a folder of dotfiles, stays a link.
pub(crate) fn replace(file: &Path, text: &str) -> Result<()> {
    let file = file.canonicalize().unwrap_or(file.to_path_buf());
    let dir = file.parent().context("the config has no folder")?;
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mode = file
            .metadata()
            .map_or(0o600, |m| m.permissions().mode() & 0o777);
        let new = dir.join(format!(".config.toml.{}", std::process::id()));
        let mut out = std::fs::File::options()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&new)?;
        let done = out
            .write_all(text.as_bytes())
            .and_then(|_| out.sync_all())
            .and_then(|_| std::fs::rename(&new, &file));
        if done.is_err() {
            let _ = std::fs::remove_file(&new);
        }
        done
    };
    write().with_context(|| format!("cannot write {}", file.display()))
}

/// A path the way people write it.
pub fn tilde(path: &str) -> String {
    let home = config::home()
        .map(|h| h.display().to_string())
        .unwrap_or_default();
    match path.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => path.into(),
    }
}

/// Who is asked, so that nobody has to guess where a request goes.
pub(crate) fn host_of(url: &str) -> String {
    let url = config::without_login(url);
    let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
    rest.split('/').next().unwrap_or(rest).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A made-up machine: files below a root, and a bwrap with these permissions if there is one.
    fn system(files: &[(&str, &str)], bwrap: Option<u32>) -> (tempfile::TempDir, System) {
        let root = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let bin = root.path().join("usr/bin");
        fs::create_dir_all(&bin).unwrap();
        if let Some(mode) = bwrap {
            fs::write(bin.join("bwrap"), "").unwrap();
            fs::set_permissions(bin.join("bwrap"), fs::Permissions::from_mode(mode)).unwrap();
        }
        let system = System::at(root.path(), Some(bin.into()), false);
        (root, system)
    }

    fn release(text: &str) -> (&'static str, String) {
        ("etc/os-release", text.replace(' ', "\n"))
    }

    const NOBLE: &str = "ID=ubuntu ID_LIKE=debian VERSION_ID=\"24.04\" UBUNTU_CODENAME=noble";
    const LIMIT: (&str, &str) = (
        "proc/sys/kernel/apparmor_restrict_unprivileged_userns",
        "1\n",
    );
    const MISSING: &str = "bwrap cannot be run (No such file or directory). Install the package";

    #[test]
    fn a_missing_bubblewrap() {
        for (distribution, command) in [
            (
                "ID=debian VERSION_ID=\"13\"",
                "sudo apt update && sudo apt install bubblewrap",
            ),
            (
                "ID=ubuntu ID_LIKE=debian VERSION_ID=26.04 UBUNTU_CODENAME=resolute",
                "sudo apt install bubblewrap",
            ),
            ("ID=fedora VERSION_ID=44", "sudo dnf install bubblewrap"),
            ("ID=arch", "sudo pacman -S --needed bubblewrap"),
            (
                "ID=cachyos ID_LIKE=arch",
                "sudo pacman -S --needed bubblewrap",
            ),
            (
                "ID=nixos VERSION_ID=\"26.11\"",
                "nix profile install nixpkgs#bubblewrap",
            ),
            (
                "ID=\"opensuse-tumbleweed\" ID_LIKE=\"opensuse\nsuse\"",
                "sudo zypper install bubblewrap",
            ),
            ("ID=alpine VERSION_ID=3.25.0", "apk add bubblewrap"),
        ] {
            let (name, text) = release(distribution);
            let (_root, s) = system(&[(name, &text)], None);
            let advice = s.advice("bubblewrap", MISSING);
            assert!(
                advice.contains("is missing") && advice.contains(command),
                "{distribution}: {advice}"
            );
            assert!(!advice.contains("meson"), "{distribution}: {advice}");
        }
        let (_root, s) = system(&[], None);
        assert!(
            s.advice("bubblewrap", MISSING)
                .contains("Install the package \"bubblewrap\"")
        );
    }

    #[test]
    fn a_distribution_whose_package_is_too_old() {
        const MINT: &str =
            "ID=linuxmint ID_LIKE=\"ubuntu\ndebian\" VERSION_ID=\"22.3\" UBUNTU_CODENAME=noble";
        for distribution in [
            NOBLE,
            MINT,
            "ID=debian VERSION_ID=11",
            "ID=rocky ID_LIKE=\"rhel\nfedora\" VERSION_ID=9.6",
        ] {
            let (name, text) = release(distribution);
            for (bwrap, error, what) in [
                (None, MISSING, "is missing"),
                (
                    Some(0o755),
                    "bubblewrap 0.9.0 has no overlay support.",
                    "too old",
                ),
            ] {
                let (_root, s) = system(&[(name, &text), LIMIT], bwrap);
                let advice = s.advice("bubblewrap", error);
                assert!(
                    advice.contains(what) && advice.contains("meson setup build"),
                    "{distribution}: {advice}"
                );
                // The new one lies elsewhere, so it needs a rule of its own.
                assert!(
                    advice.contains("/usr/local/bin/bwrap flags=(unconfined)"),
                    "{advice}"
                );
            }
        }
    }

    #[test]
    fn user_namespaces_that_are_not_allowed() {
        let error = "bwrap: setting up uid map: Permission denied. The system blocks unprivileged user namespaces. On ...";
        let (name, text) = release(NOBLE);
        let (root, s) = system(&[(name, &text), LIMIT], Some(0o755));
        let path = root.path().join("usr/bin/bwrap").display().to_string();
        let advice = s.advice("user namespaces", error);
        assert!(
            advice.contains(&format!("{path} flags=(unconfined)")),
            "{advice}"
        );
        // The end of the heredoc must stand alone.
        assert!(advice.lines().any(|l| l == "END"), "{advice}");

        // With a rule in place it is something else.
        let rule = format!("profile bwrap {path} flags=(unconfined) {{\n  userns,\n}}\n");
        let (_r, s) = {
            fs::create_dir_all(root.path().join("etc/apparmor.d")).unwrap();
            fs::write(root.path().join("etc/apparmor.d/bwrap"), rule).unwrap();
            (
                (),
                System::at(root.path(), Some(root.path().join("usr/bin").into()), false),
            )
        };
        assert!(
            s.advice("user namespaces", error)
                .contains("systemctl reload apparmor")
        );

        for (file, value, says) in [
            (
                "proc/sys/kernel/unprivileged_userns_clone",
                "0\n",
                "kernel.unprivileged_userns_clone = 1",
            ),
            (
                "proc/sys/user/max_user_namespaces",
                "0\n",
                "user.max_user_namespaces = 15000",
            ),
            (
                ".dockerenv",
                "",
                "docker run --security-opt seccomp=unconfined",
            ),
        ] {
            let (_root, s) = system(&[(file, value)], Some(0o755));
            let advice = s.advice("user namespaces", error);
            assert!(advice.contains(says), "{file}: {advice}");
        }
        let (_root, s) = system(&[], Some(0o4755));
        assert!(
            s.advice("user namespaces", error)
                .contains("sudo chmod u-s")
        );
        let (_root, s) = system(&[], Some(0o755));
        let advice = s.advice("user namespaces", error);
        assert!(
            advice.contains("Permission denied\n") && !advice.contains("On ..."),
            "{advice}"
        );
    }

    #[test]
    fn old_kernels_and_windows() {
        let at = |kernel: &str| system(&[("proc/sys/kernel/osrelease", kernel)], Some(0o755));
        let (_r, s) = at("4.4.0-19041-Microsoft\n");
        assert!(
            s.advice("bubblewrap", MISSING)
                .contains("wsl --set-version")
        );
        let (_r, s) = at("6.6.87.2-microsoft-standard-WSL2\n");
        assert!(s.wsl == Some(2) && s.kernel == (6, 6));
        let advice = s.advice(
            "overlay in /mnt/c/x",
            "bwrap: Can't make overlay mount. Layers need Linux 5.11",
        );
        assert!(
            advice.contains("XDG_DATA_HOME") && !advice.contains("mount. Layers"),
            "{advice}"
        );
        let (_r, s) = at("5.4.0-150-generic\n");
        assert!(
            s.advice("overlay in /x", "no")
                .contains("This is Linux 5.4")
        );
    }

    #[test]
    fn the_config_keeps_everything_else() {
        let new = edited(config::TEMPLATE, "anthropic/x", &Server::Usual).unwrap();
        let changed: Vec<_> = new
            .lines()
            .zip(config::TEMPLATE.lines())
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert_eq!(changed[0].0, "model = \"anthropic/x\"");

        let mine = "# mine\nmodel = \"a/b\" # the good one\ntheme = \"dark\"\n\n[provider]\nbase_url = \"http://x/v1\"\n\n[limits]\nmemory_gb = 4\n";
        let user = |text: &str| -> config::User {
            toml::from_str(text).unwrap_or_else(|e| panic!("{e} in\n{text}"))
        };
        let own = |url: &str, key: Option<&str>| Provider {
            api_key_env: key.map(Into::into),
            ..accounts::plain(url)
        };
        let same = Server::Changed(own("http://x/v1", None));
        let new = edited(mine, "c", &same).unwrap();
        assert_eq!(new, mine.replace("a/b", "c"));
        let new = edited(mine, "openai/c", &Server::Usual).unwrap();
        assert!(
            user(&new).provider.is_none()
                && new.contains("\n#[provider]\n#base_url")
                && new.contains("memory_gb = 4")
                && new.contains("# mine"),
            "{new}"
        );
        let more = mine.replace("[provider]", "[provider] # office\nkind = \"anthropic\"");
        let other = Server::Changed(own("http://y/v1", Some("K")));
        let p = user(&edited(&more, "c", &other).unwrap()).provider.unwrap();
        assert!(p.kind == Wire::Anthropic && p.base_url == "http://y/v1");
        assert_eq!(p.api_key_env.as_deref(), Some("K"));

        let at = Server::At(own("http://me:8000/v1", Some("A_KEY")));
        for old in [
            "",
            "theme = \"dark\"\n",
            config::TEMPLATE,
            mine,
            &more,
            "[limits]\nmemory_gb = 4\n",
            "provider = { base_url = \"http://z\" }\n",
        ] {
            let new = edited(old, "org/\"m\"", &at).unwrap();
            let user = user(&new);
            assert_eq!(user.model.as_deref(), Some("org/\"m\""), "{new}");
            let p = user.provider.unwrap();
            assert_eq!(
                (p.kind, p.base_url.as_str(), p.api_key_env.as_deref()),
                (Wire::OpenAi, "http://me:8000/v1", Some("A_KEY")),
                "{new}"
            );
        }
        // An example inside a text is not the setting.
        let trap = "instructions = \"\"\"\n#model = \"x\"\n\"\"\"\n";
        let user: config::User =
            toml::from_str(&edited(trap, "m", &Server::Usual).unwrap()).unwrap();
        assert_eq!(
            (user.model.as_deref(), user.instructions.as_str()),
            (Some("m"), "#model = \"x\"\n")
        );
    }

    /// Without its #, a setting must still be the one that it was in the template.
    #[test]
    fn every_line_can_be_switched_on_after_a_server_was_chosen() {
        let at = Server::At(accounts::plain("http://me:8000/v1"));
        let new = edited(config::TEMPLATE, "m", &at).unwrap();
        // Going to a provider and back again does not wear it out.
        let there = edited(&new, "openai/x", &Server::Usual).unwrap();
        assert_eq!(edited(&there, "m", &at).unwrap(), new);
        assert_eq!(new.matches("[provider]\n").count(), 1);
        let lines: Vec<&str> = new.lines().collect();
        let end = lines.iter().position(|l| l.starts_with("#[")).unwrap();
        let mut tried = 0;
        for (n, line) in lines[..end].iter().enumerate() {
            let Some(setting) = line.strip_prefix('#').filter(|l| !l.starts_with(' ')) else {
                continue;
            };
            let mut all = lines.clone();
            all[n] = setting;
            let table: toml::Table = toml::from_str(&all.join("\n")).unwrap();
            let key = setting.split(' ').next().unwrap();
            assert!(table.contains_key(key), "{setting}");
            toml::from_str::<config::User>(&all.join("\n")).unwrap();
            tried += 1;
        }
        assert!(tried > 10, "{tried}");
    }

    #[test]
    fn a_linked_config_stays_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (
            dir.path().join("dotfiles.toml"),
            dir.path().join("config.toml"),
        );
        fs::write(&real, "old").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        replace(&link, "new").unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        // A new one is for the user only, also in a folder that is not there yet.
        let fresh = dir.path().join("a/b/config.toml");
        replace(&fresh, "x").unwrap();
        assert_eq!(
            fresh.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn hidden_lines_can_be_corrected() {
        let read = |s: &str| read_hidden(s.as_bytes()).unwrap();
        assert_eq!(read("sk-1\nrest").as_deref(), Some("sk-1"));
        assert_eq!(read(" abcü\x7f\x08d\r").as_deref(), Some("abd"));
        assert_eq!(read("wrong\x15right\n").as_deref(), Some("right"));
        assert_eq!(read("\n").as_deref(), Some(""));
        for leaves in ["abc\x03", "\x04", ""] {
            assert_eq!(read(leaves), None);
        }
    }

    #[test]
    fn prose_is_wrapped_and_commands_are_not() {
        let command = format!("  curl {}", "x".repeat(100));
        let text = format!("{}\n{command}\n", "many words ".repeat(20).trim());
        let out = wrap(&text);
        assert!(
            out.lines()
                .filter(|l| !l.starts_with(' '))
                .all(|l| l.len() <= 80 && !l.ends_with(' ')),
            "{out}"
        );
        assert!(out.contains(&command) && out.ends_with('\n'));
        assert_eq!(
            out.split_whitespace().count(),
            text.split_whitespace().count()
        );
    }
}
