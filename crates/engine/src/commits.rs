//! What the agent committed in its copy, on the way into the user's repository. The files crate does the work; here it is
//! told to the interface, before and after.

use crate::Engine;
use rw_core::*;

impl Engine {
    /// Comes before the plan of the files, so that a page can show both at once.
    pub(crate) async fn tell_commits(&self, step: StepId, layer: LayerId) {
        match self.files.plan_commits(layer).await {
            Ok(plan) if !plan.is_empty() => self.emit(Event::CommitsPlanned { step, plan }),
            Ok(_) => {}
            Err(e) => self.notice("Commits", format!("They cannot be looked at: {e:#}")),
        }
    }

    /// Copies the files, and brings what the user agreed to.
    pub(crate) async fn copy(
        &self,
        step: StepId,
        layer: LayerId,
        take: &Take,
    ) -> anyhow::Result<String> {
        if take.is_empty() {
            return self.files.apply(layer).await;
        }
        let (id, brought) = self.files.apply_with(layer, take).await?;
        self.emit(Event::CommitsBrought { step, brought });
        Ok(id)
    }
}
