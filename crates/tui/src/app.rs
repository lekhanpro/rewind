//! Everything the interface knows. `update` takes events, `on_key` input, `tick` time; `draw` only reads the result.

use crate::{
    HomeLook, Host, Leave, ModelChoice, SessionInfo, UiOptions,
    anim::{Ease, progress},
    clean::{Cleaner, clean, one_line, visible_name},
    diff::{DiffFile, parse},
    draw::{Hits, talk::Talk},
    editor::{Editor, Vim},
    lanes::{Lanes, place},
    popup::{Kind, Popup},
    row::Row,
    theme::{Mode, Theme},
};
use crossterm::event::KeyCode;
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use rw_buddy::{Act, Bell, Buddy, Depth, Panel, Parade, Pet, gallery};
use rw_core::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

pub(crate) const fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

pub(crate) const BORN: Duration = ms(280);
pub(crate) const PULSE: Duration = ms(400);
pub(crate) const DISSOLVE: Duration = ms(180);
pub(crate) const GROW: Duration = ms(220);
const HEAD: Duration = ms(170);
const TAIL: Duration = ms(300);
const LANE: Duration = ms(300);
/// An answer key pressed this soon after a question appeared was meant for something else.
pub(crate) const ASK_ARMS: Duration = ms(400);
/// Keys that follow each other faster than this are somebody writing, and never an answer.
pub(crate) const ASK_QUIET: Duration = ms(800);
/// After this long without a word from the server the status line says so.
pub(crate) const SILENT: Duration = Duration::from_secs(20);
/// Without a key for this long the picture on the home screen stands still.
const RESTS: Duration = Duration::from_secs(60);
/// How long the picture takes to make room for the conversation.
pub(crate) const SHUTTER: Duration = ms(400);
const LIVE_TAIL: usize = 64 * 1024;

/// Where the playhead is: on a finished step, or at the moving end of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum At {
    Step(StepId),
    Live(RunId),
}

pub struct LiveTool {
    pub call: ToolCall,
    pub out: String,
    cleaner: Cleaner,
    pub ended: Option<bool>,
    pub since: Duration,
}

pub struct Run {
    pub id: RunId,
    pub race: Option<u32>,
    pub lane: u32,
    /// Its newest step, or the one it began on.
    pub last: StepId,
    pub state: RunState,
    pub note: String,
    pub text: String,
    pub chars: usize,
    /// How many characters have been let through. Trails the real text by a moment so it flows.
    pub shown: f32,
    pub thinking: String,
    pub tools: Vec<LiveTool>,
    cleaners: [Cleaner; 2],
    pub since: Duration,
    /// When something came from it last.
    pub heard: Duration,
    /// Who works on it, when that is not the model of the session.
    pub who: String,
    /// Its model as `SetModel` takes it, when that is another one, for the price.
    pub by: Option<String>,
    pub ended: Option<Duration>,
    /// 0 to 1, how much is coming in.
    pub activity: f32,
    pub tokens: u64,
    pub todos: Vec<Todo>,
    /// The model's server asked for patience until then, and why.
    pub wait: Option<(u64, String)>,
    /// The last test of this run failed, so the next one that passes is a bug caught.
    broken: bool,
    /// The run that asked for this one, and what for.
    pub parent: Option<RunId>,
    pub title: String,
    /// Who plays it, when it leads a part of the work.
    pub lead: Option<Pet>,
    pub buddy: Option<Buddy>,
    posed: Option<Act>,
}

impl Run {
    pub fn active(&self) -> bool {
        !matches!(
            self.state,
            RunState::Done { .. } | RunState::Failed | RunState::Cancelled
        )
    }
    pub fn passed(&self) -> Option<bool> {
        match self.state {
            RunState::Done { passed } => passed,
            RunState::Failed => Some(false),
            _ => None,
        }
    }
    pub fn seconds(&self, now: Duration) -> u64 {
        self.ended
            .unwrap_or(now)
            .saturating_sub(self.since)
            .as_secs()
    }
}

pub struct Race {
    pub from: StepId,
    pub runs: Vec<RunId>,
    pub check: Option<String>,
    pub over: Option<Duration>,
    pub winner: Option<StepId>,
}

pub struct Question {
    pub id: u32,
    pub run: RunId,
    pub text: String,
    pub detail: String,
    /// What can be read besides, and whether the user asked for it.
    pub more: String,
    pub unfolded: bool,
    pub shown: Option<Duration>,
    /// It wants one of several answers, or words, instead of yes or no.
    pub open: Option<crate::crew::Open>,
    /// What "yes, and do not ask again" would mean, where that is offered.
    pub always: Option<String>,
}

/// A view that takes the place of the conversation until it is closed.
pub enum Page {
    Help,
    /// The companions, one after the other.
    Pets,
    /// What was used so far.
    Usage,
    /// What fills the memory of the model.
    Memory(crate::Memory),
    /// Models and accounts.
    Connect(Box<crate::connect::Screen>),
    /// Plugins and MCP servers.
    Shelf(Box<crate::shelf::Screen>),
    /// Everything that changed up to a step.
    Diff {
        step: StepId,
    },
    /// The answer to a command such as /cost. It is read once and leaves nothing in the conversation.
    Report {
        title: String,
        text: String,
    },
    /// A side question and its answer. Closing it leaves nothing behind.
    Aside(Aside),
    /// The terminal of a program that the agent runs.
    Terminal(Box<crate::seat::Seat>),
    Review {
        step: StepId,
        plan: Option<ApplyPlan>,
        sent: bool,
        error: Option<String>,
        /// Files that are not to be applied, by their number in the plan.
        out: HashSet<usize>,
        /// The files are being chosen, and this one is marked.
        picking: Option<usize>,
    },
}

#[derive(Default)]
pub struct Aside {
    pub id: u32,
    pub question: String,
    pub text: String,
    cleaner: Cleaner,
    /// Until when its model has to wait, and why.
    pub wait: Option<(u64, String)>,
    pub over: bool,
    pub error: Option<String>,
}

/// What can be answered to a review.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ruling {
    Apply,
    /// The files and the commits for the branch.
    Commits,
    /// Also the new branches and tags.
    Refs,
    Choose,
    No,
}

/// A yes or no that the interface itself asks, in place of the composer.
pub enum Confirm {
    Unapply {
        id: String,
        step: StepId,
        files: u32,
    },
    Restore {
        id: String,
        files: u32,
    },
    /// An earlier session.
    Delete {
        id: String,
        title: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Plain,
    Good,
    Bad,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Armed {
    /// Who runs each lane, as `SetModel` names them. None is the model of the session.
    pub lanes: Vec<Option<String>>,
    pub check: Option<String>,
}

/// Things in the conversation that are not steps. Each stands after a step.
#[derive(Debug)]
pub enum Extra {
    Notice {
        title: String,
        text: String,
    },
    Error(String),
    Checked {
        command: String,
        passed: bool,
        note: String,
    },
    /// The step that a bisect found, the command it was found with, and the end of what that printed.
    Blame {
        step: StepId,
        command: String,
        before: Option<StepId>,
        said: Vec<String>,
    },
    Compacted {
        before: u64,
        after: u64,
    },
    /// The user stopped the run here.
    Stopped,
    /// What a language server or checker found, the worst first.
    Found(Vec<Diagnostic>),
}

pub(crate) struct Transition {
    pub forward: bool,
    pub start: Duration,
    pub old: Option<Buffer>,
}

/// How one cell of the tape looks right now.
#[derive(Clone, Copy)]
pub(crate) struct Cell {
    pub lane: Ease,
    pub lit: Ease,
    pub born: Option<Duration>,
    pub pulse: Option<Duration>,
}

#[derive(Default)]
pub(crate) struct Tape {
    /// Columns per step. Below one, several steps share a column.
    pub zoom: Ease,
    /// Leftmost visible step.
    pub scroll: Ease,
    pub settled: bool,
    pub manual: Option<usize>,
}

/// What the interface wants from the world around it. The terminal loop does these.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Copy(String),
    /// A new file; it is never written over an old one.
    Write(PathBuf, String),
    /// Ring, and tell the desktop, because the user is looking elsewhere.
    Attention(String),
    /// List the files of the project for `@`.
    ListFiles,
    /// Ask the host for its models.
    ListModels,
    /// And for earlier sessions.
    ListSessions,
    /// And for what they take on the disk.
    WeighSessions,
    /// The user has agreed to it.
    DeleteSession(String),
    /// Something about models and accounts.
    Connect(crate::connect::Ask),
    /// Ask the host about plugins and MCP servers.
    Shelf(crate::shelf::Ask),
    /// Write down how the home screen is to look.
    Keep(HomeLook),
    KeepPet(String),
    /// Read the clipboard, for a picture above all.
    Clipboard,
    /// Open the editor of the user with this text, and take back what it saves.
    Edit(String),
    /// Give the terminal back to the shell until the user returns.
    Suspend,
}

/// The first screen: a living picture, and the composer on it.
pub(crate) struct Home {
    pub panel: Option<Panel>,
    /// The conversation has begun and this makes room for it.
    pub leaving: Option<Duration>,
    /// Only here while a theme is being chosen, over a conversation.
    pub preview: bool,
}

/// A stretch of the conversation chosen with the mouse, in rows from the top and columns.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Selection {
    pub from: (usize, u16),
    pub to: (usize, u16),
    pub moved: bool,
}

