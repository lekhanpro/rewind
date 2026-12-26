//! What every login in the browser needs: random values, PKCE, a listener on this machine for the way back, and
//! opening the browser. The rules are those of RFC 7636 (PKCE) and RFC 8252 (programs without a server).
//!
//! Other users of the machine can read the command line of the browser, and can reach the listener. So the browser is
//! started with an address of the listener, which sends it on to the login, and the listener talks to programs of the
//! same user only.

use crate::peer;
use anyhow::{Context, Result, anyhow, bail};
use aws_lc_rs::{constant_time, digest, rand};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, Url};
use std::{
    collections::HashMap,
    fmt,
    io::ErrorKind,
    net::{Ipv4Addr, Ipv6Addr},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::timeout,
};

/// What went wrong with an account, for an interface that wants to offer the right next step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The user stopped it here.
    Cancelled,
    /// The user said no in the browser.
    Declined,
    /// Nobody came back from the browser.
    TimedOut,
    /// The session is over. Only a new login helps.
    SignInAgain(String),
    /// Try again later; nothing is lost.
    Later(String),
    /// A key would go out for everybody to read. Ask the user, and then use `Connect::ask_in_the_clear`.
    NotEncrypted(String),
    Other(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("sign-in stopped; nothing changed"),
            Self::Declined => {
                f.write_str("you did not allow it in the browser, so nothing changed")
            }
            Self::TimedOut => f.write_str(
                "nobody came back from the browser, so the sign-in ended; start it again",
            ),
            Self::SignInAgain(why)
            | Self::Later(why)
            | Self::NotEncrypted(why)
            | Self::Other(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Problem {}

/// An HTTP client that is made when it is first used, since that takes milliseconds that no start has to spare.
#[derive(Clone)]
pub(crate) struct Lazy {
    made: Arc<OnceLock<Client>>,
    make: fn() -> reqwest::Result<Client>,
}

impl Lazy {
    pub fn new(make: fn() -> reqwest::Result<Client>) -> Self {
        Self {
            made: Arc::default(),
            make,
        }
    }

    pub fn get(&self) -> Result<&Client> {
        if self.made.get().is_none() {
            let _ = self.made.set((self.make)()?);
        }
        self.made.get().context("a client that was just made")
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    rand::fill(&mut bytes).map_err(|_| anyhow!("the system gives no random numbers"))?;
    Ok(bytes)
}

pub(crate) fn random_hex(bytes: usize) -> Result<String> {
    let all = random::<32>()?;
    let hex = all.iter().take(bytes).map(|b| format!("{b:02X}"));
    Ok(hex.collect())
}

pub(crate) fn random_text() -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random::<32>()?))
}

pub(crate) fn sha256(text: &str) -> Vec<u8> {
    digest::digest(&digest::SHA256, text.as_bytes())
        .as_ref()
        .to_vec()
}

/// RFC 7636: the challenge goes ahead through the browser, the verifier follows on a direct line.
pub(crate) struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Result<Self> {
        Ok(Self::from(random_text()?))
    }

    fn from(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(sha256(&verifier));
        Self {
            verifier,
            challenge,
        }
    }
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    constant_time::verify_slices_are_equal(a.as_bytes(), b.as_bytes()).is_ok()
}

/// What came back from the browser.
pub(crate) type Answer = HashMap<String, String>;

/// Reads the query of an address, or a bare code where the page shows one to copy.
pub(crate) fn pasted(text: &str) -> Option<Answer> {
    let text = text.trim().trim_matches(['"', '\'', '<', '>']);
    if let Ok(url) = Url::parse(text)
        && matches!(url.scheme(), "http" | "https")
    {
        let answer = query(&url);
        return (!answer.is_empty()).then_some(answer);
    }
    let code = !text.is_empty() && text.bytes().all(|b| b.is_ascii_graphic());
    code.then(|| Answer::from([("code".into(), text.into())]))
}

fn query(url: &Url) -> Answer {
    let mut all = Answer::new();
    for (name, value) in url.query_pairs() {
        // A name that is there twice is a trick. The first counts, and is checked.
        all.entry(name.into()).or_insert(value.into());
    }
    all
}

/// The page that the browser shows at the end.
pub(crate) struct Page {
    pub good: bool,
    pub title: String,
    pub text: String,
}

