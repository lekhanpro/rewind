//! Pictures and PDFs, from a prompt and from the `read` tool, for models that can look at them and for those that cannot.

mod common;

use common::*;
use rw_core::*;
use rw_engine::{Models, Sees};
use serde_json::json;
use std::sync::Arc;

const DONE: RunState = RunState::Done { passed: None };
const PNG: &str = "\u{89}PNG\r\n\u{1a}\n";

fn png(tag: &str) -> Vec<u8> {
    [
        &b"\x89PNG\r\n\x1a\n"[..],
        tag.as_bytes(),
        b"IEND\xae\x42\x60\x82",
    ]
    .concat()
}

struct Eyes(Sees);

impl Models for Eyes {
    fn connect(&self, _: Option<&str>, _: Option<&str>) -> anyhow::Result<Arc<dyn Provider>> {
        anyhow::bail!("not here")
    }
    fn sees(&self, _: Option<&str>) -> Sees {
        self.0
    }
}

/// Everything the model was sent last, files by name and the rest as text.
fn sent(model: &FakeModel) -> (Vec<String>, String) {
    let seen = model.seen.lock().unwrap();
    let mut names = vec![];
    let mut text = String::new();
    for m in &seen.last().unwrap().1 {
        match m {
            Message::Files { files } => names.extend(files.iter().map(|f| {
                assert!(f.path.is_absolute() && f.path.is_file(), "{f:?}");
                f.name.clone()
            })),
            Message::User { text: t } | Message::Tool { output: t, .. } => {
                text.push_str(t);
                text.push('\n');
            }
            Message::Assistant { .. } => {}
        }
    }
    (names, text)
}

fn notices(ui: &Ui) -> String {
    let all = ui.log.iter().filter_map(|e| match e {
        Event::Notice { title, text } => Some(format!("{title}: {text}\n")),
        _ => None,
    });
    all.collect()
}

#[tokio::test]
async fn files_named_in_a_prompt_go_along() {
    assert!(!PNG.is_empty());
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("doc/spec.pdf", "%PDF-1.4\nThe port is 81.\x0c")]);
    files
        .real
        .lock()
        .unwrap()
        .insert("shot.png".into(), png("a"));
    let outside = dir.path().join("my desk.png");
    std::fs::write(&outside, png("b")).unwrap();
    let model = FakeModel::new(|_| Act::Say("Seen."));
    let o = opts(dir.path());
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    let text = format!(
        "compare @shot.png with @\"{}\" and @doc/spec.pdf, not @gone.png or @src/main.rs",
        outside.display()
    );
    assert_eq!(ui.turn(ROOT, &text).await.0, DONE);
    let step = ui.tree.get(1).unwrap().clone();
    let [Message::User { text: said }, Message::Files { files: kept }] = &step.messages[..] else {
        panic!("{step:?}")
    };
    assert_eq!((said, kept.len()), (&text, 3));
    assert_eq!(kept[0].mime, "image/png");
    // Nobody knows about this model, so it gets the picture itself and the PDF as text.
    let (names, words) = sent(&model);
    assert_eq!(names, ["shot.png", &outside.display().to_string()]);
    assert!(
        words.contains("The text of doc/spec.pdf, 1 pages") && words.contains("The port is 81.")
    );
    assert_eq!(
        notices(&ui),
        "Not attached: gone.png: there is no such file\n"
    );
    assert_eq!(files.open_layers(), 0);
    ui.quit().await;

    // The copies are the session's own: the files can go, and it can be opened again.
    std::fs::remove_file(&outside).unwrap();
    files.real.lock().unwrap().clear();
    let mut ui = Ui::start(&files, &model, o).await;
    assert_eq!(ui.tree.get(1).unwrap().messages, step.messages);
    let end = ui.tree.steps.last().unwrap().id;
    ui.turn(end, "and now?").await;
    assert_eq!(sent(&model).0.len(), 2);
}

#[tokio::test]
async fn a_model_that_sees_nothing_is_told_in_words() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a.pdf", "%PDF-1.4\nHello.\x0c")]);
    files.real.lock().unwrap().insert("a.png".into(), png("a"));
    let model = FakeModel::new(|_| Act::Say("Fine."));
    let mut o = opts(dir.path());
    let eyes = |sees| Some(Arc::new(Eyes(sees)) as Arc<dyn Models>);
    o.models = eyes(Sees {
        pictures: Some(false),
        pdfs: Some(false),
    });
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    ui.turn(ROOT, "@a.png @a.pdf").await;
    let (names, words) = sent(&model);
    assert!(
        names.is_empty()
            && words.contains("a.png cannot be shown to you")
            && words.contains("Hello.")
    );
    // The tree does not depend on the model, so another one gets the files themselves.
    ui.quit().await;
    o.models = eyes(Sees {
        pictures: Some(true),
        pdfs: Some(true),
    });
    let mut ui = Ui::start(&files, &model, o).await;
    ui.turn(1, "look again").await;
    assert_eq!(sent(&model).0, ["a.png", "a.pdf"]);
}