pub struct App {
    pub theme: Theme,
    pub reduced: bool,
    pub project: String,
    pub root: PathBuf,
    pub model: String,
    pub effort: Option<String>,
    pub tree: Tree,
    pub runs: BTreeMap<RunId, Run>,
    pub races: BTreeMap<u32, Race>,
    pub at: At,
    /// Moving through time, and where to return to.
    pub travel: Option<At>,
    pub page: Option<Page>,
    pub confirm: Option<Confirm>,
    pub asks: VecDeque<Question>,
    pub editor: Editor,
    pub armed: Option<Armed>,
    /// How much it does by itself.
    pub work: crate::Work,
    /// A draft that was put aside.
    pub(crate) stash: Option<String>,
    /// Where a plan ended that nobody has answered yet.
    pub(crate) planned: Option<StepId>,
    pub(crate) landing: Option<crate::work::Landing>,
    /// Prompts waiting for the run in view, kept here so that they can still be taken back.
    pub queued: Vec<String>,
    /// Messages passed into a run that has not read them yet.
    pub passed: Vec<(RunId, String)>,
    pub applied: Option<(StepId, String, u32)>,
    /// What the agent committed up to a step that is being reviewed.
    pub(crate) commits: Option<(StepId, CommitPlan)>,
    pub(crate) brought: Option<Brought>,
    pub quit: bool,
    pub leave: Leave,
    pub popup: Option<Popup>,
    pub actions: Vec<Action>,
    pub sessions: Vec<SessionInfo>,
    /// What they take on the disk, by their ids.
    pub(crate) sizes: HashMap<String, String>,
    /// Those being deleted, with their places in the list, in case that does not work.
    pub(crate) going: Vec<(usize, SessionInfo)>,
    pub can_switch: bool,
    /// None until the user first asks for them.
    pub models: Option<Vec<ModelChoice>>,
    /// Other agents that are installed. None until somebody asks.
    pub guests: Option<Vec<GuestInfo>>,
    /// Programs that keep running, as of the last time somebody asked or something changed.
    pub jobs: Option<Vec<JobInfo>>,
    pub example: Option<String>,
    pub context: Option<(u64, u64)>,
    /// Dollars so far, and whether every reply had a known price.
    pub spent: (f64, bool),
    /// How many side questions there were, and their tokens. The dollars are in `spent`.
    pub(crate) asides: (usize, Usage),
    last_aside: u32,
    pub focused: bool,
    notify: crate::Notify,
    pub effects: Vec<Effect>,
    pub(crate) host: Option<Arc<dyn Host>>,
    /// The model as the user named it, None for the one the session began with.
    pub(crate) asked_model: Option<String>,
    pub(crate) wants_model: Option<String>,
    /// What stands beside the name of the model.
    pub(crate) beside: String,
    pub(crate) name: String,
    pub(crate) label: String,
    pub(crate) mode: Mode,
    pub(crate) buddy: Option<Buddy>,
    pub(crate) home: Option<Home>,
    pub(crate) look: HomeLook,
    /// How it was before the list of themes opened.
    unconnected: bool,
    pub(crate) old_look: Option<HomeLook>,
    pub(crate) pet: Pet,
    /// The bar to slide along, while it is open.
    pub(crate) dial: Option<crate::dial::Dial>,
    /// The pixels of the highest effort, and how long they stay after it was chosen.
    pub(crate) burst: Option<rw_buddy::Burst>,
    pub(crate) burst_until: Option<Duration>,
    /// The slider, while its page is open.
    pub(crate) parade: Option<Parade>,
    pub(crate) welcome: bool,
    bell: Option<Bell>,
    /// The size of a cell in pixels, on terminals that can show pictures.
    pub(crate) cell: Option<(u16, u16)>,
    pub(crate) act: Option<(Act, Duration)>,
    posed: Act,
    pub(crate) roused: bool,
    pub(crate) pictures: Pictures,
    /// Bytes that take images away whose owner is gone.
    stale: Vec<u8>,
    pub(crate) files: Option<Vec<String>>,
    /// Those that git leaves out.
    pub(crate) ignored: Vec<String>,
    pub(crate) keys: crate::Bindings,
    pub(crate) race_view: Option<u32>,
    pub(crate) columns: bool,
    pub(crate) checks: HashMap<StepId, crate::verdict::Verdict>,
    /// The bisect whose result is open.
    pub(crate) bisect: Option<crate::verdict::Bisect>,
    /// A command was sent whose answer is a report.
    pub(crate) asked_report: bool,
    pub(crate) auto_check: Option<String>,
    /// What a run is sent back to work for.
    pub(crate) goal: Option<GoalInfo>,
    /// What is sent again and again.
    pub(crate) looping: Option<LoopInfo>,
    pub(crate) extras: Vec<(StepId, Extra)>,
    pub(crate) ready: bool,
    pub(crate) last_check: Option<String>,
    /// A check the user asked for that has not answered yet: its step, the command and since when.
    pub(crate) checking: Option<(StepId, String, Duration)>,
    pub(crate) notice: Option<(String, Tone, Duration)>,
    /// When something was written last.
    pub(crate) wrote: Option<Duration>,
    /// The marked answer of the question on the screen. Only enter gives it.
    pub(crate) mark: Option<usize>,
    /// The digit that marked it, in case it was the beginning of a sentence.
    pub(crate) digit: Option<char>,
    /// Since when a question of the interface itself is there.
    pub(crate) asked_at: Duration,
    /// The lane that somebody is being chosen for.
    pub(crate) lane: usize,
    /// ctrl+x came, and the next key says what for.
    pub(crate) chord: bool,
    /// The last click, for a double one.
    pub(crate) clicked: Option<(Duration, u16, u16)>,
    /// What /undo put into the composer.
    pub(crate) undone: Option<String>,
    /// Sent before the session was open. It goes out then, unless it was changed.
    pub(crate) hasty: Option<String>,
    /// A line that begins like a command that does not exist. Enter once more sends it all the same.
    pub(crate) no_command: Option<String>,
    pub(crate) quit_until: Duration,
    pub(crate) esc_until: Duration,
    pub(crate) detail: bool,
    pub(crate) toggled: HashSet<u64>,
    pub(crate) now: Duration,
    pub(crate) typed: Duration,
    pub(crate) lanes: Lanes,
    pub(crate) cells: Vec<Cell>,
    pub(crate) live_cells: HashMap<RunId, Cell>,
    pub(crate) head: Ease,
    pub(crate) tail: Ease,
    pub(crate) tape: Tape,
    pub(crate) tape_open: bool,
    pub(crate) tape_rows: Ease,
    pub(crate) transition: Option<Transition>,
    pub(crate) shot: Option<Buffer>,
    pub(crate) talk: Talk,
    pub(crate) page_scroll: usize,
    pub(crate) page_opened: Duration,
    /// The rows of the page as last laid out, and what they were made from.
    pub(crate) reading: crate::review::Reading,
    pub(crate) page_rows: Option<(u64, Rc<Vec<Row>>)>,
    /// The moving end of the conversation as last drawn, for the mouse.
    pub(crate) live_rows: Vec<Row>,
    pub(crate) ask_scroll: usize,
    pub(crate) version: u64,
    pub(crate) selection: Option<Selection>,
    pub(crate) diffs: HashMap<(StepId, bool), Rc<Vec<DiffFile>>>,
    pub(crate) hits: Hits,
    /// Everybody else who works, and the view of them.
    pub(crate) desk: crate::crew::Desk,
    main: At,
    /// The way back to the right after going left.
    ahead: HashMap<StepId, At>,
    /// A prompt was sent and its run has not shown up yet.
    pub(crate) sent: Option<(String, Option<Armed>)>,
    want_diff: Option<Duration>,
    asked: HashSet<(StepId, bool)>,
    early: BTreeMap<StepId, Step>,
    busy_until: Duration,
    dirty: bool,
    pub(crate) outbox: Vec<Command>,
}

/// Which images are on the screen, for terminals that draw real pixels.
#[derive(Default)]
pub(crate) struct Pictures {
    pub buddy: Option<Rect>,
    pub home: bool,
    pub parade: Option<Rect>,
    /// Where the light comes from, and what is behind it.
    pub burst: Option<(Rect, f64, [u8; 3])>,
    pub copies: Vec<(RunId, Rect)>,
    had: (bool, bool, Vec<RunId>),
}

impl App {
    pub fn new(theme: Theme, reduced: bool) -> Self {
        App::with(theme, reduced, &UiOptions::default())
    }

    pub fn with(theme: Theme, reduced: bool, opts: &UiOptions) -> Self {
        let mut editor = Editor::default();
        editor.vim = if opts.vim { Vim::Insert } else { Vim::Off };
        let mut app = App {
            theme,
            reduced,
            project: opts.project.as_deref().map_or(String::new(), home_short),
            root: opts.project.clone().unwrap_or_default(),
            model: one_line(&opts.model),
            effort: None,
            tree: Tree::default(),
            runs: BTreeMap::new(),
            races: BTreeMap::new(),
            at: At::Step(ROOT),
            travel: None,
            page: None,
            confirm: None,
            asks: VecDeque::new(),
            editor,
            armed: None,
            work: opts.work,
            stash: None,
            planned: None,
            landing: None,
            queued: vec![],
            passed: vec![],
            applied: None,
            commits: None,
            brought: None,
            quit: false,
            leave: Leave::Quit,
            popup: None,
            actions: vec![],
            sessions: vec![],
            sizes: HashMap::new(),
            going: vec![],
            can_switch: opts.can_switch,
            models: None,
            guests: None,
            jobs: None,
            example: opts.example.as_deref().map(one_line),
            context: None,
            spent: (0.0, true),
            asides: (0, Usage::default()),
            last_aside: 0,
            focused: true,
            notify: opts.notify,
            effects: vec![],
            host: opts.host.clone(),
            asked_model: None,
            wants_model: None,
            beside: opts
                .host
                .as_ref()
                .and_then(|h| h.beside(None))
                .unwrap_or_default(),
            name: opts.name.clone(),
            label: opts.version.clone(),
            mode: opts.theme,
            buddy: opts.companion.then(|| Buddy::new(opts.pet, reduced, 7)),
            home: None,
            look: opts.look.clone(),
            unconnected: opts.unconnected,
            old_look: None,
            pet: opts.pet,
            dial: None,
            burst: None,
            burst_until: None,
            parade: None,
            welcome: opts.welcome,
            bell: None,
            cell: None,
            act: None,
            posed: Act::Idle,
            roused: false,
            pictures: Pictures::default(),
            stale: vec![],
            files: None,
            ignored: vec![],
            keys: opts.keys.clone(),
            race_view: None,
            columns: false,
            checks: HashMap::new(),
            bisect: None,
            asked_report: false,
            auto_check: None,
            goal: None,
            looping: None,
            extras: vec![],
            ready: false,
            last_check: opts.check.clone(),
            checking: None,
            notice: None,
            wrote: None,
            mark: None,
            digit: None,
            asked_at: Duration::ZERO,
            lane: 0,
            chord: false,
            clicked: None,
            undone: None,
            hasty: None,
            no_command: None,
            quit_until: Duration::ZERO,
            esc_until: Duration::ZERO,
            detail: false,
            toggled: HashSet::new(),
            now: Duration::ZERO,
            typed: Duration::ZERO,
            lanes: Lanes::default(),
            cells: vec![],
            live_cells: HashMap::new(),
            head: Ease::at(1.0),
            tail: Ease::at(1.0),
            tape: Tape::default(),
            tape_open: false,
            tape_rows: Ease::at(1.0),
            transition: None,
            shot: None,
            talk: Talk::default(),
            page_scroll: 0,
            page_opened: Duration::ZERO,
            reading: Default::default(),
            page_rows: None,
            live_rows: vec![],
            ask_scroll: 0,
            version: 1,
            selection: None,
            diffs: HashMap::new(),
            hits: Hits::default(),
            desk: crate::crew::Desk::new(opts.crew.clone()),
            main: At::Step(ROOT),
            ahead: HashMap::new(),
            sent: None,
            want_diff: None,
            asked: HashSet::new(),
            early: BTreeMap::new(),
            busy_until: Duration::ZERO,
            dirty: true,
            outbox: vec![],
        };
        app.theme = app.with_accent(app.theme);
        if opts.home {
            app.show_home(false);
        }
        app
    }

    // ------------------------------------------------------------ the companion and the home screen

    pub(crate) fn depth(&self) -> Depth {
        match self.theme.colors {
            crate::Colors::Indexed => Depth::Indexed,
            crate::Colors::None => Depth::None,
            _ => Depth::True,
        }
    }

    pub fn has_buddy(&self) -> bool {
        self.buddy.is_some()
    }

    pub fn show_buddy(&mut self, on: bool) {
        if on == self.buddy.is_some() {
            return;
        }
        let mut gone: Vec<Buddy> = self.buddy.take().into_iter().collect();
        gone.extend(self.runs.values_mut().filter_map(|r| r.buddy.take()));
        if self.cell.is_some() {
            gone.iter_mut().for_each(|b| self.stale.extend(b.clear()));
        }
        if on {
            self.buddy = Some(Buddy::new(self.pet, self.reduced, 7));
            self.acts(Act::Wave, ms(2600));
        }
        self.changed();
    }

    pub(crate) fn set_pet(&mut self, who: Pet) {
        self.pet = who;
        let copies = self.runs.values_mut().filter_map(|r| r.buddy.as_mut());
        self.buddy
            .iter_mut()
            .chain(copies)
            .for_each(|b| b.become_pet(who));
        self.changed();
    }

    /// The slider of `/pets`.
    pub(crate) fn open_pets(&mut self) {
        self.parade = Some(Parade::new(self.pet, self.reduced, self.theme.light));
        self.open_page(Page::Pets);
    }