/// Somebody who came back from the browser, and is waiting to hear how it went.
pub(crate) struct Visitor {
    pub answer: Answer,
    pub reply: Option<oneshot::Sender<Page>>,
}

/// Listens on this machine only, for one good answer. Stops when dropped.
pub(crate) struct Listener {
    pub port: u16,
    pub visitors: mpsc::Receiver<Visitor>,
    /// For what is typed or pasted instead.
    pub paste: mpsc::Sender<Visitor>,
    expect: Arc<Expect>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Expect {
    path: &'static str,
    /// The path that leads to the page of the login. Nobody can guess it.
    door: String,
    /// The page of the login, once it is known.
    link: OnceLock<String>,
    /// Whose programs may come.
    user: u32,
    port: u16,
    state: String,
    /// Whether this provider leaves out the state when the user says no.
    no_without_state: bool,
    visitors: mpsc::Sender<Visitor>,
    /// Set once a good answer has come.
    done: Mutex<bool>,
}

/// How long a browser may take to say what it wants.
const SLOW: Duration = Duration::from_secs(10);
/// How long the browser waits for the end of the login before it gets a page without a result.
const RESULT: Duration = Duration::from_secs(90);
const MOST_HEAD: usize = 32 << 10;
/// Far more than a browser opens.
const MOST_VISITORS: usize = 32;

impl Listener {
    /// On `wanted` if it is free, else on any other port. `by_name` is for providers that send the browser to
    /// "localhost", which is another address where there is IPv6.
    pub async fn start(
        wanted: Option<u16>,
        by_name: bool,
        path: &'static str,
        state: &str,
        no_without_state: bool,
    ) -> Result<Self> {
        let user = rustix::process::geteuid().as_raw();
        Self::start_for(user, wanted, by_name, path, state, no_without_state).await
    }

