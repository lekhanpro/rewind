//! What each key, click and slash command does.

use crate::{
    app::{ASK_ARMS, App, Armed, At, Overlay, Tone, View, ms},
    clean::one_line,
    draw::contains,
};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use rw_core::{Command, RunId};

pub(crate) const COMMANDS: &[(&str, &str)] = &[
    ("/race", "/race 3 cargo test"),
    ("/diff", "everything since the start"),
    ("/apply", "copy these files into the folder"),
    ("/unapply", "undo the last copy"),
    ("/help", "all keys"),
    ("/quit", ""),
];

impl App {
    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Command> {
        if key.kind != KeyEventKind::Release {
            self.touch();
            // The opening never costs a keystroke: it ends, and the key still counts.
            self.intro = None;
            self.key(key);
        }
        self.take_commands()
    }

    pub fn on_paste(&mut self, text: &str) -> Vec<Command> {
        self.touch();
        self.intro = None;
        if self.overlay.is_some() {
            self.close_panel();
        }
        self.editor.insert(text);
        self.take_commands()
    }

    fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let plain = !ctrl && !alt;
        if ctrl && key.code == KeyCode::Char('c') {
            return self.interrupt();
        }
        if self.overlay.is_some() && !self.panel_key(key.code, plain) {
            return;
        }
        if let Some(q) = self.asks.front() {
            let armed = q.shown.is_some_and(|s| self.now >= s + ASK_ARMS);
            let direct = plain && self.editor.is_empty();
            let yes = match key.code {
                KeyCode::Char('y' | 'Y') if alt || direct => Some(true),
                KeyCode::Char('n' | 'N') if alt || direct => Some(false),
                KeyCode::Esc if direct => Some(false),
                _ => None,
            };
            if let Some(yes) = yes {
                if armed {
                    let id = q.id;
                    self.asks.pop_front();
                    self.outbox.push(Command::Answer { id, yes });
                    self.show_ask();
                }
                return;
            }
        }
        let empty = self.editor.is_empty();
        let racing = matches!(self.view, View::Race(_));
        match key.code {
            KeyCode::Left if ctrl || alt || empty => self.sideways(false, racing && plain),
            KeyCode::Right if ctrl || alt || empty => self.sideways(true, racing && plain),
            KeyCode::Up if ctrl || alt || empty => self.change_lane(false),
            KeyCode::Down if ctrl || alt || empty => self.change_lane(true),
            KeyCode::Home if ctrl || alt || empty => self.go_to_start(),
            KeyCode::End if ctrl || alt || empty => self.go_to_end(),
            KeyCode::PageUp if shift => self.side_scroll = self.side_scroll.saturating_sub(10),
            KeyCode::PageDown if shift => self.side_scroll += 10,
            KeyCode::PageUp => self.talk_scroll += 10,
            KeyCode::PageDown => self.talk_scroll = self.talk_scroll.saturating_sub(10),
            KeyCode::Enter if alt || shift => self.editor.insert("\n"),
            KeyCode::Char('j') if ctrl => self.editor.insert("\n"),
            KeyCode::Enter => self.submit(),
            KeyCode::Esc => self.escape(),
            KeyCode::Tab => self.tab(),
            KeyCode::BackTab => self.jump_file(self.file.saturating_sub(1)),
            KeyCode::Char('r') if ctrl => self.arm_race(None),
            KeyCode::Char('g') if ctrl => self.toggle_race(),
            KeyCode::Char('o') if ctrl => {
                self.expand_all = !self.expand_all;
                self.toggled.clear();
                self.rows.clear();
            }
            KeyCode::Char('d') if ctrl => self.toggle_whole(),
            KeyCode::Char('p') if ctrl => self.editor.older(),
            KeyCode::Char('n') if ctrl => self.editor.newer(),
            KeyCode::Char('a') if alt => self.open_apply(),
            KeyCode::Char('a') if ctrl => self.editor.home(),
            KeyCode::Char('e') if ctrl => self.editor.end(),
            KeyCode::Char('w' | 'h') if ctrl => self.editor.delete_word_left(),
            KeyCode::Char('u') if ctrl => self.editor.delete_to_start(),
            KeyCode::Char('k') if ctrl => self.editor.delete_to_end(),
            KeyCode::Char('b') if alt => self.editor.word_left(),
            KeyCode::Char('f') if alt => self.editor.word_right(),
            KeyCode::Char('d') if alt => self.editor.delete_word_right(),
            KeyCode::Backspace if ctrl || alt => self.editor.delete_word_left(),
            KeyCode::Delete if ctrl || alt => self.editor.delete_word_right(),
            KeyCode::Left => self.editor.left(),
            KeyCode::Right => self.editor.right(),
            KeyCode::Up => self.editor.up(),
            KeyCode::Down => self.editor.down(),
            KeyCode::Home => self.editor.home(),
            KeyCode::End => self.editor.end(),
            KeyCode::Backspace => self.editor.backspace(),
            KeyCode::Delete => self.editor.delete(),
            KeyCode::Char(c) if plain => {
                if empty && self.shortcut(c) {
                    return;
                }
                self.editor.insert(c.encode_utf8(&mut [0; 4]));
            }
            _ => {}
        }
    }

    /// Single letters that act on an empty prompt. Since a prompt may well start with one of them, `panel_key` turns
    /// the letter back into text as soon as another one follows.
    fn shortcut(&mut self, c: char) -> bool {
        match c {
            'a' if self.layer_step().is_some() => self.open_apply(),
            'u' if self.applied.is_some() => self.open_unapply(),
            '?' => self.open_help(),
            '-' => self.zoom(true),
            '=' | '+' => self.zoom(false),
            _ => return false,
        }
        self.opened_by = Some(c);
        true
    }

    /// Whether the key should go on to its normal meaning.
    fn panel_key(&mut self, code: KeyCode, plain: bool) -> bool {
        let opened_by = self.opened_by;
        match (&mut self.overlay, code) {
            (Some(Overlay::Apply { scroll, .. }), KeyCode::Up) => {
                *scroll = scroll.saturating_sub(1)
            }
            (Some(Overlay::Apply { scroll, .. }), KeyCode::Down) => *scroll += 1,
            (Some(Overlay::Apply { scroll, .. }), KeyCode::PageUp) => {
                *scroll = scroll.saturating_sub(15)
            }
            (Some(Overlay::Apply { scroll, .. }), KeyCode::PageDown) => *scroll += 15,
            (
                Some(Overlay::Apply {
                    step,
                    plan: Some(plan),
                    sent,
                    error,
                    ..
                }),
                KeyCode::Enter,
            ) => {
                if !*sent && plan.conflicts.is_empty() && !plan.changes.is_empty() {
                    (*sent, *error) = (true, None);
                    self.outbox.push(Command::Apply { step: *step });
                }
            }
            (Some(Overlay::Apply { .. }), KeyCode::Enter) => {}
            (Some(Overlay::Unapply { id, .. }), KeyCode::Enter) => {
                self.outbox.push(Command::Unapply { id: id.clone() });
                self.close_panel();
            }
            (_, KeyCode::Char(c)) if plain => {
                let typing = !matches!(self.overlay, Some(Overlay::Help));
                self.close_panel();
                if typing {
                    let mut text: String = opened_by.into_iter().collect();
                    text.push(c);
                    self.editor.insert(&text);
                } else {
                    return !matches!(c, '?' | 'q');
                }
            }
            (_, KeyCode::Esc | KeyCode::Enter) => self.close_panel(),
            _ => {
                self.close_panel();
                return true;
            }
        }
        false
    }

    fn sideways(&mut self, right: bool, columns: bool) {
        match (self.view, columns) {
            (View::Race(id), true) => {
                let runs = self
                    .races
                    .get(&id)
                    .map(|r| r.runs.clone())
                    .unwrap_or_default();
                let here = runs
                    .iter()
                    .position(|&r| Some(r) == self.run_at())
                    .unwrap_or(0);
                let to = if right {
                    here + 1
                } else {
                    here.saturating_sub(1)
                };
                if let Some(&r) = runs.get(to) {
                    self.select_run(r);
                }
            }
            _ if right => self.forward(),
            _ => self.back(),
        }
    }

    pub(crate) fn select_run(&mut self, id: RunId) {
        if let Some(r) = self.runs.get(&id) {
            self.select(if r.active() {
                At::Live(id)
            } else {
                At::Step(r.last)
            });
        }
    }

    fn escape(&mut self) {
        if self.armed.take().is_some() {
            return;
        }
        if !self.editor.is_empty() {
            self.editor.take();
        } else if self.show_files {
            self.show_files = false;
        } else if self.whole {
            self.toggle_whole();
        } else if let View::Race(_) = self.view {
            self.toggle_race();
        } else {
            self.go_to_end();
        }
    }

    fn tab(&mut self) {
        let text = self.editor.text().to_string();
        if text.starts_with('/') && !text.contains(' ') {
            if let Some((name, _)) = COMMANDS.iter().find(|(n, _)| n.starts_with(&text)) {
                self.editor.set(&format!(
                    "{name}{}",
                    if *name == "/race" { " " } else { "" }
                ));
            }
        } else if text.is_empty() && self.tree.steps.len() <= 1 {
            self.editor.set(crate::draw::panels::EXAMPLE);
        } else if !self.hits.wide {
            self.show_files = !self.show_files;
        } else {
            let files = self
                .side_step()
                .and_then(|s| self.tree.get(s))
                .map_or(0, |s| s.changes.len());
            self.jump_file(if self.file + 1 < files {
                self.file + 1
            } else {
                0
            });
        }
    }

    pub(crate) fn jump_file(&mut self, file: usize) {
        self.file = file;
        self.side_scroll = crate::draw::side::offset_of(self, file);
    }

    fn toggle_whole(&mut self) {
        self.whole = !self.whole;
        self.show_files = self.whole && !self.hits.wide;
        (self.side_scroll, self.file) = (0, 0);
        self.settle_diff();
    }

    fn toggle_race(&mut self) {
        let last = self.races.keys().last().copied();
        self.view = match (self.view, last) {
            (View::Talk, Some(id)) => {
                let runs = &self.races[&id].runs;
                if !self.run_at().is_some_and(|r| runs.contains(&r))
                    && let Some(&r) = runs.first()
                {
                    self.select_run(r);
                }
                View::Race(id)
            }
            _ => View::Talk,
        };
    }

    fn zoom(&mut self, out: bool) {
        let now = self.tape.manual.unwrap_or(self.hits.zoom);
        let last = crate::draw::tape::ZOOMS.len();
        self.tape.manual = Some(if out {
            (now + 1).min(last)
        } else {
            now.saturating_sub(1)
        });
    }

    fn open_help(&mut self) {
        self.overlay = Some(Overlay::Help);
        self.open_panel();
    }

    fn open_apply(&mut self) {
        match self.layer_step() {
            Some(step) => {
                self.overlay = Some(Overlay::Apply {
                    step,
                    plan: None,
                    sent: false,
                    error: None,
                    scroll: 0,
                });
                self.outbox.push(Command::PlanApply { step });
                self.ask_diff(step, true);
                self.open_panel();
            }
            None => self.say(
                "Nothing to apply: no step up to here has files",
                Tone::Plain,
            ),
        }
        self.opened_by = None;
    }

    fn open_unapply(&mut self) {
        match self.applied.clone() {
            Some((step, id, files)) => {
                self.overlay = Some(Overlay::Unapply { id, step, files });
                self.open_panel();
            }
            None => self.say("Nothing has been applied", Tone::Plain),
        }
        self.opened_by = None;
    }

    fn arm_race(&mut self, to: Option<Armed>) {
        self.armed = match (to, &self.armed) {
            (Some(a), _) => Some(a),
            (None, Some(_)) => None,
            (None, None) => Some(Armed {
                lanes: 3,
                check: self.last_check.clone(),
            }),
        };
    }

    fn interrupt(&mut self) {
        if self.now < self.quit_until {
            return self.leave();
        }
        self.overlay = None;
        let mine = self
            .run_at()
            .and_then(|r| self.runs.get(&r))
            .filter(|r| r.active())
            .map(|r| (r.id, r.race));
        let stop: Vec<RunId> = self
            .live()
            .filter(|r| match mine {
                Some((id, race)) => r.id == id || (race.is_some() && r.race == race),
                None => true,
            })
            .map(|r| r.id)
            .collect();
        if stop.is_empty() && !self.editor.is_empty() {
            self.editor.take();
            return;
        }
        let what = if stop.is_empty() { "" } else { "Stopping. " };
        self.outbox
            .extend(stop.into_iter().map(|run| Command::Cancel { run }));
        self.say(format!("{what}ctrl+c again quits"), Tone::Plain);
        self.quit_until = self.now + ms(2500);
    }

    fn leave(&mut self) {
        self.quit = true;
        self.outbox.push(Command::Quit);
    }

    fn submit(&mut self) {
        let text = self.editor.text().trim().to_string();
        if let Some(head) = self.editor.text().strip_suffix('\\') {
            let head = head.to_string();
            self.editor.set(&format!("{head}\n"));
            return;
        }
        if text.is_empty() {
            if let View::Race(_) = self.view {
                self.view = View::Talk;
            }
            return;
        }
        if self.editor.text().starts_with('/') && self.slash(&text) {
            return;
        }
        if !self.ready {
            return self.say("Still starting", Tone::Plain);
        }
        let live = match self.at {
            At::Live(r) => Some(r),
            At::Step(_) => None,
        };
        if let (Some(run), None) = (live, &self.armed) {
            self.editor.take();
            let text = match self.queued.take() {
                Some((_, before)) => format!("{before}\n{text}"),
                None => text,
            };
            self.queued = Some((run, text));
            return;
        }
        self.editor.take();
        let (at, armed) = (self.anchor(), self.armed.take());
        self.sent = Some((text.clone(), armed.clone()));
        self.outbox.push(match armed {
            Some(Armed { lanes, check }) => Command::Race {
                at,
                text,
                lanes,
                check,
            },
            None => Command::Prompt { at, text },
        });
        self.view = View::Talk;
        self.whole = false;
        self.show_files = false;
    }

    /// Whether `text` was a command. An unknown one is not sent to the model: it is nearly always a typo.
    fn slash(&mut self, text: &str) -> bool {
        let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        if name.len() < 2 || !name[1..].chars().all(|c| c.is_ascii_lowercase()) {
            return false;
        }
        self.editor.take();
        match name {
            "/race" => {
                let (first, check) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
                let (lanes, check) = match first.parse::<u32>() {
                    Ok(n) => (n, check),
                    Err(_) => (3, rest),
                };
                if !(2..=6).contains(&lanes) {
                    self.say("A race takes 2 to 6 lanes", Tone::Bad);
                    self.editor.set(text);
                    return true;
                }
                let check = Some(one_line(check)).filter(|c| !c.is_empty());
                self.last_check = check.clone().or(self.last_check.take());
                self.arm_race(Some(Armed { lanes, check }));
            }
            "/diff" => self.toggle_whole(),
            "/apply" => self.open_apply(),
            "/unapply" => self.open_unapply(),
            "/help" => self.open_help(),
            "/quit" => self.leave(),
            _ => {
                self.editor.set(text);
                self.say(
                    format!("No command {name}. Start with a space to send it as text"),
                    Tone::Bad,
                );
            }
        }
        true
    }

    pub fn on_mouse(&mut self, m: MouseEvent) -> Vec<Command> {
        let (x, y) = (m.column, m.row);
        if let Some(Overlay::Apply { scroll, .. }) = &mut self.overlay {
            match m.kind {
                MouseEventKind::ScrollUp => *scroll = scroll.saturating_sub(3),
                MouseEventKind::ScrollDown => *scroll += 3,
                _ => return vec![],
            }
            self.touch();
            return vec![];
        }
        let on_tape = contains(self.hits.tape, x, y);
        let on_side = contains(self.hits.side, x, y);
        match m.kind {
            MouseEventKind::Moved | MouseEventKind::Up(_) => return vec![],
            MouseEventKind::ScrollUp if on_tape => self.back(),
            MouseEventKind::ScrollDown if on_tape => self.forward(),
            MouseEventKind::ScrollUp if on_side => {
                self.side_scroll = self.side_scroll.saturating_sub(3)
            }
            MouseEventKind::ScrollDown if on_side => self.side_scroll += 3,
            MouseEventKind::ScrollUp => self.talk_scroll += 3,
            MouseEventKind::ScrollDown => self.talk_scroll = self.talk_scroll.saturating_sub(3),
            MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Drag(MouseButton::Left)
                if on_tape =>
            {
                if let Some(at) = self.hits.step_near(x, y) {
                    self.select(at);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if self.overlay.is_some() {
                    self.close_panel();
                } else if let Some(&(_, r)) = self.hits.lanes.iter().find(|h| contains(h.0, x, y)) {
                    self.select_run(r);
                } else if let Some((_, id)) = self
                    .hits
                    .tools
                    .iter()
                    .find(|h| contains(h.0, x, y))
                    .cloned()
                {
                    if !self.toggled.remove(&id) {
                        self.toggled.insert(id);
                    }
                    self.rows.clear();
                } else if let Some(&(_, f)) = self.hits.files.iter().find(|h| contains(h.0, x, y)) {
                    self.jump_file(f);
                }
            }
            _ => return vec![],
        }
        self.intro = None;
        self.touch();
        self.take_commands()
    }
}