    /// A key on the slider.
    pub(crate) fn pets_key(&mut self, code: KeyCode) {
        let light = self.theme.light;
        let by = match code {
            KeyCode::Right | KeyCode::Down | KeyCode::Tab | KeyCode::Char('l' | ' ') => 1,
            KeyCode::Left | KeyCode::Up | KeyCode::BackTab | KeyCode::Char('h') => -1,
            KeyCode::Enter => {
                let who = self.parade.as_ref().map(Parade::who);
                self.close_page();
                return self.take_pet(who.unwrap_or(self.pet).id());
            }
            KeyCode::Char('n') => {
                self.close_page();
                return self.take_pet("hide");
            }
            KeyCode::Esc | KeyCode::Char('q') => return self.close_page(),
            _ => return,
        };
        if let Some(p) = &mut self.parade {
            p.go(by, light);
        }
        self.dirty = true;
    }

    /// Who keeps the user company from now on, by name or animal, or nobody.
    pub(crate) fn take_pet(&mut self, word: &str) {
        let before = (self.pet, self.has_buddy());
        let hide = matches!(word, "hide" | "off" | "none");
        let who = match word {
            "show" | "on" => Some(self.pet),
            w => Pet::find(w),
        };
        match who {
            _ if hide => self.show_buddy(false),
            Some(who) => {
                self.set_pet(who);
                self.show_buddy(true);
                self.acts(Act::Wave, ms(2600));
            }
            None => {
                let word = crate::clean::one_line(word);
                return self.say(
                    format!("Nobody here is called {word}. /pets shows who is"),
                    Tone::Bad,
                );
            }
        }
        if before != (self.pet, self.has_buddy()) {
            let id = if hide { "none" } else { self.pet.id() };
            self.effects.push(Effect::KeepPet(id.into()));
        }
        let name = self.pet.name();
        match hide {
            true => self.say(
                format!("{name} went for a walk. /pets calls somebody back"),
                Tone::Plain,
            ),
            false => self.say(
                format!("{name} the {} keeps you company", self.pet.animal()),
                Tone::Good,
            ),
        }
    }

    /// The companion shows up on the home screen when it is chosen, or when somebody pats it.
    pub(crate) fn visits(&self) -> bool {
        matches!(self.act, Some((Act::Love | Act::Wave, _)))
    }

