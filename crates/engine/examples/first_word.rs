//! Prints what the model gets before the user's first word, as JSON: `system` and `tools`. `first_word.py` beside this
//! file counts its tokens.

#[path = "../tests/common/mod.rs"]
mod common;

use common::*;
use rw_core::*;
use serde_json::json;
use std::sync::{Arc, Mutex};

#[tokio::main]
async fn main() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(String::new()));
    let out = seen.clone();
    let model = FakeModel::new(move |r| {
        *out.lock().unwrap() = json!({"system": r.system, "tools": r.tools}).to_string();
        Act::Say("Hello.")
    });
    let mut o = opts(dir.path());
    // As in the program: skills, agents and notes are looked for, and there are none.
    let empty = dir.path().join("project");
    std::fs::create_dir(&empty).unwrap();
    let home = dir.path().join("home");
    o.places = Some(rw_engine::Places::new(&empty, &home, &home, &home).unwrap());
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
    ui.turn(ROOT, "hello").await;
    println!("{}", seen.lock().unwrap());
}
