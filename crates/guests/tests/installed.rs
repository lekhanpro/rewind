//! What is installed on this computer: whether the sandbox shows each program all it needs to start. Started with
//! `--version` only, without its own files, so nobody is signed in and nothing is asked of a model. Run by hand:
//! `cargo test -p rw-guests --test installed -- --ignored --nocapture`

mod common;

use common::den::Rooms;
use rw_guests::{Around, Den, find_all};
use rw_layers::Layers;
use tokio::io::AsyncReadExt;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "depends on what is installed"]
async fn installed_programs_start_in_the_sandbox() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    std::fs::create_dir(base.join("project")).unwrap();
    let files = Layers::open(
        &base.join("project"),
        &base.join("data"),
        Default::default(),
    )
    .unwrap();
    let around = Around::here();
    for found in find_all(&[], &around) {
        println!(
            "\n{}\n{}\n{}",
            found.program.name,
            found.heads_up().join("\n"),
            found.sheet(&around).says.join("\n")
        );
        let mut found = found;
        found.own.clear();
        found.seen.clear();
        found.copies.clear();
        found.env.clear();
        found.program.args = vec!["--version".into()];
        let project = base.join("project");
        let (stay, _dir) = found.stay(&project, &base.join("corner"), vec![]).unwrap();
        let start = std::time::Instant::now();
        let mut room = Rooms(files.clone()).open(&[], stay).await.unwrap();
        let mut pipes = room.pipes().unwrap();
        let (mut out, mut errors) = (String::new(), String::new());
        pipes.stdout.read_to_string(&mut out).await.unwrap();
        pipes.stderr.read_to_string(&mut errors).await.unwrap();
        println!(
            "-> {} {} ({:?})",
            out.trim(),
            errors.trim(),
            start.elapsed()
        );
        assert!(
            out.contains('.'),
            "it did not start: {errors} {}",
            room.why()
        );
        room.stop().await;
    }
}