    /// The theme to show now, or None without a picture.
    pub(crate) fn theme_id(&self) -> Option<&'static str> {
        if self.look.theme == "off" || self.theme.flat() {
            return None;
        }
        if self.look.theme == "surprise" {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            return Some(gallery::of_the_day(now.map_or(0, |d| d.as_secs() / 86_400)));
        }
        // One that this version does not have is no reason to show nothing.
        gallery::ids()
            .find(|id| *id == self.look.theme)
            .or(gallery::ids().next())
    }

    pub(crate) fn home_dark(&self) -> bool {
        match self.look.version {
            Mode::Auto => !self.theme.light,
            v => v == Mode::Dark,
        }
    }

    /// Outside the home screen the accent is all that a theme changes.
    fn with_accent(&self, theme: Theme) -> Theme {
        let usual = Theme::on(theme.ground, theme.ink, theme.light, theme.colors);
        let hot = self
            .theme_id()
            .map(|id| gallery::look_of(id, !theme.light).accent);
        theme.accented(hot.map_or(usual.hot, |[r, g, b]| Color::Rgb(r, g, b)))
    }

    fn show_home(&mut self, preview: bool) {
        self.home = Some(Home {
            panel: None,
            leaving: None,
            preview,
        });
        self.apply_look();
    }

    /// Brings the picture and the accent in line with `look`.
    pub(crate) fn apply_look(&mut self) {
        let (id, dark) = (self.theme_id(), self.home_dark());
        let theme = self.with_accent(self.theme);
        if theme.hot != self.theme.hot {
            self.theme = theme;
            self.talk.forget();
        }
        let (still, gallery, bell) = (self.reduced, self.look.gallery, self.bell.clone());
        if let Some(h) = &mut self.home {
            match (id, &mut h.panel) {
                (Some(id), Some(p)) => {
                    p.choose(id, dark);
                    p.set_gallery(gallery);
                }
                (Some(id), none) => {
                    let mut p = Panel::new(id, dark, still, bell);
                    p.set_gallery(gallery);
                    *none = Some(p);
                }
                (None, some) => {
                    if let Some(mut p) = some.take() {
                        self.stale.extend(p.clear());
                    }
                }
            }
        }
        self.changed();
    }

    /// Called when a frame of the picture is ready, from another thread. Without it every frame is waited for.
    pub fn set_bell(&mut self, bell: Bell) {
        self.bell = Some(bell);
        if let Some(h) = &mut self.home {
            h.panel = None;
            self.apply_look();
        }
    }

    pub(crate) fn panel(&mut self) -> Option<&mut Panel> {
        self.home.as_mut()?.panel.as_mut()
    }

    /// A new frame of the picture, when that is all there is to draw. Otherwise it comes with `images`.
    pub fn picture(&mut self) -> Vec<u8> {
        if !self.at_home() || self.cell.is_none() {
            return vec![];
        }
        self.panel().map_or(vec![], Panel::image)
    }

    /// The colour for the terminal's cursor, or None for its own.
    pub fn cursor_colour(&self) -> Option<[u8; 3]> {
        let h = self
            .home
            .as_ref()
            .filter(|h| h.leaving.is_none() && self.page.is_none())?;
        Some(h.panel.as_ref()?.look().cursor)
    }

    /// Opens the list of themes over the home screen, which comes back for it if it has gone.
    pub(crate) fn choose_theme(&mut self) {
        if self.home.is_none() {
            self.show_home(true);
        }
        self.old_look = Some(self.look.clone());
        self.welcome = false;
        self.choose(crate::popup::Kind::Theme);
        let now = self.look.theme.clone();
        if let Some(p) = &mut self.popup {
            p.at = p.list.iter().position(|i| i.value == now).unwrap_or(0);
        }
        self.moving(ms(200));
    }

    /// The list of themes has closed: keep what is shown, or go back to what was.
    pub(crate) fn end_theme(&mut self, keep: bool) {
        let Some(old) = self.old_look.take() else {
            return;
        };
        if !keep {
            self.look = old;
        } else if self.look != old {
            self.effects.push(Effect::Keep(self.look.clone()));
        }
        self.apply_look();
        if self.home.as_ref().is_some_and(|h| h.preview) {
            self.drop_home();
        }
    }

    /// The home screen again, at an empty beginning.
    pub(crate) fn come_home(&mut self) {
        if self.home.is_none() && self.blank() {
            self.show_home(false);
            self.moving(ms(200));
        }
    }

    /// The terminal can show pictures, with cells of this size, or cannot any more.
    pub fn set_pixels(&mut self, cell: Option<(u16, u16)>) {
        self.cell = cell;
        self.changed();
    }

    /// Nothing has been said yet at the place in view.
    pub(crate) fn blank(&self) -> bool {
        self.at == At::Step(ROOT)
            && self.sent.as_ref().is_none_or(|s| s.0.is_empty())
            && self.race_view.is_none()
            && self.travel.is_none()
            && !self.extras.iter().any(|e| e.0 == ROOT)
    }

    /// The first screen is what is shown, whole or on its way out.
    pub fn at_home(&self) -> bool {
        self.home.is_some() && self.page.is_none() && !self.desk.open
    }

    fn drop_home(&mut self) {
        if let Some(Home {
            panel: Some(mut p), ..
        }) = self.home.take()
            && self.cell.is_some()
        {
            self.stale.extend(p.clear());
        }
        self.pictures.had.1 = false;
    }

    /// Brings the companion and the home screen in line with everything else.
    fn feel(&mut self) {
        if self.old_look.is_some()
            && self
                .popup
                .as_ref()
                .is_none_or(|p| p.kind != crate::popup::Kind::Theme)
        {
            // Something else came in between.
            self.end_theme(false);
        }
        let blank = self.blank();
        let now = self.now;
        let (still, pet) = (self.reduced, self.pet);
        if let Some(h) = &mut self.home
            && !blank
            && !h.preview
        {
            let since = *h.leaving.get_or_insert(now);
            self.dirty = true;
            if still || now >= since + SHUTTER {
                self.drop_home();
                self.talk.follow();
                self.acts(Act::Wave, ms(2600));
            }
        }
        if self.act.is_some_and(|m| self.now >= m.1) {
            self.act = None;
        }
        let act = self.act_now();
        // A moment that was cut short is over. Nobody cheers a second time.
        if self.act.is_some_and(|m| m.0 != act) {
            self.act = None;
        }
        let light = self.theme.light;
        let Some(b) = &mut self.buddy else { return };
        b.on_light(light);
        // Left alone it finds something to do, and in the end falls asleep. A key wakes it.
        if self.posed != act || std::mem::take(&mut self.roused) {
            self.posed = act;
            b.set(act);
        }
        let racing = self.race_view.and_then(|r| self.races.get(&r));
        let mut others = racing.map_or(vec![], |r| r.runs.clone());
        // The leads of a team are there while somebody looks at them.
        if self.desk.open {
            let leads = self.runs.values().filter(|r| r.lead.is_some());
            others.extend(leads.map(|r| r.id));
        }
        for id in others {
            if let Some(r) = self.runs.get_mut(&id) {
                let done = (r.lead.is_some() && matches!(r.state, RunState::Done { .. }))
                    .then_some(Act::Coffee);
                let act = run_act(r).or(done).unwrap_or(match r.passed() {
                    Some(true) => Act::Pass,
                    Some(false) => Act::Fail,
                    None => Act::Idle,
                });
                let b = r
                    .buddy
                    .get_or_insert_with(|| Buddy::new(r.lead.unwrap_or(pet), still, id as u64));
                b.on_light(light);
                if r.posed != Some(act) {
                    r.posed = Some(act);
                    b.set(act);
                }
            }
        }
    }

    fn act_now(&self) -> Act {
        if self.travel.is_some() {
            return Act::Rewind;
        }
        if !self.asks.is_empty() || self.confirm.is_some() {
            return Act::Ask;
        }
        if let Some(d) = &self.dial {
            return d.act(self.now);
        }
        if let Some((a, _)) = self.act {
            return a;
        }
        if self
            .race_view
            .and_then(|r| self.races.get(&r))
            .is_some_and(|r| r.over.is_none())
        {
            return Act::Run;
        }
        if let At::Live(id) = self.at
            && let Some(a) = self.runs.get(&id).and_then(run_act)
        {
            return a;
        }
        if self.checking.is_some() {
            return Act::Test;
        }
        Act::Idle
    }

    pub(crate) fn acts(&mut self, act: Act, dur: Duration) {
        if self.buddy.is_some() {
            self.act = Some((act, self.now + dur));
        }
    }

    /// The picture moves only while somebody is likely to look at it.
    fn picture_moves(&self) -> bool {
        self.home.as_ref().is_some_and(|h| h.leaving.is_some())
            || (self.at_home() && self.focused && self.now < self.typed + RESTS)
    }

    /// Whether the user wants to be called when something happens now.
    fn calls(&self) -> bool {
        match self.notify {
            crate::Notify::Away => !self.focused,
            crate::Notify::Always => true,
            crate::Notify::Never => false,
        }
    }

    pub fn focus(&mut self, on: bool) {
        self.focused = on;
        if on {
            self.wake();
        }
    }

    // ------------------------------------------------------------ time

    /// Something moves for `dur` from now. Returns the time it may take, which is none with motion turned off.
    pub(crate) fn moving(&mut self, dur: Duration) -> Duration {
        self.dirty = true;
        let dur = if self.reduced { Duration::ZERO } else { dur };
        self.busy_until = self.busy_until.max(self.now + dur);
        dur
    }

    pub fn tick(&mut self, dt: Duration) {
        let was_busy = self.now < self.busy_until;
        let due = self.next_change().is_some_and(|d| d <= dt);
        self.now += dt;
        if was_busy || due {
            self.dirty = true;
        }
        let mut flowing = false;
        for r in self.runs.values_mut() {
            r.activity *= (-dt.as_secs_f32() / 0.5).exp();
            let behind = r.chars as f32 - r.shown;
            if behind > 0.0 {
                let step = (behind * dt.as_secs_f32() / 0.09).max(90.0 * dt.as_secs_f32());
                r.shown = if self.reduced {
                    r.chars as f32
                } else {
                    (r.shown + step).min(r.chars as f32)
                };
                flowing = true;
            }
            if let Some(b) = &mut r.buddy {
                b.tick(dt);
            }
        }
        if flowing {
            self.moving(ms(20));
        }
        self.talk.tick(dt);
        if self.notice.as_ref().is_some_and(|n| n.2 <= self.now) {
            self.notice = None;
            self.dirty = true;
        }
        if self
            .transition
            .as_ref()
            .is_some_and(|t| self.now >= t.start + DISSOLVE)
        {
            self.transition = None;
            self.dirty = true;
        }
        if self.want_diff.is_some_and(|t| self.now >= t) {
            self.want_diff = None;
            self.dirty = true;
        }
        let (awake, shown) = (self.picture_moves(), self.at_home());
        if let Some(p) = self.panel()
            && shown
        {
            let moved = p.shifting();
            p.tick(dt, awake);
            p.update(awake);
            // The text goes along when the layout changes, and characters are part of the text.
            if moved | p.shifting() | p.fresh() {
                self.dirty = true;
            }
        }
        if let Some(b) = &mut self.buddy {
            b.tick(dt);
        }
        if self.burst_until.take_if(|t| *t <= self.now).is_some()
            && let Some(b) = &mut self.burst
        {
            b.turn(false);
        }
        if let Some(b) = &mut self.burst {
            b.tick(dt);
            // The letters on it change with it.
            self.dirty |= b.next_frame().is_some() || b.there() > 0.0;
        }
        if self.parade.as_mut().is_some_and(|p| p.tick(dt)) {
            self.dirty = true;
        }
        self.feel();
    }

    /// When the next tick is due. None: nothing moves, wait for input.
    pub fn next_frame(&self) -> Option<Duration> {
        let panel = self
            .home
            .as_ref()
            .and_then(|h| h.panel.as_ref())
            .filter(|_| self.at_home());
        let picture = panel.and_then(|p| p.next_frame(self.picture_moves()));
        [self.next_change(), picture]
            .into_iter()
            .flatten()
            .min()
            .map(|d| d.max(ms(1)))
    }

    /// The same without the picture, which goes to the terminal by itself.
    fn next_change(&self) -> Option<Duration> {
        let (fast, slow) = (ms(16), if self.reduced { ms(1000) } else { ms(50) });
        let until = |t: Duration| t.saturating_sub(self.now).max(ms(1));
        let live = (self.live().next().is_some() || self.checking.is_some()).then_some(slow);
        let notice = self.notice.as_ref().map(|n| until(n.2));
        let act = self.act.map(|m| until(m.1));
        // The keys of a question count from a moment on; wake up then, to show it.
        let asked = self.asks.front().and_then(|q| q.shown);
        let asked =
            asked.or((self.page.is_some() || self.confirm.is_some()).then_some(self.asked_at));
        let arms = asked
            .map(|s| s + ASK_ARMS)
            .filter(|&s| s > self.now)
            .map(until);
        let diff = self.want_diff.map(until);
        let busy = (self.now < self.busy_until || self.talk.moving()).then_some(fast);
        let leaving = self
            .home
            .as_ref()
            .is_some_and(|h| h.leaving.is_some())
            .then_some(fast);
        let buddy = self.buddy.as_ref().filter(|_| self.hits.buddy.is_some());
        let copies = self
            .hits
            .copies
            .iter()
            .filter_map(|id| self.runs.get(id)?.buddy.as_ref()?.next_frame())
            .min();
        let buddy = buddy.and_then(Buddy::next_frame);
        let list = [
            busy,
            live,
            notice,
            act,
            arms,
            diff,
            leaving,
            buddy,
            copies,
            self.crew_next(),
            self.parade.as_ref().and_then(Parade::next_frame),
            self.burst.as_ref().and_then(rw_buddy::Burst::next_frame),
            // The light on the bar runs along.
            (self.dial.is_some() && !self.reduced).then_some(ms(33)),
            // As does what is below some lists.
            self.popup
                .as_ref()
                .filter(|p| crate::draw::foot::lives(p.kind) && !self.reduced)
                .map(|_| ms(50)),
        ];
        list.into_iter().flatten().min().map(|d| d.max(ms(1)))
    }

    /// Whether the screen is out of date. Asking resets it.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub(crate) fn touch(&mut self) {
        self.dirty = true;
    }

    /// The conversation has to be put together again.
    pub(crate) fn changed(&mut self) {
        self.version += 1;
        self.dirty = true;
    }

    pub fn take_commands(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.outbox)
    }

    pub(crate) fn say(&mut self, text: impl Into<String>, tone: Tone) {
        self.notice = Some((text.into(), tone, self.now + ms(5000)));
        self.moving(ms(200));
    }

    pub(crate) fn wake(&mut self) {
        self.typed = self.now;
        self.roused = true;
        self.dirty = true;
    }

    /// The terminal said which colours it uses.
    pub fn set_ground(&mut self, ground: Color, ink: Option<Color>) {
        if self.mode == Mode::Auto {
            let light = crate::theme::luma(ground) > 128;
            // Someone who asked for the other kind keeps it.
            if crate::theme::wished_light().is_some_and(|w| w != light) {
                return;
            }
            let ink = ink
                .or((light == self.theme.light).then_some(self.theme.ink))
                .unwrap_or_else(|| {
                    Theme::new(
                        if light { Mode::Light } else { Mode::Dark },
                        self.theme.colors,
                    )
                    .ink
                });
            self.set_theme(Theme::on(ground, ink, light, self.theme.colors));
        }
    }

    pub(crate) fn set_theme(&mut self, theme: Theme) {
        self.theme = self.with_accent(theme);
        self.apply_look();
        self.talk.forget();
        self.changed();
    }

    pub fn set_files(&mut self, files: Vec<String>) {
        self.files = Some(files);
        self.refresh_popup();
        self.dirty = true;
    }

    /// Files that git leaves out, which are found a moment later.
    pub fn set_ignored(&mut self, files: Vec<String>) {
        self.ignored = files;
        // Whoever goes through the list already keeps their place in it.
        if self.popup.as_ref().is_none_or(|p| !p.moved) {
            self.refresh_popup();
        }
        self.dirty = true;
    }

    // ------------------------------------------------------------ events

    pub fn update(&mut self, event: Event) {
        self.dirty = true;
        let (host, asked) = (&self.host, &self.asked_model);
        let cost = |model: Option<&str>, usage: &Usage| {
            host.as_ref()?.cost(model.or(asked.as_deref()), usage)
        };
        self.desk.hear(self.now, &event, &cost);
        self.keep_crew();
        if let Event::Text { run, .. }
        | Event::Thinking { run, .. }
        | Event::ToolStarted { run, .. }
        | Event::ToolEnded { run, .. }
        | Event::RunChanged { run, .. }
        | Event::Waiting { run, .. } = &event
            && let Some(r) = self.runs.get_mut(run)
        {
            r.heard = self.now;
        }
        match event {
            Event::Waiting { run, until, reason } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.wait = Some((until, one_line(&reason)));
                }
            }
            Event::Diagnostics { step, items } => {
                // Each report takes the place of the last one; a clean one just takes it away.
                self.extras
                    .retain(|(s, e)| !(*s == step && matches!(e, Extra::Found(_))));
                self.changed();
                if !items.is_empty() {
                    let mut items = items;
                    items.sort_by_key(|d| (d.severity, d.path.clone(), d.line));
                    self.extra(step, Extra::Found(items));
                }
            }
            Event::Ready {
                project,
                model,
                tree,
            } => self.ready(project, model, tree),
            Event::RunStarted {
                run,
                from,
                race,
                lane,
            } => self.run_started(run, from, race, lane),
            Event::RunChanged { run, state, note } => self.run_changed(run, state, note),
            Event::Text { run, text } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.wait = None;
                    r.cleaners[0].push(&text, &mut r.text);
                    r.chars = r.text.chars().count();
                    r.activity = (r.activity + 0.35).min(1.0);
                }
            }
            Event::Thinking { run, text } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.wait = None;
                    r.cleaners[1].push(&text, &mut r.thinking);
                    keep_tail(&mut r.thinking);
                    r.activity = (r.activity + 0.2).min(1.0);
                }
            }
            Event::ToolStarted { run, call } => {
                let since = self.now;
                if let Some(r) = self.runs.get_mut(&run) {
                    r.shown = r.chars as f32;
                    r.tools.push(LiveTool {
                        call,
                        out: String::new(),
                        cleaner: Cleaner::default(),
                        ended: None,
                        since,
                    });
                    r.activity = 1.0;
                }
            }
            Event::ToolOutput { run, call_id, text } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.activity = (r.activity + 0.3).min(1.0);
                    if let Some(t) = r.tools.iter_mut().find(|t| t.call.id == call_id) {
                        t.cleaner.push(&text, &mut t.out);
                        keep_tail(&mut t.out);
                    }
                }
            }
            Event::ToolEnded {
                run,
                call_id,
                ok,
                output,
            } => self.tool_ended(run, &call_id, ok, output),
            Event::StepAdded { step } => {
                self.early.insert(step.id, step);
                while let Some(s) = self.early.remove(&(self.tree.steps.len() as StepId)) {
                    self.step_added(s);
                }
            }
            Event::Ask {
                id,
                run,
                question,
                detail,
                more,
            } => {
                let seen = |text: &str| {
                    let lines = text.trim_end().split('\n').map(visible_name);
                    lines.collect::<Vec<_>>().join("\n")
                };
                self.asks.push_back(Question {
                    id,
                    run,
                    text: visible_name(question.trim()),
                    detail: seen(&detail),
                    more: seen(&more),
                    unfolded: false,
                    shown: None,
                    open: None,
                    always: None,
                });
                self.show_ask();
                if self.calls() {
                    self.effects
                        .push(Effect::Attention("A question is waiting for you".into()));
                }
            }
            Event::RaceEnded { race, winner } => self.race_ended(race, winner),
            Event::Diff { step, whole, text } => {
                if self.diffs.len() > 400 {
                    self.diffs.clear();
                    self.asked.clear();
                    self.asked.insert((step, whole));
                }
                self.diffs.insert((step, whole), Rc::new(parse(&text)));
                self.land();
                self.changed();
            }
            Event::ApplyPlanned { step, plan } => {
                self.landing_planned(step, &plan);
                if let Some(Page::Review {
                    step: s, plan: p, ..
                }) = &mut self.page
                    && *s == step
                {
                    *p = Some(plan);
                    self.ask_anew();
                    self.moving(ms(160));
                }
            }
            Event::CommitsPlanned { step, plan } => self.commits = Some((step, plan)),
            Event::CommitsBrought { brought, .. } => {
                let notes = brought.notes.join("\n");
                self.brought = Some(brought);
                if !notes.is_empty() {
                    self.update(Event::Notice {
                        title: "Commits".into(),
                        text: notes,
                    });
                }
            }
            Event::Applied { step, id, files } => {
                // The engine gives no id when there was nothing to copy, so there is nothing to take back either.
                if !id.is_empty() {
                    self.applied = Some((step, id, files));
                    self.acts(Act::Pass, ms(2500));
                }
                if matches!(self.page, Some(Page::Review { .. })) {
                    self.close_page();
                }
                let s = if files == 1 { "" } else { "s" };
                let more = self.tell_brought();
                self.say(
                    format!(
                        "Applied {files} file{s} to {}{more}. /unapply reverses it",
                        self.folder()
                    ),
                    Tone::Good,
                );
            }
            Event::Unapplied { .. } => {
                self.applied = None;
                self.acts(Act::Rewind, ms(1600));
                self.say(format!("{} is as it was before", self.folder()), Tone::Good);
            }
            Event::Actions { list } => {
                self.actions = list
                    .into_iter()
                    .map(|a| Action {
                        name: one_line(&a.name),
                        about: one_line(&a.about),
                        args: one_line(&a.args),
                        source: one_line(&a.source),
                    })
                    .collect();
                self.refresh_popup();
            }
            Event::ModelChanged { model, effort } => {
                let old = std::mem::replace(&mut self.model, one_line(&model));
                self.effort = effort.map(|e| one_line(&e));
                if let Some(m) = self.wants_model.take() {
                    self.beside = self
                        .host
                        .as_ref()
                        .and_then(|h| h.beside(Some(&m)))
                        .unwrap_or_default();
                    self.asked_model = Some(m);
                }
                self.context = None;
                let how = self
                    .effort
                    .as_ref()
                    .map_or(String::new(), |e| format!(", {e} effort"));
                // The name stands beside it, so with the same model only the rest is news.
                let news = match &self.effort {
                    Some(e) if old == self.model => format!("New work gets {e} effort"),
                    _ => format!("New work uses {}{how}", self.model),
                };
                self.say(news, Tone::Good);
            }
            Event::Todos { run, items } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.todos = items
                        .into_iter()
                        .map(|t| Todo {
                            text: one_line(&t.text),
                            ..t
                        })
                        .collect();
                    self.moving(ms(160));
                }
            }
            Event::Delegated {
                parent,
                child,
                title,
            } => {
                let after = self.runs.get(&parent).map_or(ROOT, |r| r.last);
                let mut run = self.new_run(child, after, None, 0);
                (run.parent, run.title) = (Some(parent), one_line(&title));
                self.runs.insert(child, run);
                self.changed();
            }
            Event::Lead { run, name } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.lead = Pet::find(&name);
                }
            }
            Event::Queued { run, text, steered } => {
                self.queued.retain(|q| *q != text);
                if steered {
                    // It is part of the conversation from now on.
                    if let Some(i) = self.passed.iter().position(|p| *p == (run, text.clone())) {
                        self.passed.remove(i);
                    }
                } else if self.run_at() == Some(run) || self.at == At::Live(run) {
                    self.say("Waiting for this to finish", Tone::Plain);
                }
            }
            Event::Context { run, used, limit } => {
                if self.runs.get(&run).is_none_or(|r| r.parent.is_none()) {
                    self.context = Some((used, limit));
                }
            }
            Event::Compacted { run, before, after } => {
                let at = self.runs.get(&run).map_or(self.anchor(), |r| r.last);
                self.extra(at, Extra::Compacted { before, after });
            }
            Event::Checked {
                step,
                command,
                passed,
                note,
            } => {
                if let Some(c) = self.cells.get_mut(step as usize) {
                    c.pulse = Some(self.now);
                }
                self.moving(PULSE);
                self.checking.take_if(|c| c.0 == step);
                // A bisect tries many steps on its way. Their dots light up; only what it finds is worth words.
                let tries = format!("step {step}: ");
                if self
                    .live()
                    .any(|r| r.state == RunState::Checking && r.note.starts_with(&tries))
                {
                    let line = one_line(&command);
                    let b = self.bisect.get_or_insert_default();
                    if b.command != line {
                        (b.command, b.marks) = (line, HashMap::new());
                    }
                    b.marks.insert(step, passed);
                    self.last_check = Some(command);
                    return;
                }
                self.checks.insert(
                    step,
                    crate::verdict::Verdict {
                        ok: passed,
                        command: one_line(&command),
                    },
                );
                self.acts(if passed { Act::Pass } else { Act::Fail }, ms(2500));
                let extra = Extra::Checked {
                    command: one_line(&command),
                    passed,
                    note: clean(&note),
                };
                // A new answer to the same question replaces the old one.
                self.extras.retain(|(s, e)| {
                    !(*s == step
                        && matches!((e, &extra), (Extra::Checked { command: a, .. }, Extra::Checked { command: b, .. }) if a == b))
                });
                self.extra(step, extra);
            }
            Event::BisectEnded {
                from: _,
                step,
                note,
            } => {
                let note = crate::draw::talk::near(self, &clean(&note));
                match step.filter(|&s| self.tree.get(s).is_some()) {
                    Some(s) => {
                        let tried = self.bisect.take();
                        self.enter_travel();
                        self.bisect = tried;
                        self.select(At::Step(s));
                        let said = crate::draw::talk::reason(&note)
                            .1
                            .into_iter()
                            .map(String::from)
                            .collect();
                        let path = self.tree.path(s);
                        let before = path.into_iter().rev().skip(1).find(|p| {
                            let marks = self.bisect.as_ref().map(|b| &b.marks);
                            marks.is_some_and(|m| m.get(p) == Some(&true))
                        });
                        let command = self.last_check.clone().unwrap_or_default();
                        self.extra(
                            s,
                            Extra::Blame {
                                step: s,
                                command: one_line(&command),
                                before,
                                said,
                            },
                        );
                    }
                    None => {
                        self.bisect = None;
                        let at = self.anchor();
                        self.extra(
                            at,
                            Extra::Notice {
                                title: "No step to blame".into(),
                                text: note,
                            },
                        );
                    }
                }
            }
            Event::Notice { title, text } => {
                self.forget_silent();
                if std::mem::take(&mut self.asked_report) {
                    let memory = crate::Memory::read(&text).filter(|_| title == "Context");
                    if let Some(memory) = memory {
                        self.open_page(Page::Memory(memory));
                        self.moving(ms(1600));
                        return;
                    }
                    return self.report(one_line(&title), clean(&text));
                }
                let at = self.anchor();
                self.extra(
                    at,
                    Extra::Notice {
                        title: one_line(&title),
                        text: clean(&text),
                    },
                );
            }
            Event::Interrupted { id, files } => {
                self.confirm = Some(Confirm::Restore { id, files });
                self.ask_anew();
                self.moving(GROW);
            }
            Event::Error { run, text } => self.error(run, text),
            Event::Question {
                id,
                run,
                question,
                detail,
                choices,
                several,
                typed,
            } => {
                let choices = choices.iter().map(|c| Choice {
                    label: c.label.clone(),
                    about: one_line(&c.about),
                });
                let open = crate::crew::Open {
                    choices: choices.collect(),
                    several,
                    typed,
                    ..Default::default()
                };
                self.asks.push_back(Question {
                    id,
                    run,
                    text: visible_name(question.trim()),
                    detail: detail
                        .trim_end()
                        .split('\n')
                        .map(visible_name)
                        .collect::<Vec<_>>()
                        .join("\n"),
                    more: String::new(),
                    unfolded: false,
                    shown: None,
                    open: Some(open),
                    always: None,
                });
                self.show_ask();
                if self.calls() {
                    self.effects
                        .push(Effect::Attention("A question is waiting for you".into()));
                }
            }
            Event::MayAlways { id, about } => {
                // The answers move, so what was marked before is not what was meant.
                if self.asks.front().is_some_and(|q| q.id == id) {
                    (self.mark, self.digit) = (None, None);
                }
                if let Some(q) = self.asks.iter_mut().find(|q| q.id == id) {
                    q.always = Some(one_line(&about));
                }
            }
            Event::Answered { id } => {
                self.asks.retain(|q| q.id != id);
                self.show_ask();
            }
            Event::RunBy { run, who, name, .. } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.who = one_line(&who);
                    r.by = name;
                    self.changed();
                }
            }
            Event::AsideText { id, text } => {
                if let Some(a) = self.aside(id) {
                    a.wait = None;
                    a.cleaner.push(&text, &mut a.text);
                }
            }
            Event::AsideWaiting { id, until, reason } => {
                if let Some(a) = self.aside(id) {
                    a.wait = Some((until, one_line(&reason)));
                }
            }
            Event::AsideEnded { id, error } => {
                if let Some(a) = self.aside(id) {
                    (a.over, a.wait) = (true, None);
                    a.error = error.map(|e| clean(&e));
                }
            }
            Event::AsideSpent { model, usage } => {
                self.asides.0 += 1;
                self.asides.1 += usage;
                self.add_price(model, &usage);
            }
            Event::Jobs { list } => self.jobs_came(list),
            Event::Screen { id, screen } => self.screen_came(id, screen),
            Event::Goal { goal } => {
                self.goal = goal;
                self.changed();
            }
            Event::Loop { info } => {
                self.looping = info;
                self.changed();
            }
            Event::Guests { list } => {
                self.guests = Some(list);
                if self
                    .popup
                    .as_ref()
                    .is_some_and(|p| p.kind == crate::popup::Kind::Runner)
                {
                    self.refresh_popup();
                }
            }
            // The crew view tells about workflows.
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    fn ready(&mut self, project: PathBuf, model: String, tree: Tree) {
        self.project = home_short(&project);
        self.root = project;
        self.model = one_line(&model);
        self.tree = tree;
        self.tree
            .steps
            .iter_mut()
            .for_each(|s| s.title = one_line(&s.title));
        for s in self
            .tree
            .steps
            .iter()
            .filter(|s| s.kind == StepKind::User && s.layer.is_none())
        {
            if let Some(text) = s.asked().filter(|t| rw_core::by_user(t)) {
                self.editor.remember_prompt(text);
            }
        }
        for i in 0..self.tree.steps.len() {
            let (run, usage) = (self.tree.steps[i].run, self.tree.steps[i].usage);
            self.add_cost(run, &usage);
        }
        if std::mem::take(&mut self.unconnected) {
            self.first_connect();
        }
        let last = self.tree.steps.len().saturating_sub(1) as StepId;
        (self.at, self.main) = (At::Step(last), At::Step(last));
        if last > 0 {
            // Someone who comes back wants to go on, not to look at pictures.
            self.drop_home();
            self.acts(Act::Wave, ms(2600));
        }
        self.ready = true;
        if self.host.is_some() {
            self.effects.push(Effect::ListSessions);
        }
        self.tape = Tape::default();
        self.talk.forget();
        self.cells.clear();
        self.layout();
        self.head = Ease::at(self.head.to);
        self.tail = self.head;
        self.changed();
        if self
            .hasty
            .take()
            .is_some_and(|text| text == self.editor.text())
        {
            self.submit();
        }
    }

    fn add_cost(&mut self, run: RunId, usage: &Usage) {
        if *usage == Usage::default() {
            return;
        }
        let by = self.runs.get(&run).and_then(|r| r.by.clone());
        self.add_price(by.or(self.asked_model.clone()), usage);
    }

    fn add_price(&mut self, model: Option<String>, usage: &Usage) {
        let model = model.as_deref();
        match self.host.as_ref().and_then(|h| h.cost(model, usage)) {
            Some(c) => self.spent.0 += c,
            None => self.spent.1 = false,
        }
    }

    pub fn set_past(&mut self, list: Vec<SessionInfo>) {
        let asked: Vec<&String> = list.iter().rev().flat_map(|s| &s.prompts).collect();
        self.editor.remember_older(&asked);
        self.sessions = list;
        self.dirty = true;
    }

    pub fn set_sizes(&mut self, sizes: Vec<(String, String)>) {
        let clean = |(id, size): (String, String)| (id, one_line(&size));
        self.sizes = sizes.into_iter().map(clean).collect();
        if let Some(p) = self.popup.as_ref().filter(|p| p.kind == Kind::Session) {
            let (at, top, moved) = (p.at, p.top, p.moved);
            self.refresh_popup();
            if let Some(p) = &mut self.popup {
                (p.at, p.top, p.moved) = (at, top, moved);
            }
        }
        self.dirty = true;
    }

    /// A session the user wanted gone, with the room that made or why it is still there.
    pub fn deleted(&mut self, id: &str, result: Result<String, String>) {
        let at = self.going.iter().position(|g| g.1.id == id);
        let old = at.map(|at| self.going.remove(at));
        match result {
            Ok(room) => self.say(
                format!("Deleted. {} are free again", one_line(&room)),
                Tone::Good,
            ),
            Err(e) => {
                self.say(one_line(&e), Tone::Bad);
                if let Some((at, old)) = old {
                    self.sessions.insert(at.min(self.sessions.len()), old);
                }
            }
        }
    }

    pub fn set_models(&mut self, found: Result<Vec<ModelChoice>, String>) {
        match found {
            Ok(list) => {
                let list = list.into_iter().map(|m| ModelChoice {
                    id: one_line(&m.id),
                    about: one_line(&m.about),
                });
                self.models = Some(list.collect());
            }
            Err(e) => self.say(
                format!("Cannot list the models: {}", one_line(&e)),
                Tone::Bad,
            ),
        }
        if self
            .popup
            .as_ref()
            .is_some_and(|p| matches!(p.kind, Kind::Model | Kind::Fallback | Kind::Helpers))
        {
            self.refresh_popup();
        }
        self.dirty = true;
    }

    /// The look of the home screen is right on the screen, but not in the config.
    pub(crate) fn not_kept(&mut self, why: &str) {
        self.say(
            format!("This holds until you leave. {}", one_line(why)),
            Tone::Bad,
        );
    }

    /// A file the user asked for was written, or not.
    pub fn wrote(&mut self, path: &Path, result: std::io::Result<()>) {
        let shown = visible_name(&home_short(path));
        match result {
            Ok(()) => self.say(format!("Wrote {shown}"), Tone::Good),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => self.say(
                format!("{shown} exists already and was left alone"),
                Tone::Bad,
            ),
            Err(e) => self.say(format!("Cannot write {shown}: {e}"), Tone::Bad),
        }
    }

    /// For the tab of the terminal: the project, and whether it works or asks.
    pub(crate) fn window_title(&self) -> String {
        let what = if !self.asks.is_empty() {
            "has a question: "
        } else if self.live().next().is_some() {
            "at work: "
        } else {
            ""
        };
        format!("{what}{} - {}", self.folder(), self.name)
    }

    /// The project's folder by its own name, for sentences.
    pub(crate) fn folder(&self) -> &str {
        self.project
            .rsplit('/')
            .next()
            .filter(|n| !n.is_empty())
            .unwrap_or(&self.project)
    }

    /// The answer to a command: one line below the composer, or a page of its own when it needs more.
    pub(crate) fn report(&mut self, title: String, text: String) {
        let line = format!("{title}: {}", text.trim());
        if text.trim().lines().count() <= 1
            && crate::clean::width(&line) + 4 <= self.hits.width as usize
        {
            return self.say(line, Tone::Plain);
        }
        self.open_page(Page::Report { title, text });
    }

    pub(crate) fn extra(&mut self, at: StepId, e: Extra) {
        self.extras.push((at, e));
        self.talk.follow();
        self.changed();
    }

    pub(crate) fn title(&self, s: StepId) -> String {
        self.tree.get(s).map_or(String::new(), |s| {
            if s.kind == StepKind::Root {
                "the start".into()
            } else {
                s.title.clone()
            }
        })
    }

    /// An action that turned out to start nothing.
    fn forget_silent(&mut self) {
        self.sent.take_if(|s| s.0.is_empty());
    }

    fn error(&mut self, run: Option<RunId>, text: String) {
        let text = clean(&text);
        self.forget_silent();
        if run.is_none() {
            self.checking = None;
            if self.wants_model.take().is_some() {
                // Everything stays as it was, so a word is enough. The long story is for a program that cannot start.
                let first = text.lines().next().unwrap_or_default();
                return self.say(format!("{first} /connect shows who has models"), Tone::Bad);
            }
        }
        if let Some(Page::Review { error, sent, .. }) = &mut self.page
            && run.is_none()
        {
            (*error, *sent) = (Some(text), false);
            return;
        }
        if run.is_none()
            && let Some((prompt, armed)) = self.sent.take()
            && self.editor.is_empty()
        {
            self.editor.set(&prompt);
            self.armed = armed;
            if self.tree.steps.len() <= 1 && self.home.is_none() {
                return self.extra(ROOT, Extra::Error(text));
            }
        }
        let at = run
            .and_then(|r| self.runs.get(&r))
            .map_or(self.anchor(), |r| r.last);
        self.acts(Act::Fail, ms(2500));
        self.extra(at, Extra::Error(text));
    }

    fn tool_ended(&mut self, run: RunId, call_id: &str, ok: bool, output: String) {
        let Some(r) = self.runs.get_mut(&run) else {
            return;
        };
        let Some(t) = r.tools.iter_mut().find(|t| t.call.id == call_id) else {
            return;
        };
        t.ended = Some(ok);
        if t.out.is_empty() {
            t.out = clean(&output);
            keep_tail(&mut t.out);
        }
        // What never ran says nothing about the files.
        let refused = !ok && crate::draw::verbs::refused(&t.call, &output).is_some();
        let tested = crate::draw::verbs::is_test(&t.call) && !refused;
        let caught = tested && ok && r.broken;
        if tested {
            r.broken = !ok;
        }
        let blocked = refused || !ok && crate::draw::verbs::was_blocked(&output);
        if self.at == At::Live(run) && self.race_view.is_none() {
            if blocked {
                self.acts(Act::Block, ms(2600));
            } else if tested {
                self.acts(
                    if caught {
                        Act::Bug
                    } else if ok {
                        Act::Pass
                    } else {
                        Act::Fail
                    },
                    ms(2400),
                );
            }
        }
    }

    fn new_run(&self, id: RunId, from: StepId, race: Option<u32>, lane: u32) -> Run {
        Run {
            id,
            race,
            lane,
            last: from,
            state: RunState::Thinking,
            note: String::new(),
            text: String::new(),
            chars: 0,
            shown: 0.0,
            thinking: String::new(),
            tools: vec![],
            cleaners: Default::default(),
            since: self.now,
            heard: self.now,
            who: String::new(),
            by: None,
            ended: None,
            activity: 0.6,
            tokens: 0,
            todos: vec![],
            wait: None,
            broken: false,
            parent: None,
            title: String::new(),
            lead: None,
            buddy: None,
            posed: None,
        }
    }

    fn run_started(&mut self, id: RunId, from: StepId, race: Option<u32>, lane: u32) {
        let told = self
            .runs
            .get(&id)
            .map(|r| (r.parent, r.title.clone(), r.lead));
        let mut run = self.new_run(id, from, race, lane);
        (run.parent, run.title, run.lead) = told.unwrap_or_default();
        let helper = run.parent.is_some();
        self.runs.insert(id, run);
        let here = match self.at {
            At::Step(s) => s == from || self.tree.get(from).and_then(|f| f.parent) == Some(s),
            At::Live(_) => false,
        };
        let mut follow = !helper && self.travel.is_none() && (self.sent.is_some() || here);
        if let Some(n) = race {
            let first = !self.races.contains_key(&n);
            let armed = self.sent.as_ref().and_then(|s| s.1.clone());
            let entry = self.races.entry(n).or_insert_with(|| Race {
                from,
                runs: vec![],
                check: armed.and_then(|a| a.check),
                over: None,
                winner: None,
            });
            entry.runs.push(id);
            follow &= first;
            if follow {
                self.race_view = Some(n);
            }
        } else if follow {
            self.race_view = None;
        }
        if follow {
            self.sent = None;
            self.main = At::Live(id);
            self.talk.follow();
            self.at = At::Live(id);
        }
        self.layout();
        self.changed();
    }

    fn run_changed(&mut self, id: RunId, state: RunState, note: String) {
        let now = self.now;
        let Some(r) = self.runs.get_mut(&id) else {
            return;
        };
        let was = r.active();
        let tried = (r.state == RunState::Checking).then(|| r.note.clone());
        (r.state, r.note) = (state, one_line(&note));
        r.wait = None;
        if r.active() {
            r.ended = None;
            return;
        }
        r.ended.get_or_insert(now);
        let (last, helper, race) = (r.last, r.parent.is_some(), r.race);
        // Left-over live text of a run that broke off stays readable, but nothing is still running in it.
        r.tools.iter_mut().for_each(|t| {
            t.ended.get_or_insert(false);
        });
        r.shown = r.chars as f32;
        let took = r.seconds(now);
        self.asks.retain(|a| a.run != id);
        // What it did not read any more, the engine takes up by itself.
        self.passed.retain(|p| p.0 != id);
        self.show_ask();
        self.changed();
        if !was {
            return;
        }
        for at in [
            Some(&mut self.at),
            Some(&mut self.main),
            self.travel.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            if *at == At::Live(id) {
                *at = At::Step(last);
            }
        }
        self.live_cells.remove(&id);
        if let RunState::Done { passed: Some(p) } = state {
            let command = tried
                .filter(|c| !c.is_empty())
                .or_else(|| self.races.get(&race?)?.check.clone())
                .or_else(|| self.auto_check.clone())
                .map_or("the check".into(), |c| one_line(&c));
            self.checks
                .insert(last, crate::verdict::Verdict { ok: p, command });
            if let Some(c) = self.cells.get_mut(last as usize) {
                c.pulse = Some(now);
                self.moving(PULSE);
            }
        }
        self.layout();
        if helper || race.is_some() {
            return;
        }
        if state == RunState::Failed {
            self.acts(Act::Fail, ms(2600));
        }
        // The conversation says that it stopped.
        self.notice.take_if(|n| n.0 == "Stopping");
        if self.calls() && took >= 3 {
            let what = match state {
                RunState::Failed => "It broke off",
                RunState::Cancelled => "Stopped",
                _ => "Finished",
            };
            let what = format!("{what}: {}", self.title(last));
            self.effects.push(Effect::Attention(what));
        }
        let well = matches!(state, RunState::Done { passed } if passed != Some(false));
        if well && self.queued.is_empty() {
            self.turn_ended(last);
        }
        if !self.queued.is_empty() && self.at == At::Step(last) {
            if matches!(state, RunState::Done { .. }) {
                let text = self.queued.remove(0);
                self.sent = Some((text.clone(), None));
                self.outbox.push(Command::Queue { run: id, text });
            } else if self.editor.is_empty() {
                let text = self.queued.join("\n\n");
                self.queued.clear();
                self.editor.set(&text);
            }
        }
    }

    fn step_added(&mut self, mut step: Step) {
        step.title = one_line(&step.title);
        let (id, run) = (step.id, step.run);
        let parent = step.parent.unwrap_or(ROOT);
        let first_child = self.tree.children(parent).next().is_none();
        let kind = step.kind;
        let usage = step.usage;
        self.add_cost(run, &usage);
        self.tree.steps.push(step);
        let mut follow = self.travel.is_none()
            && self.at == At::Step(parent)
            && (self.sent.is_some() || (kind == StepKind::User && first_child))
            && kind == StepKind::User;
        let born = self.live_cells.get(&run).map(|c| c.lane.get(self.now));
        if let Some(r) = self.runs.get_mut(&run) {
            follow |= !r.active() && self.at == At::Step(r.last) && r.last == parent;
            r.last = id;
            r.heard = self.now;
            r.wait = None;
            r.text.clear();
            r.thinking.clear();
            r.tools.clear();
            r.cleaners = Default::default();
            (r.chars, r.shown) = (0, 0.0);
            r.tokens += usage.output;
        }
        let stopped = |r: &Run| r.state == RunState::Cancelled && r.last == parent;
        let known = |e: &(StepId, Extra)| e.0 == parent && matches!(e.1, Extra::Stopped);
        if kind == StepKind::User
            && self.runs.values().any(stopped)
            && !self.extras.iter().any(known)
        {
            self.extras.push((parent, Extra::Stopped));
        }
        if follow {
            (self.at, self.main) = (At::Step(id), At::Step(id));
        }
        self.layout();
        if let Some(lane) = born {
            let to = self.lanes.lane[id as usize] as f32;
            self.cells[id as usize].lane = Ease::at(lane);
            let dur = self.moving(LANE);
            self.cells[id as usize].lane.go(to, self.now, dur);
        }
        self.cells[id as usize].born = Some(self.now);
        self.moving(BORN);
        self.changed();
    }

    fn race_ended(&mut self, race: u32, winner: Option<StepId>) {
        let Some(r) = self.races.get_mut(&race) else {
            return;
        };
        (r.over, r.winner) = (Some(self.now), winner);
        let (runs, checked) = (r.runs.clone(), r.check.is_some());
        let watching = self.race_view == Some(race);
        // Somebody may look at one of its lanes.
        let here = watching || self.run_at().is_some_and(|r| runs.contains(&r));
        let lane = winner
            .and_then(|w| {
                self.runs
                    .values()
                    .find(|r| r.last == w && runs.contains(&r.id))
            })
            .map(|r| r.lane + 1);
        let what = match (winner, lane) {
            (Some(w), lane) if (w as usize) < self.tree.steps.len() => {
                // Whoever watched the race or one of its lanes is in the winner now, so that /apply asks for what
                // has won. Somebody who travels chose the place himself.
                let moves = here && self.travel.is_none();
                if moves {
                    self.race_view = None;
                    self.main = At::Step(w);
                    self.select(At::Step(w));
                    self.talk.follow();
                }
                self.cells[w as usize].pulse = Some(self.now);
                self.moving(PULSE);
                self.acts(Act::Pass, ms(3000));
                // What was asked for meanwhile is for the winner.
                let next = here && !self.queued.is_empty();
                if next {
                    let text = self.queued.remove(0);
                    self.sent = Some((text.clone(), None));
                    self.outbox.push(Command::Prompt { at: w, text });
                }
                let won = lane.map_or("The race is over".into(), |l| format!("Lane {l} won"));
                let what = match (moves, next) {
                    (_, true) => format!("{won}. Your next message went to it"),
                    (true, _) => format!("{won}, you are in it now. /apply reviews it"),
                    _ => format!("{won} the race with step {w}"),
                };
                self.say(what.clone(), Tone::Good);
                what
            }
            _ => {
                if here && !self.queued.is_empty() && self.editor.is_empty() {
                    let text = std::mem::take(&mut self.queued).join("\n\n");
                    self.editor.set(&text);
                }
                self.acts(Act::Fail, ms(2600));
                let what = if checked {
                    "No lane passed the check"
                } else {
                    "The race is over. It had no check, so no lane won"
                };
                self.say(what, Tone::Bad);
                what.into()
            }
        };
        if self.calls() {
            self.effects.push(Effect::Attention(what));
        }
        self.changed();
    }

    // ------------------------------------------------------------ the playhead

    /// The step the playhead builds on.
    pub fn anchor(&self) -> StepId {
        match self.at {
            At::Step(s) => s,
            At::Live(r) => self.runs.get(&r).map_or(ROOT, |r| r.last),
        }
    }

    /// The run being looked at, live or finished.
    pub fn run_at(&self) -> Option<RunId> {
        match self.at {
            At::Live(r) => Some(r),
            At::Step(s) => self
                .tree
                .get(s)
                .map(|s| s.run)
                .filter(|r| self.runs.contains_key(r)),
        }
    }

    pub(crate) fn live(&self) -> impl Iterator<Item = &Run> {
        self.runs.values().filter(|r| r.active())
    }

    pub(crate) fn index(&self, at: At) -> Option<usize> {
        match at {
            At::Step(s) => Some(s as usize).filter(|&s| s < self.tree.steps.len()),
            At::Live(id) => self
                .live()
                .position(|r| r.id == id)
                .map(|i| self.tree.steps.len() + i),
        }
    }

    pub(crate) fn item(&self, index: usize) -> At {
        let steps = self.tree.steps.len();
        match index.checked_sub(steps).and_then(|i| self.live().nth(i)) {
            Some(r) => At::Live(r.id),
            None => At::Step(index as StepId),
        }
    }

    /// Move the playhead, with everything that follows it.
    pub fn select(&mut self, at: At) {
        if self.index(at).is_none() {
            return;
        }
        if at != self.at {
            let place = |s: &Self, at| {
                s.index(at)
                    .and_then(|i| Some((*s.lanes.depth.get(i)?, s.lanes.lane[i])))
            };
            let forward = place(self, at) >= place(self, self.at);
            self.at = at;
            if self.transition.is_none() && !self.reduced {
                self.transition = Some(Transition {
                    forward,
                    start: self.now,
                    old: self.shot.clone(),
                });
                self.moving(DISSOLVE);
            }
            self.talk.follow();
            self.selection = None;
        }
        self.layout();
        self.changed();
    }

    pub(crate) fn enter_travel(&mut self) {
        if self.travel.is_none() && !self.tree.steps.is_empty() {
            self.forget_bisect();
            self.travel = Some(self.at);
            self.notice = None;
            self.race_view = None;
            if self.popup.is_some() {
                self.close_popup();
            }
            self.moving(GROW);
            self.changed();
        }
    }

    /// Stay at the step under the playhead, or go back to where the travel began.
    pub(crate) fn end_travel(&mut self, stay: bool) {
        let Some(home) = self.travel.take() else {
            return;
        };
        self.forget_bisect();
        self.moving(GROW);
        if stay {
            self.main = self.at;
        } else {
            self.select(home);
        }
        if let At::Live(r) = self.at {
            self.race_view = self.runs.get(&r).and_then(|r| r.race);
        }
        self.layout();
        self.changed();
        if stay {
            self.come_home();
        }
    }

    /// Place every cell again and let whatever changed ease to its new spot.
    fn layout(&mut self) {
        let steps = self.tree.steps.len();
        let mut parents: Vec<_> = self
            .tree
            .steps
            .iter()
            .map(|s| s.parent.map(|p| p as usize))
            .collect();
        parents.extend(self.live().map(|r| Some(r.last as usize)));
        self.lanes = place(&parents, self.index(self.main).unwrap_or(0));

        let here = self.index(self.at).unwrap_or(0);
        let mut lit = vec![0.3f32; parents.len()];
        let racing: HashSet<RunId> = self
            .races
            .values()
            .filter(|r| r.over.is_none())
            .flat_map(|r| r.runs.iter().copied())
            .collect();
        for i in 0..lit.len() {
            let run = match self.item(i) {
                At::Step(s) => self.tree.steps[s as usize].run,
                At::Live(r) => r,
            };
            let ahead = parents[i].is_some_and(|p| p == here || lit.get(p) == Some(&0.55));
            if i > here && ahead && self.lanes.lane[i] == self.lanes.lane[here] {
                lit[i] = 0.55;
            } else if racing.contains(&run) {
                lit[i] = 0.75;
            }
        }
        let mut at = Some(here);
        while let Some(i) = at.filter(|&i| i < lit.len()) {
            lit[i] = 1.0;
            at = parents[i].filter(|&p| p < i);
        }

        let now = self.now;
        let dur = if self.reduced { Duration::ZERO } else { LANE };
        let mut moved = false;
        let ids: Vec<_> = (steps..parents.len()).map(|i| self.item(i)).collect();
        for i in 0..parents.len() {
            let fresh = Cell {
                lane: Ease::at(self.lanes.lane[i] as f32),
                lit: Ease::at(lit[i]),
                born: None,
                pulse: None,
            };
            let cell = match i.checked_sub(steps).map(|k| ids[k]) {
                Some(At::Live(r)) => self.live_cells.entry(r).or_insert(fresh),
                _ => {
                    if self.cells.len() <= i {
                        self.cells.push(fresh);
                    }
                    &mut self.cells[i]
                }
            };
            moved |= cell.lane.go(self.lanes.lane[i] as f32, now, dur);
            moved |= cell.lit.go(lit[i], now, dur);
        }
        let x = self.lanes.depth.get(here).map_or(1, |d| d + 1) as f32;
        moved |= self.head.go(x, now, dur.min(HEAD));
        if self.tail.go(x, now, dur.min(TAIL)) {
            self.moving(TAIL);
        }
        if moved {
            self.moving(LANE);
        }
    }

    pub(crate) fn back(&mut self) {
        let to = match self.at {
            At::Live(_) => Some(self.anchor()),
            At::Step(s) => self.tree.get(s).and_then(|s| s.parent),
        };
        if let Some(to) = to {
            self.ahead.insert(to, self.at);
            self.select(At::Step(to));
        }
    }

    pub(crate) fn next_of(&self, at: At) -> Option<At> {
        let At::Step(s) = at else { return None };
        if let Some(&a) = self.ahead.get(&s)
            && self.index(a).is_some()
            && (a != At::Step(s))
        {
            return Some(a);
        }
        let steps = self.tree.children(s).map(|c| At::Step(c.id));
        let live = self.live().filter(|r| r.last == s).map(|r| At::Live(r.id));
        steps
            .chain(live)
            .min_by_key(|&a| self.index(a).map_or(usize::MAX, |i| self.lanes.lane[i]))
    }

    pub(crate) fn forward(&mut self) {
        if let Some(to) = self.next_of(self.at) {
            self.select(to);
        }
    }

    pub(crate) fn go_to_start(&mut self) {
        let path = self.tree.path(self.anchor());
        for w in path.windows(2) {
            self.ahead.insert(w[0], At::Step(w[1]));
        }
        if let At::Live(_) = self.at {
            self.ahead.insert(self.anchor(), self.at);
        }
        self.select(At::Step(ROOT));
    }

    pub(crate) fn go_to_end(&mut self) {
        let mut at = self.at;
        for _ in 0..=self.lanes.length {
            match self.next_of(at) {
                Some(n) => at = n,
                None => break,
            }
        }
        self.select(at);
    }

    /// To the nearest step on the next track up or down.
    pub(crate) fn change_lane(&mut self, down: bool) {
        let Some(here) = self.index(self.at) else {
            return;
        };
        let (lane, depth) = (self.lanes.lane[here], self.lanes.depth[here]);
        let best = (0..self.lanes.lane.len())
            .filter(|&i| {
                if down {
                    self.lanes.lane[i] > lane
                } else {
                    self.lanes.lane[i] < lane
                }
            })
            .min_by_key(|&i| {
                let d = self.lanes.depth[i];
                (
                    self.lanes.lane[i].abs_diff(lane),
                    d.abs_diff(depth),
                    d > depth,
                )
            });
        if let Some(i) = best {
            self.select(self.item(i));
        }
    }

    /// Whether a prompt here would branch off rather than carry on.
    pub(crate) fn forks(&self) -> bool {
        matches!(self.at, At::Step(s) if self.tree.children(s).next().is_some()
            || self.live().any(|r| r.last == s))
    }

    /// Files that were changed on the way to what is in view and are not in the user's folder.
    pub(crate) fn unapplied(&self) -> usize {
        let path = self.tree.path(self.anchor());
        let from = self
            .applied
            .as_ref()
            .and_then(|a| path.iter().position(|s| *s == a.0))
            .map_or(0, |i| i + 1);
        let steps = path[from..].iter().filter_map(|&s| self.tree.get(s));
        steps
            .flat_map(|s| &s.changes)
            .map(|c| &c.path)
            .collect::<HashSet<_>>()
            .len()
    }

    // ------------------------------------------------------------ files

    pub(crate) fn ask_diff(&mut self, step: StepId, whole: bool) {
        if self.asked.insert((step, whole)) {
            self.outbox.push(Command::Diff { step, whole });
            self.want_diff = Some(self.now);
        }
    }

    /// The nearest step at or before the playhead that has files of its own.
    pub(crate) fn layer_step(&self) -> Option<StepId> {
        let path = self.tree.path(self.anchor());
        path.into_iter()
            .rev()
            .find(|&s| self.tree.steps[s as usize].layer.is_some())
    }

    pub(crate) fn show_ask(&mut self) {
        let now = self.now;
        if let Some(q) = self.asks.front_mut()
            && q.shown.is_none()
        {
            q.shown = Some(now);
            self.ask_scroll = 0;
            (self.mark, self.digit) = (None, None);
            if self.popup.is_some() {
                self.close_popup();
            }
            self.dial = None;
            self.notice = None;
            self.moving(GROW);
        }
    }

    /// A question of the interface itself is there from now on, and nothing is marked yet.
    pub(crate) fn ask_anew(&mut self) {
        (self.mark, self.digit) = (None, None);
        self.asked_at = self.now;
    }

    /// What the review can be answered with right now, and the words for it.
    pub(crate) fn rulings(&self) -> Vec<(Ruling, String)> {
        let Some(Page::Review {
            plan: Some(p),
            sent: false,
            out,
            picking: None,
            ..
        }) = &self.page
        else {
            return vec![];
        };
        let free = p
            .changes
            .iter()
            .filter(|c| !p.conflicts.contains(&c.path))
            .count();
        let n = self.wanted_files().len();
        let files = |n: usize| {
            if n == 1 {
                "1 file".to_string()
            } else {
                format!("{n} files")
            }
        };
        let mut list = vec![];
        if n > 0 {
            let rest = !p.conflicts.is_empty() && out.is_empty();
            let yes = if rest {
                format!("Yes, apply the other {}", files(n))
            } else {
                "Yes".into()
            };
            list.push((Ruling::Apply, yes));
        }
        if free > 1 {
            list.push((Ruling::Choose, "Choose the files".into()));
        }
        if free > 0 {
            list.push((Ruling::No, "No".into()));
        }
        self.commit_rulings(&mut list);
        list
    }

    /// The files of the review that a yes would apply.
    pub(crate) fn wanted_files(&self) -> Vec<&Change> {
        let Some(Page::Review {
            plan: Some(p), out, ..
        }) = &self.page
        else {
            return vec![];
        };
        let all = p.changes.iter().enumerate();
        all.filter(|(i, c)| !out.contains(i) && !p.conflicts.contains(&c.path))
            .map(|(_, c)| c)
            .collect()
    }

    /// The side question that is open, if it is this one.
    fn aside(&mut self, id: u32) -> Option<&mut Aside> {
        match &mut self.page {
            Some(Page::Aside(a)) if a.id == id => Some(a),
            _ => None,
        }
    }

    /// `/btw`: asks something on the side, and shows the answer in a page of its own.
    pub(crate) fn ask_aside(&mut self, question: &str) {
        self.last_aside += 1;
        let id = self.last_aside;
        self.open_page(Page::Aside(Aside {
            id,
            question: visible_name(question),
            ..Aside::default()
        }));
        self.outbox.push(Command::Aside {
            id,
            at: self.anchor(),
            text: question.into(),
        });
    }

    /// Nobody would see the rest of the answer.
    fn leave_aside(&mut self) {
        if let Some(Page::Aside(a)) = &self.page
            && !a.over
        {
            let id = a.id;
            self.outbox.push(Command::StopAside { id });
        }
    }

    pub(crate) fn open_page(&mut self, page: Page) {
        // What was said before would hide the keys of the page.
        self.notice = None;
        self.leave_aside();
        self.stand_up();
        self.start_reading();
        if !matches!(page, Page::Pets) {
            self.drop_parade();
        }
        self.ask_anew();
        self.page = Some(page);
        if self.popup.is_some() {
            self.close_popup();
        }
        self.page_scroll = 0;
        self.page_opened = self.now;
        self.selection = None;
        self.moving(ms(160));
    }

    fn drop_parade(&mut self) {
        if let Some(mut p) = self.parade.take()
            && self.cell.is_some()
        {
            self.stale.extend(p.clear());
        }
    }

    /// A question stands in the conversation, and the page comes back after it.
    pub(crate) fn page_shows(&self) -> bool {
        self.page.is_some() && self.asks.is_empty() && self.confirm.is_none()
    }

    pub(crate) fn close_page(&mut self) {
        self.leave_aside();
        self.stand_up();
        self.comments_wait();
        self.drop_parade();
        self.page = None;
        self.page_scroll = 0;
        self.selection = None;
        self.moving(ms(160));
    }

    pub(crate) fn since(&self, start: Option<Duration>, dur: Duration) -> f32 {
        match start {
            Some(s) if !self.reduced => progress(self.now, s, dur),
            _ => 1.0,
        }
    }

    // ------------------------------------------------------------ images

    /// The bytes that put pictures on the screen and take old ones away. Call after every frame.
    pub fn images(&mut self) -> Vec<u8> {
        let mut out = std::mem::take(&mut self.stale);
        let Some(cell) = self.cell else {
            return out;
        };
        let p = std::mem::take(&mut self.pictures);
        let had = p.had;
        if let Some(panel) = self.home.as_mut().and_then(|h| h.panel.as_mut()) {
            match p.home {
                true => out.extend(panel.image()),
                false if had.1 => out.extend(panel.clear()),
                false => {}
            }
        }
        let ground = crate::draw::pets::ground(self);
        if let Some(parade) = &mut self.parade {
            match p.parade {
                Some(area) => out.extend(parade.image(area, cell, ground)),
                None => out.extend(parade.clear()),
            }
        }
        if let Some(b) = &mut self.burst {
            match p.burst {
                Some((area, from, behind)) => out.extend(b.image(area, cell, from, behind)),
                None => out.extend(b.clear()),
            }
        }
        if let Some(b) = &mut self.buddy {
            match p.buddy {
                Some(area) => out.extend(b.image(area, cell)),
                None if had.0 => out.extend(b.clear()),
                None => {}
            }
        }
        for (id, r) in &mut self.runs {
            let Some(b) = &mut r.buddy else { continue };
            match p.copies.iter().find(|c| c.0 == *id) {
                Some((_, area)) => out.extend(b.image(*area, cell)),
                None if had.2.contains(id) => out.extend(b.clear()),
                None => {}
            }
        }
        self.pictures.had = (
            p.buddy.is_some(),
            p.home,
            p.copies.iter().map(|c| c.0).collect(),
        );
        out
    }

    /// Takes every picture off the screen: before leaving, and after the terminal was resized or wiped.
    pub fn clear_images(&mut self) -> Vec<u8> {
        let mut out = std::mem::take(&mut self.stale);
        if self.cell.is_some() {
            if let Some(p) = self.home.as_mut().and_then(|h| h.panel.as_mut()) {
                out.extend(p.clear());
            }
            if let Some(p) = &mut self.parade {
                out.extend(p.clear());
            }
            if let Some(b) = &mut self.burst {
                out.extend(b.clear());
            }
            let all = self
                .buddy
                .iter_mut()
                .chain(self.runs.values_mut().filter_map(|r| r.buddy.as_mut()));
            all.for_each(|b| out.extend(b.clear()));
        }
        self.pictures = Pictures::default();
        out
    }
}

