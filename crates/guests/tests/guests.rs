//! Guests of all three kinds, in the real sandbox on real layers, behaving well and badly.

mod common;

use common::*;
use rw_core::*;
use rw_guests::*;
use std::fs;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[tokio::test(flavor = "multi_thread")]
async fn all_that_a_guest_changes_lands_in_steps() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        assert!(!guest.is_running(), "nothing starts before there is work");
        let play = "think hmm\nsay Let me look\nwrite new.txt one\nwrite new.txt two\nrun rm sub/b.txt; mv a.txt moved.txt; \
                    ln -s new.txt link; mkdir -p deep/er; echo x > deep/er/f\nrun ls\nsay All done.";
        let got = b.say(&mut guest, 0, play, no).await;
        assert_eq!(got.stop(), &Stop::Done, "{speaks:?}");
        assert!(got.thought.contains("hmm") && got.text.contains("Let me look"));
        assert!(got.text.trim_end().ends_with("All done."), "{:?}", got.text);
        // Two edits, two commands, and the last words.
        assert_eq!(got.steps.len(), 5, "{speaks:?}: {:#?}", got.drafts);
        let names: Vec<&str> = got.started.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, [names[0], names[0], "bash", "bash"]);
        assert!(["write", "edit"].contains(&names[0]));
        assert_eq!(got.started[0].args["path"], "new.txt", "{speaks:?}");
        assert!(got.asked.is_empty());

        let at = |n: usize| got.steps[n];
        assert_eq!(b.files_at(at(0)).await["new.txt"], "one");
        assert_eq!(b.files_at(at(1)).await["new.txt"], "two");
        let last = b.files_at(at(4)).await;
        let list: Vec<(&str, &str)> = last.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(
            list,
            [
                ("deep/er/f", "x"),
                ("link", "new.txt"),
                ("moved.txt", "old"),
                ("new.txt", "two"),
                ("sub/c.txt", "c"),
            ]
        );
        let first = &got.drafts[0].changes;
        assert_eq!(
            (first.len(), first[0].kind, first[0].by_shell),
            (1, ChangeKind::Added, false)
        );
        let gone = got.drafts[2]
            .changes
            .iter()
            .find(|c| c.path.ends_with("b.txt"))
            .unwrap();
        assert!(gone.kind == ChangeKind::Deleted && gone.by_shell);
        assert!(
            got.drafts[3].layer.is_none(),
            "looking around makes no layer"
        );
        // The conversation is one that any model can go on with.
        for draft in &got.drafts {
            let Message::Assistant { calls, .. } = &draft.messages[0] else {
                panic!("{draft:?}")
            };
            assert_eq!(draft.messages.len(), 1 + calls.len());
            for (call, result) in calls.iter().zip(&draft.messages[1..]) {
                assert!(
                    matches!(result, Message::Tool { call_id, ok: true, .. } if *call_id == call.id)
                );
                assert!(call.args.is_object() && call.id.len() < 64);
            }
        }
        b.assert_untouched();
        guest.rest().await;
        assert!(!guest.is_running());
    }
}