    async fn start_for(
        user: u32,
        wanted: Option<u16>,
        by_name: bool,
        path: &'static str,
        state: &str,
        no_without_state: bool,
    ) -> Result<Self> {
        let (four, six) = bind(wanted, by_name).await?;
        let port = four.local_addr()?.port();
        let (paste, visitors) = mpsc::channel(8);
        let expect = Arc::new(Expect {
            path,
            door: format!("/go/{}", random_text()?),
            link: OnceLock::new(),
            user,
            port,
            state: state.into(),
            no_without_state,
            visitors: paste.clone(),
            done: Mutex::new(false),
        });
        let serving = expect.clone();
        let task = tokio::spawn(async move {
            let expect = serving;
            let mut open = JoinSet::new();
            loop {
                let other = async {
                    match &six {
                        Some(six) => six.accept().await,
                        None => std::future::pending().await,
                    }
                };
                let stream = tokio::select! {
                    s = four.accept() => s,
                    s = other => s,
                    Some(_) = open.join_next() => continue,
                };
                match stream {
                    Ok((stream, _)) if open.len() < MOST_VISITORS => {
                        let expect = expect.clone();
                        open.spawn(async move {
                            let _ = expect.serve(stream).await;
                        });
                    }
                    Ok(_) => {}
                    // Out of file handles, for example.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        });
        Ok(Self {
            port,
            visitors,
            paste,
            expect,
            task,
        })
    }

    /// An address here that leads to `link`. Nothing in it is of use to other users who see it.
    pub fn door(&self, link: &str) -> String {
        let _ = self.expect.link.set(link.into());
        format!("http://127.0.0.1:{}{}", self.port, self.expect.door)
    }
}

async fn bind(wanted: Option<u16>, by_name: bool) -> Result<(TcpListener, Option<TcpListener>)> {
    let ports = wanted.into_iter().chain([0; 8]);
    let mut last = None;
    for port in ports {
        let four = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            Ok(four) => four,
            Err(e) => {
                last = Some(e);
                continue;
            }
        };
        if !by_name {
            return Ok((four, None));
        }
        match TcpListener::bind((Ipv6Addr::LOCALHOST, four.local_addr()?.port())).await {
            Ok(six) => return Ok((four, Some(six))),
            // Another program would get our visitors.
            Err(e) if e.kind() == ErrorKind::AddrInUse => last = Some(e),
            // There is no IPv6 here.
            Err(_) => return Ok((four, None)),
        }
    }
    let e = last.context("no port is free")?;
    Err(e).context("cannot listen on this machine for the way back from the browser")
}

fn refusal(status: &'static str, title: &str, text: &str) -> (&'static str, Page) {
    let (title, text) = (title.into(), text.into());
    let good = false;
    (status, Page { good, title, text })
}

impl Expect {
    async fn serve(&self, mut stream: TcpStream) -> std::io::Result<()> {
        // First of all, while the other end is still there.
        let ours = peer::owned_by(&stream, self.user).await;
        let Ok(Some(head)) = timeout(SLOW, read_head(&mut stream)).await else {
            return Ok(());
        };
        let mut to = String::new();
        let (status, page) = match self.asked(&head) {
            _ if !ours => refusal(
                "403 Forbidden",
                "This did not come from you",
                "Rewind takes a sign-in only from programs of the user who started it. If that is you, go back to Rewind, \
                 open the link that it shows, or paste the address of this page there.",
            ),
            Err(no) => no,
            Ok(url) => match self.link.get().filter(|_| url.path() == self.door) {
                Some(link) => {
                    to = format!("location: {link}\r\n");
                    refusal("302 Found", "One moment", "The page to sign in opens.")
                }
                None => self.judge(&url).await,
            },
        };
        let body = html(&page);
        let head = format!(
            "HTTP/1.1 {status}\r\n{to}content-type: text/html; charset=utf-8\r\ncontent-length: {}\r\n\
             cache-control: no-store\r\nreferrer-policy: no-referrer\r\nx-content-type-options: nosniff\r\n\
             content-security-policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\n\
             connection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.shutdown().await
    }

    /// The address that is asked for, if it is one of ours.
    fn asked(&self, head: &str) -> Result<Url, (&'static str, Page)> {
        let mut lines = head.lines();
        let mut first = lines.next().unwrap_or_default().split(' ');
        let (method, target) = (first.next(), first.next().unwrap_or_default());
        // A page on another site cannot reach us by giving our address a name of its own.
        let host = lines
            .filter_map(|l| l.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("host"))
            .map(|(_, value)| value.trim());
        let known = ["127.0.0.1", "localhost", "[::1]"].map(|h| format!("{h}:{}", self.port));
        if !host.is_some_and(|h| known.iter().any(|k| k == h)) {
            return Err(refusal(
                "403 Forbidden",
                "Not here",
                "This address is only for signing in to Rewind.",
            ));
        }
        let url = Url::parse(&format!("http://127.0.0.1{target}")).ok();
        let ours = |u: &Url| [self.path, &self.door].contains(&u.path());
        let url = url.filter(|u| method == Some("GET") && ours(u));
        url.ok_or_else(|| {
            refusal(
                "404 Not Found",
                "Nothing here",
                "Rewind waits for a sign-in at another address.",
            )
        })
    }

    async fn judge(&self, url: &Url) -> (&'static str, Page) {
        let answer = query(url);
        let no = self.no_without_state && answer.contains_key("error");
        let ours = match answer.get("state") {
            Some(state) => same(state, &self.state),
            None => no,
        };
        if !ours || !(answer.contains_key("code") || answer.contains_key("error")) {
            // Whoever this was, the real one may still come.
            return refusal(
                "400 Bad Request",
                "This does not belong to your sign-in",
                "It may come from an earlier try. Go back to Rewind and open the page from there again.",
            );
        }
        let (reply, result) = oneshot::channel();
        {
            let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
            if *done {
                return refusal(
                    "409 Conflict",
                    "Already used",
                    "This sign-in has come back once before. You can close this page.",
                );
            }
            let reply = Some(reply);
            if self.visitors.try_send(Visitor { answer, reply }).is_err() {
                return refusal(
                    "410 Gone",
                    "Too late",
                    "Rewind no longer waits for this sign-in.",
                );
            }
            *done = true;
        }
        match timeout(RESULT, result).await {
            Ok(Ok(page)) => ("200 OK", page),
            _ => refusal(
                "200 OK",
                "Go back to Rewind",
                "It shows whether the sign-in worked.",
            ),
        }
    }
}

/// None when it is not HTTP, too long, or cut off.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = vec![];
    let mut buffer = [0; 4096];
    loop {
        let n = stream.read(&mut buffer).await.ok()?;
        if n == 0 {
            return None;
        }
        head.extend_from_slice(&buffer[..n]);
        if head.windows(4).any(|w| w == b"\r\n\r\n") {
            return String::from_utf8(head).ok();
        }
        if head.len() > MOST_HEAD {
            return None;
        }
    }
}

fn html(page: &Page) -> String {
    let safe = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mark = if page.good { "&#10003;" } else { "&#8226;" };
    format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content='width=device-width'>\
         <title>Rewind</title><style>:root{{color-scheme:light dark}}body{{font:17px/1.5 system-ui,sans-serif;\
         max-width:26rem;margin:22vh auto 0;padding:0 1.5rem}}h1{{font-size:1.35rem;font-weight:600;margin:0 0 .4rem}}\
         p{{margin:0;opacity:.75}}</style><h1>{mark} {}</h1><p>{}</p></html>",
        safe(&page.title),
        safe(&page.text)
    )
}

/// Text from a server, for people: no control characters, and not endless.
pub(crate) fn clean(text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).take(300).collect();
    text.trim().into()
}

// ---------------------------------------------------------------- the browser

/// How to open a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Browser {
    /// Whatever the desktop uses.
    System,
    /// A program that gets an address of `Listener::door` as its argument.
    Program(PathBuf),
    /// Never open one, only show the link.
    None,
}

/// Starts the browser and does not wait for it. An error means that the user has to open the link. Everybody on this
/// machine can read `url` in the list of processes.
pub fn open(browser: &Browser, url: &str) -> Result<()> {
    let var = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let program = match browser {
        Browser::Program(path) => path.clone(),
        Browser::None => bail!("no browser is opened here"),
        // It would open on the machine at the other end.
        Browser::System if var("SSH_CONNECTION") => bail!("this is a remote session"),
        Browser::System if var("WSL_DISTRO_NAME") && !var("BROWSER") => "wslview".into(),
        Browser::System if !(var("DISPLAY") || var("WAYLAND_DISPLAY") || var("BROWSER")) => {
            bail!("there is no desktop here")
        }
        Browser::System => "xdg-open".into(),
    };
    let mut command = std::process::Command::new(&program);
    command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Ctrl-C here must not close the user's browser.
        .process_group(0);
    let mut child = command
        .spawn()
        .with_context(|| format!("cannot start {}", program.display()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_as_in_the_standard() {
        // RFC 7636, appendix B.
        let p = Pkce::from("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let (a, b) = (Pkce::new().unwrap(), Pkce::new().unwrap());
        assert!(a.verifier.len() >= 43 && a.verifier != b.verifier);
        assert_eq!(random_hex(8).unwrap().len(), 16);
    }

    #[test]
    fn pasted_answers() {
        let get =
            |text: &str| pasted(text).map(|a| (a.get("code").cloned(), a.get("state").cloned()));
        let some = |s: &str| Some(s.to_string());
        assert_eq!(
            get(" http://127.0.0.1:1455/auth/callback?code=a%2Bb&state=s&state=evil \n"),
            Some((some("a+b"), some("s")))
        );
        assert_eq!(get("abc123"), Some((some("abc123"), None)));
        for bad in ["", "two words", "https://example.com/"] {
            assert_eq!(get(bad), None, "{bad}");
        }
    }

    async fn visit(port: u16, request: &str) -> String {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let request = format!("{request}\r\n\r\n").replace("PORT", &port.to_string());
        s.write_all(request.as_bytes()).await.unwrap();
        let mut all = String::new();
        s.read_to_string(&mut all).await.unwrap();
        all
    }

    #[tokio::test]
    async fn only_the_right_visitor_gets_in_and_only_once() {
        let mut l = Listener::start(None, true, "/cb", "secret", false)
            .await
            .unwrap();
        let port = l.port;
        for (request, status) in [
            (
                "GET /cb?code=c&state=wrong HTTP/1.1\r\nHost: 127.0.0.1:PORT",
                "400",
            ),
            ("GET /cb?code=c HTTP/1.1\r\nHost: 127.0.0.1:PORT", "400"),
            (
                "GET /cb?state=secret HTTP/1.1\r\nHost: 127.0.0.1:PORT",
                "400",
            ),
            (
                "GET /cb?error=access_denied HTTP/1.1\r\nHost: 127.0.0.1:PORT",
                "400",
            ),
            ("GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1:PORT", "404"),
            (
                "POST /cb?code=c&state=secret HTTP/1.1\r\nHost: 127.0.0.1:PORT",
                "404",
            ),
            (
                "GET /cb?code=c&state=secret HTTP/1.1\r\nHost: evil.example:PORT",
                "403",
            ),
            ("GET /cb?code=c&state=secret HTTP/1.1", "403"),
        ] {
            let answer = visit(port, request).await;
            assert!(
                answer.starts_with(&format!("HTTP/1.1 {status}")),
                "{request}: {answer}"
            );
        }
        assert!(l.visitors.try_recv().is_err());

        let good = "GET /cb?code=c&state=secret HTTP/1.1\r\nHost: localhost:PORT";
        let first = tokio::spawn(visit(port, good));
        let visitor = l.visitors.recv().await.unwrap();
        assert_eq!(visitor.answer["code"], "c");
        let second = visit(port, good).await;
        assert!(
            second.contains("409") && second.contains("Already used"),
            "{second}"
        );
        let page = Page {
            good: true,
            title: "Done <b>".into(),
            text: "x".into(),
        };
        assert!(visitor.reply.unwrap().send(page).is_ok());
        let first = first.await.unwrap();
        assert!(
            first.contains("200 OK") && first.contains("Done &lt;b&gt;"),
            "{first}"
        );
        assert!(l.visitors.try_recv().is_err());

        drop(l);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn the_door_leads_to_the_login() {
        let link = "https://example.com/login?state=secret";
        let l = Listener::start(None, false, "/cb", "secret", false)
            .await
            .unwrap();
        let door = l.door(link);
        assert!(!door.contains("secret") && !door.contains("example"));
        let path = door
            .strip_prefix(&format!("http://127.0.0.1:{}", l.port))
            .unwrap();
        // Again for somebody who loads it again.
        for _ in 0..2 {
            let head = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:PORT");
            let answer = visit(l.port, &head).await;
            assert!(answer.starts_with("HTTP/1.1 302"), "{answer}");
            assert!(
                answer.contains(&format!("\r\nlocation: {link}\r\n")),
                "{answer}"
            );
        }
        for wrong in [
            "GET /go/ HTTP/1.1\r\nHost: 127.0.0.1:PORT".to_string(),
            format!("GET {path}x HTTP/1.1\r\nHost: 127.0.0.1:PORT"),
            format!("GET {path} HTTP/1.1\r\nHost: evil.example:PORT"),
        ] {
            let answer = visit(l.port, &wrong).await;
            assert!(!answer.contains("location"), "{answer}");
        }
    }

    #[tokio::test]
    async fn other_users_get_nothing_even_if_they_know_everything() {
        // Rewind of another user, and we are the stranger.
        let other = rustix::process::geteuid().as_raw() + 1;
        let mut l = Listener::start_for(other, None, true, "/cb", "secret", true)
            .await
            .unwrap();
        let door = l.door("https://example.com/login?state=secret");
        let door = door.split_once("/go/").unwrap().1;
        for path in [
            "cb?code=theirs&state=secret",
            "cb?error=no",
            &format!("go/{door}"),
        ] {
            let head = format!("GET /{path} HTTP/1.1\r\nHost: 127.0.0.1:PORT");
            let answer = visit(l.port, &head).await;
            assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
            assert!(!answer.contains("secret"), "{answer}");
        }
        assert!(l.visitors.try_recv().is_err());
    }

    #[tokio::test]
    async fn another_port_when_the_usual_one_is_taken() {
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let l = Listener::start(Some(port), false, "/cb", "s", false)
            .await
            .unwrap();
        assert!(l.port != port && l.port != 0);
        drop(taken);
        let l = Listener::start(Some(port), false, "/cb", "s", false)
            .await
            .unwrap();
        assert_eq!(l.port, port);
    }

    #[test]
    fn server_text_is_harmless() {
        assert_eq!(clean(" a\u{1b}[31m\nb "), "a[31mb");
        assert_eq!(clean(&"x".repeat(1000)).len(), 300);
    }
}