fn run_act(r: &Run) -> Option<Act> {
    Some(match r.state {
        RunState::Thinking if !r.text.is_empty() => Act::Type,
        RunState::Thinking => Act::Think,
        RunState::Waiting => Act::Ask,
        RunState::Checking => Act::Test,
        RunState::Working => {
            let t = r.tools.iter().rev().find(|t| t.ended.is_none());
            t.map_or(Act::Think, |t| crate::draw::verbs::act(&t.call))
        }
        _ => return None,
    })
}

fn keep_tail(s: &mut String) {
    if s.len() > LIVE_TAIL * 2 {
        let mut cut = s.len() - LIVE_TAIL;
        while !s.is_char_boundary(cut) {
            cut += 1;
        }
        s.drain(..cut);
    }
}

fn home_short(p: &Path) -> String {
    let short = std::env::var_os("HOME")
        .and_then(|h| p.strip_prefix(h).ok().map(|r| format!("~/{}", r.display())));
    one_line(&short.unwrap_or_else(|| p.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Hue does after each event, with a frame of time in between.
    fn act(app: &mut App) -> Act {
        app.tick(ms(20));
        app.buddy.as_ref().unwrap().act()
    }

    #[test]
    fn hue_follows_what_happens_and_cheers_once() {
        let opts = UiOptions {
            home: false,
            ..Default::default()
        };
        let mut app = App::with(Theme::new(Mode::Dark, crate::Colors::True), false, &opts);
        let step = |id, parent, kind| Step {
            id,
            parent,
            run: 1,
            kind,
            title: String::new(),
            messages: vec![],
            layer: Some(id),
            changes: vec![],
            usage: Usage::default(),
            at: 0,
            took_ms: 0,
            typed: None,
        };
        let tree = Tree {
            steps: vec![
                step(0, None, StepKind::Root),
                step(1, Some(0), StepKind::Model),
            ],
        };
        app.update(Event::Ready {
            project: "/p".into(),
            model: "m".into(),
            tree,
        });
        assert_eq!(act(&mut app), Act::Wave);
        app.tick(ms(3000));
        app.command("check", "make test");
        assert_eq!(act(&mut app), Act::Test);
        app.update(Event::Checked {
            step: 1,
            command: "make test".into(),
            passed: true,
            note: String::new(),
        });
        assert_eq!(act(&mut app), Act::Pass);
        app.update(Event::Applied {
            step: 1,
            id: "a".into(),
            files: 1,
        });
        app.command("unapply", "");
        assert_eq!(act(&mut app), Act::Ask);
        // The question cut the cheering short, and it does not begin again after the answer.
        app.confirm = None;
        assert_eq!(act(&mut app), Act::Idle);
        app.update(Event::Unapplied { id: "a".into() });
        assert_eq!(act(&mut app), Act::Rewind);
        app.tick(ms(2000));
        assert_eq!(act(&mut app), Act::Idle);
    }
}
