//! Fetching over https, as from a real host: git's own server behind a small https server on this computer. A program of
//! its own, because git learns from the environment which certificate to trust.

use rw_ext::Places;
use rw_llm::keys::Keys;
use rw_plugins::{Shop, Source, Yes};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};

const SERVER: &str = r#"
import http.server, os, ssl, subprocess, sys
root, cert, key = sys.argv[1:]
class Git(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        path, _, query = self.path.partition("?")
        if path.startswith("/moved/"):
            self.send_response(302); self.send_header("Location", "file:///" + root + "/plugin.git"); self.end_headers(); return
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        env = {"PATH": os.environ["PATH"], "GIT_PROJECT_ROOT": root, "GIT_HTTP_EXPORT_ALL": "1", "PATH_INFO": path, "QUERY_STRING": query,
            "REQUEST_METHOD": self.command, "CONTENT_TYPE": self.headers.get("Content-Type", ""), "CONTENT_LENGTH": str(len(body)),
            "HTTP_CONTENT_ENCODING": self.headers.get("Content-Encoding", ""), "GIT_PROTOCOL": self.headers.get("Git-Protocol", "")}
        out = subprocess.run(["git", "http-backend"], input=body, env=env, capture_output=True).stdout
        head, _, data = out.partition(b"\r\n\r\n")
        lines = [l.split(": ", 1) for l in head.decode().split("\r\n")]
        self.send_response(int(dict(lines).get("Status", "200").split()[0]))
        for k, v in lines:
            if k != "Status": self.send_header(k, v)
        self.send_header("Content-Length", str(len(data))); self.end_headers(); self.wfile.write(data)
    do_POST = do_GET
    def log_message(self, *a): pass
s = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Git)
c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); c.load_cert_chain(cert, key)
s.socket = c.wrap_socket(s.socket, server_side=True)
print(s.server_address[1], flush=True)
s.serve_forever()
"#;

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(dir: &Path, program: &str, args: &[&str]) -> String {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap_or_else(|e| panic!("this test needs {program}: {e}"));
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().into()
}

#[test]
fn plugins_and_marketplaces_over_https() {
    let dir = tempfile::tempdir().unwrap();
    let at = |p: &str| dir.path().join(p);
    let write = |path: &str, text: &str| {
        fs::create_dir_all(at(path).parent().unwrap()).unwrap();
        fs::write(at(path), text).unwrap();
    };
    let commit = |repo: &str, version: &str| {
        write(
            &format!("{repo}/.claude-plugin/plugin.json"),
            &format!(r#"{{"name": "far", "version": "{version}"}}"#),
        );
        write(&format!("{repo}/commands/hi.md"), &format!("Say {version}"));
        if !at(repo).join(".git").exists() {
            run(&at(repo), "git", &["init", "-q", "-b", "main"]);
        }
        run(&at(repo), "git", &["add", "-A"]);
        run(
            &at(repo),
            "git",
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                version,
            ],
        );
        run(
            &at(repo),
            "git",
            &[
                "push",
                "-q",
                "--mirror",
                &at("srv/plugin.git").to_string_lossy(),
            ],
        );
        run(&at(repo), "git", &["rev-parse", "HEAD"])
    };
    fs::create_dir_all(at("srv")).unwrap();
    run(
        &at("srv"),
        "git",
        &["init", "-q", "--bare", "-b", "main", "plugin.git"],
    );
    let first = commit("plugin", "1.0.0");

    run(
        dir.path(),
        "openssl",
        &[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "2",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
            "-keyout",
            "key.pem",
            "-out",
            "cert.pem",
        ],
    );
    write("server.py", SERVER);
    let mut server = Command::new("python3")
        .arg(at("server.py"))
        .args([at("srv"), at("cert.pem"), at("key.pem")])
        .stdout(Stdio::piped())
        .spawn()
        .expect("this test needs python3");
    let mut port = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut port)
        .unwrap();
    let _server = Kill(server);
    let host = format!("https://localhost:{}", port.trim());

    for name in ["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy"] {
        // SAFETY: the only test of this program, and nothing else has started yet that reads the environment.
        unsafe { std::env::remove_var(name) };
    }
    fs::create_dir_all(at("project")).unwrap();
    let data = at("data");
    let shop = Shop::with_keys(&data, Keys::at(at("keys.json"), None));
    let places = Places::new(at("project"), at("home"), at("config"), &data).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let look = |address: &str| rt.block_on(shop.look(&Source::parse(address, dir.path())?));

    // Nobody vouches for this server yet.
    let e = format!("{:#}", look(&format!("{host}/plugin.git")).unwrap_err());
    assert!(e.contains("certificate"), "{e}");
    // SAFETY: as above; the runtime waits for work.
    unsafe { std::env::set_var("GIT_SSL_CAINFO", at("cert.pem")) };

    let offer = look(&format!("{host}/plugin.git")).unwrap();
    assert_eq!(offer.page().commit.as_deref(), Some(first.as_str()));
    let yes = Yes {
        on: true,
        ..Default::default()
    };
    shop.accept(&offer, &yes, &places).unwrap();
    assert_eq!(shop.active(&places.project).packs.len(), 1);
    assert!(rt.block_on(shop.update("far")).unwrap().is_none());
    let second = commit("plugin", "2.0.0");
    let offer = rt.block_on(shop.update("far")).unwrap().unwrap();
    assert_eq!(offer.page().commit.as_deref(), Some(second.as_str()));

    // A marketplace that pins the first commit, which is no longer the end of a branch.
    write(
        "plugin/.claude-plugin/marketplace.json",
        &format!(
            r#"{{"name": "shop", "owner": {{"name": "x"}}, "plugins": [{{"name": "far", "source": {{"source": "url",
            "url": "{host}/plugin.git", "sha": "{first}"}}}}]}}"#
        ),
    );
    commit("plugin", "3.0.0");
    let market = Source::parse(&format!("{host}/plugin.git"), dir.path()).unwrap();
    assert_eq!(rt.block_on(shop.add_market(&market)).unwrap().plugins, 1);
    let offer = look("far@shop").unwrap();
    assert_eq!(offer.page().commit.as_deref(), Some(first.as_str()));

    // What does not exist, and a server that sends us to our own files.
    assert!(look(&format!("{host}/nothing.git")).is_err());
    let e = format!(
        "{:#}",
        look(&format!("{host}/moved/plugin.git")).unwrap_err()
    );
    assert!(e.contains("git says"), "{e}");
}