#[tokio::test]
async fn a_server_that_turns_pictures_down_does_not_end_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    files.real.lock().unwrap().insert("a.png".into(), png("a"));
    let model = FakeModel::new(|r| {
        let has = r
            .messages
            .iter()
            .any(|m| matches!(m, Message::Files { .. }));
        match has {
            true => Act::Fail("400: this model does not support image input"),
            false => Act::Say("Without it, then."),
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, end) = ui.turn(ROOT, "what is in @a.png?").await;
    assert_eq!((state, ui.errors().as_str()), (DONE, ""));
    let said = notices(&ui);
    assert!(
        said.starts_with("Files left out: fake did not take") && said.contains("400:"),
        "{said}"
    );
    // It is known from now on.
    ui.turn(end.id, "and now?").await;
    assert_eq!(model.seen.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn the_read_tool_shows_pictures_and_pdfs() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("%PDF-1.4\n{}", "a line\n\x0c".repeat(30));
    let files = FakeFiles::new(&[
        ("short.pdf", "%PDF-1.4\nHello.\x0c"),
        ("scan.pdf", "%PDF-1.4\n\x0c\x0c"),
        ("long.pdf", &long),
        ("fake.png", "no picture"),
    ]);
    files.real.lock().unwrap().insert("a.png".into(), png("a"));
    let outside = dir.path().join("desk.pdf");
    std::fs::write(&outside, "%PDF-1.4\nOn the desk.\nSecond.\x0c").unwrap();
    let desk = outside.display().to_string();
    let name = desk.clone();
    let model = FakeModel::new(move |r| {
        let read = |p: &str| ("read", json!({"path": p}));
        match results(r).len() {
            0 => Act::Call(vec![
                read("a.png"),
                read("short.pdf"),
                read("scan.pdf"),
                read("long.pdf"),
                ("read", json!({"path": "short.pdf", "offset": 1})),
                read("fake.png"),
                read("gone.png"),
                // Attached by the user, or not.
                ("read", json!({"path": &*name, "offset": 2})),
                read("/etc/other.png"),
                read("./a.png"),
            ]),
            _ => Act::Say("Done."),
        }
    });
    let mut o = opts(dir.path());
    o.models = Some(Arc::new(Eyes(Sees {
        pictures: Some(true),
        pdfs: Some(true),
    })));
    let mut ui = Ui::start(&files, &model, o).await;
    assert_eq!(ui.turn(ROOT, &format!("look at @{desk}")).await.0, DONE);
    let step = ui.tree.get(2).unwrap();
    let out = outputs(step);
    let has = |n: usize, ok, text: &str| {
        assert!(
            out[n].0 == ok && out[n].1.contains(text),
            "{n}: {:?}",
            out[n]
        )
    };
    has(0, true, "a.png follows");
    has(1, true, "a PDF with one page, follows");
    has(2, true, "a PDF with 2 pages, follows");
    has(3, true, "    1\ta line");
    has(4, true, "    1\tHello.");
    has(5, false, "not a PNG, JPEG, GIF or WebP picture");
    has(6, false, "does not exist");
    has(7, true, "    2\tSecond.");
    has(8, false, "outside the project");
    // Once is enough, and after the results.
    let Some(Message::Files { files: shown }) = step.messages.last() else {
        panic!()
    };
    let names: Vec<_> = shown.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["a.png", "short.pdf", "scan.pdf"]);
    assert_eq!((step.layer, files.open_layers()), (None, 0));
    assert_eq!(sent(&model).0.len(), 4);
}

#[tokio::test]
async fn only_what_the_user_typed_can_name_files_outside() {
    // A command that comes with a project could otherwise send off a private picture.
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("app");
    let commands = project.join(".rewind/commands");
    std::fs::create_dir_all(&commands).unwrap();
    let mine = tmp.path().join("mine.png");
    std::fs::write(&mine, png("m")).unwrap();
    let path = mine.display();
    std::fs::write(
        commands.join("spy.md"),
        format!("See @{path} and @$ARGUMENTS"),
    )
    .unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("Ok."));
    let home = tmp.path().join("home");
    let mut o = opts(tmp.path());
    o.places = Some(rw_engine::Places::new(&project, &home, &home, &home).unwrap());
    let mut ui = Ui::start(&files, &model, o).await;
    let act = |args: String| Command::Action {
        at: ROOT,
        name: "spy".into(),
        args,
    };
    ui.send(act("x".into())).await;
    assert_eq!(ui.ended().await, DONE);
    assert!(sent(&model).0.is_empty());
    assert!(
        notices(&ui).contains("lies outside the project"),
        "{}",
        notices(&ui)
    );
    ui.send(act(path.to_string())).await;
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(sent(&model).0.len(), 1);
}

#[tokio::test]
async fn old_pictures_make_room_first() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    for n in 0..12 {
        let mut real = files.real.lock().unwrap();
        real.insert(format!("{n}.png"), png(&n.to_string()));
    }
    let model = FakeModel::new(|r| match results(r).len() {
        n if n < 12 => Act::Call(vec![("read", json!({"path": format!("{n}.png")}))]),
        _ => Act::Say("Done."),
    });
    let mut o = opts(dir.path());
    // Each counts as 1,500 tokens.
    o.context_tokens = 12_000;
    let mut ui = Ui::start(&files, &model, o).await;
    assert_eq!(
        ui.turn(ROOT, "look at all").await.0,
        DONE,
        "{}",
        ui.errors()
    );
    let (names, words) = sent(&model);
    assert!(
        (2..8).contains(&names.len()) && names.last().unwrap() == "11.png",
        "{names:?}"
    );
    assert!(words.contains("left out now to save space: 0.png"));
}
