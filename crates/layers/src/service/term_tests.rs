use super::*;
use rw_core::{Exec, Files};
use tempfile::TempDir;

fn bench() -> (Layers, TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    std::fs::create_dir(base.join("project")).unwrap();
    std::fs::write(base.join("project/old"), "old\n").unwrap();
    let opts = crate::Options::default();
    let layers = Layers::open(&base.join("project"), &base.join("data"), opts).unwrap();
    (layers, temp)
}

/// Until the screen has these words.
async fn shows(term: &Term, words: &str) -> String {
    let mut turn = term.changes();
    let look = async {
        loop {
            turn.borrow_and_update();
            let text = term.screen().text();
            if text.contains(words) {
                return text;
            }
            if turn.changed().await.is_err() {
                panic!("it is gone: {} {text}", term.why());
            }
        }
    };
    let found = timeout(Duration::from_secs(20), look).await;
    found.unwrap_or_else(|_| panic!("no {words:?} in {:?}", term.screen().text()))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_asks_and_what_it_writes_can_be_kept() {
    let (layers, _temp) = bench();
    let command = "tty -s && echo a terminal; stty size; read -p 'Name? ' name; echo \"hello $name\" > new; rm old
                   read -s -p 'Secret? ' s; echo; echo ${#s} letters; exec 3<>/dev/tty && echo in charge
                   trap 'echo caught; exit 3' INT; while :; do sleep 0.1; done";
    let term = layers.term(None, &[], command, &[]).await.unwrap();
    let text = shows(&term, "Name?").await;
    assert!(text.starts_with("a terminal\n30 100\nName?"), "{text}");
    term.send("Ada\r").unwrap();
    shows(&term, "Secret?").await;
    term.send("hunter2\r").unwrap();
    let text = shows(&term, "in charge").await;
    assert!(
        text.contains("7 letters") && !text.contains("hunter2"),
        "{text}"
    );
    assert!(!term.has_ended());
    // The terminal turns ctrl+c into a signal.
    term.send("\x03").unwrap();
    shows(&term, "caught").await;
    timeout(Duration::from_secs(10), term.ended())
        .await
        .unwrap();
    assert_eq!(term.why(), "it ended with exit code 3");
    assert!(term.send("x").is_err());
    let (changes, _) = term.keep(7).await.unwrap().unwrap();
    let paths: Vec<_> = changes.iter().map(|c| c.path.to_str().unwrap()).collect();
    assert_eq!(paths, ["new", "old"]);
    assert_eq!(
        layers.read(7, "new").await.unwrap().unwrap(),
        b"hello Ada\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_screen_is_cells_and_never_control_characters() {
    let (layers, _temp) = bench();
    let command = r"printf '\033[2J\033[H\033[1;31mred\033[0m plain \033[7mchosen\033[0m\r\n\033]0;title\007wide: 日本\033[6n'
                    IFS= read -rsd R at; printf '\r\nat %q' $at; stty raw -echo
                    printf '\033[?1h'; printf '\r\nready'; head -c 3 | od -c; sleep 60";
    let term = layers.term(None, &[], command, &[]).await.unwrap();
    shows(&term, "at $'\\E[2;11'").await;
    let screen = term.screen();
    let first: Vec<_> = screen.rows[0].iter().map(|p| p.text.as_str()).collect();
    assert_eq!(first, ["red", " plain ", "chosen"]);
    let red = &screen.rows[0][0];
    assert!(red.bold && red.fg == Some(Ink::Known(1)));
    assert_eq!(screen.marked(), ["chosen"]);
    assert_eq!(screen.rows[1][0].text, "wide: 日本");
    let clean = |p: &Piece| !p.text.contains(|c: char| c.is_control());
    assert!(screen.rows.iter().flatten().all(clean));
    // It asked for the other kind of arrows.
    shows(&term, "ready").await;
    term.send("\x1b[A").unwrap();
    shows(&term, "033   O   A").await;
    term.resize(10, 40).unwrap();
    assert_eq!(term.screen().rows.len(), 10);
    term.end().await;
    assert_eq!(term.why(), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_kept_in_and_ends_with_its_owner() {
    let (layers, temp) = bench();
    // Whoever holds a terminal of the user could type into it. This one is of our own, and nothing else is there.
    let command = "ls /dev/pts; cut -d: -f1 /proc/net/dev | tail -n +3; cat ~/.ssh/* 2>&1; echo; echo end; yes";
    let term = layers.term(None, &[], command, &[]).await.unwrap();
    let mut turn = term.changes();
    for _ in 0..50 {
        turn.changed().await.unwrap();
    }
    // A flood neither fills the memory nor holds up the rest.
    let started = Instant::now();
    assert_eq!(term.screen().rows.len(), 30);
    assert!(started.elapsed() < Duration::from_secs(5));
    let services = temp.path().join("data/services");
    assert_eq!(std::fs::read_dir(&services).unwrap().count(), 1);
    drop(term);
    for _ in 0..200 {
        if std::fs::read_dir(&services).unwrap().count() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("its files are still there");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_goes_on_from_saved_files_and_ends_when_the_project_changes() {
    let (layers, temp) = bench();
    layers.begin(1, &[]).await.unwrap();
    layers.write(1, "mine", b"1").await.unwrap();
    layers.commit(1).await.unwrap();
    let term = layers
        .term(None, &[1], "cat mine; echo x > late; sleep 60", &[])
        .await
        .unwrap();
    shows(&term, "1").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    layers.apply(1).await.unwrap();
    assert!(term.has_ended() && term.why().is_empty());
    assert_eq!(
        std::fs::read(temp.path().join("project/mine")).unwrap(),
        b"1"
    );
    // What it did until then is not lost.
    let (changes, _) = term.keep(2).await.unwrap().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].path, Path::new("late"));
    layers.begin(3, &[1, 2]).await.unwrap();
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let command = Exec {
        command: "cat late".into(),
        ..Default::default()
    };
    let done = layers
        .exec(3, command, tx, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(done.output, "x\n");
}
