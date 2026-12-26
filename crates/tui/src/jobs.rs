//! The list of programs that keep running, such as a development server.

use crate::{
    app::{App, Tone},
    clean::one_line,
    popup::{Kind, Pick},
};
use rw_core::{Command, JobInfo, now_ms};

fn age(ms: u64) -> String {
    match ms / 1000 {
        s @ 0..60 => format!("{s} s"),
        s @ 60..3600 => format!("{} min", s / 60),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

impl App {
    /// A race lane has its own under the same name.
    fn lane_of(&self, job: &JobInfo) -> String {
        let run = self.runs.get(&job.run);
        run.filter(|r| r.race.is_some())
            .map_or(String::new(), |r| format!(", lane {}", r.lane + 1))
    }

    pub(crate) fn job_picks(&self) -> Vec<Pick> {
        let picks = self.jobs.iter().flatten().map(|j| {
            let mut about = match &j.ended {
                Some(why) => format!("ended: {}", one_line(why)),
                None => age(now_ms().saturating_sub(j.since)),
            };
            about.push_str(&self.lane_of(j));
            if !j.open.is_empty() {
                about.push_str(&format!(", {}", j.open.join(" ")));
            }
            if !j.last.is_empty() {
                about.push_str(&format!("   {}", one_line(&j.last)));
            }
            let mut ports: Vec<_> = j.ports.iter().map(|p| format!(":{p}")).collect();
            if j.terminal {
                ports.push("terminal".into());
            }
            Pick {
                label: one_line(&j.name),
                args: ports.join(" "),
                about,
                value: j.id.to_string(),
                ..Default::default()
            }
        });
        picks.collect()
    }

    /// The list opens at once and is filled when the engine has answered.
    pub(crate) fn show_jobs(&mut self) {
        self.jobs = None;
        self.outbox.push(Command::ListJobs);
        self.choose(Kind::Jobs);
    }

    pub(crate) fn jobs_came(&mut self, list: Vec<JobInfo>) {
        self.jobs = Some(list);
        let Some(at) = self
            .popup
            .as_ref()
            .filter(|p| p.kind == Kind::Jobs)
            .map(|p| p.at)
        else {
            return;
        };
        if self.jobs.as_ref().is_some_and(Vec::is_empty) {
            self.close_popup();
            return self.say("No program keeps running", Tone::Plain);
        }
        self.refresh_popup();
        if let Some(p) = &mut self.popup {
            p.at = at.min(p.list.len().saturating_sub(1));
        }
    }

    pub(crate) fn marked_terminal(&self) -> bool {
        let marked = self.popup.as_ref().and_then(|p| p.list.get(p.at));
        let mut all = self.jobs.iter().flatten();
        marked.is_some_and(|m| all.any(|j| j.terminal && j.id.to_string() == m.value))
    }

    /// Ends the marked one. The list stays, and says when it is done.
    pub(crate) fn stop_job(&mut self) {
        let marked = self.popup.as_ref().and_then(|p| p.list.get(p.at));
        if let Some(id) = marked.and_then(|p| p.value.parse().ok()) {
            self.outbox.push(Command::StopJob { id });
        }
    }

    /// Shows the chosen one in the browser, or its terminal.
    pub(crate) fn open_job(&mut self, id: &str) {
        let job = self.jobs.iter().flatten().find(|j| j.id.to_string() == id);
        match job {
            Some(j) if j.terminal => {
                let (id, name) = (j.id, j.name.clone());
                self.sit_down(id, &name);
            }
            Some(j) if j.ended.is_some() => self.say("It has ended", Tone::Plain),
            Some(j) => {
                let id = j.id;
                self.outbox.push(Command::OpenJob { id });
            }
            None => {}
        }
    }
}