/// A guest that does the next thing at once can be faster than the copy of what it did before. One that has to ask first
/// cannot, because it is answered only after that.
#[tokio::test(flavor = "multi_thread")]
async fn steps_are_exact_when_the_guest_asks_first() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest_with(speaks, "fast", |_| {});
        let play: Vec<String> = (0..6).map(|n| format!("askwrite n.txt {n}")).collect();
        let got = b.say(&mut guest, 0, &play.join("\n"), no).await;
        assert_eq!(
            (got.stop(), got.asked.len()),
            (&Stop::Done, 0),
            "{speaks:?}"
        );
        for (n, step) in got.steps[..6].iter().enumerate() {
            assert_eq!(
                b.files_at(*step).await["n.txt"],
                n.to_string(),
                "{speaks:?}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_replaced_does_not_bring_back_the_old_one() {
    let mut b = bench();
    let mut guest = b.guest(Speaks::Acp);
    let play = "run rm -r sub; mkdir sub; echo n > sub/n.txt\nrun rm -r sub; echo f > sub\nrun rm sub; mkdir sub; echo m > sub/m.txt\n\
                run chmod +x a.txt; rm sub/m.txt";
    let got = b.say(&mut guest, 0, play, no).await;
    assert_eq!(got.stop(), &Stop::Done);
    let names =
        async |n: usize| -> Vec<String> { b.files_at(got.steps[n]).await.into_keys().collect() };
    assert_eq!(names(0).await, ["a.txt", "sub/n.txt"]);
    assert_eq!(names(1).await, ["a.txt", "sub"]);
    assert_eq!(names(2).await, ["a.txt", "sub/m.txt"]);
    assert_eq!(names(3).await, ["a.txt"]);
    let last = &got.drafts[3].changes;
    assert!(
        last.iter()
            .any(|c| c.path.ends_with("a.txt") && c.kind == ChangeKind::Modified),
        "{last:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn permissions_are_the_users() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let play = "askwrite in.txt fine\nask echo ran > ran.txt\nsay ok";
        let got = b.say(&mut guest, 0, play, yes).await;
        // A file of the project can be brought back, so only the command is worth a question.
        assert_eq!(got.asked.len(), 1, "{speaks:?}: {:?}", got.asked);
        let (kind, question, detail) = &got.asked[0];
        assert_eq!(
            (*kind, detail.as_str()),
            (Kind::Command, "echo ran > ran.txt")
        );
        assert!(question.ends_with("wants to run a command"));
        let files = b.files_at(b.tip()).await;
        assert_eq!(
            (files["in.txt"].as_str(), files["ran.txt"].as_str()),
            ("fine", "ran")
        );

        let got = b
            .say(&mut guest, b.tip(), "ask echo ran > no.txt\nsay ok", no)
            .await;
        assert_eq!(got.stop(), &Stop::Done);
        assert!(!got.ended[0].0, "{speaks:?}");
        assert!(!b.files_at(b.tip()).await.contains_key("no.txt"));
        // Dropping a question is a no, too.
        let got = b
            .say(&mut guest, b.tip(), "ask echo ran > no.txt", drop)
            .await;
        assert!(!got.ended[0].0);

        // Outside of the project it is worth one.
        let got = b
            .say(&mut guest, b.tip(), "askwrite ../x.txt hello", no)
            .await;
        assert_eq!(got.asked.len(), 1, "{speaks:?}");
        assert_eq!(got.asked[0].0, Kind::Edit);
        b.assert_untouched();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn trust_decides_what_is_asked() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest_with(speaks, "", |o| o.trust = Trust::Nothing);
        let got = b.say(&mut guest, 0, "askwrite in.txt fine", yes).await;
        assert_eq!(got.asked.len(), 1, "{speaks:?}");
        assert!(got.asked[0].2.contains("in.txt"), "{:?}", got.asked);
        let mut guest = b.guest_with(speaks, "", |o| o.trust = Trust::Everything);
        let got = b.say(&mut guest, 0, "ask echo 1 > one.txt", no).await;
        assert!(got.asked.is_empty() && got.ended[0].0, "{speaks:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn asking_twice_for_the_same_thing_bothers_the_user_once() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let got = b
            .say(&mut guest, 0, "asktwice echo 1 >> one.txt\nsay ok", yes)
            .await;
        assert_eq!(got.asked.len(), 1, "{speaks:?}: {:?}", got.asked);
        assert_eq!(got.stop(), &Stop::Done);
        assert!(got.ended.len() == 1 && got.ended[0].0);
        // The same command in another call is another question.
        let got = b
            .say(&mut guest, b.tip(), "ask echo 1\nask echo 1", yes)
            .await;
        assert_eq!(got.asked.len(), 2, "{speaks:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn questions_plans_and_usage_come_through() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let play = "plan look,change\nquestion Which one?|Bun|Npm\nusage\nsay ok";
        let got = b
            .say(&mut guest, 0, play, |ask| {
                let labels: Vec<&str> = ask.choices.iter().map(|c| c.label.as_str()).collect();
                assert_eq!(labels, ["Bun", "Npm"]);
                assert!(ask.typed && ask.kind == Kind::Question);
                ask.answer(Answer::Said(vec!["Npm".into()]));
            })
            .await;
        assert_eq!(got.asked[0].1, "Which one?", "{speaks:?}");
        assert!(got.text.to_lowercase().contains("npm"), "{}", got.text);
        let states: Vec<TodoState> = got.todos.iter().map(|t| t.state).collect();
        assert_eq!(states, [TodoState::Active, TodoState::Open]);
        assert_eq!(got.todos[0].text, "look");
        assert_eq!(got.context.unwrap().1, 200_000, "{speaks:?}");
        let end = got.end.unwrap().unwrap();
        let mut used = end.usage;
        got.drafts.iter().for_each(|d| used += d.usage);
        assert!(
            used.input > used.cached && used.cached > 0 && used.output > 0,
            "{speaks:?}: {used:?}"
        );
        if speaks == Speaks::Codex {
            assert_eq!(
                used,
                Usage {
                    input: 100,
                    output: 5,
                    cached: 90
                },
                "said twice, counted once"
            );
        } else {
            assert_eq!(end.cost.unwrap().amount, 0.25);
        }

        let got = b
            .say(&mut guest, b.tip(), "question Which one?|Bun|Npm", no)
            .await;
        assert_eq!(got.stop(), &Stop::Done, "no answer is an answer");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn noise_and_strangers_do_no_harm() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let got = b
            .say(
                &mut guest,
                0,
                "garbage\nstray\nwrite x.txt 1\ngarbage\nsay ok",
                no,
            )
            .await;
        assert_eq!(got.stop(), &Stop::Done);
        assert!(
            got.text.contains("refused with -32601"),
            "{speaks:?}: {}",
            got.text
        );
        assert!(!got.text.contains("NOT MINE"));
        assert_eq!(b.files_at(b.tip()).await["x.txt"], "1");
        if speaks == Speaks::Claude {
            assert_eq!(got.waits[0].0, 2);
            assert!(got.waits[0].1.contains("overloaded"));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_does_not_start_says_why() {
    for speaks in ALL {
        let mut b = bench();
        for (how, words) in [
            ("dead", &["has ended", "cannot find my own files"][..]),
            ("silent", &["does not answer", "loading for ever"]),
            ("garbage", &["does not answer", "Press any key"]),
            ("signin", &["is not signed in", "login`"]),
        ] {
            // The others end by themselves, which can take a while on a busy machine.
            let hangs = ["silent", "garbage"].contains(&how);
            let wait = Duration::from_secs(if hangs { 3 } else { 30 });
            let mut guest = b.guest_with(speaks, how, |o| o.patience.start = wait);
            let start = Instant::now();
            let got = b.say(&mut guest, 0, "say hi", no).await;
            let text = got.trouble().to_string();
            for word in words {
                assert!(text.contains(word), "{speaks:?} {how}: {text}");
            }
            assert!(!text.contains('\u{1b}'));
            assert_eq!(matches!(got.trouble(), Trouble::SignIn(_)), how == "signin");
            assert!(
                start.elapsed() < wait + Duration::from_secs(9),
                "{speaks:?} {how}"
            );
            assert!(got.steps.is_empty() && !guest.is_running());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_half_way_is_said_plainly() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let got = b.say(&mut guest, 0, "write a.txt 2\nfail auth", no).await;
        assert!(
            matches!(got.trouble(), Trouble::SignIn(_)),
            "{speaks:?}: {}",
            got.trouble()
        );
        assert_eq!(
            b.files_at(b.tip()).await["a.txt"],
            "2",
            "what was done is kept"
        );
        let got = b.say(&mut guest, 0, "fail disk is full", no).await;
        assert!(
            got.trouble().to_string().contains("disk is full"),
            "{}",
            got.trouble()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dying_in_the_middle_loses_nothing_that_was_done() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let got = b
            .say(&mut guest, 0, "write one.txt 1\nsay and now\nhalfway", no)
            .await;
        let Trouble::Gone(why) = got.trouble() else {
            panic!("{speaks:?}: {}", got.trouble())
        };
        assert!(why.contains("has ended without being asked to"));
        assert_eq!(got.drafts.len(), 2);
        let last = &got.drafts[1].messages;
        assert!(
            matches!(&last[1], Message::Tool { ok: false, output, .. } if output.contains("ended before"))
        );
        let files = b.files_at(b.tip()).await;
        assert_eq!(
            (files["one.txt"].as_str(), files["halfway.txt"].as_str()),
            ("1", "half")
        );
        assert!(!guest.is_running());

        // The next prompt starts it again, on the files it left.
        let got = b
            .say(&mut guest, b.tip(), "run cat halfway.txt\ntold\nmemory", no)
            .await;
        assert_eq!(got.stop(), &Stop::Done, "{speaks:?}");
        assert!(got.ended[0].1.contains("half"));
        // It either remembers, or has been told.
        assert!(
            got.text.contains("write one.txt 1") || got.text.contains("used "),
            "{}",
            got.text
        );
        let dead = b.say(&mut guest, b.tip(), "say x\ndie 3", no).await;
        assert!(
            dead.trouble().to_string().contains("segmentation fault"),
            "{}",
            dead.trouble()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_works_with_the_polite_and_the_stubborn() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let started = |got: &Got| got.text.contains("working");
        let play = "write one.txt 1\nsay working\nwait";
        let got = b.say_until(&mut guest, 0, play, no, started).await;
        assert_eq!(got.stop(), &Stop::Cancelled, "{speaks:?}");
        assert!(guest.is_running(), "it can go on");
        assert_eq!(b.files_at(b.tip()).await["one.txt"], "1");
        let got = b.say(&mut guest, b.tip(), "memory", no).await;
        assert!(
            got.text.contains("write one.txt 1"),
            "{speaks:?}: {}",
            got.text
        );

        // A question that is open goes away.
        let asked = |got: &Got| !got.asked.is_empty();
        let kept = std::sync::Mutex::new(None);
        let hold = |ask: Ask| *kept.lock().unwrap() = Some((ask.until_withdrawn(), ask));
        let got = b
            .say_until(&mut guest, b.tip(), "ask echo", hold, asked)
            .await;
        assert_eq!(got.stop(), &Stop::Cancelled, "{speaks:?}");
        assert!(kept.lock().unwrap().as_ref().unwrap().0.is_cancelled());

        let play = "run echo 2 > two.txt\nsay working\nhang";
        let start = Instant::now();
        let got = b.say_until(&mut guest, b.tip(), play, no, started).await;
        assert_eq!(got.stop(), &Stop::Cancelled);
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(!guest.is_running());
        assert_eq!(b.files_at(b.tip()).await["two.txt"], "2");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_outside_the_project_is_touched() {
    let mut b = bench();
    let base = b.project.parent().unwrap().to_path_buf();
    let home = std::env::home_dir().unwrap();
    let name = format!("rewind-guest-was-here-{}", std::process::id());
    let mut guest = b.guest(Speaks::Acp);
    let play = format!(
        "run echo x > ~/{name}; echo x > /tmp/{name}; echo x > ../{name}; echo x > /usr/{name}; true\nrun ls -a ~ ..\n\
         run cat ~/.ssh/* ~/.claude/.credentials.json"
    );
    let got = b.say(&mut guest, 0, &play, no).await;
    assert_eq!(got.stop(), &Stop::Done);
    for dir in [home.as_path(), &base, "/tmp".as_ref(), "/usr".as_ref()] {
        assert!(!dir.join(&name).exists(), "{}", dir.display());
    }
    assert!(got.drafts.iter().all(|d| d.changes.is_empty()));
    assert!(!got.ended[2].0, "there are no keys to read");
    b.assert_untouched();
}

#[tokio::test(flavor = "multi_thread")]
async fn children_live_as_long_as_the_guest_and_what_they_write_is_seen() {
    let mut b = bench();
    let mut guest = b.guest(Speaks::Codex);
    let word = format!("30{}.25", std::process::id());
    let play = format!("child sleep 0.7; echo late > late.txt; sleep {word}\nsay started");
    let got = b.say(&mut guest, 0, &play, no).await;
    assert_eq!(got.stop(), &Stop::Done);
    assert!(!b.files_at(b.tip()).await.contains_key("late.txt"));
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(
        runs(&word),
        "a server it started for the next prompt may stay"
    );
    // In no step, as nobody was at work. The next one has it.
    let got = b.say(&mut guest, b.tip(), "run true\nsay ok", no).await;
    assert!(
        got.drafts[0]
            .changes
            .iter()
            .any(|c| c.path.ends_with("late.txt"))
    );
    guest.rest().await;
    assert!(!runs(&word), "nothing outlives the guest");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_remembers_as_long_as_it_runs_and_is_told_when_somebody_else_spoke() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        b.say(&mut guest, 0, "say one", no).await;
        let got = b.say(&mut guest, b.tip(), "memory\ntold", no).await;
        assert!(
            got.text.contains(r#"["say one"]"#),
            "{speaks:?}: {}",
            got.text
        );
        assert!(got.notes.is_empty(), "{:?}", got.notes);

        let other = Message::Assistant {
            text: "I am another model".into(),
            calls: vec![],
            opaque: None,
        };
        let question = Message::User {
            text: "who?".into(),
        };
        let at = b.add(b.tip(), vec![question, other], None, vec![]);
        let got = b.say(&mut guest, at, "told", no).await;
        assert!(got.text.contains("I am another model") && got.text.contains("without you"));
        assert!(!got.text.contains("say one"), "that it knows: {}", got.text);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn going_back_in_the_tree_takes_files_and_memory_along() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        b.say(&mut guest, 0, "write one.txt 1\nsay first", no).await;
        let first = b.tip();
        b.say(&mut guest, first, "write two.txt 2\nsay second", no)
            .await;
        let got = b.say(&mut guest, first, "run ls\ntold\nmemory", no).await;
        assert_eq!(got.stop(), &Stop::Done, "{speaks:?}");
        assert!(got.ended[0].1.contains("one.txt") && !got.ended[0].1.contains("two.txt"));
        assert!(
            !got.text.contains("write two.txt"),
            "{speaks:?}: {}",
            got.text
        );
        if speaks == Speaks::Codex {
            // It can copy its conversation up to a turn.
            assert!(
                got.text.contains(r#"["write one.txt 1\nsay first"]"#),
                "{}",
                got.text
            );
            assert!(got.notes.is_empty());
        } else {
            assert!(got.text.contains("taking over") && got.text.contains("write one.txt 1"));
            assert!(got.notes[0].contains("in words"), "{:?}", got.notes);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_started_again_with_its_memory() {
    for (speaks, how, knows) in [
        (Speaks::Acp, "", true),
        (Speaks::Acp, "noresume,load", true),
        (Speaks::Acp, "noresume", false),
        (Speaks::Claude, "", true),
        (Speaks::Codex, "", true),
    ] {
        let mut b = bench();
        let mut guest = b.guest_with(speaks, how, |_| {});
        b.say(&mut guest, 0, "write one.txt 1\nsay first", no).await;
        guest.rest().await;
        let got = b
            .say(&mut guest, b.tip(), "run cat one.txt\nmemory", no)
            .await;
        assert_eq!(got.stop(), &Stop::Done, "{speaks:?} {how}");
        assert!(got.ended[0].1.starts_with('1'));
        assert_eq!(
            got.text.contains("write one.txt 1"),
            knows,
            "{speaks:?} {how}: {}",
            got.text
        );
        assert!(!got.text.contains("THE PAST"), "it is not said again");
        assert_eq!(got.notes.len(), usize::from(!knows), "{:?}", got.notes);

        // The program may have thrown the conversation away.
        guest.rest().await;
        let state = b.temp.path().join("state");
        let files = fs::read_dir(&state).unwrap().flatten().map(|f| f.path());
        for file in files.filter(|f| f.extension().is_some_and(|e| e == "json")) {
            fs::remove_file(file).unwrap();
        }
        let got = b.say(&mut guest, b.tip(), "told", no).await;
        assert_eq!(got.stop(), &Stop::Done, "{speaks:?} {how}");
        assert!(got.text.contains("taking over") && got.text.contains("write one.txt 1"));
        assert!(got.notes[0].contains("in words"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_a_conversation_for_each_lane() {
    for (speaks, how) in [
        (Speaks::Acp, "fork"),
        (Speaks::Claude, ""),
        (Speaks::Codex, ""),
    ] {
        let mut b = bench();
        let mut guest = b.guest_with(speaks, how, |_| {});
        b.say(&mut guest, 0, "say first", no).await;
        let user = Message::User {
            text: "memory".into(),
        };
        let tip = b.add(b.tip(), vec![user], None, vec![]);
        let id = guest.found().program.id.clone();
        let mut lane = b.guest_with(speaks, how, |_| {});
        let (tx, mut rx) = mpsc::channel(64);
        let work = Work::at(&b.tree, tip, &id, true);
        let end = lane.work(&work, &tx, &CancellationToken::new()).await;
        assert_eq!(end.unwrap().stop, Stop::Done, "{speaks:?}");
        drop(tx);
        let (mut text, mut marks) = (String::new(), vec![]);
        while let Some(news) = rx.recv().await {
            match news {
                News::Text(t) => text += &t,
                News::Step(d) => marks.extend(Mark::of(&d.messages[0])),
                _ => {}
            }
        }
        assert!(text.contains("say first"), "{speaks:?}: {text}");
        let first = b
            .tree
            .steps
            .iter()
            .rev()
            .flat_map(|s| &s.messages)
            .find_map(Mark::of);
        assert_ne!(marks[0].session, first.unwrap().session, "{speaks:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn several_guests_race_from_one_place() {
    let mut b = bench();
    let mut one = b.guest(Speaks::Claude);
    b.say(&mut one, 0, "write base.txt 0\nsay ready", no).await;
    let user = Message::User {
        text: "run cat base.txt; echo $$ > lane.txt; sleep 0.3; cat lane.txt\nsay done".into(),
    };
    let tip = b.add(b.tip(), vec![user], None, vec![]);
    let mut lanes = vec![];
    for speaks in [Speaks::Claude, Speaks::Claude, Speaks::Codex, Speaks::Acp] {
        let mut guest = b.guest(speaks);
        let id = guest.found().program.id.clone();
        let work = Work::at(&b.tree, tip, &id, true);
        lanes.push(tokio::spawn(async move {
            let (tx, mut rx) = mpsc::channel(64);
            let cancel = CancellationToken::new();
            let listen = async {
                let mut drafts = vec![];
                while let Some(news) = rx.recv().await {
                    if let News::Step(draft) = news {
                        drafts.push(draft);
                    }
                }
                drafts
            };
            let end = async {
                let end = guest.work(&work, &tx, &cancel).await;
                drop(tx);
                end
            };
            tokio::join!(end, listen)
        }));
    }
    let mut layers = vec![];
    let mut sessions = vec![];
    for lane in lanes {
        let (end, drafts) = lane.await.unwrap();
        assert_eq!(end.unwrap().stop, Stop::Done);
        layers.push(drafts[0].layer.unwrap());
        sessions.push(Mark::of(&drafts[0].messages[0]).unwrap().session);
    }
    sessions.sort();
    sessions.dedup();
    assert_eq!(sessions.len(), 4, "each has a conversation of its own");
    for layer in layers {
        let base = b.files.read(layer, "base.txt").await.unwrap();
        assert_eq!(base.unwrap(), b"0\n");
        assert!(b.files.read(layer, "lane.txt").await.unwrap().is_some());
    }
    b.assert_untouched();
}

#[tokio::test(flavor = "multi_thread")]
async fn it_can_be_told_something_while_it_works() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let steering = guest.steering();
        let said = std::sync::atomic::AtomicBool::new(false);
        let tell = |got: &Got| {
            if got.text.contains("listening")
                && !said.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                steering.say("use tabs");
            }
            false
        };
        let got = b
            .say_until(&mut guest, 0, "say listening\nlisten 0.7\nsay ok", no, tell)
            .await;
        assert_eq!(got.stop(), &Stop::Done, "{speaks:?}");
        if speaks == Speaks::Acp {
            assert_eq!(got.unheard, ["use tabs"], "the protocol has no way for it");
        } else {
            assert!(
                got.text.contains("by the way: use tabs"),
                "{speaks:?}: {}",
                got.text
            );
        }
        // Too late for this one.
        guest.steering().say("late");
        let got = b.say(&mut guest, b.tip(), "say x", no).await;
        assert_eq!(got.unheard, ["late"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn long_silence_is_mentioned_but_not_punished() {
    let mut b = bench();
    let mut guest = b.guest_with(Speaks::Codex, "", |o| {
        o.patience.quiet = Duration::from_millis(300)
    });
    let got = b.say(&mut guest, 0, "say a\nsleep 1.2\nsay b", no).await;
    assert_eq!((got.quiet, got.stop()), (1, &Stop::Done));
    // While the user thinks about a question, it is not the guest that is slow.
    let slow = |ask: Ask| {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(900));
            ask.decide(true);
        });
    };
    let got = b.say(&mut guest, b.tip(), "ask echo", slow).await;
    assert_eq!((got.quiet, got.stop()), (0, &Stop::Done));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_is_dropped_leaves_a_guest_that_works() {
    for speaks in ALL {
        let mut b = bench();
        let mut guest = b.guest(speaks);
        let work = Work::alone(vec![], "say working\nsleep 0.5\nwait");
        let (tx, mut rx) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        tokio::select! {
            _ = guest.work(&work, &tx, &cancel) => panic!("it waits"),
            _ = async { while !matches!(rx.recv().await, Some(News::Text(_))) {} } => {}
        }
        let got = b.say(&mut guest, 0, "say fine", no).await;
        assert_eq!(
            (got.text.trim(), got.stop()),
            ("fine", &Stop::Done),
            "{speaks:?}"
        );

        // Nobody listens any more: it stops by itself.
        let (tx, rx) = mpsc::channel(8);
        drop(rx);
        let start = Instant::now();
        let end = guest
            .work(&Work::alone(vec![], "say x\nwait"), &tx, &cancel)
            .await;
        assert_eq!(end.unwrap().stop, Stop::Cancelled);
        assert!(start.elapsed() < Duration::from_secs(8));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_before_it_starts() {
    let b = bench();
    let mut guest = b.guest_with(Speaks::Acp, "silent", |_| {});
    let (tx, _rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        stop.cancel();
    });
    let start = Instant::now();
    let end = guest
        .work(&Work::alone(vec![], "say x"), &tx, &cancel)
        .await;
    assert_eq!(end.unwrap_err(), Trouble::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(5) && !guest.is_running());
}

#[tokio::test(flavor = "multi_thread")]
async fn pictures_and_models_are_passed_on() {
    for speaks in ALL {
        let b = bench();
        let picture = b.temp.path().join("p.png");
        fs::write(&picture, b"\x89PNG").unwrap();
        let media = |name: &str, mime: &str| Media {
            name: name.into(),
            mime: mime.into(),
            path: picture.clone(),
        };
        let mut work = Work::alone(vec![], "say model?");
        work.files = vec![
            media("p.png", "image/png"),
            media("d.pdf", "application/pdf"),
        ];
        let mut guest = b.guest_with(speaks, "", |o| o.model = Some("big".into()));
        let (tx, mut rx) = mpsc::channel(64);
        let (mut text, mut notes) = (String::new(), vec![]);
        let cancel = CancellationToken::new();
        let end = guest.work(&work, &tx, &cancel).await;
        drop(tx);
        while let Some(news) = rx.recv().await {
            match news {
                News::Text(t) => text += &t,
                News::Note(n) => notes.push(n),
                _ => {}
            }
        }
        assert_eq!(end.unwrap().stop, Stop::Done, "{speaks:?}");
        assert!(
            text.contains("image/png") && text.contains("I am big"),
            "{speaks:?}: {text}"
        );
        assert_eq!(notes.is_empty(), speaks == Speaks::Claude, "{notes:?}");
    }
    let mut b = bench();
    let mut guest = b.guest_with(Speaks::Acp, "", |o| o.model = Some("huge".into()));
    let got = b.say(&mut guest, 0, "say x", no).await;
    let text = got.trouble().to_string();
    assert!(
        text.contains("no model huge") && text.contains("small, big"),
        "{text}"
    );
    let mut guest = b.guest_with(Speaks::Acp, "new", |_| {});
    let got = b.say(&mut guest, 0, "say x", no).await;
    assert!(
        got.trouble().to_string().contains("another version"),
        "{}",
        got.trouble()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn applying_waits_for_a_guest_at_work() {
    let mut b = bench();
    let mut guest = b.guest(Speaks::Acp);
    let got = b.say(&mut guest, 0, "write new.txt 1", no).await;
    let layer = got.drafts[0].layer.unwrap();
    let files = b.files.clone();
    let result = std::sync::Arc::new(std::sync::Mutex::new(None));
    let slot = result.clone();
    let started = std::sync::atomic::AtomicBool::new(false);
    let apply = move |got: &Got| {
        if got.text.contains("working") && !started.swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            let (files, slot) = (files.clone(), slot.clone());
            tokio::spawn(async move {
                let refused = files.apply(layer).await.map_err(|e| e.to_string());
                *slot.lock().unwrap() = Some(refused);
            });
        }
        false
    };
    let got = b
        .say_until(
            &mut guest,
            b.tip(),
            "say working\nsleep 4\nwrite b.txt 2",
            no,
            apply,
        )
        .await;
    assert_eq!(got.stop(), &Stop::Done);
    let refused = result.lock().unwrap().take().unwrap().unwrap_err();
    assert!(refused.contains("still running"), "{refused}");
    b.assert_untouched();
}

#[tokio::test(flavor = "multi_thread")]
async fn applying_between_prompts_does_not_lose_the_guest() {
    let mut b = bench();
    let mut guest = b.guest(Speaks::Codex);
    let got = b.say(&mut guest, 0, "write new.txt 1\nsay ok", no).await;
    let layer = got.drafts[0].layer.unwrap();
    b.files.apply(layer).await.unwrap();
    assert_eq!(
        fs::read_to_string(b.project.join("new.txt")).unwrap(),
        "1\n"
    );
    let got = b
        .say(
            &mut guest,
            b.tip(),
            "run cat new.txt; echo 2 > new.txt\ntold\nmemory",
            no,
        )
        .await;
    assert_eq!(got.stop(), &Stop::Done);
    assert!(got.ended[0].1.contains('1'));
    assert!(got.text.contains("write new.txt 1"), "{}", got.text);
    assert_eq!(b.files_at(b.tip()).await["new.txt"], "2");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_locks_the_project_loses_nothing_silently() {
    let mut b = bench();
    let mut guest = b.guest(Speaks::Acp);
    let play = "write one.txt 1\nask echo 2 > two.txt; chmod 000 .\nsay done";
    let got = b.say(&mut guest, 0, play, yes).await;
    assert_eq!(got.stop(), &Stop::Done);
    let about = |n: &&String| n.contains("right to read the project's folder");
    assert_eq!(got.notes.iter().filter(about).count(), 1, "{:?}", got.notes);
    let last = b.files_at(*got.steps.last().unwrap()).await;
    assert_eq!(last["one.txt"], "1");
    b.assert_untouched();
}
