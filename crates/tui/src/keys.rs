//! What each key, click and slash command does.

use crate::{
    Leave,
    app::{
        ASK_ARMS, ASK_QUIET, App, Armed, At, Confirm, Effect, Page, Ruling, Selection, Tone, ms,
    },
    bind::Does,
    clean::{fit, one_line},
    draw::contains,
    editor::Vim,
    popup::Kind,
    row::Act,
    theme::Mode,
};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use rw_buddy::Act as Pose;
use rw_core::{Command, Message, ROOT, Step, StepKind};
use std::time::Duration;

/// As many as the engine runs side by side.
pub(crate) const MOST_LANES: usize = 16;
/// Two clicks on one place within this time are a double one.
const DOUBLE: Duration = ms(400);

/// What the engine said to send the model back to work, and not the user.
fn sent_on(step: &Step) -> bool {
    step.asked().is_some_and(|t| !rw_core::by_user(t))
}

/// What a key means to a question.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Meant {
    Nothing,
    /// The answer with this number, from zero.
    Answer(usize),
    No,
}

/// What the demo answers to commands that would reach accounts or plugins. It also says where they work.
const DEMO_ONLY: &str = "Not in the demo. Start plain rewind for this";

impl App {
    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Command> {
        if key.kind != KeyEventKind::Release {
            self.wake();
            self.welcome = false;
            self.selection = None;
            if self.sits() {
                self.seat_key(key);
                return self.take_commands();
            }
            match self.keys.of(&key).cloned() {
                Some(Does::Key(other)) => self.key(other),
                Some(Does::Command(name, args)) => self.own_command(&name, &args),
                Some(Does::Nothing) => {}
                None => self.key(key),
            }
        }
        self.take_commands()
    }

    /// A command on a key of the user's own. What is being written stays.
    fn own_command(&mut self, name: &str, args: &str) {
        let free = self.page.is_none() && self.asks.is_empty() && self.confirm.is_none();
        if !free || self.desk.open {
            return;
        }
        if !self.ready {
            return self.say("The session is not open yet", Tone::Plain);
        }
        if !self.knows(name) {
            return self.say(
                format!("There is no /{}, which your key is set to", one_line(name)),
                Tone::Bad,
            );
        }
        self.close_popup();
        self.end_travel(true);
        self.command(name, args);
    }

    pub fn on_paste(&mut self, text: &str) -> Vec<Command> {
        // Like keys that mean nothing on a bar.
        if self.dial.is_some() {
            return vec![];
        }
        self.wake();
        if self.answers_in_words() {
            let text = one_line(text);
            if let Some(o) = self.asks.front_mut().and_then(|q| q.open.as_mut()) {
                o.text.get_or_insert_default().push_str(&text);
            }
        } else if self.desk.open {
            self.desk.view.paste(text);
        } else if self.sits() {
            self.seat_paste(text);
        } else if self.page.is_some() && self.asks.is_empty() && self.field_paste(text) {
            // It belongs to a comment or a search.
        } else if self.on_connect() && self.asks.is_empty() && self.confirm.is_none() {
            self.connect_paste(text);
        } else if self.on_shelf() && self.asks.is_empty() && self.confirm.is_none() {
            self.shelf_paste(text);
        } else if !self.asks.is_empty() {
            // It belongs to what is being written, and not to the question.
            self.wrote = Some(self.now);
            if self.drafts() {
                self.editor.insert(text);
            }
        } else if self.page.is_none() && self.asks.is_empty() && self.confirm.is_none() {
            self.end_travel(true);
            self.wrote = Some(self.now);
            match crate::clip::attach(text) {
                Some((text, n)) => {
                    self.editor.insert(&text);
                    let what = if n == 1 {
                        "The file goes".into()
                    } else {
                        format!("{n} files go")
                    };
                    self.say(format!("{what} along with your prompt"), Tone::Good);
                }
                None => self.editor.insert(text),
            }
            self.refresh_popup();
        }
        self.take_commands()
    }

    /// What ctrl+v found on the clipboard.
    pub fn on_clip(&mut self, clip: crate::Clip) -> Vec<Command> {
        match clip {
            crate::Clip::Text(text) => return self.on_paste(&text),
            crate::Clip::Picture(_) if self.answers_in_words() => {
                self.say("Only text can be an answer", Tone::Bad);
            }
            crate::Clip::Picture(path) => {
                self.wrote = Some(self.now);
                self.editor
                    .insert(&(crate::clip::mention(&path.to_string_lossy()) + " "));
                self.refresh_popup();
                self.say("The picture goes along with your prompt", Tone::Good);
            }
            crate::Clip::Not(why) => self.say(why, Tone::Bad),
        }
        self.take_commands()
    }

    /// What the user wrote in their own editor.
    pub fn edited(&mut self, result: Result<String, String>) {
        match result {
            Ok(text) => {
                self.editor.set(text.strip_suffix('\n').unwrap_or(&text));
                self.refresh_popup();
            }
            Err(why) => self.say(why, Tone::Bad),
        }
    }

    fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let plain = !ctrl && !alt;
        if ctrl && key.code == KeyCode::Char('c') {
            return if self.desk.open {
                self.close_crew()
            } else {
                self.interrupt()
            };
        }
        if ctrl && key.code == KeyCode::Char('v') && self.answers_in_words() {
            return self.effects.push(Effect::Clipboard);
        }
        if self.desk.open {
            return if self.outside_ask() {
                self.question_key(key.code, plain)
            } else {
                self.crew_key(key)
            };
        }
        if self.strip_key(key) {
            return;
        }
        if ctrl && key.code == KeyCode::Char('d') && self.editor.is_empty() {
            return self.interrupt();
        }
        // A question comes before everything else that is open.
        if self.asks.front().is_some() {
            return self.question_key(key.code, plain);
        }
        if self.confirm.is_some() {
            return self.confirm_key(key.code, plain);
        }
        if plain && matches!(key.code, KeyCode::Char(_)) && !self.drafts() {
            self.wrote = Some(self.now);
        }
        if matches!(self.page, Some(Page::Pets)) {
            return self.pets_key(key.code);
        }
        if self.on_connect() {
            return self.connect_key(key);
        }
        if self.on_shelf() {
            return self.shelf_key(key);
        }
        if self.page.is_some() {
            return self.page_key(key.code, ctrl);
        }
        if std::mem::take(&mut self.chord) && (ctrl || plain) && key.code == KeyCode::Char('e') {
            return self.effects.push(Effect::Edit(self.editor.text()));
        }
        if ctrl {
            match key.code {
                KeyCode::Char('v') => {
                    self.end_travel(true);
                    return self.effects.push(Effect::Clipboard);
                }
                KeyCode::Char('z') => return self.effects.push(Effect::Suspend),
                // In the list of programs it stops one, and in that of sessions it deletes one.
                KeyCode::Char('x')
                    if self
                        .popup
                        .as_ref()
                        .is_none_or(|p| !matches!(p.kind, Kind::Jobs | Kind::Session)) =>
                {
                    self.chord = true;
                    return self.say("ctrl+e now opens your editor", Tone::Plain);
                }
                KeyCode::Char('f') if self.talk.total > 0 && !self.at_home() => {
                    self.end_travel(true);
                    return self.choose(Kind::Find);
                }
                KeyCode::Char('o') => {
                    self.detail = !self.detail;
                    self.toggled.clear();
                    self.say(
                        if self.detail {
                            "Showing everything"
                        } else {
                            "Showing the short version"
                        },
                        Tone::Plain,
                    );
                    return self.changed();
                }
                KeyCode::Char('t') => {
                    self.tape_open = !self.tape_open;
                    self.moving(ms(220));
                    return;
                }
                KeyCode::Char('g') if self.race_view.is_some() => {
                    self.columns = !self.columns;
                    if self.columns && self.hits.width < 120 {
                        self.say("Columns need a window of 120 or wider", Tone::Plain);
                    }
                    return self.changed();
                }
                KeyCode::Char('g') if self.at_home() && self.theme_id().is_some() => {
                    self.look.gallery = !self.look.gallery;
                    if self.old_look.is_none() {
                        self.effects.push(Effect::Keep(self.look.clone()));
                    }
                    return self.apply_look();
                }
                KeyCode::Char('g') => return self.effects.push(Effect::Edit(self.editor.text())),
                KeyCode::Char('s') if self.popup.is_none() => return self.stash(),
                _ => {}
            }
        }
        if self.travel.is_some() && self.travel_key(key.code, plain) {
            return;
        }
        if self.dial_key(key.code, ctrl) {
            return;
        }
        if self.popup.is_some() && self.popup_key(key.code, ctrl) {
            return;
        }
        if self.editor.vim == Vim::Normal
            && plain
            && let KeyCode::Char(c) = key.code
        {
            if !self.editor.vim_key(c) && c == '/' && self.editor.is_empty() {
                self.editor.vim = Vim::Insert;
                self.editor.insert("/");
                self.refresh_popup();
            }
            return;
        }
        let empty = self.editor.is_empty();
        match key.code {
            KeyCode::Esc => return self.escape(),
            KeyCode::BackTab => self.next_work(),
            KeyCode::Tab if empty && self.tree.steps.len() <= 1 => {
                if let Some(e) = self.example.clone() {
                    self.editor.set(&e);
                }
            }
            KeyCode::Enter if alt || shift || ctrl => self.editor.insert("\n"),
            // For terminals that cannot tell shift+enter from enter.
            KeyCode::Enter
                if self.editor.before_cursor().ends_with('\\')
                    && self.editor.vim != Vim::Normal =>
            {
                self.editor.replace_before(1, "\n");
            }
            KeyCode::Char('j') if ctrl => self.editor.insert("\n"),
            KeyCode::Enter if empty && self.has_plan() => return self.dial_build(),
            KeyCode::Enter => return self.submit(),
            KeyCode::PageUp => return self.talk.page(-1, self.now),
            KeyCode::PageDown => return self.talk.page(1, self.now),
            KeyCode::Up if shift => return self.talk.scroll_by(-1, self.now),
            KeyCode::Down if shift => return self.talk.scroll_by(1, self.now),
            KeyCode::Home if ctrl => return self.talk.go_to_top(self.now),
            KeyCode::End if ctrl => return self.talk.follow(),
            KeyCode::Up if empty && !self.queued.is_empty() => {
                let text = self.queued.pop().unwrap_or_default();
                self.editor.set(&text);
                self.say("Taken back out of the queue", Tone::Plain);
            }
            KeyCode::Up => self.editor.up(),
            KeyCode::Down => self.editor.down(),
            KeyCode::Left if empty && plain => {
                if self.tree.steps.len() > 1 || self.live().next().is_some() {
                    self.enter_travel();
                    self.back();
                }
                return;
            }
            KeyCode::Left if ctrl || alt => self.editor.word_left(),
            KeyCode::Right if ctrl || alt => self.editor.word_right(),
            KeyCode::Left => self.editor.left(),
            KeyCode::Right => self.editor.right(),
            KeyCode::Home => self.editor.home(),
            KeyCode::End => self.editor.end(),
            KeyCode::Backspace if ctrl || alt => self.editor.delete_word_left(),
            KeyCode::Backspace if empty && self.armed.is_some() => self.armed = None,
            KeyCode::Backspace => {
                self.wrote = Some(self.now);
                self.editor.backspace();
            }
            KeyCode::Delete if ctrl || alt => self.editor.delete_word_right(),
            KeyCode::Delete => self.editor.delete(),
            KeyCode::Char(c) if ctrl => match c {
                'a' => self.editor.home(),
                'e' => self.editor.end(),
                'b' => self.editor.left(),
                'f' => self.editor.right(),
                'w' => self.editor.delete_word_left(),
                'u' => self.editor.delete_to_start(),
                'k' => self.editor.delete_to_end(),
                'y' => self.editor.paste_yank(),
                // What terminals make of ctrl+_ and ctrl+/, the undo of a shell.
                '_' | '/' | '-' | '7' => self.editor.undo(),
                'd' => self.editor.delete(),
                'p' => self.editor.older(),
                'n' => self.editor.newer(),
                'h' => self.editor.backspace(),
                'l' => self.talk.follow(),
                'r' => return self.choose(Kind::History),
                _ => return,
            },
            KeyCode::Char(c @ '1'..='9') if alt => return self.watch_lane(c as u32 - '1' as u32),
            KeyCode::Char(c) if alt => match c {
                'b' => self.editor.word_left(),
                'f' => self.editor.word_right(),
                'd' => self.editor.delete_word_right(),
                _ => return,
            },
            KeyCode::Char('?') if empty => return self.open_page(Page::Help),
            KeyCode::Char(c) => {
                // A command after /undo is meant to stand alone. ctrl+_ brings the prompt back.
                if c == '/'
                    && self
                        .undone
                        .take()
                        .is_some_and(|text| text == self.editor.text())
                {
                    self.editor.set("");
                }
                self.wrote = Some(self.now);
                self.editor.insert(c.encode_utf8(&mut [0; 4]));
            }
            _ => return,
        }
        self.refresh_popup();
    }

    fn interrupt(&mut self) {
        if self.now < self.quit_until {
            self.outbox.push(Command::Quit);
            self.quit = true;
            return;
        }
        // Longer when there is something to read first.
        let left = self.unapplied();
        self.quit_until = self.now + ms(if left > 0 { 4000 } else { 2500 });
        if self.popup.is_some() {
            self.close_popup();
        }
        let stopped = self.stop();
        let word = if stopped {
            "Stopping. "
        } else if !self.editor.is_empty() {
            let text = self.editor.take();
            // Nothing is lost: up brings it back.
            drop(text);
            ""
        } else {
            ""
        };
        let rest = match left {
            0 => "",
            1 => "1 changed file is not in your folder yet. ",
            n => &format!("{n} changed files are not in your folder yet. "),
        };
        self.say(format!("{word}{rest}ctrl+c again leaves"), Tone::Plain);
    }

    /// Stop what is being watched. False when nothing runs there.
    fn stop(&mut self) -> bool {
        let runs: Vec<_> = match (self.race_view, self.at) {
            (Some(r), _) => self.races.get(&r).map_or(vec![], |r| r.runs.clone()),
            (_, At::Live(r)) => vec![r],
            _ => vec![],
        };
        let runs: Vec<_> = runs
            .into_iter()
            .filter(|r| self.runs.get(r).is_some_and(|r| r.active()))
            .collect();
        self.outbox
            .extend(runs.iter().map(|&run| Command::Cancel { run }));
        !runs.is_empty()
    }

    fn escape(&mut self) {
        if self.editor.vim == Vim::Insert && !self.editor.is_empty() {
            self.editor.vim = Vim::Normal;
            self.editor.left();
            return;
        }
        let runs = match (self.race_view, self.at) {
            (Some(race), _) => self.races.get(&race).is_some_and(|r| r.over.is_none()),
            (_, At::Live(run)) => self.runs.get(&run).is_some_and(|r| r.active()),
            _ => false,
        };
        // The status line says that esc stops what runs, wherever the view is.
        if self.talk.away() && !runs {
            return self.talk.follow();
        }
        // From one lane back to the whole race.
        if self.race_view.is_none()
            && let At::Live(r) = self.at
            && let Some(race) = self.runs.get(&r).and_then(|r| r.race)
        {
            self.race_view = Some(race);
            return self.changed();
        }
        if self.stop() {
            return self.say("Stopping", Tone::Plain);
        }
        if self.looping.is_some() {
            return self.command("loop", "off");
        }
        if self.armed.take().is_some() {
            return;
        }
        if self.now < self.esc_until {
            self.esc_until = ms(0);
            self.notice = None;
            self.enter_travel();
        } else if self.tree.steps.len() > 1 {
            self.esc_until = self.now + ms(1500);
            self.say("esc again goes back in time", Tone::Plain);
        }
    }

    fn watch_lane(&mut self, lane: u32) {
        let race = self.race_view.or_else(|| {
            self.run_at()
                .and_then(|r| self.runs.get(&r))
                .and_then(|r| r.race)
        });
        let run = race
            .and_then(|r| self.races.get(&r))
            .and_then(|r| r.runs.get(lane as usize))
            .copied();
        if let Some(run) = run {
            self.open_lane(run);
        }
    }

    fn open_lane(&mut self, run: u32) {
        let Some(r) = self.runs.get(&run) else { return };
        let at = if r.active() {
            At::Live(run)
        } else {
            At::Step(r.last)
        };
        self.race_view = None;
        self.select(at);
    }

    // ------------------------------------------------------------ in place of the composer

    /// Whether what is typed while a question stands belongs to the composer. On the screens for accounts and plugins it
    /// may be a key or a password, which must not show up anywhere else.
    pub(crate) fn drafts(&self) -> bool {
        !self.desk.open && !matches!(self.page, Some(Page::Connect(_) | Page::Shelf(_)))
    }

    /// Whether the question in front is being answered in words, or would be with the next letter.
    fn answers_in_words(&mut self) -> bool {
        if self.desk.open && !self.outside_ask() {
            return false;
        }
        let writing = self.wrote.is_some_and(|t| self.now < t + ASK_QUIET);
        let busy = writing || self.drafts() && !self.editor.is_empty();
        let Some(q) = self.asks.front() else {
            return false;
        };
        let armed = q.shown.is_some_and(|s| self.now >= s + ASK_ARMS);
        let open = q.open.as_ref();
        open.is_some_and(|o| o.text.is_some() || o.choices.is_empty() && armed && !busy)
    }

    /// Never further than what is shown at once, or lines would go by unread.
    fn ask_step(&self) -> usize {
        self.hits.ask_rows.clamp(1, 4)
    }

    /// What a key means to a question with `n` answers. An answer is marked first, by an arrow or its number, and only
    /// enter gives it. Letters are never one: they belong to what the user is writing, and are kept there.
    fn answer_key(
        &mut self,
        code: KeyCode,
        plain: bool,
        n: usize,
        shown: Option<Duration>,
    ) -> Meant {
        let now = self.now;
        // Someone who was typing when it appeared did not mean it.
        let armed = shown.is_some_and(|s| now >= s + ASK_ARMS);
        let writing = self.wrote.is_some_and(|t| now < t + ASK_QUIET);
        let writes = self.drafts();
        let busy = writing || writes && !self.editor.is_empty();
        let more = self.hits.ask_more;
        match code {
            KeyCode::Char(' ') if more && !busy => self.ask_scroll += self.ask_step(),
            KeyCode::Char(' ') if !busy && self.unfold() => {}
            KeyCode::Char(c) if plain => {
                let digit = c
                    .to_digit(10)
                    .map(|d| d as usize)
                    .filter(|d| (1..=n).contains(d));
                if let Some(d) = digit.filter(|_| !busy) {
                    (self.mark, self.digit) = (Some(d - 1), Some(c));
                    return Meant::Nothing;
                }
                // A number may have been the first word of the sentence.
                let first = self.digit.take();
                self.mark = None;
                self.wrote = Some(now);
                if writes {
                    first
                        .into_iter()
                        .chain([c])
                        .for_each(|c| self.editor.insert(c.encode_utf8(&mut [0; 4])));
                }
            }
            KeyCode::Backspace if self.digit.take().is_some() => self.mark = None,
            KeyCode::Backspace if writes && !self.editor.is_empty() => {
                self.wrote = Some(now);
                self.mark = None;
                self.editor.backspace();
            }
            KeyCode::PageUp => self.ask_scroll = self.ask_scroll.saturating_sub(self.ask_step()),
            KeyCode::PageDown if !more && self.unfold() => {}
            KeyCode::PageDown if more => self.ask_scroll += self.ask_step(),
            KeyCode::Enter if !armed => (self.mark, self.digit) = (None, None),
            _ if !armed => {}
            KeyCode::Esc => return Meant::No,
            KeyCode::Up if more => {
                self.ask_scroll = self.ask_scroll.saturating_sub(self.ask_step())
            }
            KeyCode::Down if more => self.ask_scroll += self.ask_step(),
            KeyCode::Down | KeyCode::Tab => {
                self.mark = Some(self.mark.map_or(0, |m| (m + 1) % n));
                self.digit = None;
            }
            // Up and enter also bring back and send the last prompt, so that must never agree to anything.
            KeyCode::Up | KeyCode::BackTab => {
                self.mark = Some(self.mark.map_or(n - 1, |m| (m + n - 1) % n));
                self.digit = None;
            }
            KeyCode::Enter => match self.mark.take() {
                Some(m) => {
                    self.digit = None;
                    return Meant::Answer(m);
                }
                None if writing => self.wrote = Some(now),
                None => self.say("↑ ↓ marks an answer, enter gives it", Tone::Plain),
            },
            _ => {}
        }
        Meant::Nothing
    }

    /// Shows what else there is to know about the question, a few lines at a time. False when there is nothing.
    fn unfold(&mut self) -> bool {
        let Some(q) = self.asks.front_mut().filter(|q| !q.more.is_empty()) else {
            return false;
        };
        if std::mem::replace(&mut q.unfolded, true) {
            self.ask_scroll += self.ask_step();
        }
        true
    }

    fn question_key(&mut self, code: KeyCode, plain: bool) {
        let Some(q) = self.asks.front() else { return };
        let (id, shown, always) = (q.id, q.shown, q.always.is_some());
        let command = if q.open.is_some() {
            self.open_key(code, plain)
        } else {
            let meant = self.answer_key(code, plain, 2 + always as usize, shown);
            // Nobody agrees to something they were not shown to the end.
            // The no is the last one, after both ways to agree.
            let no = 1 + always as usize;
            if self.hits.ask_more && matches!(meant, Meant::Answer(i) if i < no) {
                self.ask_scroll += self.ask_step();
                return;
            }
            match meant {
                Meant::Nothing => None,
                Meant::Answer(0) => Some(Command::Answer { id, yes: true }),
                Meant::Answer(1) if always => Some(Command::AnswerAlways { id }),
                Meant::Answer(_) | Meant::No => {
                    self.acts(Pose::Block, ms(2200));
                    Some(Command::Answer { id, yes: false })
                }
            }
        };
        let Some(command) = command else { return };
        self.asks.pop_front();
        self.desk.answered(self.now, id);
        self.outbox.push(command);
        self.moving(ms(200));
        self.show_ask();
    }

    /// The keys of a question that wants one of several answers, or words. None: nothing is decided yet.
    fn open_key(&mut self, code: KeyCode, plain: bool) -> Option<Command> {
        let (now, drafts, step) = (self.now, self.drafts(), self.ask_step());
        let q = self.asks.front_mut()?;
        let (id, shown) = (q.id, q.shown);
        let o = q.open.as_mut()?;
        let n = o.choices.len();
        if let Some(text) = &mut o.text {
            match code {
                KeyCode::Char(c) if plain => text.push(c),
                KeyCode::Char('u') => text.clear(),
                KeyCode::Backspace => drop(text.pop()),
                KeyCode::Enter if !text.trim().is_empty() => {
                    return Some(Command::Reply {
                        id,
                        said: vec![text.trim().into()],
                    });
                }
                KeyCode::Esc if n == 0 => return Some(Command::Answer { id, yes: false }),
                KeyCode::Esc => o.text = None,
                KeyCode::PageUp => self.ask_scroll = self.ask_scroll.saturating_sub(step),
                KeyCode::PageDown => self.ask_scroll += step,
                _ => {}
            }
            return None;
        }
        let writing = self.wrote.is_some_and(|t| now < t + ASK_QUIET);
        let busy = writing || drafts && !self.editor.is_empty();
        let armed = shown.is_some_and(|s| now >= s + ASK_ARMS);
        // Without choices the first letter begins the answer, unless something else is being written.
        if let (0, KeyCode::Char(c), true) = (n, code, plain && !busy && armed) {
            o.text = Some(c.into());
            return None;
        }
        let several = o.several;
        let marked = self.mark.filter(|&m| m < n);
        let pick = match code {
            KeyCode::Char(' ') if !busy => marked,
            KeyCode::Char(c) if plain && !busy => c
                .to_digit(10)
                .map(|d| d as usize)
                .filter(|d| (1..=n).contains(d))
                .map(|d| d - 1),
            _ => None,
        };
        if let Some(i) = pick.filter(|_| several) {
            match o.picked.iter().position(|p| *p == i) {
                Some(at) => drop(o.picked.remove(at)),
                None => o.picked.push(i),
            }
            (self.mark, self.digit) = (Some(i), None);
            return None;
        }
        let other = (o.typed || n == 0) as usize;
        match self.answer_key(code, plain, n + other, shown) {
            Meant::Nothing => None,
            Meant::No => Some(Command::Answer { id, yes: false }),
            Meant::Answer(i) => {
                let o = self.asks.front_mut()?.open.as_mut()?;
                if i >= n {
                    o.text = Some(String::new());
                    return None;
                }
                let mut picked = std::mem::take(&mut o.picked);
                if picked.is_empty() {
                    picked.push(i);
                }
                picked.sort_unstable();
                let said = picked.iter().map(|&n| o.choices[n].label.clone()).collect();
                Some(Command::Reply { id, said })
            }
        }
    }

    fn confirm_key(&mut self, code: KeyCode, plain: bool) {
        self.hits.ask_more = false;
        let yes = match self.answer_key(code, plain, 2, Some(self.asked_at)) {
            Meant::Nothing => return,
            Meant::Answer(i) => i == 0,
            Meant::No => false,
        };
        let Some(c) = self.confirm.take() else { return };
        self.moving(ms(200));
        match c {
            Confirm::Unapply { id, .. } if yes => self.outbox.push(Command::Unapply { id }),
            Confirm::Restore { id, .. } if yes => self.outbox.push(Command::Restore { id }),
            Confirm::Restore { .. } => self.say(
                "Left as it is. Nothing can be applied until those files are put back",
                Tone::Bad,
            ),
            Confirm::Unapply { .. } => {}
            Confirm::Delete { id, .. } => {
                if yes && let Some(at) = self.sessions.iter().position(|s| s.id == id) {
                    self.going.push((at, self.sessions.remove(at)));
                    self.effects.push(Effect::DeleteSession(id));
                }
                // Where the user was, for the next one.
                if !self.sessions.is_empty() {
                    self.choose(Kind::Session);
                }
            }
        }
    }

    /// The marked session is to go, if the user says so once more.
    fn ask_delete(&mut self) {
        let marked = self.popup.as_ref().and_then(|p| p.list.get(p.at));
        let Some((id, title)) = marked.map(|p| (p.value.clone(), p.label.clone())) else {
            return;
        };
        if self.host.is_none() || !self.can_switch {
            return self.say("Sessions cannot be deleted here", Tone::Plain);
        }
        self.close_popup();
        self.confirm = Some(Confirm::Delete { id, title });
        self.ask_anew();
        self.notice = None;
        self.moving(ms(200));
    }

    fn page_key(&mut self, code: KeyCode, ctrl: bool) {
        if let Some(Page::Review {
            picking: Some(_), ..
        }) = self.page
        {
            return self.choose_files(code);
        }
        if self.reading_key(code, ctrl) {
            return;
        }
        let room = (self.hits.text.height as usize).saturating_sub(2).max(1);
        let bottom = usize::MAX / 2;
        let answers = self.rulings();
        let asks = !answers.is_empty();
        match code {
            KeyCode::Down | KeyCode::Tab | KeyCode::Right if asks => {
                self.mark = Some(self.mark.map_or(0, |m| (m + 1) % answers.len()));
            }
            KeyCode::Up | KeyCode::BackTab | KeyCode::Left if asks => {
                self.mark = Some(self.mark.map_or(answers.len() - 1, |m| {
                    (m + answers.len() - 1) % answers.len()
                }));
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.page_scroll = self.page_scroll.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Char('j') => self.page_scroll += 1,
            KeyCode::PageUp | KeyCode::Char('b') => {
                self.page_scroll = self.page_scroll.saturating_sub(room);
            }
            KeyCode::PageDown | KeyCode::Char(' ' | 'f') => self.page_scroll += room,
            KeyCode::Home | KeyCode::Char('g') => self.page_scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.page_scroll = bottom,
            KeyCode::Char('a') if matches!(self.page, Some(Page::Diff { .. })) => {
                if let Some(Page::Diff { step }) = self.page {
                    self.review(step);
                }
            }
            KeyCode::Char(c @ '1'..='9')
                if !ctrl && (c as usize - '1' as usize) < answers.len() =>
            {
                self.mark = Some(c as usize - '1' as usize);
            }
            // That was meant for what stood there before.
            KeyCode::Enter if self.now < self.asked_at + ASK_ARMS => self.mark = None,
            KeyCode::Enter => match self.mark.take().and_then(|m| answers.get(m)).map(|a| a.0) {
                Some(Ruling::Apply) => self.agree(),
                Some(Ruling::Commits) => self.agree_commits(false),
                Some(Ruling::Refs) => self.agree_commits(true),
                Some(Ruling::Choose) => {
                    if let Some(Page::Review { picking, .. }) = &mut self.page {
                        *picking = Some(0);
                    }
                    self.page_scroll = 0;
                    self.changed();
                }
                Some(Ruling::No) => self.close_page(),
                None => {}
            },
            // The next command, note, shell line or file can be typed at once.
            KeyCode::Char('/' | '#' | '!' | '@')
                if !ctrl
                    && matches!(
                        self.page,
                        Some(Page::Report { .. } | Page::Aside(_) | Page::Usage | Page::Memory(_))
                    ) =>
            {
                self.close_page();
                self.key(KeyEvent::new(code, KeyModifiers::NONE));
            }
            KeyCode::Esc | KeyCode::Char('q') => self.close_page(),
            _ => {}
        }
    }

    /// Which files of the review are to be applied.
    fn choose_files(&mut self, code: KeyCode) {
        let room = (self.hits.text.height as usize).saturating_sub(4).max(1);
        let Some(Page::Review {
            plan: Some(p),
            out,
            picking,
            ..
        }) = &mut self.page
        else {
            return;
        };
        let n = p.changes.len();
        let Some(at) = picking.filter(|_| n > 0) else {
            return;
        };
        let free = |i: &usize| !p.conflicts.contains(&p.changes[*i].path);
        match code {
            KeyCode::Up | KeyCode::Char('k') => *picking = Some(at.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => *picking = Some((at + 1).min(n - 1)),
            KeyCode::PageUp => *picking = Some(at.saturating_sub(room)),
            KeyCode::PageDown => *picking = Some((at + room).min(n - 1)),
            KeyCode::Char(' ' | 'x') if free(&at) => {
                if !out.remove(&at) {
                    out.insert(at);
                }
            }
            KeyCode::Char('a') => {
                let all: std::collections::HashSet<usize> = (0..n).filter(free).collect();
                *out = if out.is_empty() {
                    all
                } else {
                    Default::default()
                };
            }
            KeyCode::Enter | KeyCode::Esc => *picking = None,
            _ => return,
        }
        match picking {
            // The marked one stays in view. Two rows stand above the first.
            Some(at) => {
                self.page_scroll = self.page_scroll.clamp((*at + 3).saturating_sub(room), *at)
            }
            None => {
                self.page_scroll = 0;
                self.ask_anew();
            }
        }
        self.changed();
    }

    /// Yes to the review.
    fn agree(&mut self) {
        // As words of a line, where a space and a quote need a backslash. An @ in front would be taken off.
        let name = |c: &rw_core::Change| {
            let shown = c.path.to_string_lossy();
            let odd = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\');
            let quoted = shown.chars().fold(
                String::new(),
                |s, c| if odd(c) { s + "\\" } else { s } + &c.to_string(),
            );
            if quoted.starts_with('@') {
                format!("./{quoted}")
            } else {
                quoted
            }
        };
        let names = self
            .wanted_files()
            .into_iter()
            .map(name)
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(Page::Review {
            step,
            plan: Some(p),
            sent,
            out,
            ..
        }) = &mut self.page
            && !*sent
            && !names.is_empty()
        {
            *sent = true;
            self.outbox
                .push(match out.is_empty() && p.conflicts.is_empty() {
                    true => Command::Apply { step: *step },
                    false => Command::Action {
                        at: *step,
                        name: "apply-only".into(),
                        args: names,
                    },
                });
        }
    }

    /// True when the key is used up.
    fn travel_key(&mut self, code: KeyCode, plain: bool) -> bool {
        match code {
            KeyCode::Left => self.back(),
            KeyCode::Right => self.forward(),
            KeyCode::Up => self.change_lane(false),
            KeyCode::Down => self.change_lane(true),
            KeyCode::Home => self.go_to_start(),
            KeyCode::End => self.go_to_end(),
            KeyCode::PageUp => self.talk.page(-1, self.now),
            KeyCode::PageDown => self.talk.page(1, self.now),
            KeyCode::Enter => {
                self.end_travel(true);
                if self.forks() {
                    self.say("Your next prompt starts a new branch here", Tone::Plain);
                }
            }
            KeyCode::Esc => self.end_travel(false),
            // The tape is still there when it closes.
            KeyCode::Char('?') if plain => self.open_page(Page::Help),
            KeyCode::Char('+' | '=') => self.zoom(-1),
            KeyCode::Char('-') => self.zoom(1),
            KeyCode::Char('a') if plain => self.command("apply", ""),
            KeyCode::Char('d') if plain => self.command("diff", ""),
            KeyCode::Char('c') if plain => match self.last_check.clone() {
                Some(line) => self.command("check", &line),
                None => {
                    self.end_travel(true);
                    self.editor.set("/check ");
                }
            },
            // Anything else is the start of a prompt, from here.
            KeyCode::Char(_) if plain => {
                self.end_travel(true);
                return false;
            }
            _ => {}
        }
        true
    }

    fn zoom(&mut self, by: isize) {
        let n = crate::draw::tape::ZOOMS.len() as isize;
        let to = (self.hits.zoom as isize + by).clamp(0, n);
        self.tape.manual = Some(to as usize);
        self.touch();
    }

    fn popup_key(&mut self, code: KeyCode, ctrl: bool) -> bool {
        let kind = self.popup.as_ref().map(|p| p.kind);
        let themes = kind == Some(Kind::Theme);
        match code {
            KeyCode::Left | KeyCode::Char('-') if kind == Some(Kind::Race) => {
                self.more_lanes(false)
            }
            KeyCode::Right | KeyCode::Char('+' | '=') if kind == Some(Kind::Race) => {
                self.more_lanes(true)
            }
            // That is the prompt already.
            KeyCode::Char(_) if kind == Some(Kind::Race) && !ctrl => {
                self.close_popup();
                return false;
            }
            KeyCode::Left | KeyCode::Right if themes && self.editor.is_empty() => {
                const ALL: [Mode; 3] = [Mode::Auto, Mode::Dark, Mode::Light];
                let now = ALL
                    .iter()
                    .position(|m| *m == self.look.version)
                    .unwrap_or(0);
                self.look.version = ALL[(now + if code == KeyCode::Left { 2 } else { 1 }) % 3];
                self.apply_look();
            }
            KeyCode::Left if self.tune(-1) => {}
            KeyCode::Right if self.tune(1) => {}
            KeyCode::Delete if kind == Some(Kind::Jobs) => self.stop_job(),
            KeyCode::Char('x') if ctrl && kind == Some(Kind::Jobs) => self.stop_job(),
            KeyCode::Char('x') if ctrl && kind == Some(Kind::Session) => self.ask_delete(),
            KeyCode::Up => self.popup_move(-1),
            KeyCode::Down => self.popup_move(1),
            KeyCode::Char('p') if ctrl => self.popup_move(-1),
            KeyCode::Char('n') if ctrl => self.popup_move(1),
            KeyCode::Char('r') if ctrl => self.popup_move(1),
            KeyCode::PageUp => self.popup_move(-5),
            KeyCode::PageDown => self.popup_move(5),
            KeyCode::Esc => {
                let word = self.popup.as_ref().is_some_and(|p| p.draft.is_none());
                self.close_popup();
                // The word stays; only the list goes.
                if word && self.editor.raw() == "/" {
                    self.editor.set("");
                }
                match kind {
                    Some(Kind::Race) => self.armed = None,
                    Some(Kind::Runner) => self.race_list(self.lane + 1),
                    Some(Kind::Find) => self.talk.follow(),
                    _ => {}
                }
            }
            // No model has that name. What was typed stays, to be corrected.
            KeyCode::Tab | KeyCode::Enter
                if self.popup.as_ref().is_some_and(|p| {
                    matches!(p.kind, Kind::Model | Kind::Runner) && p.list.is_empty()
                }) => {}
            KeyCode::Tab => self.pick(false),
            // What was typed runs, not what is only similar to it.
            KeyCode::Enter
                if self
                    .popup
                    .as_ref()
                    .is_some_and(|p| p.kind == Kind::Shell && !p.moved) =>
            {
                self.popup = None;
                return false;
            }
            KeyCode::Enter => self.pick(true),
            _ => return false,
        }
        true
    }

    /// Take the marked line of the list. `go` runs it if it needs nothing more.
    pub(crate) fn pick(&mut self, go: bool) {
        let Some(p) = self.popup.take() else { return };
        self.wrote = None;
        self.moving(ms(120));
        let Some(pick) = p.list.get(p.at).cloned() else {
            self.end_theme(false);
            if let Some(d) = p.draft {
                self.editor.set(&d);
            }
            return;
        };
        let word = |c: char| {
            let b = self.editor.before_cursor();
            b.len() - b.rfind(c).unwrap_or(0)
        };
        match p.kind {
            Kind::Command => {
                let n = word('/');
                if go && !pick.args.starts_with('<') {
                    self.editor.take();
                    return self.command(&pick.value, "");
                }
                self.editor.replace_before(n, &format!("/{} ", pick.value));
            }
            Kind::File => {
                let n = word('@');
                self.editor.replace_before(n, &format!("@{} ", pick.value));
            }
            Kind::Shell => self.editor.set(&format!("!{}", pick.value)),
            Kind::History => self.editor.set(&pick.value),
            Kind::Model if p.tuning.tuned => {
                self.editor.set(p.draft.as_deref().unwrap_or(""));
                let host = self.host.as_ref();
                let levels = host.map_or(vec![], |h| h.efforts(Some(&pick.value)));
                let level = p
                    .tuning
                    .effort
                    .checked_sub(1)
                    .and_then(|i| levels.get(i).cloned());
                self.wants_model = Some(pick.value.clone());
                self.outbox.push(Command::SetModel {
                    model: Some(pick.value),
                    effort: Some(level.unwrap_or("default".into())),
                });
            }
            kind => {
                self.editor.set(p.draft.as_deref().unwrap_or(""));
                self.chosen(kind, &pick.value);
            }
        }
    }

    pub(crate) fn chosen(&mut self, kind: Kind, value: &str) {
        match kind {
            Kind::Theme => {
                self.old_look.get_or_insert(self.look.clone());
                self.look.theme = value.into();
                self.end_theme(true);
            }
            Kind::Fallback => self.fall_back(value),
            Kind::Helpers => self.set_helper(value),
            Kind::Model => {
                self.wants_model = Some(value.into());
                self.outbox.push(Command::SetModel {
                    model: Some(value.into()),
                    effort: None,
                });
            }
            Kind::Jobs => self.open_job(value),
            Kind::Effort => self.outbox.push(Command::SetModel {
                model: None,
                effort: Some(value.into()),
            }),
            Kind::Race => match value.parse::<usize>() {
                Ok(lane) => {
                    self.lane = lane;
                    self.choose(Kind::Runner);
                }
                // The command as it would be typed, to write the check behind it.
                Err(_) if value == "check" => {
                    let a = self.armed.as_ref();
                    let (n, check) = a.map_or((3, ""), |a| {
                        (a.lanes.len(), a.check.as_deref().unwrap_or(""))
                    });
                    self.editor.set(&format!("/race {n} {check}"));
                    self.say(
                        "Write the command that says which lane is right",
                        Tone::Plain,
                    );
                }
                Err(_) => {}
            },
            Kind::Runner => {
                let lane = self.lane;
                if let Some(l) = self.armed.as_mut().and_then(|a| a.lanes.get_mut(lane)) {
                    *l = Some(value.to_string()).filter(|v| !v.is_empty());
                }
                // The next lane is the likely next thing to choose.
                self.race_list(lane + 2);
            }
            Kind::Session if self.can_switch => {
                self.leave = Leave::Open(value.into());
                self.outbox.push(Command::Quit);
                self.quit = true;
            }
            Kind::Session => {
                let how = format!("{} --session {value}", self.name);
                self.effects.push(Effect::Copy(how.clone()));
                self.say(format!("Copied: {how}"), Tone::Good);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ sending

    pub(crate) fn submit(&mut self) {
        // Whoever sends it has finished writing, and may answer what it brings up.
        self.wrote = None;
        let text = self.editor.text();
        let line = text.trim();
        if line.is_empty() {
            // Enter once more passes the newest of what waits into the run that is going.
            let run = if self.race_view.is_some() {
                None
            } else {
                Some(self.at)
            };
            if let Some(At::Live(run)) = run
                && let Some(text) = self.queued.pop()
            {
                self.passed.push((run, text.clone()));
                self.outbox.push(Command::Steer { run, text });
                self.moving(ms(160));
            } else {
                self.retry_now();
            }
            return;
        }
        if !self.ready {
            self.hasty = Some(text);
            return self.say("Goes out as soon as the session is open", Tone::Plain);
        }
        if let Some(rest) = line.strip_prefix('/')
            && let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""))
            && !name.is_empty()
            && !name.contains('/')
        {
            if self.knows(name) {
                self.editor.take();
                self.popup = None;
                return self.command(name, args.trim());
            }
            if self.no_command.take().is_none_or(|l| l != line) {
                self.no_command = Some(line.to_string());
                return self.say(
                    format!("No /{name}. / lists all, enter again sends it as text"),
                    Tone::Bad,
                );
            }
        }
        if self.tell_lead(line) {
            self.editor.take();
            self.popup = None;
            return;
        }
        let busy = self.race_view.is_some() || matches!(self.at, At::Live(_));
        if let Some(cmd) = line
            .strip_prefix('!')
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            if busy {
                return self.say("Wait for this to finish, or stop it with esc", Tone::Plain);
            }
            let (at, line) = (self.anchor(), cmd.to_string());
            self.editor.take();
            self.sent = Some((String::new(), None));
            self.outbox.push(Command::Shell { at, line });
            return self.sent_off();
        }
        // "#42 crashes" is about an issue.
        if let Some(note) = line.strip_prefix("# ")
            && !line.contains('\n')
            && !note.trim().is_empty()
        {
            let args = note.trim().to_string();
            self.editor.take();
            self.asked_report = true;
            return self.outbox.push(Command::Action {
                at: self.anchor(),
                name: "memory".into(),
                args,
            });
        }
        if busy {
            if self.armed.is_some() {
                return self.say(
                    "A race can start when this is finished. esc stops it",
                    Tone::Plain,
                );
            }
            self.queued.push(self.editor.take());
            self.moving(ms(160));
            return;
        }
        let text = self.editor.take();
        let lost = self.names_nothing(&text);
        self.prompt(text);
        if let Some(name) = lost {
            self.say(
                format!("There is no file {name} here, so it was sent as plain text"),
                Tone::Plain,
            );
        }
    }

    /// Whether there is such a command, here or in the engine.
    fn knows(&self, name: &str) -> bool {
        crate::popup::COMMANDS.iter().any(|c| c.0 == name)
            || crate::popup::ALIASES.iter().any(|a| a.0 == name)
            || [
                "memory",
                "agents",
                "hooks",
                "context",
                "cost",
                "init",
                "mcp",
                "permissions",
            ]
            .contains(&name)
            || self.actions.iter().any(|a| a.name == name)
    }

    /// End the wait for the server in whatever is being watched.
    fn retry_now(&mut self) {
        let race = self
            .race_view
            .and_then(|r| self.races.get(&r))
            .map(|r| r.runs.clone());
        let watched = race.unwrap_or_else(|| match self.at {
            At::Live(r) => vec![r],
            _ => vec![],
        });
        for run in watched {
            if self
                .runs
                .get(&run)
                .is_some_and(|r| r.active() && r.wait.is_some())
            {
                self.outbox.push(Command::RetryNow { run });
            }
        }
    }

    pub(crate) fn prompt(&mut self, text: String) {
        let at = self.anchor();
        let armed = self.armed.take();
        let text = if self.plan() && !text.starts_with('/') {
            format!("/plan {text}")
        } else {
            text
        };
        self.sent = Some((text.clone(), armed.clone()));
        self.outbox.push(match armed {
            Some(a) => {
                if a.check.is_some() {
                    self.last_check = a.check.clone();
                }
                match a.lanes.iter().any(Option::is_some) {
                    true => Command::RaceWith {
                        at,
                        text,
                        lanes: a.lanes,
                        check: a.check,
                    },
                    false => Command::Race {
                        at,
                        text,
                        lanes: a.lanes.len() as u32,
                        check: a.check,
                    },
                }
            }
            None => Command::Prompt { at, text },
        });
        self.sent_off();
    }

    fn sent_off(&mut self) {
        self.popup = None;
        self.notice = None;
        self.talk.follow();
        self.changed();
        self.moving(ms(200));
    }

    pub(crate) fn review(&mut self, step: u32) {
        self.commits = None;
        self.outbox.push(Command::PlanApply { step });
        self.ask_diff(step, true);
        self.open_page(Page::Review {
            step,
            plan: None,
            sent: false,
            error: None,
            out: Default::default(),
            picking: None,
        });
    }

    /// The check to offer: the last one of the user, or else the last test of the session whose exit code says how it
    /// went.
    fn likely_check(&self) -> Option<String> {
        use crate::draw::verbs::{command, tells};
        let test = |m: &Message| match m {
            Message::Assistant { calls, .. } => calls
                .iter()
                .rev()
                .filter(|c| tells(c))
                .filter_map(command)
                .map(str::trim)
                .find(|c| !c.contains('\n'))
                .map(String::from),
            _ => None,
        };
        let steps = self.tree.steps.iter().rev();
        let last = || steps.flat_map(|s| s.messages.iter().rev()).find_map(test);
        self.last_check.clone().or_else(last)
    }

    /// The lanes of the next race, with this line of the list marked.
    fn race_list(&mut self, line: usize) {
        self.choose(Kind::Race);
        if let Some(p) = &mut self.popup {
            // The check is the last line. After the last lane it is next only if there is none yet.
            let checked = self.armed.as_ref().is_some_and(|a| a.check.is_some());
            let end = p.list.len().saturating_sub(checked as usize);
            p.at = if line >= end { 0 } else { line };
        }
    }

    pub(crate) fn command(&mut self, name: &str, args: &str) {
        let at = self.anchor();
        let some = |s: &str| Some(s.to_string()).filter(|s| !s.is_empty());
        // A command of the project with that name comes first.
        let own = self.actions.iter().any(|a| a.name == name);
        let other = crate::popup::ALIASES.iter().find(|a| a.0 == name && !own);
        let name = other.map_or(name, |a| a.1);
        self.flash = Some((name.to_string(), self.now));
        self.moving(crate::draw::SPARK);
        match name {
            "help" => self.open_page(Page::Help),
            "quit" => {
                self.outbox.push(Command::Quit);
                self.quit = true;
            }
            "model" if args.is_empty() && self.open_connect(false) => {}
            "model" if args.is_empty() => self.choose(Kind::Model),
            "model"
                if !crate::popup::may_be_model(args)
                    && !self.models.iter().flatten().any(|m| m.id == args) =>
            {
                self.say("No model has that name. /model lists them", Tone::Bad);
            }
            "model" => self.chosen(Kind::Model, args),
            "plugins" | "plugin" if self.open_shelf(crate::shelf::Kind::Plugins) => {}
            "plugins" | "plugin" => self.say(DEMO_ONLY, Tone::Plain),
            "mcp" if args.is_empty() && self.open_shelf(crate::shelf::Kind::Servers) => {}
            "connect" if self.open_connect(true) => {}
            "connect" => self.say(DEMO_ONLY, Tone::Plain),
            "effort" if args.is_empty() && self.dial_effort() => {}
            "effort" if args.is_empty() => {
                self.say("This model has no levels to choose from", Tone::Plain);
            }
            "effort" => self.chosen(Kind::Effort, args),
            "theme" if args.is_empty() && self.theme.flat() => {
                self.say("Themes need colours, and NO_COLOR is set", Tone::Plain);
            }
            "theme" if args.is_empty() => self.choose_theme(),
            "theme" => self.set_look(args),
            "fallback" | "helpers" if self.host.is_none() || !self.can_switch => {
                self.say(DEMO_ONLY, Tone::Plain);
            }
            "fallback" if args.is_empty() => self.choose(Kind::Fallback),
            "fallback" => self.fall_back(args),
            "helpers" if args.is_empty() => self.choose(Kind::Helpers),
            "helpers" => self.set_helper(args),
            "pets" if args.is_empty() => self.open_pets(),
            "pets" => self.take_pet(&args.to_lowercase()),
            "status" => {
                let text = self.about_all();
                self.report("Status".into(), text);
            }
            "find" if self.talk.total == 0 || self.at_home() => {
                self.say("There is nothing to look through yet", Tone::Plain);
            }
            "find" => {
                self.choose(Kind::Find);
                self.editor.set(args);
                self.refresh_popup();
            }
            "history" if self.editor.history().is_empty() => {
                self.say("You have not asked anything yet", Tone::Plain);
            }
            "history" => self.choose(Kind::History),
            "rewind" if self.tree.steps.len() > 1 || self.live().next().is_some() => {
                self.enter_travel();
                self.back();
            }
            "rewind" => self.say("There is nothing to go back to yet", Tone::Plain),
            "cost" => {
                self.open_page(Page::Usage);
                // As long as its bars take to grow.
                self.moving(ms(1600));
            }
            "btw" if args.is_empty() => {
                self.say(
                    "Ask something, such as /btw what does that flag do",
                    Tone::Plain,
                );
            }
            "btw" => self.ask_aside(args),
            "jobs" if args.is_empty() => self.show_jobs(),
            "loop" if matches!(args, "" | "off") => {
                self.asked_report = true;
                let (name, args) = (name.into(), args.into());
                self.outbox.push(Command::Action { at, name, args });
            }
            // It waits by itself for what is at work.
            "loop" => {
                if matches!(self.at, At::Step(_)) && self.looping.is_none() {
                    self.sent = Some((String::new(), None));
                }
                let (name, args) = (name.into(), args.into());
                self.outbox.push(Command::Action { at, name, args });
            }
            "goal" if matches!(args, "" | "off") => {
                self.asked_report = true;
                let (name, args) = (name.into(), args.into());
                self.outbox.push(Command::Action { at, name, args });
            }
            "goal" if matches!(self.at, At::Live(_)) => {
                self.say("Wait for this to finish, or stop it with esc", Tone::Plain);
            }
            "goal" => {
                self.sent = Some((String::new(), None));
                let (name, args) = (name.into(), args.into());
                self.outbox.push(Command::Action { at, name, args });
            }
            "sessions" if self.sessions.is_empty() => {
                self.say("This is the first session here", Tone::Plain);
            }
            "sessions" => {
                if self.host.is_some() {
                    self.effects.push(Effect::WeighSessions);
                }
                self.choose(Kind::Session);
            }
            "rename" if args.is_empty() => {
                self.say("Say the name, such as /rename the new parser", Tone::Plain);
            }
            "rename" => match self.host.as_ref().map(|h| h.rename(args)) {
                Some(Ok(name)) => self.say(
                    format!("Now called \"{}\"", fit(&one_line(&name), 30)),
                    Tone::Good,
                ),
                Some(Err(e)) => self.say(one_line(&e), Tone::Bad),
                None => self.say(DEMO_ONLY, Tone::Plain),
            },
            "plan" if args.is_empty() => match self.plan() {
                true => self.take_mode("ask"),
                false => self.take_mode("plan"),
            },
            "mode" if args.is_empty() => self.dial_mode(),
            "mode" => match crate::Work::find(args) {
                Some(w) => self.take_mode(w.id()),
                None => self.say("The modes are plan, ask, edits and auto", Tone::Plain),
            },
            "plan" if matches!(self.at, At::Step(_)) => self.prompt(format!("/plan {args}")),
            "team" if self.plan() => self.say(
                "A team builds, and the mode is plan. shift+tab leaves it",
                Tone::Plain,
            ),
            "team" if args.is_empty() => self.dial_team(),
            "team" if matches!(self.at, At::Step(_)) => self.prompt(format!("/team {args}")),
            "diff" | "apply" => match self.layer_step() {
                // The step the user is at is the one that counts and the one that is named, even when its files
                // come from an earlier one.
                Some(_) if name == "apply" => self.review(at),
                Some(_) => {
                    self.ask_diff(at, true);
                    self.open_page(Page::Diff { step: at });
                }
                None => self.say("No files were changed up to here", Tone::Plain),
            },
            "unapply" => match self.applied.clone() {
                Some((step, id, files)) => {
                    self.confirm = Some(Confirm::Unapply { id, step, files });
                    self.ask_anew();
                    self.notice = None;
                    self.moving(ms(200));
                }
                None => self.say("Nothing from this session is in your folder", Tone::Plain),
            },
            "undo" => self.undo(),
            "new" => {
                if let At::Live(_) = self.at {
                    return self.say("Stop this first with esc", Tone::Plain);
                }
                self.race_view = None;
                self.select(At::Step(ROOT));
                self.extras.retain(|e| e.0 != ROOT);
                self.come_home();
            }
            "race" => {
                if let At::Live(_) = self.at {
                    return self.say("Wait for this to finish, or stop it with esc", Tone::Plain);
                }
                if self.race_view.is_some() {
                    return self.say("The race is still on. esc stops it", Tone::Plain);
                }
                let (n, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
                let (lanes, check) = match n.parse::<usize>() {
                    Ok(n) => (Some(n), rest),
                    Err(_) => (None, args),
                };
                if lanes.is_some_and(|n| !(2..=MOST_LANES).contains(&n)) {
                    return self.say(format!("A race needs 2 to {MOST_LANES} lanes"), Tone::Bad);
                }
                // Who was chosen stays when only the check changes.
                let old = self.armed.take();
                let old_check = old.as_ref().and_then(|a| a.check.clone());
                let mut who = old.map_or(vec![], |a| a.lanes);
                who.resize(
                    lanes.unwrap_or(if who.is_empty() { 3 } else { who.len() }),
                    None,
                );
                self.armed = Some(Armed {
                    lanes: who,
                    check: some(check.trim())
                        .or(old_check)
                        .or_else(|| self.likely_check()),
                });
                self.notice = None;
                self.moving(ms(160));
                if args.is_empty() {
                    self.race_list(0);
                }
            }
            "check" => match some(args).or(self.last_check.clone()) {
                Some(line) => {
                    self.last_check = Some(line.clone());
                    self.checking = Some((at, line.clone(), self.now));
                    self.moving(ms(160));
                    self.outbox.push(Command::Check { step: at, line });
                }
                None => self.say("Say what to run, such as /check cargo test", Tone::Plain),
            },
            "autocheck" => {
                let line = some(args);
                self.say(
                    match &line {
                        Some(l) => format!("Every change is tested with {}", one_line(l)),
                        None => "Changes are not tested by themselves any more".into(),
                    },
                    Tone::Plain,
                );
                self.auto_check = line.clone();
                self.outbox.push(Command::AutoCheck { line });
            }
            "bisect" => match some(args).or(self.last_check.clone()) {
                Some(line) => {
                    // It starts a run, and that is then the one to watch.
                    if let At::Step(_) = self.at {
                        self.sent = Some((String::new(), None));
                    }
                    self.outbox.push(Command::Bisect { at, line });
                }
                None => self.say("Say what to run, such as /bisect cargo test", Tone::Plain),
            },
            "compact" if self.blank() => {
                self.say("There is nothing to summarise yet", Tone::Plain);
            }
            "compact" => {
                self.sent = Some((String::new(), None));
                self.outbox.push(Command::Compact { at });
            }
            "export" => self.export(args),
            "agents" if args.is_empty() => self.open_crew(),
            "copy" => match self.last_answer() {
                Some(text) => {
                    self.effects.push(Effect::Copy(text));
                    self.say("Copied the last answer", Tone::Good);
                }
                None => self.say("There is no answer to copy yet", Tone::Plain),
            },
            "vim" => {
                let on = self.editor.vim == Vim::Off;
                self.editor.vim = if on { Vim::Insert } else { Vim::Off };
                self.say(
                    if on {
                        "Vim keys on. esc for normal mode"
                    } else {
                        "Vim keys off"
                    },
                    Tone::Plain,
                );
            }
            "skills" => {
                let mut text: Vec<String> = self
                    .actions
                    .iter()
                    .filter(|a| a.source.contains("skill"))
                    .map(|a| format!("/{}  {}", a.name, a.about))
                    .collect();
                if text.is_empty() {
                    text.push("No skills are set up for this project.".into());
                }
                let title = "Skills".into();
                self.report(title, text.join("\n"));
            }
            _ => {
                // Some of these start a run, and that is then the one to watch.
                if let At::Step(_) = self.at {
                    self.sent = Some((String::new(), None));
                }
                self.asked_report = true;
                self.outbox.push(Command::Action {
                    at,
                    name: name.into(),
                    args: args.into(),
                });
            }
        }
    }

    /// Puts a model on the list of those that go on after a limit, or takes it off.
    fn fall_back(&mut self, id: &str) {
        let Some(host) = self.host.clone() else {
            return;
        };
        let mut list = host.fallback();
        let on = !list.iter().any(|m| m == id);
        if id == "off" {
            list.clear();
        } else if on {
            if !id.contains('/') || !crate::popup::may_be_model(id) {
                return self.say(
                    "Name a model with its provider, such as groq/qwen/qwen3.8-27b",
                    Tone::Bad,
                );
            }
            list.push(id.into());
        } else {
            list.retain(|m| m != id);
        }
        let text = match list.as_slice() {
            [] => "A limit is waited for, as nobody else goes on".into(),
            _ if !on => format!("{} is off the list", one_line(id)),
            [one] => format!("{} goes on when a limit is reached", one_line(one)),
            all => format!(
                "{} goes on after a limit, as number {} of {}",
                one_line(id),
                all.len(),
                all.len()
            ),
        };
        match host.set_fallback(list) {
            Ok(()) => self.say(text, Tone::Good),
            Err(e) => self.say(one_line(&e), Tone::Bad),
        }
    }

    /// Chooses who works for helpers from now on.
    fn set_helper(&mut self, id: &str) {
        let Some(host) = self.host.clone() else {
            return;
        };
        let name = Some(id).filter(|id| *id != "off");
        if name.is_some_and(|n| !crate::popup::may_be_model(n)) {
            return self.say("No model has that name. /helpers lists them", Tone::Bad);
        }
        match (host.set_helper(name), name) {
            (Ok(()), Some(name)) => {
                self.say(format!("New helpers use {}", one_line(name)), Tone::Good);
            }
            (Ok(()), None) => self.say("Helpers use the model of the session", Tone::Good),
            (Err(e), _) => self.say(one_line(&e), Tone::Bad),
        }
    }

    fn pat(&mut self) {
        // Patted again when the last time is just over, it still enjoys it.
        self.roused = true;
        self.acts(Pose::Love, ms(2600));
        self.changed();
    }

    /// What is set and where one is, in one place.
    fn about_all(&self) -> String {
        let (steps, files) = (self.tree.steps.len() - 1, self.changed_files().len());
        let model = match &self.effort {
            Some(e) => format!("{}, effort {e}", self.model),
            None => self.model.clone(),
        };
        let place = match self.anchor() {
            ROOT => "at the beginning".into(),
            at => format!("step {at} of {steps}"),
        };
        let buddy = match self.has_buddy() {
            true => format!("{} the {}", self.pet.name(), self.pet.animal()),
            false => "nobody".into(),
        };
        let lines = [
            ("Model", model),
            (
                "After a limit",
                match self.host.as_ref().map_or(vec![], |h| h.fallback()) {
                    l if l.is_empty() => "it waits, see /fallback".into(),
                    l => format!("{} goes on", l.join(", then ")),
                },
            ),
            (
                "Helpers",
                match self.host.as_ref().and_then(|h| h.helper()) {
                    None => String::new(),
                    Some(name) => format!("work with {name}"),
                },
            ),
            ("Mode", self.work.name().into()),
            ("Project", self.project.clone()),
            ("Session", place),
            (
                "Changed files",
                match files {
                    0 => "none up to here".into(),
                    n => format!("{n} up to here, see /diff"),
                },
            ),
            (
                "Test after changes",
                self.auto_check
                    .as_deref()
                    .map_or("off, see /autocheck".into(), one_line),
            ),
            (
                "Goal",
                self.goal.as_ref().map_or("none, see /goal".into(), |g| {
                    let text = one_line(&g.text);
                    format!("{text}, round {} of {}", g.round, g.rounds)
                }),
            ),
            (
                "Loop",
                self.looping.as_ref().map_or(String::new(), |l| {
                    let when = match l.next {
                        Some(at) => format!("the next round at {}", crate::draw::talk::time_of(at)),
                        None => format!("round {} of {}", l.round, l.rounds),
                    };
                    format!("{}, {when}", one_line(&l.text))
                }),
            ),
            ("Theme", self.look.theme.clone()),
            ("Companion", buddy),
            ("Version", self.label.clone()),
        ];
        let lines = lines.into_iter().filter(|l| !l.1.is_empty());
        lines
            .map(|(what, is)| format!("{what:<20}{is}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// `/theme` with words: a theme, a version or a layout, in any order.
    fn set_look(&mut self, args: &str) {
        let mut look = self.look.clone();
        for word in args.split_whitespace() {
            match word.to_lowercase().as_str() {
                "auto" | "automatic" => look.version = Mode::Auto,
                "dark" => look.version = Mode::Dark,
                "light" => look.version = Mode::Light,
                "gallery" => look.gallery = true,
                "centre" | "center" => look.gallery = false,
                w if w == "off" || w == "surprise" || rw_buddy::gallery::exists(w) => {
                    look.theme = w.into()
                }
                _ => {
                    return self.say(
                        format!("There is no theme {}. /theme lists them", one_line(word)),
                        Tone::Bad,
                    );
                }
            }
        }
        self.old_look = Some(std::mem::replace(&mut self.look, look));
        self.end_theme(true);
        if self.home.is_none() {
            self.say("The home screen looks like that next time", Tone::Good);
        }
    }

    /// Back to before the last thing the user asked, with that prompt in hand to change.
    fn undo(&mut self) {
        if let At::Live(_) = self.at {
            return self.say("Stop this first with esc", Tone::Plain);
        }
        let path = self.tree.path(self.anchor());
        let last = path
            .iter()
            .rev()
            .filter_map(|&s| self.tree.get(s))
            .find(|s| s.kind == StepKind::User && !sent_on(s));
        let Some((id, parent)) = last.map(|s| (s.id, s.parent.unwrap_or(ROOT))) else {
            return self.say("There is nothing to undo", Tone::Plain);
        };
        let s = &self.tree.steps[id as usize];
        let text = s.asked().filter(|_| s.layer.is_none());
        let text = text.unwrap_or_default().to_string();
        self.travel = Some(self.at);
        self.select(At::Step(parent));
        self.end_travel(true);
        self.editor.set(&text);
        self.undone = Some(self.editor.text()).filter(|t| !t.is_empty());
        self.acts(Pose::Rewind, ms(1600));
        self.say("Undone. It stays on the tape", Tone::Good);
    }

    /// The tokens of every branch, and what they cost where the prices are known.
    pub(crate) fn about_cost(&self) -> String {
        let mut used = rw_core::Usage::default();
        self.tree.steps.iter().for_each(|s| used += s.usage);
        used += self.asides.1;
        let replies = self
            .tree
            .steps
            .iter()
            .filter(|s| s.kind == StepKind::Model)
            .count();
        let number = rw_core::number;
        let mut out = format!(
            "Replies   {}, on all branches together\nSent      {} tokens, {} of them from the cache\nReceived  {} tokens",
            number(replies as u64),
            number(used.input),
            number(used.cached),
            number(used.output),
        );
        match self.asides.0 {
            0 => {}
            1 => out += "\nAside     1 side question, counted in",
            n => out += &format!("\nAside     {n} side questions, counted in"),
        }
        if self.spent.0 > 0.0 {
            out += &format!("\nPrice     about {}", crate::draw::money(self.spent.0));
            if !self.spent.1 {
                out += ", without the replies whose price is not known";
            }
        } else if replies + self.asides.0 > 0 {
            out += "\nPrice     not known for this model";
        }
        out
    }

    fn last_answer(&self) -> Option<String> {
        let path = self.tree.path(self.anchor());
        path.iter().rev().find_map(|&s| {
            self.tree.steps[s as usize]
                .messages
                .iter()
                .find_map(|m| match m {
                    Message::Assistant { text, .. } if !text.trim().is_empty() => {
                        Some(crate::clean(text))
                    }
                    _ => None,
                })
        })
    }

    fn export(&mut self, name: &str) {
        let at = self.anchor();
        let mut out = format!("# {}\n", self.project);
        for m in self.tree.conversation(at) {
            match m {
                Message::User { text } => out += &format!("\n## You\n\n{}\n", crate::clean(&text)),
                Message::Assistant { text, calls, .. } => {
                    if !text.trim().is_empty() {
                        out += &format!("\n{}\n", crate::clean(&text));
                    }
                    for c in &calls {
                        let (_, did, what) = crate::draw::verbs::words(c);
                        out += &format!("\n- {did} `{what}`\n");
                    }
                }
                Message::Files { files } => {
                    for f in &files {
                        out += &format!("\n- attached `{}`\n", one_line(&f.name));
                    }
                }
                Message::Tool { .. } => {}
            }
        }
        let name = if name.is_empty() {
            format!("{}-step-{at}.md", self.name)
        } else {
            name.to_string()
        };
        self.effects.push(Effect::Write(self.root.join(name), out));
    }

    // ------------------------------------------------------------ mouse

    pub fn on_mouse(&mut self, m: MouseEvent) -> Vec<Command> {
        let (x, y) = (m.column, m.row);
        if self.desk.open {
            self.crew_mouse(m);
            return self.take_commands();
        }
        if matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
            && crate::crew::on_strip(&self.hits, x, y)
        {
            self.open_crew();
            return self.take_commands();
        }
        if self.on_shelf() && self.asks.is_empty() && self.confirm.is_none() {
            self.shelf_mouse(m);
            return self.take_commands();
        }
        if matches!(self.page, Some(Page::Pets)) && self.asks.is_empty() && self.confirm.is_none() {
            let stage = self.hits.parade;
            let third = stage.width / 3;
            match m.kind {
                MouseEventKind::ScrollDown => self.pets_key(KeyCode::Right),
                MouseEventKind::ScrollUp => self.pets_key(KeyCode::Left),
                MouseEventKind::Down(MouseButton::Left) if contains(stage, x, y) => {
                    self.pets_key(match x - stage.x {
                        x if x < third => KeyCode::Left,
                        x if x >= stage.width - third => KeyCode::Right,
                        _ => KeyCode::Enter,
                    });
                }
                _ => {}
            }
            return self.take_commands();
        }
        if self.on_connect() && self.asks.is_empty() && self.confirm.is_none() {
            self.connect_mouse(m);
            return self.take_commands();
        }
        if self.sits() || self.on_picture(&m) {
            return self.take_commands();
        }
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.touch();
                let up = matches!(m.kind, MouseEventKind::ScrollUp);
                let by: isize = if up { -3 } else { 3 };
                if self.page_shows() {
                    self.page_scroll = self.page_scroll.saturating_add_signed(by);
                } else if self.popup.is_some() && contains(self.hits.popup, x, y) {
                    self.popup_move(by.signum());
                } else if self.travel.is_some() && contains(self.hits.tape, x, y) {
                    if up { self.back() } else { self.forward() }
                } else {
                    self.talk.scroll_by(by, self.now);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.wake();
                self.selection = None;
                self.hits.dragging = contains(self.hits.tape, x, y);
                if self.hits.dragging {
                    self.seek(x, y);
                } else if let Some(spot) = self
                    .hits
                    .dial
                    .as_ref()
                    .filter(|d| contains(d.bar, x, y))
                    .map(|d| {
                        let near = |i: &usize| d.spots[*i].abs_diff(x);
                        (0..d.spots.len()).min_by_key(near).unwrap_or(0)
                    })
                {
                    // Once goes there, once more takes it.
                    match self.dial.as_ref().is_some_and(|d| d.at == spot) {
                        true => self.dial_take(),
                        false => self.dial_to(spot),
                    }
                } else if contains(self.hits.popup, x, y) {
                    let row = (y - self.hits.popup.y) as usize;
                    if let Some(p) = &mut self.popup {
                        p.at = (p.top + row).min(p.list.len().saturating_sub(1));
                        self.pick(true);
                    }
                } else if self.hits.buddy.is_some_and(|b| contains(b, x, y)) {
                    self.pat();
                } else if contains(self.hits.text, x, y) {
                    let at = self.text_at(x, y);
                    let before = self.clicked.replace((self.now, x, y));
                    if before.is_some_and(|b| self.now < b.0 + DOUBLE && (b.1, b.2) == (x, y))
                        && let Some((a, b)) = crate::draw::word_at(self, at)
                    {
                        // Letting go copies it, as after any selection.
                        self.selection = Some(Selection {
                            from: (at.0, a),
                            to: (at.0, b),
                            moved: true,
                        });
                        return self.take_commands();
                    }
                    self.selection = Some(Selection {
                        from: at,
                        to: at,
                        moved: false,
                    });
                } else if (self.hits.text.y..self.hits.text.bottom()).contains(&y) {
                    // The margins count too, as many begin a selection at the edge of the window.
                    let at = self.text_at(x, y);
                    self.selection = Some(Selection {
                        from: at,
                        to: at,
                        moved: false,
                    });
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                self.touch();
                if self.hits.dragging {
                    self.seek(x, self.hits.tape.y + self.hits.tape.height / 2);
                } else if self.selection.is_some() {
                    // Past the edge pulls more of the conversation in.
                    let t = self.hits.text;
                    let by = if y <= t.y {
                        -1
                    } else if y + 1 >= t.bottom() {
                        1
                    } else {
                        0
                    };
                    if by != 0 && !self.page_shows() {
                        self.talk.jump_by(by);
                    }
                    let at = self.text_at(x, y);
                    if let Some(s) = &mut self.selection {
                        s.moved |= s.from != at;
                        s.to = at;
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.touch();
                self.hits.dragging = false;
                match self.selection {
                    Some(s) if s.moved => {
                        let text = crate::draw::selected(self, s);
                        if !text.trim().is_empty() {
                            let n = text.lines().count();
                            let what = if n == 1 {
                                "Copied".into()
                            } else {
                                format!("Copied {n} lines")
                            };
                            self.effects.push(Effect::Copy(text));
                            self.say(what, Tone::Good);
                        }
                    }
                    Some(_) => {
                        self.selection = None;
                        self.click(x, y);
                    }
                    None => {}
                }
            }
            _ => {}
        }
        self.take_commands()
    }

    /// The mouse over the living picture. False when it is about something else.
    fn on_picture(&mut self, m: &MouseEvent) -> bool {
        let (x, y) = (m.column, m.row);
        let over = contains(self.hits.popup, x, y) || contains(self.hits.prompt, x, y);
        let busy = !self.at_home() || self.home.as_ref().is_some_and(|h| h.leaving.is_some());
        let now = self.now;
        let Some(p) = self.panel().filter(|_| !busy) else {
            return false;
        };
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) if !over => p.press(x),
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Moved => p.point(x, y),
            MouseEventKind::Up(MouseButton::Left) => p.release(x, y),
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if !over => {
                p.wheel(m.kind == MouseEventKind::ScrollUp)
            }
            _ => return false,
        }
        // It counts as being looked at, but nothing besides the picture has to be drawn.
        self.typed = now;
        true
    }

    /// The row of the text and the column in it under a place on the screen.
    fn text_at(&self, x: u16, y: u16) -> (usize, u16) {
        let t: Rect = self.hits.text;
        let y = y.clamp(t.y, t.bottom().saturating_sub(1).max(t.y));
        (
            (self.hits.first_row + (y - t.y) as usize).saturating_sub(self.hits.blank_rows),
            x.clamp(t.x, t.right()) - t.x,
        )
    }

    fn click(&mut self, x: u16, y: u16) {
        let act = self
            .hits
            .acts
            .iter()
            .find(|(r, _)| contains(*r, x, y))
            .map(|a| a.1);
        match act {
            Some(Act::Toggle(key)) => {
                if !self.toggled.remove(&key) {
                    self.toggled.insert(key);
                }
                self.talk.hold(y.saturating_sub(self.hits.text.y) as usize);
                self.changed();
            }
            Some(Act::Lane(run)) => self.open_lane(run),
            Some(Act::Go(at)) => {
                self.race_view = None;
                self.select(at);
            }
            None => {}
        }
    }

    fn seek(&mut self, x: u16, y: u16) {
        let near = |r: &Rect| {
            let dx = if x < r.x {
                r.x - x
            } else {
                (x + 1).saturating_sub(r.right())
            };
            let dy = if y < r.y {
                r.y - y
            } else {
                (y + 1).saturating_sub(r.bottom())
            };
            (dy, dx)
        };
        let to = self
            .hits
            .steps
            .iter()
            .min_by_key(|(r, _)| near(r))
            .map(|s| s.1);
        if let Some(to) = to {
            self.enter_travel();
            self.select(to);
        }
    }
}
