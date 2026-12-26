//! The model that was chosen in a session, kept beside it, so that the session goes on with it later.

use crate::{Engine, lock};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Picked {
    /// The model the program had started with. When it starts with another one, that is what the user wants now.
    usual: String,
    /// As in `SetModel`.
    model: Option<String>,
    effort: Option<String>,
}

fn file(session: &Path) -> PathBuf {
    let mut name = session.as_os_str().to_owned();
    name.push(".model");
    name.into()
}

impl Engine {
    /// Remembers the choice of now.
    pub fn keep_pick(&self) {
        let picked = {
            let now = lock(&self.model);
            let guest = now.guest.as_ref().map(|g| g.asked());
            Picked {
                usual: self.usual.clone(),
                model: guest.or_else(|| now.asked.clone()),
                effort: match &now.guest {
                    Some(guest) => guest.effort.clone(),
                    None => now.effort.clone(),
                },
            }
        };
        // Losing it costs one `/model`.
        if let Ok(text) = serde_json::to_vec(&picked) {
            let _ = std::fs::write(file(&self.opts.session_file), text);
        }
    }

    /// Goes back to the model this session used last, and says so.
    pub fn take_pick(self: &Arc<Self>) {
        let text = std::fs::read(file(&self.opts.session_file)).ok();
        let Some(picked) = text.and_then(|t| serde_json::from_slice::<Picked>(&t).ok()) else {
            return;
        };
        let (before, effort) = {
            let now = lock(&self.model);
            (now.name(), now.effort.clone())
        };
        let same = picked.model.is_none() && picked.effort == effort;
        if picked.usual != self.usual || same {
            return;
        }
        // An effort that was taken away again must not come back from the settings.
        let wish = Some(picked.effort.clone().unwrap_or_default());
        match self.change_model(picked.model.clone(), wish) {
            Ok(event) => {
                let now = lock(&self.model).name();
                self.emit(event);
                if now != before {
                    let text = format!("This session goes on with {now}, as you chose in it.");
                    self.notice("Model", text);
                }
            }
            Err(e) => {
                let last = picked.model.unwrap_or_default();
                let text = format!(
                    "This session used {last} last. That does not work now, so it goes on with {before}: {e:#}"
                );
                self.notice("Model", text);
            }
        }
    }
}
