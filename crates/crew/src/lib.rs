//! The crew view: everything that works at the same time, on one screen. See docs/design/hub.md, section 6.
//!
//! [`Crew`] is a plain value fed by events: [`Crew::hear`] takes the engine's, [`Crew::apply`] any others.
//! [`Crew::recall`] brings back what was there before the program was closed. [`View`] holds what the user looks at. It draws into any ratatui buffer and turns keys and the mouse into
//! [`Request`]s for the program around it. [`strip`] is the short form for the conversation.
//!
//! ```
//! use rw_crew::{Crew, Event, Kind, State, Theme, View};
//! let mut crew = Crew::default();
//! crew.apply(1000, Event::Job { job: 1, kind: Kind::Workflow, title: "Audit the routes".into(), phases: vec![] });
//! crew.apply(1000, Event::Agent {
//!     agent: 7, job: 1, phase: Some("Look".into()), parent: None, title: "users.ts".into(), who: "gpt-6.2-sol".into(),
//! });
//! crew.apply(1200, Event::State { agent: 7, state: State::Thinking, note: String::new() });
//! let area = ratatui::layout::Rect::new(0, 0, 80, 24);
//! let mut buf = ratatui::buffer::Buffer::empty(area);
//! let mut view = View::new(Theme::dark());
//! view.draw(&crew, area, &mut buf, 5000);
//! ```

mod core;
mod draw;
mod list;
mod past;
mod request;
mod state;
mod text;
mod theme;
mod time;
mod view;
mod words;

pub use crate::core::Price;
pub use draw::{StripKey, strip, strip_height, strip_key};
pub use request::{Reply, Request, Target};
pub use state::{
    Agent, AgentId, Ask, Choices, Crew, Entry, Event, Item, Job, JobId, Kept, Kind, Question,
    State, Tool, What,
};
pub use theme::Theme;
pub use time::Rewind;
pub use view::View;
